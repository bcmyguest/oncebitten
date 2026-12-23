//! Who may accept a proposed rule: a person, never the agent on its own. A
//! person accepts in their own terminal, or answers the host's permission
//! prompt that the steer hook raises when an agent runs `proposals accept`.
//! The hook records what it showed, and `accept` takes that record once.

use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::config::{Inputs, Platform};
use crate::hits;
use crate::host::{Host, SteerInput};
use crate::proof;
use crate::proposals::{Kind, ProposalRow, State};
use crate::rule::{self, is_fixture_named, Check};
use crate::shell;
use crate::steer::{Decision, SteerEvent};
use crate::store::{self, Store};

/// Set in the environment of commands an agent runs.
const AGENT_VARS: [&str; 3] = ["CLAUDECODE", "AI_AGENT", "CURSOR_AGENT"];
/// Claude Code permission modes in which a hook's `ask` reaches a person.
const ASKING_MODES: [&str; 4] = ["default", "plan", "acceptEdits", "auto"];
const GRANTS_DIR: &str = "approvals";
/// How long a person may take to answer the prompt.
const GRANT_TTL_MS: i64 = 60 * 60 * 1000;
const PREVIEW_LINES: usize = 6;
const FIXTURES_DIR: &str = "fixtures";
const ACCEPT_PATTERN: &str = r"(?:^|[\s/\\])oncebitten(?:\.exe)?\s+proposals\s+accept(\s.*)?$";

/// What the hook showed the person: this rule, in these bytes, with or without `--deny`.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Grant {
    dir_sha256: String,
    deny: bool,
    ts: i64,
    session: Option<String>,
}

/// Drops the approvals `session` asked for and did not use: the person said no,
/// and the hook cannot see a script that runs `accept` later.
pub fn drop_unused(inputs: &Inputs, session: Option<&str>) -> Result<()> {
    let path = store::events_db_path_for(&inputs.vars, Platform::current())?;
    let Ok(entries) = std::fs::read_dir(path.with_file_name(GRANTS_DIR)) else {
        return Ok(());
    };
    for entry in entries {
        let file = entry?.path();
        let grant = std::fs::read_to_string(&file)
            .ok()
            .and_then(|text| serde_json::from_str::<Grant>(&text).ok());
        if grant.is_some_and(|grant| grant.session.as_deref() == session) {
            std::fs::remove_file(&file).with_context(|| format!("removing {}", file.display()))?;
        }
    }
    Ok(())
}

/// Adds to `decision` what an agent's `proposals accept` needs: a question to
/// the person where the host can ask one, else a refusal that names the command
/// for the person's own terminal. Any other command adds nothing.
pub fn review(
    host: Host,
    input: &SteerInput,
    inputs: &Inputs,
    now: i64,
    decision: &mut Decision,
) -> Result<()> {
    let SteerEvent::Tool {
        command: Some(command),
        ..
    } = &input.event
    else {
        return Ok(());
    };
    let wanted = accepts(command);
    if wanted.is_empty() {
        return Ok(());
    }
    let path = store::events_db_path_for(&inputs.vars, Platform::current())?;
    if !path.is_file() {
        return Ok(());
    }
    let store = Store::open(&path)?;
    let asks = host == Host::Claude
        && input
            .mode
            .as_deref()
            .is_some_and(|mode| ASKING_MODES.contains(&mode));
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
        let grant = Grant {
            dir_sha256: proof::dir_hash(dir)?,
            deny,
            ts: now,
            session: input.session.clone(),
        };
        write_grant(&path, &id, &grant)?;
        decision
            .ask
            .push(format!("Turn this rule on?\n{}", preview(&row, deny)?));
    }
    Ok(())
}

/// Fails unless a person stands behind this `accept`: they typed it in a
/// terminal no agent runs, or the hook asked them about these exact files.
pub fn require(
    inputs: &Inputs,
    row: &ProposalRow,
    deny: bool,
    terminal: bool,
    now: i64,
) -> Result<()> {
    let agent = AGENT_VARS
        .iter()
        .find(|name| inputs.vars.contains_key(**name));
    if terminal && agent.is_none() {
        return Ok(());
    }
    let path = store::events_db_path_for(&inputs.vars, Platform::current())?;
    if let (Some(grant), Some(dir)) = (take_grant(&path, &row.cluster)?, row.dir.as_deref()) {
        let fresh = (0..=GRANT_TTL_MS).contains(&(now - grant.ts));
        if fresh && grant.deny == deny && grant.dir_sha256 == proof::dir_hash(dir)? {
            return Ok(());
        }
    }
    let why = match agent {
        Some(name) => format!("{name} is set, so an agent runs this shell"),
        None => "this command does not run in a terminal".to_owned(),
    };
    bail!("{why}. {}", refusal(&row.cluster, deny))
}

/// What a person needs to judge a rule: its sentence, its two examples and
/// what it already finds here.
pub fn preview(row: &ProposalRow, deny: bool) -> Result<String> {
    let dir = row
        .dir
        .as_deref()
        .context("the proposal names no rule directory")?;
    let rule = rule::load_rule(dir)?;
    let effect = match &rule.check {
        Check::Steer(_) if deny => "blocks the agent's command",
        Check::Steer(_) => "reminds the agent, blocks nothing",
        _ => "blocks new hits in the agent and at git push",
    };
    let mut lines = vec![
        format!("{}: {}", rule.id, rule.description),
        format!("effect: {effect}"),
        format!("bad:\n{}", example(dir, "bad")?),
        format!("fixed:\n{}", example(dir, "fixed")?),
    ];
    if let Some(found) = &row.hits {
        lines.push(format!("already here: {}", hits::summary_text(found)));
        lines.extend(found.samples.iter().map(|sample| format!("  {sample}")));
    }
    if !row.proven {
        lines.push("not proven: no valid replay on record".to_owned());
    }
    Ok(lines.join("\n"))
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
    db.with_file_name(GRANTS_DIR).join(proof::text_sha256(id))
}

fn write_grant(db: &Path, id: &str, grant: &Grant) -> Result<()> {
    let path = grant_path(db, id);
    let dir = db.with_file_name(GRANTS_DIR);
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    std::fs::write(&path, serde_json::to_string(grant)?)
        .with_context(|| format!("writing {}", path.display()))
}

/// Reads and deletes the grant for `id`, so one answer accepts once.
fn take_grant(db: &Path, id: &str) -> Result<Option<Grant>> {
    let path = grant_path(db, id);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).with_context(|| format!("reading {}", path.display())),
    };
    std::fs::remove_file(&path).with_context(|| format!("removing {}", path.display()))?;
    Ok(serde_json::from_str(&text).ok())
}
