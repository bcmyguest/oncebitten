use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use anyhow::{anyhow, Result};
use jiff::Timestamp;
use serde::Serialize;

use crate::config::{self, Inputs, Platform};
use crate::proposals::{queued_in, repo_key};
use crate::rule::{Mode, Status};
use crate::rules;
use crate::store::{self, Outcome, Probe, Store};

/// How long a hook waits for a locked store before it drops the count.
const LOCK_WAIT: Duration = Duration::from_millis(200);
/// Fires after which `rules list` suggests promoting a warn rule.
pub const PROMOTE_FIRES: i64 = 3;
/// Days after which `stats` lists a rule that still only warns.
pub const OLD_WARNING_DAYS: i64 = 60;
const DAY_MS: i64 = 24 * 60 * 60 * 1000;

/// How often one active rule fired in a repository and its worktrees.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RuleFires {
    pub id: String,
    pub fires: i64,
    /// Milliseconds since the epoch; `None` when the rule never fired.
    pub last_fire: Option<i64>,
}

/// A rule that has only warned for over `OLD_WARNING_DAYS`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OldWarning {
    pub id: String,
    pub days: i64,
}

/// Counts one fire for each rule id in the repository of `dir`. A failure goes
/// to stderr, because a lost count must not change what a hook or the gate does.
pub fn record(vars: &BTreeMap<String, String>, dir: &Path, rules: &[&str]) {
    if let Err(error) = try_record(vars, dir, rules) {
        eprintln!("oncebitten: rule fire not counted: {error:#}");
    }
}

fn try_record(vars: &BTreeMap<String, String>, dir: &Path, rules: &[&str]) -> Result<()> {
    let path = store::events_db_path_for(vars, Platform::current())?;
    let Some(repo) = config::repo_root(dir).filter(|_| !rules.is_empty() && path.is_file()) else {
        return Ok(());
    };
    Store::open_within(&path, LOCK_WAIT)?.count_fires(
        &repo_key(&config::main_repo(&repo)),
        rules,
        Timestamp::now().as_millisecond(),
    )
}

/// The fires of each active rule in the current repository; empty outside one.
pub fn here(store: &Store, inputs: &Inputs) -> Result<Vec<RuleFires>> {
    let Some(repo) = config::repo_root(&inputs.cwd) else {
        return Ok(Vec::new());
    };
    let counted = store.fires(&repo_key(&config::main_repo(&repo)))?;
    let (own, _) = rules::load_skipping_broken(inputs)
        .map_err(|failure| anyhow!("cannot load rules: {failure:?}"))?;
    let (everywhere, _) = rules::everywhere(&inputs.vars);
    Ok(everywhere
        .into_iter()
        .chain(own)
        .filter(|resolved| resolved.rule.status == Status::Active)
        .map(|resolved| {
            let counted = counted.get(&resolved.id);
            RuleFires {
                id: resolved.id,
                fires: counted.map_or(0, |(fires, _)| *fires),
                last_fire: counted.map(|(_, last)| *last),
            }
        })
        .collect())
}

/// The active warn rules in the current repository that fired at least
/// `PROMOTE_FIRES` times. No store means none; it is never created here.
pub fn promotable(inputs: &Inputs) -> Result<Vec<RuleFires>> {
    let path = store::events_db_path_for(&inputs.vars, Platform::current())?;
    if config::repo_root(&inputs.cwd).is_none() || store::probe(&path)? != Probe::Current {
        return Ok(Vec::new());
    }
    let warns = warn_rules(inputs)?;
    Ok(here(&Store::open_read_only(&path)?, inputs)?
        .into_iter()
        .filter(|rule| rule.fires >= PROMOTE_FIRES && warns.iter().any(|(id, _)| *id == rule.id))
        .collect())
}

/// The active warn rules accepted here more than `OLD_WARNING_DAYS` before
/// `now`, with their age in days. A rule no proposal records has no known age.
pub fn old_warnings(store: &Store, inputs: &Inputs, now: i64) -> Result<Vec<OldWarning>> {
    let Some(repo) = config::repo_root(&inputs.cwd) else {
        return Ok(Vec::new());
    };
    let decisions = store.decisions()?;
    let accepted: Vec<(String, i64)> = store
        .proposals()?
        .into_iter()
        .filter(|row| queued_in(&row.repo, &repo))
        .filter_map(|row| {
            decisions
                .iter()
                .find(|d| d.cluster == row.cluster && d.outcome == Outcome::Accepted)
                .and_then(|d| Some((d.rule.clone()?, d.ts)))
        })
        .collect();
    Ok(warn_rules(inputs)?
        .into_iter()
        .filter_map(|(id, name)| {
            let (_, ts) = accepted.iter().find(|(rule, _)| *rule == name)?;
            let days = (now - ts) / DAY_MS;
            (days > OLD_WARNING_DAYS).then_some(OldWarning { id, days })
        })
        .collect())
}

/// The qualified id and the plain id of each active warn rule.
fn warn_rules(inputs: &Inputs) -> Result<Vec<(String, String)>> {
    let (rules, _) = rules::load_skipping_broken(inputs)
        .map_err(|failure| anyhow!("cannot load rules: {failure:?}"))?;
    Ok(rules
        .into_iter()
        .filter(|entry| entry.rule.status == Status::Active && entry.rule.mode == Mode::Warn)
        .map(|entry| (entry.id, entry.rule.id))
        .collect())
}
