use std::cell::RefCell;
use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};

use crate::config;
use crate::evidence::{self, Cluster};
use crate::history::Candidate;
use crate::host::{self, Host};
use crate::learning;
use crate::proposals::{self, Due};
use crate::reaction::answers_the_agent;
use crate::redact::redact;
use crate::said;
use crate::signal;
use crate::store::{self, Store};

pub(crate) const HISTORY_LIMIT: usize = 500;
pub const DAY_MS: i64 = 24 * 60 * 60 * 1000;
const TRIAGE_ENV: &str = "ONCEBITTEN_TRIAGE";
/// Set by a launcher to say who writes this session's prompts: `agent` for
/// every prompt, `agent-brief` for the session's first prompt only.
pub const PROMPT_SOURCE_ENV: &str = "ONCEBITTEN_PROMPT_SOURCE";
/// Windows process creation flags that free the triage child from the hook's
/// console and Ctrl+C group.
#[cfg(windows)]
const DETACHED_PROCESS: u32 = 0x0000_0008;
#[cfg(windows)]
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

pub fn run(host: &str, payload: &str, db: &Path, ts: i64) -> Result<Option<i64>> {
    run_with(host, payload, db, ts, signal::DEFAULT_CORRECTION_LEXICON)
}

pub fn run_with<P: AsRef<str>>(
    host: &str,
    payload: &str,
    db: &Path,
    ts: i64,
    lexicon: &[P],
) -> Result<Option<i64>> {
    record(
        host,
        payload,
        db,
        ts,
        lexicon,
        &[],
        None,
        &Provenance::default(),
    )
}

/// Who wrote a session's prompts, as far as capture can tell. A relayed or
/// agent-written prompt is never a user correction.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Provenance {
    /// Prompt prefixes that mark a relayed frame.
    pub relay_markers: Vec<String>,
    /// Line prefixes that mark a person's message inside a relayed frame.
    pub person_markers: Vec<String>,
    /// Every prompt in this process comes from an agent.
    pub agent_prompts: bool,
    /// The session's first prompt comes from an agent: a task brief.
    pub agent_brief: bool,
}

impl Provenance {
    /// From `capture.relayed_prompt_markers`, `capture.person_markers` and `ONCEBITTEN_PROMPT_SOURCE`.
    pub fn new(
        relay_markers: Vec<String>,
        person_markers: Vec<String>,
        source: Option<&str>,
    ) -> Self {
        Provenance {
            relay_markers,
            person_markers,
            agent_prompts: source == Some("agent"),
            agent_brief: source == Some("agent-brief"),
        }
    }

    pub(crate) fn of(capture: &config::Capture, source: Option<&str>) -> Self {
        Provenance::new(
            capture.relayed_prompt_markers.clone(),
            capture.person_markers.clone(),
            source,
        )
    }

    /// The part of `prompt` a person wrote, or `None` when a relay wrote it all.
    fn typed(&self, prompt: &str) -> Option<String> {
        let words = if signal::is_relayed(prompt, &self.relay_markers) {
            signal::person_words(prompt, &self.relay_markers, &self.person_markers)
        } else {
            let words = signal::before_relay(prompt, &self.relay_markers);
            if words.len() == prompt.len() {
                return Some(words.to_owned());
            }
            words.to_owned()
        };
        (!words.is_empty()).then_some(words)
    }

    /// Whether a prompt can correct the agent. The prompt that opens a session
    /// sets a task, so it counts only when it states a rule.
    fn can_correct(&self, prompt: &str, opens_session: bool) -> bool {
        let states_rule = !signal::matched_phrases(prompt, signal::STATED_RULE_PHRASES).is_empty();
        !(self.agent_prompts || (opens_session && (self.agent_brief || !states_rule)))
    }

    /// Whether a stored correction still is one under today's rules. A cut
    /// prompt may have lost the phrase that made it one, so it stays.
    fn still_corrects(
        &self,
        store: &Store,
        event: &store::StoredEvent,
        lexicon: &[String],
    ) -> Result<bool> {
        let Some(typed) = self.typed(&event.summary) else {
            return Ok(false);
        };
        let phrases = signal::matched_phrases(&typed, lexicon);
        if typed != event.summary && phrases.is_empty() {
            return Ok(false);
        }
        if !self.can_correct(&typed, store.opens_session(event)?) {
            return Ok(false);
        }
        if phrases.is_empty() || event.summary.chars().count() >= store::TEXT_LIMIT {
            return Ok(true);
        }
        let (host, session) = (&event.host, &event.session_id);
        let history = store.history_before(host, session, event.id, HISTORY_LIMIT)?;
        Ok(answers_the_agent(&typed, &phrases, &history))
    }
}

/// `run_with`, and first deletes events older than `ttl_days` before `ts`.
pub fn run_expiring<P: AsRef<str>>(
    host: &str,
    payload: &str,
    db: &Path,
    ts: i64,
    lexicon: &[P],
    test_commands: &[String],
    ttl_days: u32,
) -> Result<Option<i64>> {
    run_provenanced(
        host,
        payload,
        db,
        ts,
        lexicon,
        test_commands,
        ttl_days,
        &Provenance::default(),
    )
}

/// `run_expiring`, dropping user corrections from prompts `provenance` says cannot be one.
#[allow(clippy::too_many_arguments)]
pub fn run_provenanced<P: AsRef<str>>(
    host: &str,
    payload: &str,
    db: &Path,
    ts: i64,
    lexicon: &[P],
    test_commands: &[String],
    ttl_days: u32,
    provenance: &Provenance,
) -> Result<Option<i64>> {
    record(
        host,
        payload,
        db,
        ts,
        lexicon,
        test_commands,
        Some(ttl_days),
        provenance,
    )
}

#[allow(clippy::too_many_arguments)]
fn record<P: AsRef<str>>(
    host: &str,
    payload: &str,
    db: &Path,
    ts: i64,
    lexicon: &[P],
    test_commands: &[String],
    ttl_days: Option<u32>,
    provenance: &Provenance,
) -> Result<Option<i64>> {
    let host = Host::parse(host)?;
    let Some((event, relayed_only)) = read_event(host, payload, ts, provenance)? else {
        return Ok(None);
    };
    let store = Store::open(db)?;
    if let Some(days) = ttl_days {
        store.expire(ts - i64::from(days) * DAY_MS)?;
    }
    let past = Past {
        calls: &store.session_history(&event.host, &event.session_id, HISTORY_LIMIT)?,
        prompted: store.has_prompt(&event.host, &event.session_id)?,
    };
    let signals = signals_of(
        &event,
        relayed_only,
        &past,
        lexicon,
        test_commands,
        provenance,
    );
    let capture = store::Capture {
        git_head: event.repo.as_deref().and_then(git_head),
        tool_use_id: tool_use_id(payload),
    };
    let recorded = store.record_captured(&event, &signals, &capture)?;
    if let Some(event_id) = recorded.filter(|_| corrects(&signals)) {
        if let Some(message) = said::before(payload) {
            store.set_agent_message(event_id, &message)?;
        }
    }
    Ok(recorded)
}

pub(crate) fn corrects(signals: &[signal::Signal]) -> bool {
    signals.iter().any(|s| s.kind == signal::USER_CORRECTION)
}

/// What came before an event in its session.
pub(crate) struct Past<'a> {
    pub calls: &'a [store::StoredEvent],
    /// Whether the session had a prompt, however far back.
    pub prompted: bool,
}

/// The event a hook payload holds, without known secrets, and whether a relay
/// wrote all of its prompt.
pub(crate) fn read_event(
    host: Host,
    payload: &str,
    ts: i64,
    provenance: &Provenance,
) -> Result<Option<(store::NewEvent, bool)>> {
    let Some(mut event) = host::normalize(host, payload, ts)? else {
        return Ok(None);
    };
    let mut relayed_only = false;
    if event.kind == signal::KIND_PROMPT {
        match provenance.typed(&event.summary) {
            Some(words) => event.summary = words,
            None => relayed_only = true,
        }
    }
    // The history holds redacted commands, so the signals must compare redacted ones.
    event.summary = redact(&event.summary);
    Ok(Some((event, relayed_only)))
}

/// The signals of `event`, without a correction that `provenance` or the past refutes.
pub(crate) fn signals_of<P: AsRef<str>>(
    event: &store::NewEvent,
    relayed_only: bool,
    past: &Past,
    lexicon: &[P],
    test_commands: &[String],
    provenance: &Provenance,
) -> Vec<signal::Signal> {
    let mut signals = signal::derive_configured(event, past.calls, lexicon, test_commands);
    if event.kind == signal::KIND_PROMPT
        && corrects(&signals)
        && (relayed_only
            || !provenance.can_correct(&event.summary, !past.prompted)
            || !answers_the_agent(
                &event.summary,
                &signal::matched_phrases(&event.summary, lexicon),
                past.calls,
            ))
    {
        signals.retain(|s| s.kind != signal::USER_CORRECTION);
    }
    signals
}

fn tool_use_id(payload: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(payload).ok()?;
    value["tool_use_id"].as_str().map(str::to_string)
}

/// The commit `HEAD` names in `repo`, from `git rev-parse`. `None` when git is
/// missing or the repo has no commit yet. Capture never fails on it.
fn git_head(repo: &str) -> Option<String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["rev-parse", "--verify", "-q", "HEAD"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let head = String::from_utf8(output.stdout).ok()?;
    let head = head.trim();
    (!head.is_empty()).then(|| head.to_string())
}

pub fn run_from_process(host: &str) -> Result<()> {
    if std::env::var(TRIAGE_ENV).as_deref() == Ok("1") {
        // Drain stdin so the host never sees a broken pipe from this hook.
        let _ = std::io::copy(&mut std::io::stdin(), &mut std::io::sink());
        return Ok(());
    }
    let mut payload = String::new();
    std::io::stdin()
        .read_to_string(&mut payload)
        .context("cannot read hook payload from stdin")?;
    let db = store::events_db_path()?;
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .context("system clock is before the unix epoch")?
        .as_millis() as i64;
    let inputs = config::Inputs::from_process()?;
    let loaded = config::load_for_hook(&inputs)?;
    let lexicon = lexicon(&loaded.config.capture);
    let test_commands = loaded.config.capture.test_commands.clone();
    let ttl_days = loaded.config.evidence.ttl_days;
    let source = std::env::var(PROMPT_SOURCE_ENV).ok();
    let provenance = Provenance::of(&loaded.config.capture, source.as_deref());
    let recorded = run_provenanced(
        host,
        &payload,
        &db,
        ts,
        &lexicon,
        &test_commands,
        ttl_days,
        &provenance,
    )?;
    if let (Some(event_id), true) = (recorded, loaded.config.capture.error_output) {
        keep_error_output(&db, event_id, host, &payload)?;
    }
    if let Some(event_id) = recorded {
        if let Err(error) = start_background_triage(&db, event_id, &loaded, &inputs.vars, ts) {
            eprintln!("oncebitten capture: background triage not started: {error:#}");
        }
    }
    Ok(())
}

/// Stores the error text `payload` carries with the event it was recorded as.
/// A payload without one, such as a successful call, changes nothing.
pub fn keep_error_output(db: &Path, event_id: i64, host: &str, payload: &str) -> Result<()> {
    if let Some(output) = host::error_output(Host::parse(host)?, payload)? {
        Store::open(db)?.set_error_output(event_id, &output)?;
    }
    Ok(())
}

pub(crate) fn lexicon(capture: &config::Capture) -> Vec<String> {
    let phrases = capture.correction_phrases.iter();
    phrases
        .chain(&capture.extra_correction_phrases)
        .cloned()
        .collect()
}

/// Whether every prompt of a user-correction cluster is one that capture would
/// no longer count under `capture`, such as a peer message or a task brief.
fn is_noise(store: &Store, cluster: &Cluster, capture: &config::Capture) -> Result<bool> {
    if cluster.class != signal::USER_CORRECTION {
        return Ok(false);
    }
    let provenance = Provenance::of(capture, None);
    let lexicon = lexicon(capture);
    for occurrence in &cluster.occurrences {
        if provenance.still_corrects(store, &occurrence.event, &lexicon)? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Starts one detached `oncebitten triage --queue` per cluster this event
/// brought to its threshold, while the day's budget lasts. Each spawn first
/// claims a `started` row, counted and inserted atomically against the budget;
/// a failed spawn rewrites it to `spawn-failed`. A spawn past the budget
/// records `skipped: budget` and starts nothing. Capture never waits for the child.
/// An event whose own repository starts no triage still moves the queues of others.
fn start_background_triage(
    db: &Path,
    event_id: i64,
    own: &config::Loaded,
    vars: &BTreeMap<String, String>,
    now: i64,
) -> Result<()> {
    let store = Store::open(db)?;
    if let Some(root) = store
        .event_repo(event_id)?
        .and_then(|repo| config::repo_root(Path::new(&repo)))
    {
        remember_worktree(&store, &root);
    }
    let kept = store.learned_unasked()?;
    let triggers = learning::allowed(own, kept).then_some(&own.config.triggers);
    if triggers.is_none() && store.budget_skipped()?.is_empty() {
        return Ok(());
    }
    let settings = RefCell::new(HashMap::<PathBuf, Option<Rc<config::Config>>>::new());
    let config_of = |repo: &Path| {
        settings
            .borrow_mut()
            .entry(repo.to_path_buf())
            .or_insert_with(|| {
                let inputs = config::Inputs {
                    cwd: repo.to_path_buf(),
                    vars: vars.clone(),
                };
                let loaded = config::load(&inputs).ok()?;
                learning::allowed(&loaded, kept).then(|| Rc::new(loaded.config))
            })
            .clone()
    };
    let clusters = evidence::load(&store)?;
    let new = match triggers {
        Some(triggers) => proposals::due_in(&store, &clusters, event_id, triggers)?,
        None => Vec::new(),
    };
    let mut due = proposals::pickup(&store, &clusters, &|repo| {
        Some(config_of(repo)?.triggers.clone())
    })?;
    due.retain(|p| !new.iter().any(|d| d.cluster == p.cluster));
    due.extend(new);
    if due.is_empty() {
        return Ok(());
    }
    let by_id: HashMap<&str, &Cluster> = clusters.iter().map(|c| (c.id.as_str(), c)).collect();
    let filed = store.filed_history()?;
    due.sort_by_key(|item| {
        let place = filed.get(&item.cluster).map(|filed| filed.place);
        (place, by_id.get(item.cluster.as_str()).map(|c| priority(c)))
    });
    let mut noise: Vec<Due> = Vec::new();
    let day = store::local_day_start_ms(now)?;
    let exe = crate::hooks::current_exe()?;
    let already_skipped: HashMap<String, bool> = store
        .budget_skipped()?
        .into_iter()
        .map(|run| (run.cluster, run.not_correction))
        .collect();
    let mut runs = proposals::runs_by_repo(&store, &clusters, day)?;
    let mut due: Vec<(usize, String, Due)> = due
        .into_iter()
        .enumerate()
        .map(|(index, item)| (index, proposals::repo_key(&item.repo), item))
        .collect();
    let mut spent = store.triage_runs_since(day)?;
    let mut paused = !store.usage_limits()?.is_empty();
    let mut paused_hosts = HashMap::<&str, bool>::new();
    sort_due(&mut due, &runs, paused);
    while let Some((_, repo, item)) = due.pop() {
        let Some(config) = config_of(&item.repo) else {
            continue;
        };
        let triage = &config.triage;
        let marked = already_skipped.get(&item.cluster);
        let waiting = marked.is_some();
        if waiting && !store::within_budget(spent, triage.max_per_day) {
            continue;
        }
        let host = config::Host::parse(&item.host)
            .filter(|host| crate::triage::flow::target(triage, Some(*host)).is_ok());
        let asked = host.unwrap_or(triage.default.host).as_str();
        if paused && !paused_hosts.contains_key(asked) {
            paused_hosts.insert(asked, store.usage_paused(asked, now)?);
        }
        let limited = paused_hosts.get(asked) == Some(&true);
        if let Some(cluster) = by_id
            .get(item.cluster.as_str())
            .filter(|_| waiting && !limited)
        {
            if is_noise(&store, cluster, &config.capture)? {
                if marked == Some(&false) {
                    noise.push(item);
                }
                continue;
            }
        }
        let (claimed, refusal) = if limited {
            (None, store::TriageOutcome::SkippedLimit)
        } else {
            let max = triage.max_per_day;
            let run = store.claim_triage_run(&item.cluster, Some(asked), now, day, max)?;
            (run, store::TriageOutcome::SkippedBudget)
        };
        let Some(run) = claimed else {
            if !waiting && !store.triage_started(&item.cluster)? {
                store.record_triage(&item.cluster, Some(&item.host), now, refusal)?;
            }
            continue;
        };
        *runs.entry(repo).or_default() += 1;
        spent = store.triage_runs_since(day)?;
        paused = !store.usage_limits()?.is_empty();
        paused_hosts.clear();
        sort_due(&mut due, &runs, paused);
        spawn_triage(&store, &exe, &item.cluster, &item.repo, host, run)?;
    }
    let noise: Vec<(&str, &str)> = noise
        .iter()
        .map(|item| (item.cluster.as_str(), item.host.as_str()))
        .collect();
    store.record_not_corrections(&noise, now)
}

/// Starts the detached run that `run` claimed; whether it started.
fn spawn_triage(
    store: &Store,
    exe: &Path,
    cluster: &str,
    repo: &Path,
    host: Option<config::Host>,
    run: i64,
) -> Result<bool> {
    let mut command = Command::new(exe);
    command.args(["triage", cluster, "--queue"]);
    if let Some(host) = host {
        command.args(["--host", host.as_str()]);
    }
    command
        .current_dir(repo)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    detach(&mut command);
    let started = command.spawn().is_ok();
    if !started {
        store.set_triage_outcome(run, store::TriageOutcome::SpawnFailed)?;
    }
    Ok(started)
}

/// What `draft_history` did with the mistakes it was given.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Launched {
    pub started: usize,
    /// Past the daily limit.
    pub waiting: usize,
    /// While the agent's own usage limit lasts.
    pub limited: usize,
    /// In a project whose config turns background runs off.
    pub off: usize,
}

/// Starts a background run for each mistake found in past sessions, in order,
/// while the day's budget lasts. The rest wait as live ones past the budget do.
pub fn draft_history(
    store: &Store,
    inputs: &config::Inputs,
    candidates: &[Candidate],
    now: i64,
) -> Result<Launched> {
    let exe = crate::hooks::current_exe()?;
    let day = store::local_day_start_ms(now)?;
    let mut launched = Launched::default();
    for candidate in candidates {
        let id = &candidate.cluster.id;
        let loaded = config::load(&config::Inputs {
            cwd: candidate.home.clone(),
            vars: inputs.vars.clone(),
        })?;
        if learning::off_in_project(&loaded) {
            launched.off += 1;
            continue;
        }
        let triage = &loaded.config.triage;
        let host = Some(config::Host::Claude)
            .filter(|host| crate::triage::flow::target(triage, Some(*host)).is_ok());
        let asked = host.unwrap_or(triage.default.host).as_str();
        let claimed = match store.usage_paused(asked, now)? {
            true => Err(store::TriageOutcome::SkippedLimit),
            false => store
                .claim_triage_run(id, Some(asked), now, day, triage.max_per_day)?
                .ok_or(store::TriageOutcome::SkippedBudget),
        };
        match claimed {
            Ok(run) => {
                let started = spawn_triage(store, &exe, id, &candidate.home, host, run)?;
                launched.started += usize::from(started);
            }
            Err(refusal) => {
                match refusal {
                    store::TriageOutcome::SkippedLimit => launched.limited += 1,
                    _ => launched.waiting += 1,
                }
                if !store.triage_started(id)? {
                    store.record_triage(id, Some(Host::Claude.name()), now, refusal)?;
                }
            }
        }
    }
    Ok(launched)
}

/// The order clusters of one repository start in, first to last: failures and
/// corrections seen in several sessions first, then the newest.
fn priority(cluster: &Cluster) -> Reverse<(usize, Option<i64>)> {
    let newest = cluster.occurrences.iter().map(|o| o.event.ts).max();
    Reverse((cluster.sessions(), newest))
}

/// Puts the item to start next last: the first one of the repository with the
/// fewest runs today. While a host is out of usage the item it refused least
/// goes first, so one refused cluster cannot hold up the others.
fn sort_due(due: &mut [(usize, String, Due)], runs: &HashMap<String, i64>, paused: bool) {
    due.sort_by_cached_key(|(index, repo, item)| {
        let tries = if paused { item.limited } else { 0 };
        Reverse((tries, runs.get(repo).copied().unwrap_or(0), *index))
    });
}

/// Stores which main checkout the linked worktree at `root` belongs to. A
/// store that cannot take it costs only the queue of a deleted worktree.
fn remember_worktree(store: &Store, root: &Path) {
    let main = config::main_repo(root);
    if main != root {
        let _ = store.remember_worktree(&root.to_string_lossy(), &proposals::repo_key(&main));
    }
}

#[cfg(unix)]
fn detach(command: &mut Command) {
    use std::os::unix::process::CommandExt;
    command.process_group(0);
}

#[cfg(windows)]
fn detach(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    command.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
}

#[cfg(not(any(unix, windows)))]
fn detach(_command: &mut Command) {}
