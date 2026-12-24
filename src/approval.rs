//! Who may accept a proposed rule: a person, never the agent on its own. A
//! person accepts in their own terminal, or answers the host's permission
//! prompt that the steer hook raises when an agent runs `proposals accept`.
//! The hook puts a one-use secret into the very command it asks about, so a
//! "no" releases nothing and no other process can use the question.

use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::config::{Inputs, Platform};
use crate::hits;
use crate::host::{Host, SteerInput};
use crate::proof;
use crate::proposals::{Kind, ProposalRow, State};
use crate::rule::{self, is_fixture_named, Check, Effect, Rule, Trigger};
use crate::shell;
use crate::steer::{Decision, SteerEvent};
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
const FIXTURES_DIR: &str = "fixtures";
const ACCEPT_PATTERN: &str = r"(?:^|[\s/\\])oncebitten(?:\.exe)?\s+proposals\s+accept(\s.*)?$";

/// What the hook showed the person: this rule, in these bytes, with or without
/// `--deny`. Only the hash of the secret is stored.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Grant {
    dir_sha256: String,
    deny: bool,
    ts: i64,
    secret_sha256: String,
    /// The rule that goes on a yes.
    #[serde(default)]
    replaces: Option<String>,
}

/// Adds to `decision` what an agent's `proposals accept` needs: a question to
/// the person where the host can ask one, else a refusal that names the command
/// for the person's own terminal. Any other command adds nothing. With a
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
    let wanted = accepts(command);
    if wanted.is_empty() {
        return Ok(None);
    }
    let path = store::events_db_path_for(&inputs.vars, Platform::current())?;
    if !path.is_file() {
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
        let replaces = store.replaces(&id)?;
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
    if let Some(secret) = inputs.vars.get(APPROVAL_VAR) {
        let path = store::events_db_path_for(&inputs.vars, Platform::current())?;
        let grant = read_grant(&path, &row.cluster)?
            .filter(|grant| grant.secret_sha256 == proof::text_sha256(secret));
        if let (Some(grant), Some(dir)) = (grant, row.dir.as_deref()) {
            let file = grant_path(&path, &row.cluster);
            std::fs::remove_file(&file).with_context(|| format!("removing {}", file.display()))?;
            let fresh = (0..=GRANT_TTL_MS).contains(&(now - grant.ts));
            let same = grant.deny == deny && grant.replaces.as_deref() == replaces;
            if fresh && same && grant.dir_sha256 == proof::dir_hash(dir)? {
                return Ok(());
            }
        }
    }
    bail!("{why}. {}", refusal(&row.cluster, deny))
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
/// what it already finds here, and the rule it `replaces`.
pub fn preview(row: &ProposalRow, deny: bool, replaces: Option<&str>) -> Result<String> {
    let dir = row
        .dir
        .as_deref()
        .context("the proposal names no rule directory")?;
    let rule = rule::load_rule(dir)?;
    let effect = effect_text(&rule, deny);
    let mut lines = vec![
        format!("{}: {}", rule.id, rule.description),
        format!("effect: {effect}"),
        format!("bad:\n{}", example(dir, "bad")?),
        format!("fixed:\n{}", example(dir, "fixed")?),
    ];
    if let Check::Steer(steer) = &rule.check {
        if let Trigger::Tool {
            command: Some(command),
            ..
        } = &steer.trigger
        {
            lines.insert(2, format!("matches: {command}"));
        }
    }
    if let Some(old) = replaces {
        lines.insert(2, replaces_line(old));
    }
    if let Some(found) = &row.hits {
        lines.push(format!("already here: {}", hits::summary_text(found)));
        lines.extend(found.samples.iter().map(|sample| format!("  {sample}")));
    }
    if !row.proven {
        let why = row.note.as_deref().unwrap_or("no valid replay on record");
        lines.push(format!("not proven: {why}"));
    }
    Ok(lines.join("\n"))
}

pub fn replaces_line(old: &str) -> String {
    format!("replaces: {old}, which is retired on your yes")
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
    let fixtures = dir.join(FIXTURES_DIR);
    let entries =
        std::fs::read_dir(&fixtures).with_context(|| format!("reading {}", fixtures.display()))?;
    let path = entries
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .find(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| is_fixture_named(name, stem))
        })
        .with_context(|| format!("no {stem} fixture in {}", fixtures.display()))?;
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
