use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::Duration;

use anyhow::{anyhow, Result};
use jiff::Timestamp;
use serde::Serialize;

use crate::check;
use crate::config::{self, Inputs, Platform};
use crate::hooks;
use crate::proposals::{queued_in, repo_key};
use crate::registry::{Layer, Resolved};
use crate::rule::{Action, Check, Mode, OnOpaque, Status, Trigger};
use crate::rules;
use crate::store::{self, Outcome, Probe, RefusedCall, Store};

/// How long a hook waits for a locked store before it drops the count.
const LOCK_WAIT: Duration = Duration::from_millis(200);
/// Fires after which `rules list` suggests promoting a warn rule.
pub const PROMOTE_FIRES: i64 = 3;
/// Days after which `stats` lists a rule that still only warns.
pub const OLD_WARNING_DAYS: i64 = 60;
const DAY_MS: i64 = 24 * 60 * 60 * 1000;
/// How many different refused calls `stats` shows for each rule.
const SHOWN_CALLS: usize = 3;

/// How often one active rule fired in a repository and its worktrees.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RuleFires {
    pub id: String,
    pub fires: i64,
    /// Milliseconds since the epoch; `None` when the rule never fired.
    pub last_fire: Option<i64>,
    /// `None` for a rule that cannot refuse a call in the agent.
    pub refused: Option<Refused>,
}

/// The calls one rule refused within a window, for a person to judge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Refused {
    pub days: u32,
    pub count: usize,
    pub sessions: usize,
    /// The newest calls, each different one once.
    pub calls: Vec<Call>,
    /// The rule fired in the window without a refused call on record.
    pub unexplained: bool,
    /// The command that drafts a narrower version; `None` where a draft cannot replace the rule.
    pub narrow: Option<String>,
    pub turn_off: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Call {
    pub ts: i64,
    pub call: String,
}

/// A tool call the steer hook refuses.
pub struct Refusal<'a> {
    pub rules: &'a [&'a str],
    pub session: Option<&'a str>,
    pub call: &'a str,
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
    if let Err(error) = try_record(vars, dir, rules, None) {
        eprintln!("oncebitten: rule fire not counted: {error:#}");
    }
}

/// [`record`], and keeps the call that some of the `rules` refuse.
pub fn record_refusal(inputs: &Inputs, rules: &[&str], refusal: &Refusal) {
    let refusal = (!refusal.rules.is_empty()).then_some(refusal);
    if let Err(error) = try_record(&inputs.vars, &inputs.cwd, rules, refusal) {
        eprintln!("oncebitten: rule fire not counted: {error:#}");
    }
}

fn try_record(
    vars: &BTreeMap<String, String>,
    dir: &Path,
    rules: &[&str],
    refusal: Option<&Refusal>,
) -> Result<()> {
    let path = store::events_db_path_for(vars, Platform::current())?;
    let Some(repo) = config::repo_root(dir).filter(|_| !rules.is_empty() && path.is_file()) else {
        return Ok(());
    };
    let store = Store::open_within(&path, LOCK_WAIT)?;
    let key = repo_key(&config::main_repo(&repo));
    let now = Timestamp::now().as_millisecond();
    store.count_fires(&key, rules, now)?;
    let Some(refusal) = refusal else {
        return Ok(());
    };
    let inputs = Inputs {
        cwd: dir.to_owned(),
        vars: vars.clone(),
    };
    let before = now - i64::from(ttl_days(&inputs)?) * DAY_MS;
    let Refusal {
        rules,
        session,
        call,
    } = refusal;
    store.record_refused(&key, rules, *session, call, now, before)
}

fn ttl_days(inputs: &Inputs) -> Result<u32> {
    Ok(config::load_for_hook(inputs)?.config.evidence.ttl_days)
}

/// The fires of each active rule in the current repository; empty outside one.
/// Refused calls are those of the last `since` days, or of all the days the store keeps.
pub fn here(store: &Store, inputs: &Inputs, since: Option<u32>) -> Result<Vec<RuleFires>> {
    let Some(repo) = config::repo_root(&inputs.cwd) else {
        return Ok(Vec::new());
    };
    let key = repo_key(&config::main_repo(&repo));
    let counted = store.fires(&key)?;
    let ttl = ttl_days(inputs)?;
    let days = since.map_or(ttl, |since| since.min(ttl));
    let cutoff = Timestamp::now().as_millisecond() - i64::from(days) * DAY_MS;
    let refused = store.refused_calls(&key, cutoff)?;
    let (own, _) = rules::load_skipping_broken(inputs)
        .map_err(|failure| anyhow!("cannot load rules: {failure:?}"))?;
    let (everywhere, _) = rules::everywhere(&inputs.vars);
    Ok(everywhere
        .into_iter()
        .chain(own)
        .filter(|resolved| resolved.rule.status == Status::Active)
        .map(|resolved| {
            let counted = counted.get(&resolved.id);
            let last_fire = counted.map(|(_, last)| *last);
            RuleFires {
                fires: counted.map_or(0, |(fires, _)| *fires),
                last_fire,
                refused: can_refuse(&resolved).then(|| {
                    let fired = last_fire.is_some_and(|last| last >= cutoff);
                    refused_by(inputs, &resolved, &refused, days, fired)
                }),
                id: resolved.id,
            }
        })
        .collect())
}

fn can_refuse(resolved: &Resolved) -> bool {
    match &resolved.rule.check {
        Check::Steer(steer) => {
            steer.action == Action::Deny
                || matches!(steer.on_opaque, OnOpaque::Deny | OnOpaque::Ask)
        }
        _ => false,
    }
}

fn refused_by(
    inputs: &Inputs,
    resolved: &Resolved,
    refused: &[RefusedCall],
    days: u32,
    fired: bool,
) -> Refused {
    let own: Vec<&RefusedCall> = refused.iter().filter(|r| r.rule == resolved.id).collect();
    let sessions: BTreeSet<&str> = own.iter().filter_map(|r| r.session.as_deref()).collect();
    let mut seen = BTreeSet::new();
    let calls = own
        .iter()
        .filter(|refused| seen.insert(refused.call.as_str()))
        .take(SHOWN_CALLS)
        .map(|refused| Call {
            ts: refused.ts,
            call: refused.call.clone(),
        })
        .collect();
    Refused {
        days,
        count: own.len(),
        sessions: sessions.len(),
        calls,
        unexplained: fired && own.is_empty(),
        narrow: narrow(resolved),
        turn_off: check::turn_off(inputs, resolved),
    }
}

/// The draft that takes the place of a command rule and lets a call through.
fn narrow(resolved: &Resolved) -> Option<String> {
    let Check::Steer(steer) = &resolved.rule.check else {
        return None;
    };
    let Trigger::Tool {
        command: Some(_),
        contains,
        piped_into,
        ..
    } = &steer.trigger
    else {
        return None;
    };
    let everywhere = match resolved.layer {
        Layer::Local | Layer::Project => "",
        Layer::Everywhere => " --everywhere",
        _ => return None,
    };
    let contains = match contains {
        Some(_) => " --contains '<pattern of the text it contains>'",
        None => "",
    };
    let pipe = match piped_into {
        Some(_) => " --piped-into '<pattern of what it is piped into>'",
        None => "",
    };
    Some(format!(
        "{} draft command \"<the rule>\" --regex '<narrower pattern>'{contains}{pipe} --bad '<call to refuse>' \
         --fixed '<call to make instead>' --clean '<call to let through>' --replaces {}{everywhere}",
        hooks::command_name(),
        resolved.id
    ))
}

/// The active warn rules in the current repository that fired at least
/// `PROMOTE_FIRES` times. No store means none; it is never created here.
pub fn promotable(inputs: &Inputs) -> Result<Vec<RuleFires>> {
    let path = store::events_db_path_for(&inputs.vars, Platform::current())?;
    if config::repo_root(&inputs.cwd).is_none() || store::probe(&path)? != Probe::Current {
        return Ok(Vec::new());
    }
    let warns = warn_rules(inputs)?;
    Ok(here(&Store::open_read_only(&path)?, inputs, None)?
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
