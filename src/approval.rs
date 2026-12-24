//! Who may turn a rule on or off: a person, never the agent on its own. A
//! person does it in their own terminal, or answers the host's permission
//! prompt that the steer hook raises when an agent runs `proposals accept`,
//! `rules retire` or `rules rollback`.
//! The hook puts a one-use secret into the very command it asks about, so a
//! "no" releases nothing and no other process can use the question.

use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context, Result};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::config::{Inputs, Platform};
use crate::engine::astgrep::Scanner;
use crate::hits;
use crate::host::{Host, SteerInput};
use crate::lifecycle;
use crate::proof;
use crate::proposals::{self, Kind, ProposalRow, State};
use crate::registry::Resolved;
use crate::replay::host;
use crate::rule::{self, is_fixture_named, Check, Effect, Rule, Status, Trigger};
use crate::rules;
use crate::shell;
use crate::steer::{self, Decision, Matcher, SteerEvent};
use crate::store::{self, Store};

/// Set in the environment of commands an agent runs.
const AGENT_VARS: [&str; 3] = ["CLAUDECODE", "AI_AGENT", "CURSOR_AGENT"];
/// Claude Code permission modes in which a hook's `ask` reaches a person.
const ASKING_MODES: [&str; 4] = ["default", "plan", "acceptEdits", "auto"];
/// Carries the secret to the approved command.
const APPROVAL_VAR: &str = "ONCEBITTEN_APPROVAL";
/// The one tool whose command the hook can rewrite in a shell syntax it knows.
const ASKING_TOOL: &str = "Bash";
const GRANTS_DIR: &str = "approvals";
/// How long a person may take to answer the prompt.
const GRANT_TTL_MS: i64 = 60 * 60 * 1000;
const PREVIEW_LINES: usize = 6;
/// A check is shown longer than an example, since two of them are compared.
const CHECK_LINES: usize = 20;
/// Characters that show nothing or reorder a line, next to the control characters.
const HIDDEN: [std::ops::RangeInclusive<char>; 4] = [
    '\u{200B}'..='\u{200F}',
    '\u{2028}'..='\u{202E}',
    '\u{2060}'..='\u{2069}',
    '\u{FEFF}'..='\u{FEFF}',
];
const FIXTURES_DIR: &str = "fixtures";
const ACCEPT_PATTERN: &str = r"(?:^|[\s/\\])oncebitten(?:\.exe)?\s+proposals\s+accept(\s.*)?$";
const OFF_PATTERN: &str =
    r"(?s)(?:^|[\s/\\])oncebitten(?:\.exe)?\s+rules\s+(retire|rollback)(\s.*)?$";
/// The option of `rules retire` that takes a value.
const REASON_FLAG: &str = "--reason";

/// What the hook showed the person: this rule, in these bytes, with or without
/// `--deny`. Only the hash of the secret is stored.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Grant {
    dir_sha256: String,
    deny: bool,
    ts: i64,
    secret_sha256: String,
    /// What the question said about the rule that a yes turns off.
    #[serde(default)]
    replaces: Option<String>,
}

/// The two commands that turn an active rule off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Off {
    Retire,
    Rollback,
}

impl Off {
    fn verb(self) -> &'static str {
        match self {
            Off::Retire => "retire",
            Off::Rollback => "rollback",
        }
    }

    fn command(self, id: &str) -> String {
        let reason = match self {
            Off::Retire => " --reason \"<why>\"",
            Off::Rollback => "",
        };
        format!("oncebitten rules {} {id}{reason}", self.verb())
    }
}

/// Adds to `decision` what an agent's `proposals accept` needs: a question to
/// the person where the host can ask one, else a refusal that names the command
/// for the person's own terminal. Turning an active rule off needs the same.
/// Any other command adds nothing. With a
/// question it returns the tool input to run on a yes, which carries the secret.
pub fn review(
    host: Host,
    input: &SteerInput,
    inputs: &Inputs,
    now: i64,
    decision: &mut Decision,
) -> Result<Option<Value>> {
    let SteerEvent::Tool {
        tool,
        command: Some(command),
        ..
    } = &input.event
    else {
        return Ok(None);
    };
    let path = store::events_db_path_for(&inputs.vars, Platform::current())?;
    let wanted = match path.is_file() {
        true => accepts(command),
        false => Vec::new(),
    };
    let going = turned_off(command, inputs);
    if wanted.is_empty() && going.is_empty() {
        return Ok(None);
    }
    let store = Store::open(&path)?;
    let asks = host == Host::Claude
        && tool == ASKING_TOOL
        && input
            .mode
            .as_deref()
            .is_some_and(|mode| ASKING_MODES.contains(&mode));
    let secret = store.random_hex()?;
    let mut asked = false;
    for (id, deny) in wanted {
        let Some(row) = store.proposal(&id)? else {
            continue;
        };
        if row.kind != Kind::Proposal || row.state != State::Waiting {
            continue;
        }
        if !asks {
            decision.deny.push(refusal(&id, deny));
            continue;
        }
        let Some(dir) = row.dir.as_deref() else {
            continue;
        };
        let replaces = replaced(&store, inputs, &row, deny)?;
        let shown = preview(&row, deny, replaces.as_deref())?;
        let grant = Grant {
            dir_sha256: proof::dir_hash(dir)?,
            deny,
            ts: now,
            secret_sha256: proof::text_sha256(&secret),
            replaces,
        };
        write_grant(&path, &id, &grant)?;
        asked = true;
        decision.ask.push(format!("Turn this rule on?\n{shown}"));
    }
    for (off, rule) in going {
        if !asks {
            decision.deny.push(off_refusal(off, &rule.id));
            continue;
        }
        let shown = off_text(off, &rule)?;
        let grant = Grant {
            dir_sha256: proof::dir_hash(dir_of(&rule.rule)?)?,
            deny: false,
            ts: now,
            secret_sha256: proof::text_sha256(&secret),
            replaces: Some(shown.clone()),
        };
        write_grant(&path, &off_key(off, &rule.rule)?, &grant)?;
        asked = true;
        decision.ask.push(shown);
    }
    if !asked {
        return Ok(None);
    }
    let mut approved = input.input.clone();
    approved["command"] = json!(format!("export {APPROVAL_VAR}={secret}; {command}"));
    Ok(Some(approved))
}

/// Fails unless a person stands behind this `accept`: they typed it in a
/// terminal no agent runs, or the hook asked them about these exact files.
pub fn require(
    inputs: &Inputs,
    row: &ProposalRow,
    deny: bool,
    replaces: Option<&str>,
    terminal: bool,
    now: i64,
) -> Result<()> {
    let Some(why) = no_person(inputs, terminal) else {
        return Ok(());
    };
    if let Some(dir) = row.dir.as_deref() {
        if granted(inputs, &row.cluster, dir, deny, replaces, now)? {
            return Ok(());
        }
    }
    bail!("{why}. {}", refusal(&row.cluster, deny))
}

/// [`require`] for turning the active `rule` off.
pub fn require_off(
    inputs: &Inputs,
    off: Off,
    rule: &Resolved,
    terminal: bool,
    now: i64,
) -> Result<()> {
    let Some(why) = no_person(inputs, terminal) else {
        return Ok(());
    };
    let (key, shown) = (off_key(off, &rule.rule)?, off_text(off, rule)?);
    if granted(inputs, &key, dir_of(&rule.rule)?, false, Some(&shown), now)? {
        return Ok(());
    }
    bail!("{why}. {}", off_refusal(off, &rule.id))
}

/// Uses up the yes recorded under `key`; false when there is none for these exact files.
fn granted(
    inputs: &Inputs,
    key: &str,
    dir: &Path,
    deny: bool,
    replaces: Option<&str>,
    now: i64,
) -> Result<bool> {
    let Some(secret) = inputs.vars.get(APPROVAL_VAR) else {
        return Ok(false);
    };
    let path = store::events_db_path_for(&inputs.vars, Platform::current())?;
    let Some(grant) =
        read_grant(&path, key)?.filter(|grant| grant.secret_sha256 == proof::text_sha256(secret))
    else {
        return Ok(false);
    };
    let file = grant_path(&path, key);
    std::fs::remove_file(&file).with_context(|| format!("removing {}", file.display()))?;
    let fresh = (0..=GRANT_TTL_MS).contains(&(now - grant.ts));
    let same = grant.deny == deny && grant.replaces.as_deref() == replaces;
    Ok(fresh && same && grant.dir_sha256 == proof::dir_hash(dir)?)
}

/// What a person needs to judge turning `rule` off: what it stops today.
pub fn off_text(off: Off, rule: &Resolved) -> Result<String> {
    let mut lines = vec![
        format!("Turn this rule off ({})?", off.verb()),
        format!("{}: {}", rule.id, one_line(&rule.rule.description)),
        format!("it now {}", effect_text(&rule.rule, false)),
        looks_for(&rule.rule)?,
    ];
    // A native or diff rule may have no example.
    if let Ok(bad) = example(dir_of(&rule.rule)?, "bad") {
        lines.push(format!("no longer caught:\n{bad}"));
    }
    Ok(visible(&lines.join("\n")))
}

fn off_refusal(off: Off, id: &str) -> String {
    format!(
        "Only a person can turn a rule off. Tell the user why it should go and ask them to run \
         this in their own terminal: {}",
        off.command(id)
    )
}

/// The directory, not the id: the command may run in another repository than the hook saw.
fn off_key(off: Off, rule: &Rule) -> Result<String> {
    let dir = dir_of(rule)?;
    let dir = dunce::canonicalize(dir).with_context(|| format!("resolving {}", dir.display()))?;
    Ok(format!("{} {}", off.verb(), dir.display()))
}

fn dir_of(rule: &Rule) -> Result<&Path> {
    rule.file.parent().context("a rule file has a directory")
}

/// The active rules that `command` turns off. A name that does not resolve
/// here is left to the command, which refuses without a yes.
fn turned_off(command: &str, inputs: &Inputs) -> Vec<(Off, Resolved)> {
    let pattern = Regex::new(OFF_PATTERN).expect("the pattern is a constant");
    let line = shell::parse(command);
    let mut found: Vec<(Off, Resolved)> = Vec::new();
    for text in line.commands.iter().chain(&line.opaque) {
        let Some(matched) = pattern.captures(text) else {
            continue;
        };
        let off = match &matched[1] {
            "retire" => Off::Retire,
            _ => Off::Rollback,
        };
        let args = matched.get(2).map_or("", |args| args.as_str());
        let Some(id) = first_name(args) else {
            continue;
        };
        let Some(rule) = lifecycle::turns_off(inputs, &id) else {
            continue;
        };
        if !found
            .iter()
            .any(|(known, other)| *known == off && other.id == rule.id)
        {
            found.push((off, rule));
        }
    }
    found
}

/// The first argument that is neither an option nor the value of `--reason`.
fn first_name(args: &str) -> Option<String> {
    let mut words = shlex::split(args)?.into_iter();
    while let Some(word) = words.next() {
        match word.as_str() {
            REASON_FLAG => drop(words.next()),
            option if option.starts_with('-') => {}
            _ => return Some(word),
        }
    }
    None
}

/// Why no person can be typing this command; `None` when one may be.
pub fn no_person(inputs: &Inputs, terminal: bool) -> Option<String> {
    let agent = AGENT_VARS
        .iter()
        .find(|name| inputs.vars.contains_key(**name));
    match agent {
        Some(name) => Some(format!("{name} is set, so an agent runs this shell")),
        None if !terminal => Some("this command does not run in a terminal".to_owned()),
        None => None,
    }
}

/// What `rule` does once active, with or without `--deny`; it starts with the `Effect` word.
pub fn effect_text(rule: &Rule, deny: bool) -> &'static str {
    match (&rule.check, rule.effect()) {
        (Check::Steer(_), Effect::Reminds) if !deny => "reminds the agent, blocks nothing",
        (Check::Steer(_), _) => "blocks the agent's command",
        (_, Effect::Warns) => "warns about new hits in the agent and at git push, blocks nothing",
        _ => "blocks new hits in the agent and at git push",
    }
}

/// What a person needs to judge a rule: its sentence, its two examples and
/// what it already finds here, and what [`replaced`] says.
pub fn preview(row: &ProposalRow, deny: bool, replaces: Option<&str>) -> Result<String> {
    let dir = row
        .dir
        .as_deref()
        .context("the proposal names no rule directory")?;
    let rule = rule::load_rule(dir)?;
    let effect = effect_text(&rule, deny);
    let mut lines = vec![
        format!("{}: {}", rule.id, one_line(&rule.description)),
        format!("effect: {effect}"),
        format!("bad:\n{}", example(dir, "bad")?),
        format!("fixed:\n{}", example(dir, "fixed")?),
    ];
    if let Check::Steer(steer) = &rule.check {
        if let Trigger::Tool {
            command: Some(_), ..
        } = &steer.trigger
        {
            lines.insert(2, looks_for(&rule)?);
        }
    }
    if let Some(old) = replaces {
        lines.insert(2, old.to_owned());
    }
    if let Some(found) = &row.hits {
        lines.push(format!("already here: {}", hits::summary_text(found)));
        lines.extend(found.samples.iter().map(|sample| format!("  {sample}")));
    }
    if !row.proven {
        let why = row.note.as_deref().unwrap_or("no valid replay on record");
        lines.push(format!("not proven: {why}"));
    }
    Ok(visible(&lines.join("\n")))
}

/// `text` with every character replaced that could hide or reorder another line of a question.
fn visible(text: &str) -> String {
    let hides = |c: char| {
        (c.is_control() && !matches!(c, '\n' | '\t'))
            || HIDDEN.iter().any(|range| range.contains(&c))
    };
    text.replace(hides, "\u{FFFD}")
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The active rule that accepting `row` retires: what it stops today, and whether
/// the new rule still stops that. `None` when the proposal replaces nothing.
pub fn replaced(
    store: &Store,
    inputs: &Inputs,
    row: &ProposalRow,
    deny: bool,
) -> Result<Option<String>> {
    let (Some(id), Some(dir)) = (store.replaces(&row.cluster)?, row.dir.as_deref()) else {
        return Ok(None);
    };
    let in_repo = Inputs {
        cwd: PathBuf::from(&row.repo),
        vars: inputs.vars.clone(),
    };
    let loaded = rules::load(&in_repo, false).map_err(proposals::failure_error)?;
    let found = loaded.into_iter().find(|entry| entry.id == id);
    let Some(old) = found.filter(|entry| entry.rule.status == Status::Active) else {
        return Ok(Some(format!("replaces: {id}, which is not on any more")));
    };
    let old = old.rule;
    let old_dir = dir_of(&old)?;
    let new = rule::load_rule(dir)?;
    let (before, after) = (effect_text(&old, false), effect_text(&new, deny));
    let mut lines = vec![
        format!("replaces: {id}, which is retired on your yes"),
        // First, so that no text of a rule comes before it.
        match finds_bad_of(&new, &old, old_dir)? {
            true => "the new rule finds the old bad example too; compare what each matches".into(),
            false => {
                "WEAKER: the new rule does not find the old bad example, so it stops being caught"
                    .into()
            }
        },
    ];
    if before.starts_with("blocks") && !after.starts_with("blocks") {
        lines.push(format!("WEAKER: the old rule blocks; the new one {after}"));
    }
    lines.extend([
        format!("it says: {}", one_line(&old.description)),
        format!("its effect: {before}"),
        looks_for(&old)?,
        format!("its bad example:\n{}", example(old_dir, "bad")?),
        format!("the new rule {}", looks_for(&new)?),
    ]);
    Ok(Some(visible(&lines.join("\n").replace('\n', "\n  "))))
}

/// Whether `new` finds the bad example of `old`, a rule in `old_dir`.
fn finds_bad_of(new: &Rule, old: &Rule, old_dir: &Path) -> Result<bool> {
    let bad = fixture(old_dir, "bad")?;
    match (&new.check, &old.check) {
        (Check::Steer(steer), Check::Steer(_)) => {
            let matcher = Matcher::new(steer).map_err(anyhow::Error::msg)?;
            let (event, input) = steer::read_fixture(&bad).map_err(anyhow::Error::msg)?;
            Ok(matcher.matches_input(&event, &input))
        }
        (Check::AstGrep { file }, Check::AstGrep { .. }) => {
            let read = |path: &Path| {
                std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))
            };
            let scanner = Scanner::new(&read(file)?, &file.display().to_string())
                .map_err(|why| anyhow!("could not compare the rules: {why}"))?;
            // The path a proof tests an example under, which a rule's `files:` admits.
            let shown = host::shown(0, &bad);
            Ok(!scanner.scan(&shown, &read(&bad)?).is_empty())
        }
        _ => Ok(false),
    }
}

/// What a rule looks for, so two rules can be compared; later lines are indented.
fn looks_for(rule: &Rule) -> Result<String> {
    let text = match &rule.check {
        Check::Steer(steer) => match &steer.trigger {
            Trigger::Tool {
                command: Some(command),
                ..
            } => format!("matches: {command}"),
            Trigger::Tool { name, .. } => format!("matches: each call of the tool {name}"),
            Trigger::Path { globs } => format!("matches: edits of {}", globs.join(", ")),
            Trigger::Prompt { pattern } => format!("matches: prompts like {pattern}"),
        },
        Check::AstGrep { file } => {
            let text = std::fs::read_to_string(file)
                .with_context(|| format!("reading {}", file.display()))?;
            format!("matches:\n{}", text.trim_end())
        }
        Check::Native { command } => format!("runs: {}", command.join(" ")),
        Check::Diff {
            when_changed,
            require_changed,
        } => format!(
            "matches: a change to {} without one to {}",
            when_changed.join(", "),
            require_changed.join(", ")
        ),
        Check::Judge { rubric, files } => format!("judges {}: {rubric}", files.join(", ")),
    };
    let mut lines: Vec<&str> = text.lines().take(CHECK_LINES).collect();
    let more = format!(
        "({} more lines; read the whole file first)",
        text.lines().count().saturating_sub(CHECK_LINES)
    );
    if text.lines().count() > CHECK_LINES {
        lines.push(&more);
    }
    Ok(lines.join("\n  "))
}

/// The id and `--deny` flag of each `oncebitten proposals accept` in `command`.
fn accepts(command: &str) -> Vec<(String, bool)> {
    let pattern = Regex::new(ACCEPT_PATTERN).expect("the pattern is a constant");
    let line = shell::parse(command);
    let mut found: Vec<(String, bool)> = Vec::new();
    for text in line.commands.iter().chain(&line.opaque) {
        let Some(args) = pattern.captures(text).and_then(|found| found.get(1)) else {
            continue;
        };
        let words = || {
            args.as_str()
                .split_whitespace()
                .map(|word| word.trim_matches(['"', '\'']))
        };
        let deny = words().any(|word| word == "--deny");
        for id in words().filter(|word| !word.starts_with('-')) {
            if !found.iter().any(|(known, _)| known == id) {
                found.push((id.to_owned(), deny));
            }
        }
    }
    found
}

fn refusal(id: &str, deny: bool) -> String {
    let flag = if deny { " --deny" } else { "" };
    format!(
        "Only a person can turn a rule on. Show the user the rule (oncebitten proposals show {id}) \
         and ask them to run this in their own terminal: oncebitten proposals accept {id}{flag}"
    )
}

/// The rule's `bad` or `fixed` fixture, indented; a steer event shows its command or prompt.
fn example(dir: &Path, stem: &str) -> Result<String> {
    let path = fixture(dir, stem)?;
    let text =
        std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    let shown = match serde_json::from_str::<Value>(&text) {
        Ok(event) => ["command", "prompt"]
            .iter()
            .find_map(|key| event[key].as_str().map(str::to_owned))
            .unwrap_or(text),
        Err(_) => text,
    };
    let total = shown.trim_end().lines().count();
    let mut lines: Vec<String> = shown
        .trim_end()
        .lines()
        .take(PREVIEW_LINES)
        .map(|line| format!("  {line}"))
        .collect();
    if total > PREVIEW_LINES {
        lines.push(format!("  ({} more lines)", total - PREVIEW_LINES));
    }
    Ok(lines.join("\n"))
}

fn fixture(dir: &Path, stem: &str) -> Result<PathBuf> {
    let fixtures = dir.join(FIXTURES_DIR);
    let entries =
        std::fs::read_dir(&fixtures).with_context(|| format!("reading {}", fixtures.display()))?;
    entries
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .find(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| is_fixture_named(name, stem))
        })
        .with_context(|| format!("no {stem} fixture in {}", fixtures.display()))
}

/// The id is agent input, so its hash names the file.
fn grant_path(db: &Path, id: &str) -> PathBuf {
    grants_dir(db).join(proof::text_sha256(id))
}

/// Where the questions to a person are recorded, beside the store at `db`.
pub fn grants_dir(db: &Path) -> PathBuf {
    db.with_file_name(GRANTS_DIR)
}

fn write_grant(db: &Path, id: &str, grant: &Grant) -> Result<()> {
    let path = grant_path(db, id);
    let dir = grants_dir(db);
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    std::fs::write(&path, serde_json::to_string(grant)?)
        .with_context(|| format!("writing {}", path.display()))
}

fn read_grant(db: &Path, id: &str) -> Result<Option<Grant>> {
    let path = grant_path(db, id);
    match std::fs::read_to_string(&path) {
        Ok(text) => Ok(serde_json::from_str(&text).ok()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("reading {}", path.display())),
    }
}
