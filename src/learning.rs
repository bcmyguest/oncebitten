//! Whether oncebitten may draft rules in the background, which runs the
//! person's own agent on their account, and the `setup` question that asks.

use std::collections::BTreeSet;

use anyhow::{Context, Result};
use toml_edit::{DocumentMut, Item, Table};

use crate::config::{self, Config, Host, Inputs, Loaded, Origin, Platform, Triage};
use crate::engine::native::find_on_path;
use crate::hooks;
use crate::init;
use crate::store::{self, Probe, Store, TRIAGE_FREE_FAILURES};
use crate::triage::flow;
use crate::triage::proof::requires_proof;

pub const KEY: &str = "triage.background";
const WHEN: &str = "after one correction, or the same mistake in two sessions";

/// What background learning does here, and why.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    On,
    /// Off until a person says yes.
    NotAsked,
    /// The layer whose `triage.background = false` turns it off.
    Off(Origin),
    /// Another setting leaves it nothing to run.
    Idle(&'static str),
}

/// Whether background runs are allowed here. `kept`: the store is from a
/// version that learned without asking, so an upgrade changes nothing.
pub fn allowed(loaded: &Loaded, kept: bool) -> bool {
    permission(loaded, kept) == State::On
}

/// Only the person's own file says yes: a repository's config must not spend
/// their account. Either file says no.
fn permission(loaded: &Loaded, kept: bool) -> State {
    match loaded.user_background {
        Some(false) => State::Off(Origin::User),
        _ if off_in_project(loaded) => State::Off(Origin::Project),
        Some(true) => State::On,
        None if kept => State::On,
        None => State::NotAsked,
    }
}

pub fn state(loaded: &Loaded, kept: bool) -> State {
    let config = &loaded.config;
    match permission(loaded, kept) {
        State::On | State::NotAsked if config.triage.max_per_day == 0 => {
            State::Idle("triage.max_per_day is 0")
        }
        State::On | State::NotAsked if config.triggers.session.is_empty() => {
            State::Idle("triggers.session is empty")
        }
        state => state,
    }
}

pub fn state_at(inputs: &Inputs, loaded: &Loaded) -> Result<State> {
    Ok(state(loaded, kept_at(inputs)?))
}

pub fn allowed_at(inputs: &Inputs, loaded: &Loaded) -> Result<bool> {
    Ok(allowed(loaded, kept_at(inputs)?))
}

/// Read-only: a command that only reports creates no store.
fn kept_at(inputs: &Inputs) -> Result<bool> {
    let path = store::events_db_path_for(&inputs.vars, Platform::current())?;
    // Schema 0 is a store another process is creating right now.
    match store::probe(&path)? {
        Probe::Missing | Probe::Older(0) => Ok(false),
        _ => Store::open_read_only(&path)?.learned_unasked(),
    }
}

/// The state in one or two lines, with the command that changes it.
pub fn describe(inputs: &Inputs, loaded: &Loaded, state: State) -> Result<String> {
    let name = hooks::command_name();
    Ok(match state {
        State::On => {
            let missing = missing_program(&loaded.config)
                .map(|program| format!("; {program} is not on PATH, so nothing runs"))
                .unwrap_or_default();
            format!(
                "on; {WHEN}, oncebitten runs {} on your account to draft a rule, {}{missing}\n  to turn it off: {name} setup --learn off",
                agent(&loaded.config),
                cap(&loaded.config)
            )
        }
        State::NotAsked => format!(
            "off; nothing runs on your account until you say yes\n  to have rules drafted from your corrections: {name} setup --learn on"
        ),
        State::Off(Origin::Project) => format!(
            "off in this repository; {} says background = false",
            config::config_paths(inputs)?
                .project
                .context("no project config")?
                .display()
        ),
        State::Off(_) => format!("off; to turn it on: {name} setup --learn on"),
        State::Idle(why) => format!("off; {why} in the config"),
    })
}

/// The question `setup` asks a person.
pub fn question(config: &Config) -> String {
    format!(
        "\nMay oncebitten draft rules for you in the background?\n  \
         What you get: {WHEN}, it tries to draft a rule against it. A draft does nothing until you accept it.\n  \
         What it reads: {}\n  \
         What it uses: {}\n  \
         To stop: {} setup --learn off\n  \
         If you say no, oncebitten still records corrections in a file on this machine. That calls no model and spends nothing.\n\
         Draft rules in the background?",
        reads(config),
        uses(config),
        hooks::command_name()
    )
}

/// The question about `mistakes` mistakes found in past sessions.
pub fn history_question(config: &Config, mistakes: usize) -> String {
    let each = match mistakes {
        1 => "it tries to draft a rule against it".to_owned(),
        _ => format!(
            "it tries to draft a rule against each of these {mistakes} mistakes, strongest first"
        ),
    };
    format!(
        "\nMay oncebitten learn from these sessions?\n  \
         What you get: {each}. A draft does nothing until you accept it.\n  \
         What it stores: your corrections and the agent's commands and file names from these sessions, in a file on this machine, until they are {} days old.\n  \
         What it sends to your agent: {}\n  \
         What it uses: {}\n\
         Learn from these sessions?",
        config.evidence.ttl_days,
        reads(config),
        uses(config)
    )
}

/// Whether the repository's own config turns background runs off.
pub fn off_in_project(loaded: &Loaded) -> bool {
    loaded.origins.get(KEY) == Some(&Origin::Project) && !loaded.config.triage.background
}

fn reads(config: &Config) -> String {
    let code = match config.triage.send_code {
        true => ", the code it changed",
        false => "",
    };
    let output = match config.capture.error_output {
        true => " and the end of failed commands' output",
        false => "",
    };
    format!(
        "the message in which you corrected the agent, your rules here and why you rejected earlier drafts, the agent's commands and file names{code}{output}. It removes known secret formats first."
    )
}

fn uses(config: &Config) -> String {
    let calls = match targets(&config.triage)
        .iter()
        .any(|(host, _)| requires_proof(*host))
    {
        true => " Each run makes two calls.",
        false => "",
    };
    format!(
        "it runs {} on your account, {}.{calls}",
        agent(config),
        cap(config)
    )
}

/// Every agent a run may use: the default target, then each host's own.
fn targets(triage: &Triage) -> Vec<(Host, String)> {
    let mut targets: Vec<_> = flow::target(triage, None).into_iter().collect();
    for host in [&triage.claude, &triage.codex, &triage.pi, &triage.opencode] {
        let own = host
            .iter()
            .map(|target| (target.host, target.agent.clone()));
        targets.extend(own);
    }
    let mut seen = BTreeSet::new();
    targets.retain(|(host, _)| seen.insert(host.as_str()));
    targets
}

fn agent(config: &Config) -> String {
    let names: Vec<String> = targets(&config.triage)
        .iter()
        .map(|(host, agent)| format!("{} ({agent})", host.as_str()))
        .collect();
    format!("your own {}", names.join(" or "))
}

fn cap(config: &Config) -> String {
    format!(
        "at most {} runs a day, not counting the day's first {TRIAGE_FREE_FAILURES} that fail",
        config.triage.max_per_day
    )
}

/// The agent a run needs, when this machine has none of them.
pub fn missing_program(config: &Config) -> Option<&'static str> {
    let programs: Vec<_> = targets(&config.triage)
        .iter()
        .map(|(host, _)| host.as_str())
        .collect();
    let found = programs.iter().any(|name| find_on_path(name).is_some());
    programs.first().copied().filter(|_| !found)
}

/// Writes the person's answer to their own config file; other lines stay.
pub fn save(inputs: &Inputs, on: bool) -> Result<()> {
    let path = config::user_config_path(&inputs.vars)?;
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(error).with_context(|| format!("reading {}", path.display())),
    };
    let mut doc: DocumentMut = text
        .parse()
        .with_context(|| format!("parsing {}", path.display()))?;
    doc.entry("triage")
        .or_insert_with(|| Item::Table(Table::new()))
        .as_table_like_mut()
        .with_context(|| format!("`triage` in {} is not a table", path.display()))?
        .insert("background", toml_edit::value(on));
    init::write(&path, &doc.to_string())
}
