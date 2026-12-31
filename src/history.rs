//! Past Claude Code sessions as evidence. `scan` reads the transcripts, runs each
//! prompt and tool call through the code live capture runs, and changes nothing;
//! `keep` stores what a person said yes to.

mod trees;

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::UNIX_EPOCH;

use anyhow::{Context, Result};
use jiff::Timestamp;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::approval::visible;
use crate::capture::{self, Past, Provenance, DAY_MS, HISTORY_LIMIT};
use crate::config::{self, Inputs, Platform, Triggers};
use crate::evidence::{self, Cluster};
use crate::host::{self, Host};
use crate::proposals;
use crate::reaction;
use crate::redact::redact;
use crate::said::{self, NO_MODEL};
use crate::setup;
use crate::signal::{KIND_PROMPT, USER_CORRECTION};
use crate::store::{self, Filed, PastEvent, SignalRow, Store, StoredEvent};
use crate::triage::prompt::bound;

use trees::Trees;

pub const DEFAULT_SINCE: &str = "30d";
/// A mistake last seen before this many days needs a second session.
pub const RECENT_DAYS: i64 = 30;
const PROJECTS_DIR: &str = "projects";
const TRANSCRIPT: &str = "jsonl";
/// Above every id the store gives, for events it does not hold yet.
const FIRST_NEW_ID: i64 = i64::MAX / 2;
const NOT_READ: &str =
    "not read: sessions of Codex, Cursor, Copilot, opencode and Pi; only Claude Code's are read";
const COMMAND_TAGS: [&str; 3] = ["<command-", "<local-command", "<bash-"];
const INTERRUPTED: &str = "[Request interrupted";
const REMINDER: &str = "<system-reminder>";
/// How the answer to a call starts that Claude Code never ran.
const NEVER_RAN: [&str; 3] = ["<tool_use_error>", "The user doesn't want to", INTERRUPTED];
const EXCERPTS: usize = 5;
const EXCERPT_CHARS: usize = 120;

/// Which projects' sessions count.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Scope {
    /// The repository with this main checkout, a resolved path.
    Project(PathBuf),
    All,
}

impl Scope {
    /// The project that holds `cwd`, if any.
    pub fn here(cwd: &Path) -> Option<Self> {
        let root = config::main_repo(&config::repo_root(cwd)?);
        Some(Scope::Project(proposals::resolved(&root)))
    }
}

/// Why something in a transcript is no evidence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Skip {
    SubagentFile,
    Subagent,
    Compacted,
    Meta,
    Notification,
    Peer,
    Program,
    SlashCommand,
    Interruption,
    NeverRan,
    Copied,
    Unknown,
    Unreadable,
    Gone,
    NoRepository,
    NoConfig,
}

impl Skip {
    fn text(self, n: usize) -> String {
        let (one, many) = match self {
            Skip::SubagentFile => ("subagent transcript", "subagent transcripts"),
            Skip::Subagent => ("subagent message", "subagent messages"),
            Skip::Compacted => (
                "summary of a compacted session",
                "summaries of compacted sessions",
            ),
            Skip::Meta => ("note Claude Code added", "notes Claude Code added"),
            Skip::Notification => ("task notification", "task notifications"),
            Skip::Peer => ("message from another agent", "messages from other agents"),
            Skip::Program => ("prompt a program sent", "prompts a program sent"),
            Skip::SlashCommand => (
                "slash command or its output",
                "slash commands or their output",
            ),
            Skip::Interruption => ("interruption", "interruptions"),
            Skip::NeverRan => ("tool call that never ran", "tool calls that never ran"),
            Skip::Copied => (
                "copied line of a resumed session",
                "copied lines of resumed sessions",
            ),
            Skip::Unknown => ("line in an unknown format", "lines in an unknown format"),
            Skip::Unreadable => ("unreadable line", "unreadable lines"),
            Skip::Gone => (
                "session whose folder no longer exists",
                "sessions whose folder no longer exists",
            ),
            Skip::NoRepository => (
                "session outside a git repository",
                "sessions outside a git repository",
            ),
            Skip::NoConfig => (
                "session in a project whose config does not load",
                "sessions in projects whose config does not load",
            ),
        };
        counted(n, one, many)
    }
}

#[derive(Deserialize)]
struct Head {
    #[serde(rename = "type")]
    kind: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Line {
    uuid: Option<String>,
    session_id: String,
    timestamp: String,
    cwd: String,
    is_sidechain: Option<bool>,
    is_meta: Option<bool>,
    is_compact_summary: Option<bool>,
    entrypoint: Option<String>,
    prompt_source: Option<String>,
    origin: Option<Origin>,
    tool_denial_kind: Option<Value>,
    message: Message,
}

#[derive(Deserialize)]
struct Origin {
    kind: String,
}

#[derive(Deserialize)]
struct Message {
    content: Value,
    model: Option<String>,
}

/// The one key of a transcript line that says whose it is.
#[derive(Deserialize)]
struct Folder {
    cwd: String,
}

#[derive(Clone)]
enum Place {
    /// `root` is the resolved main checkout; `checkout` is as the session wrote it.
    Project {
        root: PathBuf,
        checkout: PathBuf,
        /// For a deleted worktree, when it became one.
        deleted: Option<i64>,
    },
    Gone,
    NoRepository,
}

/// What a project's config says about capture.
struct Settings {
    lexicon: Vec<String>,
    test_commands: Vec<String>,
    provenance: Provenance,
    error_output: bool,
    triggers: Triggers,
}

/// What a transcript said so far that a later line refers to.
#[derive(Default)]
struct Earlier {
    /// Name and input of each tool call still without a result, by id.
    calls: HashMap<String, (String, Value)>,
    /// The agent's last visible message.
    said: Option<String>,
}

#[derive(Default)]
struct Session {
    /// Its latest events, as the store would return them.
    calls: Vec<StoredEvent>,
    prompted: bool,
    events: Vec<PastEvent>,
}

/// A mistake to draft a rule from.
#[derive(Debug, Clone)]
pub struct Candidate {
    pub cluster: Cluster,
    /// The main checkout of each project it happened in.
    pub projects: BTreeSet<PathBuf>,
    /// Where its draft is made.
    pub home: PathBuf,
}

/// What `scan` found.
pub struct Found {
    since: i64,
    folder: PathBuf,
    sessions: BTreeMap<PathBuf, HashSet<String>>,
    /// Those of `sessions` that ran in a git worktree since deleted.
    deleted: HashSet<String>,
    skipped: BTreeMap<Skip, usize>,
    /// Mistakes too old to count before they happen again.
    old: usize,
    /// Mistakes of these sessions the store holds already, with nothing new to draft.
    recorded: usize,
    /// Prompts the store holds, with what the agent said before each.
    said: Vec<(i64, String)>,
    /// Strongest first.
    pub candidates: Vec<Candidate>,
    events: Vec<Vec<PastEvent>>,
    worktrees: Vec<(PathBuf, PathBuf)>,
}

struct Reader<'a> {
    inputs: &'a Inputs,
    scope: &'a Scope,
    since: i64,
    trees: Trees,
    deleted: HashSet<String>,
    places: HashMap<String, Place>,
    settings: HashMap<PathBuf, Option<Rc<Settings>>>,
    seen: HashSet<String>,
    sessions: BTreeMap<String, Session>,
    read: BTreeMap<PathBuf, HashSet<String>>,
    skipped: BTreeMap<Skip, usize>,
    left_out: HashSet<(Skip, String)>,
    /// Corrections that share a word with a call of the turn they correct.
    named: HashSet<String>,
}

fn counted(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// Where Claude Code keeps its transcripts.
fn projects_dir(inputs: &Inputs) -> Result<PathBuf> {
    let home = config::home_dir(&inputs.vars, Platform::current())
        .context("no absolute home directory")?;
    Ok(setup::claude_dir(&inputs.vars, &home).join(PROJECTS_DIR))
}

/// Transcripts written to at or after `since`, oldest first: of sessions, and of their subagents.
fn transcripts(folder: &Path, since: i64) -> Result<(Vec<PathBuf>, Vec<PathBuf>)> {
    let mut sessions = Vec::new();
    let mut agents = Vec::new();
    let mut folders = vec![(folder.to_path_buf(), 0)];
    while let Some((dir, depth)) = folders.pop() {
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error).with_context(|| format!("reading {}", dir.display())),
        };
        for entry in entries {
            let entry = entry?;
            let path = entry.path();
            if entry.file_type()?.is_dir() {
                folders.push((path, depth + 1));
                continue;
            }
            if path.extension().is_none_or(|found| found != TRANSCRIPT) {
                continue;
            }
            let written = entry.metadata()?.modified()?;
            let written = written.duration_since(UNIX_EPOCH).unwrap_or_default();
            if (written.as_millis() as i64) < since {
                continue;
            }
            match depth {
                0 | 1 => sessions.push((written, path)),
                _ => agents.push((written, path)),
            }
        }
    }
    let sorted = |mut found: Vec<(std::time::Duration, PathBuf)>| {
        found.sort();
        found.into_iter().map(|(_, path)| path).collect()
    };
    Ok((sorted(sessions), sorted(agents)))
}

/// Whether Claude Code wrote a transcript at or after `since`.
pub fn any_since(inputs: &Inputs, since: i64) -> Result<bool> {
    Ok(!transcripts(&projects_dir(inputs)?, since)?.0.is_empty())
}

/// The text of a message, without what Claude Code put next to it.
fn typed_text(content: &Value) -> Option<String> {
    if let Some(text) = content.as_str() {
        return Some(text.to_owned());
    }
    let texts: Vec<&str> = content
        .as_array()?
        .iter()
        .filter(|block| block["type"] == "text")
        .filter_map(|block| block["text"].as_str())
        .filter(|text| !text.starts_with(REMINDER))
        .collect();
    Some(texts.join("\n"))
}

/// Why no person typed the prompt `text`; `None` when one did.
fn not_typed(line: &Line, text: &str) -> Option<Skip> {
    match line.origin.as_ref().map(|origin| origin.kind.as_str()) {
        None | Some("human") => {}
        Some("task-notification") => return Some(Skip::Notification),
        Some("peer") => return Some(Skip::Peer),
        Some(_) => return Some(Skip::Unknown),
    }
    if line.is_meta == Some(true) {
        return Some(Skip::Meta);
    }
    let start = text.trim_start();
    if COMMAND_TAGS.iter().any(|tag| start.starts_with(tag)) {
        return Some(Skip::SlashCommand);
    }
    if start.starts_with(INTERRUPTED) {
        return Some(Skip::Interruption);
    }
    if start.is_empty() || start.starts_with(REMINDER) {
        return Some(Skip::Meta);
    }
    if start.starts_with("<task-notification>") {
        return Some(Skip::Notification);
    }
    match line.prompt_source.as_deref() {
        Some("typed" | "queued") => return None,
        Some("sdk") => return Some(Skip::Program),
        Some("system") => return Some(Skip::Meta),
        Some(_) => return Some(Skip::Unknown),
        None => {}
    }
    match line.entrypoint.as_deref() {
        Some(entry) if entry.starts_with("sdk") => Some(Skip::Program),
        _ => None,
    }
}

impl Reader<'_> {
    fn skip(&mut self, why: Skip) {
        *self.skipped.entry(why).or_default() += 1;
    }

    fn place(&mut self, cwd: &str) -> Place {
        if let Some(place) = self.places.get(cwd) {
            return place.clone();
        }
        let dir = Path::new(cwd);
        let place = match config::repo_root(dir) {
            _ if !dir.is_absolute() => Place::Gone,
            _ if !dir.is_dir() => match self.trees.found(dir) {
                Some(found) => Place::Project {
                    root: found.root,
                    checkout: found.checkout,
                    deleted: Some(found.from),
                },
                None => Place::Gone,
            },
            None => Place::NoRepository,
            Some(checkout) => Place::Project {
                root: proposals::resolved(&config::main_repo(&checkout)),
                checkout,
                deleted: None,
            },
        };
        self.places.insert(cwd.to_owned(), place.clone());
        place
    }

    fn settings(&mut self, root: &Path) -> Option<Rc<Settings>> {
        let inputs = self.inputs;
        let load = || {
            let inputs = Inputs {
                cwd: root.to_path_buf(),
                vars: inputs.vars.clone(),
            };
            let config = config::load_for_hook(&inputs).ok()?.config;
            Some(Rc::new(Settings {
                lexicon: capture::lexicon(&config.capture),
                test_commands: config.capture.test_commands.clone(),
                provenance: Provenance::of(&config.capture, None),
                error_output: config.capture.error_output,
                triggers: config.triggers,
            }))
        };
        self.settings
            .entry(root.to_path_buf())
            .or_insert_with(load)
            .clone()
    }

    fn in_scope(&self, root: &Path) -> bool {
        match self.scope {
            Scope::Project(here) => here == root,
            Scope::All => true,
        }
    }

    /// Counts a subagent's transcript when the session it worked for is in scope.
    fn read_agent(&mut self, path: &Path) -> Result<()> {
        if *self.scope != Scope::All {
            let mut first = Vec::new();
            BufReader::new(File::open(path)?).read_until(b'\n', &mut first)?;
            let Ok(folder) = serde_json::from_slice::<Folder>(&first) else {
                return Ok(());
            };
            let Place::Project { root, .. } = self.place(&folder.cwd) else {
                return Ok(());
            };
            if !self.in_scope(&root) {
                return Ok(());
            }
        }
        self.skip(Skip::SubagentFile);
        Ok(())
    }

    fn read_session(&mut self, path: &Path) -> Result<()> {
        let file = File::open(path).with_context(|| format!("reading {}", path.display()))?;
        let mut file = BufReader::new(file);
        let mut earlier = Earlier::default();
        let mut buffer = Vec::new();
        let mut unreadable = 0;
        let mut here = *self.scope == Scope::All;
        while file.read_until(b'\n', &mut buffer)? > 0 {
            if !buffer.trim_ascii().is_empty() {
                match self.read_line(&buffer, &mut earlier) {
                    Ok(counts) => here |= counts,
                    Err(_) => unreadable += 1,
                }
            }
            buffer.clear();
        }
        if here && unreadable > 0 {
            *self.skipped.entry(Skip::Unreadable).or_default() += unreadable;
        }
        Ok(())
    }

    /// Reads one line; whether it belongs to a project in scope.
    fn read_line(&mut self, bytes: &[u8], earlier: &mut Earlier) -> Result<bool> {
        let head: Head = serde_json::from_slice(bytes)?;
        if !matches!(head.kind.as_str(), "user" | "assistant") {
            return Ok(false);
        }
        let line: Line = serde_json::from_slice(bytes)?;
        let blocks = line.message.content.as_array();
        if head.kind == "assistant" {
            for block in blocks.into_iter().flatten() {
                if let (Some(id), Some(name)) = (block["id"].as_str(), block["name"].as_str()) {
                    let call = (name.to_owned(), block["input"].clone());
                    earlier.calls.insert(id.to_owned(), call);
                }
            }
            if line.is_sidechain != Some(true) && line.message.model.as_deref() != Some(NO_MODEL) {
                earlier.said = said::text(&line.message.content).or(earlier.said.take());
            }
            return Ok(false);
        }
        let ts = line.timestamp.parse::<Timestamp>()?.as_millisecond();
        let place = match self.place(&line.cwd) {
            Place::Project {
                deleted: Some(from),
                ..
            } if ts < from => Place::Gone,
            place => place,
        };
        let (root, wanted, tree) = match place {
            Place::Project {
                root,
                checkout,
                deleted,
            } => {
                let wanted = self.in_scope(&root);
                (root, wanted, deleted.map(|_| checkout))
            }
            _ if *self.scope != Scope::All || ts < self.since => return Ok(false),
            Place::Gone => return Ok(self.leave_out(Skip::Gone, &line)),
            Place::NoRepository => return Ok(self.leave_out(Skip::NoRepository, &line)),
        };
        let counts = wanted && ts >= self.since;
        if let Some(uuid) = &line.uuid {
            if !self.seen.insert(uuid.clone()) {
                self.skip_if(counts, Skip::Copied);
                return Ok(wanted);
            }
        }
        let Some(settings) = self.settings(&root) else {
            if counts {
                self.leave_out(Skip::NoConfig, &line);
            }
            return Ok(wanted);
        };
        if counts {
            let session = line.session_id.clone();
            if tree.is_some() {
                self.deleted.insert(session.clone());
            }
            self.read.entry(root).or_default().insert(session);
        }
        if line.is_sidechain == Some(true) {
            self.skip_if(counts, Skip::Subagent);
            return Ok(wanted);
        }
        if line.is_compact_summary == Some(true) {
            self.skip_if(counts, Skip::Compacted);
            return Ok(wanted);
        }
        let mut answers = blocks
            .into_iter()
            .flatten()
            .filter(|block| block["type"] == "tool_result")
            .peekable();
        if answers.peek().is_none() {
            let Some(text) = typed_text(&line.message.content) else {
                self.skip_if(counts, Skip::Unknown);
                return Ok(wanted);
            };
            if let Some(why) = not_typed(&line, &text) {
                self.skip_if(counts, why);
                return Ok(wanted);
            }
            let payload = json!({
                "session_id": line.session_id,
                "cwd": line.cwd,
                "hook_event_name": "UserPromptSubmit",
                "prompt": text,
            });
            let said = earlier.said.as_deref();
            self.take(&payload, ts, None, said, tree.as_deref(), &settings, counts)?;
            return Ok(wanted);
        }
        for answer in answers {
            let id = answer["tool_use_id"].as_str().unwrap_or_default();
            let Some((tool, input)) = earlier.calls.remove(id) else {
                self.skip_if(counts, Skip::Unknown);
                continue;
            };
            let text = typed_text(&answer["content"]).unwrap_or_default();
            let failed = answer["is_error"] == true;
            if line.tool_denial_kind.is_some()
                || (failed && NEVER_RAN.iter().any(|start| text.starts_with(start)))
            {
                self.skip_if(counts, Skip::NeverRan);
                continue;
            }
            let mut payload = json!({
                "session_id": line.session_id,
                "cwd": line.cwd,
                "hook_event_name": if failed { "PostToolUseFailure" } else { "PostToolUse" },
                "tool_name": tool,
                "tool_input": input,
            });
            if failed {
                payload["error"] = json!(text);
            }
            let tree = tree.as_deref();
            self.take(&payload, ts, Some(id), None, tree, &settings, counts)?;
        }
        Ok(wanted)
    }

    fn skip_if(&mut self, counts: bool, why: Skip) {
        if counts {
            self.skip(why);
        }
    }

    /// Counts the whole session of `line` once. Always `false`: it is in no project.
    fn leave_out(&mut self, why: Skip, line: &Line) -> bool {
        if self.left_out.insert((why, line.session_id.clone())) {
            self.skip(why);
        }
        false
    }

    /// Runs one hook payload through live capture's code and keeps what it would
    /// store. `said` is the agent's last message before it, `tree` the deleted worktree it ran in.
    #[allow(clippy::too_many_arguments)]
    fn take(
        &mut self,
        payload: &Value,
        ts: i64,
        call: Option<&str>,
        said: Option<&str>,
        tree: Option<&Path>,
        settings: &Settings,
        counts: bool,
    ) -> Result<()> {
        let payload = payload.to_string();
        let read = capture::read_event(Host::Claude, &payload, ts, &settings.provenance)?;
        let Some((mut event, relayed_only)) = read else {
            return Ok(());
        };
        if let Some(tree) = tree {
            event.repo = Some(tree.display().to_string());
        }
        let session = self.sessions.entry(event.session_id.clone()).or_default();
        let from = session.calls.len().saturating_sub(HISTORY_LIMIT);
        let past = Past {
            calls: &session.calls[from..],
            prompted: session.prompted,
        };
        let signals = capture::signals_of(
            &event,
            relayed_only,
            &past,
            &settings.lexicon,
            &settings.test_commands,
            &settings.provenance,
        );
        let summary = store::stored_summary(&event, &signals);
        if capture::corrects(&signals) && reaction::names_a_call(&event.summary, past.calls) {
            self.named.insert(summary.clone());
        }
        let prompt = event.kind == KIND_PROMPT;
        session.prompted |= prompt;
        if from > HISTORY_LIMIT {
            session.calls.drain(..from);
        }
        session.calls.push(StoredEvent {
            id: 0,
            ts,
            host: event.host.clone(),
            session_id: event.session_id.clone(),
            repo: event.repo.clone(),
            kind: event.kind.clone(),
            tool: event.tool.clone(),
            summary,
            git_head: None,
        });
        if !counts {
            return Ok(());
        }
        session.events.push(PastEvent {
            event,
            signals,
            tool_use_id: call.map(str::to_owned),
            error_output: match settings.error_output {
                true => host::error_output(Host::Claude, &payload)?,
                false => None,
            },
            agent_message: said.map(str::to_owned),
        });
        Ok(())
    }
}

/// Reads the sessions of `scope` since `since` (ms). Changes neither the transcripts nor `store`.
pub fn scan(inputs: &Inputs, store: &Store, scope: &Scope, since: i64, now: i64) -> Result<Found> {
    let folder = projects_dir(inputs)?;
    let (sessions, agents) = transcripts(&folder, since)?;
    let trees = Trees::find(inputs, store, scope, sessions.iter().chain(&agents))?;
    let mut reader = Reader {
        inputs,
        scope,
        since,
        trees,
        deleted: HashSet::new(),
        places: HashMap::new(),
        settings: HashMap::new(),
        seen: HashSet::new(),
        sessions: BTreeMap::new(),
        read: BTreeMap::new(),
        skipped: BTreeMap::new(),
        left_out: HashSet::new(),
        named: HashSet::new(),
    };
    for path in &sessions {
        reader.read_session(path)?;
    }
    for path in &agents {
        reader.read_agent(path)?;
    }
    let mut events: Vec<Vec<PastEvent>> = std::mem::take(&mut reader.sessions)
        .into_values()
        .map(|session| session.events)
        .collect();
    let mut rows = store.signals()?;
    let mut new = Vec::new();
    let mut held = HashSet::new();
    let mut said = Vec::new();
    for (session, past) in events.iter().enumerate() {
        for (at, past) in past.iter().enumerate() {
            if past.signals.is_empty() && past.agent_message.is_none() {
                continue;
            }
            if let Some(id) = store.held(past)? {
                held.insert(id);
                said.extend(past.agent_message.clone().map(|message| (id, message)));
                continue;
            }
            if past.signals.is_empty() {
                continue;
            }
            let id = FIRST_NEW_ID + new.len() as i64;
            new.push((session, at));
            let event = StoredEvent {
                id,
                ts: past.event.ts,
                host: past.event.host.clone(),
                session_id: past.event.session_id.clone(),
                repo: past.event.repo.clone(),
                kind: past.event.kind.clone(),
                tool: past.event.tool.clone(),
                summary: store::stored_summary(&past.event, &past.signals),
                git_head: None,
            };
            rows.extend(past.signals.iter().map(|signal| SignalRow {
                kind: signal.kind.to_owned(),
                detail: redact(&signal.detail),
                event: event.clone(),
            }));
        }
    }
    rows.sort_by_key(|row| (row.event.ts, row.event.id));
    let clusters = evidence::cluster_decided(&rows, &store.rejections()?, &store.decisions()?);
    let filed = store.filed_history()?;
    let waiting: HashSet<String> = store
        .budget_skipped()?
        .into_iter()
        .map(|run| run.cluster)
        .collect();
    let mut worktrees: HashMap<String, String> = store.worktrees()?;
    let checkouts: Vec<(PathBuf, PathBuf)> = reader
        .places
        .values()
        .filter_map(|place| match place {
            Place::Project { root, checkout, .. } if *root != proposals::resolved(checkout) => {
                Some((checkout.clone(), root.clone()))
            }
            _ => None,
        })
        .collect();
    for (checkout, root) in &checkouts {
        let main = proposals::repo_key(root);
        worktrees.insert(checkout.to_string_lossy().into_owned(), main);
    }
    let mut old = 0;
    let mut recorded = 0;
    let mut kept = HashSet::new();
    let mut candidates = Vec::new();
    for cluster in clusters {
        let fresh: Vec<_> = cluster
            .occurrences
            .iter()
            .filter(|occurrence| occurrence.event.id >= FIRST_NEW_ID)
            .collect();
        let newest = cluster.occurrences.iter().map(|o| o.event.ts).max();
        let seen =
            |o: &evidence::Occurrence| o.event.id >= FIRST_NEW_ID || held.contains(&o.event.id);
        let known = cluster.is_candidate() && cluster.occurrences.iter().any(seen);
        let decided = cluster.rejection.is_some() || cluster.decision.is_some();
        let lone = cluster.sessions() < 2 && newest < Some(now - RECENT_DAYS * DAY_MS);
        if decided || lone {
            old += usize::from(!decided && !fresh.is_empty() && cluster.is_candidate());
            recorded += usize::from(!decided && fresh.is_empty() && known);
            for occurrence in fresh {
                let (session, at) = new[(occurrence.event.id - FIRST_NEW_ID) as usize];
                events[session][at]
                    .signals
                    .retain(|signal| !occurrence.signals.iter().any(|kind| kind == signal.kind));
            }
            continue;
        }
        let sessions = fresh
            .iter()
            .map(|o| new[(o.event.id - FIRST_NEW_ID) as usize].0);
        kept.extend(sessions);
        let home =
            |repo: &Option<String>| proposals::project_of(Path::new(repo.as_deref()?), &worktrees);
        let homes: Vec<PathBuf> = cluster
            .occurrences
            .iter()
            .filter_map(|occurrence| home(&occurrence.event.repo))
            .collect();
        let (projects, home) = match scope {
            Scope::Project(here) => (BTreeSet::from([here.clone()]), Some(here.clone())),
            Scope::All => (homes.iter().cloned().collect(), homes.last().cloned()),
        };
        let Some(home) = home else {
            continue;
        };
        let waits = waiting.contains(&cluster.id)
            && filed.get(&cluster.id).is_some_and(|filed| match scope {
                Scope::Project(here) => filed.repo == Some(proposals::repo_key(here)),
                Scope::All => true,
            });
        let on = |settings: Rc<Settings>| {
            proposals::session_trigger_on(cluster.class, &settings.triggers)
        };
        if (fresh.is_empty() && !waits) || store.proposal(&cluster.id)?.is_some() {
            recorded += usize::from(known);
            continue;
        }
        if !cluster.is_candidate() || !reader.settings(&home).is_some_and(on) {
            continue;
        }
        candidates.push(Candidate {
            projects,
            home,
            cluster,
        });
    }
    candidates.sort_by_key(|candidate| {
        let cluster = &candidate.cluster;
        let named = |o: &evidence::Occurrence| reader.named.contains(&o.event.summary);
        let strength = match cluster.class {
            USER_CORRECTION if cluster.occurrences.iter().any(named) => 0,
            USER_CORRECTION => 2,
            _ => 1,
        };
        let newest = cluster.occurrences.iter().map(|o| o.event.ts).max();
        (strength, Reverse((cluster.sessions(), newest)))
    });
    let events = events
        .into_iter()
        .enumerate()
        .filter(|(session, _)| kept.contains(session))
        .map(|(_, events)| events)
        .collect();
    Ok(Found {
        since,
        folder,
        sessions: reader.read,
        deleted: reader.deleted,
        skipped: reader.skipped,
        old,
        recorded,
        said,
        candidates,
        events,
        worktrees: checkouts,
    })
}

/// Stores the found sessions that hold a mistake, and files each candidate with its project.
pub fn keep(store: &Store, found: &Found) -> Result<()> {
    for (checkout, root) in &found.worktrees {
        store.remember_worktree(&checkout.to_string_lossy(), &proposals::repo_key(root))?;
    }
    for session in &found.events {
        store.record_past(session)?;
    }
    store.add_agent_messages(&found.said)?;
    let filed: Vec<(String, Filed)> = found
        .candidates
        .iter()
        .enumerate()
        .map(|(place, candidate)| {
            let filed = Filed {
                repo: (candidate.projects.len() < 2).then(|| proposals::repo_key(&candidate.home)),
                place: place as i64,
            };
            (candidate.cluster.id.clone(), filed)
        })
        .collect();
    store.file_history(&filed)
}

/// `1 correction, 2 repeated mistakes`, of `candidates`.
fn mistakes<'a>(candidates: impl Iterator<Item = &'a Candidate>) -> String {
    let (corrections, repeated): (Vec<_>, Vec<_>) =
        candidates.partition(|candidate| candidate.cluster.class == USER_CORRECTION);
    let parts = [
        (corrections.len(), "correction", "corrections"),
        (repeated.len(), "repeated mistake", "repeated mistakes"),
    ];
    let parts: Vec<String> = parts
        .into_iter()
        .filter(|(n, _, _)| *n > 0)
        .map(|(n, one, many)| counted(n, one, many))
        .collect();
    parts.join(", ")
}

/// What was found, by project, and what was left out and why. `excerpts` shows
/// the strongest corrections, which only the person at the terminal may read.
pub fn preview(found: &Found, excerpts: bool) -> Result<String> {
    let since = Timestamp::from_millisecond(found.since)?;
    let since = since.strftime("%Y-%m-%d");
    let sessions: usize = found.sessions.values().map(HashSet::len).sum();
    let mut lines = Vec::new();
    if sessions == 0 {
        lines.push(format!(
            "no past Claude Code session here since {since}, in {}",
            found.folder.display()
        ));
    } else {
        lines.push(format!(
            "read {} of Claude Code since {since}, in {}",
            counted(sessions, "session", "sessions"),
            counted(found.sessions.len(), "project", "projects")
        ));
        if !found.deleted.is_empty() {
            lines.push(format!(
                "  {} of them ran in a git worktree since deleted, read with its repository",
                found.deleted.len()
            ));
        }
    }
    let own = |project: &Path| {
        let own = found.candidates.iter();
        own.filter(move |c| c.projects.len() == 1 && c.home == project)
            .collect::<Vec<_>>()
    };
    for (project, sessions) in &found.sessions {
        let own = own(project);
        if !own.is_empty() {
            lines.push(format!(
                "  {}: {} from {}",
                project.display(),
                mistakes(own.into_iter()),
                counted(sessions.len(), "session", "sessions")
            ));
        }
    }
    let shared = || found.candidates.iter().filter(|c| c.projects.len() > 1);
    if shared().next().is_some() {
        lines.push(format!(
            "  in more than one project: {}",
            mistakes(shared())
        ));
    }
    if sessions > 0 && found.candidates.is_empty() {
        lines.push("nothing new to draft a rule from".to_owned());
    }
    if excerpts {
        let corrections = found.candidates.iter().map(|candidate| &candidate.cluster);
        let texts: Vec<String> = corrections
            .filter(|cluster| cluster.class == USER_CORRECTION)
            .filter_map(|cluster| cluster.occurrences.last())
            .take(EXCERPTS)
            .map(|last| {
                let text = visible(&last.event.summary);
                let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
                format!("  \"{}\"", bound(&line, EXCERPT_CHARS))
            })
            .collect();
        if !texts.is_empty() {
            lines.push("the corrections it would start with:".to_owned());
            lines.extend(texts);
        }
    }
    if !found.skipped.is_empty() || found.old + found.recorded > 0 {
        lines.push("left out:".to_owned());
        let skipped = found.skipped.iter();
        lines.extend(skipped.map(|(why, n)| format!("  {}", why.text(*n))));
        if found.old > 0 {
            lines.push(format!(
                "  {} older than {RECENT_DAYS} days and seen in one session, until it happens again",
                counted(found.old, "mistake", "mistakes")
            ));
        }
        if found.recorded > 0 {
            lines.push(format!(
                "  {} already recorded: `evidence list` shows them",
                counted(found.recorded, "mistake", "mistakes")
            ));
        }
    }
    lines.push(NOT_READ.to_owned());
    Ok(lines.join("\n"))
}
