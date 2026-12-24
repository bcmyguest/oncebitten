use std::collections::{BTreeMap, HashMap};

use anyhow::Result;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::Timestamp;
use serde::Serialize;

use crate::approval::visible;
use crate::evidence::{self, Cluster, CLASS_FAILURE};
use crate::fires::{OldWarning, Refused, RuleFires};
use crate::signal::{REPEAT_FAILURE, REVERT, TEST_FAIL_THEN_PASS, TOOL_FAILURE, USER_CORRECTION};
use crate::store::{
    Decision, Kind, Rejection, SignalRow, State, Store, TriageOutcome, TRIAGE_LIMITED_PREFIX,
};
use crate::suggest::one_line;

pub const NO_DATA: &str = "no data: no evidence store yet; the first capture creates it";
const DAY_MS: i64 = 24 * 60 * 60 * 1000;
const FIRES_TITLE: &str = "times each active rule fired in this repository, all records";
const OLD_WARNINGS_TITLE: &str =
    "rules that still only warn after 60 days: promote or retire each, or leave it";
const NOT_RECORDED: &str = "n/a";
const ACCEPTED_NOTE: &str =
    "accepted from queue counts drafts accepted through `proposals accept`; hand-written rules are not counted: oncebitten rules list";
const CALL_CHARS: usize = 100;
const UNEXPLAINED: &str = "    no refused call recorded: it only asked, or an oncebitten before 0.12.0 counted it without the command";
const SKIPPED_PREFIX: &str = "skipped:";
const UNKNOWN_CLASS: &str = "unknown";
pub const VERSION_DIFFERS: &str =
    "store version differs from this build; stats left the store unchanged";
/// Funnel rows: a mistake class and the signal kinds that feed it. Drafts whose
/// cluster no longer has evidence (expired by TTL) fall under `UNKNOWN_CLASS`.
const ROWS: [(&str, &[&str]); 5] = [
    (CLASS_FAILURE, &[TOOL_FAILURE, REPEAT_FAILURE]),
    (TEST_FAIL_THEN_PASS, &[TEST_FAIL_THEN_PASS]),
    (REVERT, &[REVERT]),
    (USER_CORRECTION, &[USER_CORRECTION]),
    (UNKNOWN_CLASS, &[]),
];

/// Undecided clusters at the threshold without a rule draft, by where each stopped.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct NotDrafted {
    pub never_run: usize,
    pub no_repo: usize,
    pub not_correction: usize,
    pub budget: usize,
    pub usage_limit: usize,
    pub error: usize,
    pub no_answer: usize,
    pub no_draft: usize,
}

/// One funnel row. `triage_runs` is `None` when the store holds no run of the class.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Row {
    pub kind: &'static str,
    pub signals_captured: usize,
    pub clusters_at_threshold: usize,
    pub triage_runs: Option<usize>,
    pub not_drafted: NotDrafted,
    pub drafts: usize,
    pub proven: usize,
    pub accepted: usize,
    pub rejected: usize,
    pub waiting: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Report {
    pub since_days: Option<u32>,
    pub kinds: Vec<Row>,
    /// Every active rule of the current repository; `since_days` does not apply.
    pub rules: Vec<RuleFires>,
    /// Warn rules accepted in the current repository over 60 days ago.
    pub old_warnings: Vec<OldWarning>,
}

impl Row {
    fn new(kind: &'static str) -> Self {
        Row {
            kind,
            signals_captured: 0,
            clusters_at_threshold: 0,
            triage_runs: None,
            not_drafted: NotDrafted::default(),
            drafts: 0,
            proven: 0,
            accepted: 0,
            rejected: 0,
            waiting: 0,
        }
    }
}

impl NotDrafted {
    /// Counts one cluster by its latest triage outcome. A cluster without a
    /// repository never gets a run.
    fn count(&mut self, answered: bool, outcome: Option<&str>, in_repo: bool) {
        let stop = match outcome {
            _ if answered => &mut self.no_draft,
            None if !in_repo => &mut self.no_repo,
            None => &mut self.never_run,
            Some(o) if o == TriageOutcome::SkippedNotCorrection.as_str() => {
                &mut self.not_correction
            }
            Some(o) if o == TriageOutcome::Started.as_str() => &mut self.no_answer,
            Some(o) if o == TriageOutcome::SkippedBudget.as_str() => &mut self.budget,
            Some(o)
                if o == TriageOutcome::SkippedLimit.as_str()
                    || o.starts_with(TRIAGE_LIMITED_PREFIX) =>
            {
                &mut self.usage_limit
            }
            Some(_) => &mut self.error,
        };
        *stop += 1;
    }

    fn text(&self) -> String {
        let stops = [
            (self.never_run, "never run"),
            (self.no_repo, "no repo recorded"),
            (self.not_correction, "not a correction"),
            (self.budget, "budget"),
            (self.usage_limit, "usage limit"),
            (self.error, "error"),
            (self.no_answer, "no answer yet"),
            (self.no_draft, "no rule"),
        ];
        let counted: Vec<String> = stops
            .iter()
            .filter(|(count, _)| *count > 0)
            .map(|(count, label)| format!("{count} {label}"))
            .collect();
        if counted.is_empty() {
            "0".to_owned()
        } else {
            counted.join(", ")
        }
    }
}

/// The report with every count at zero, for a store that does not exist yet.
pub fn empty(since_days: Option<u32>) -> Report {
    Report {
        since_days,
        kinds: ROWS.iter().map(|(class, _)| Row::new(class)).collect(),
        rules: Vec::new(),
        old_warnings: Vec::new(),
    }
}

/// The funnel row index for a signal kind or a mistake class.
fn row_index(kind: &str) -> Option<usize> {
    ROWS.iter()
        .position(|(class, kinds)| *class == kind || kinds.contains(&kind))
}

/// A cluster reached the threshold when its sessions meet the source's minimum.
/// A decided cluster has lost its events, so its decision record holds the count.
fn reached(cluster: &Cluster) -> bool {
    let sessions = cluster
        .decision
        .as_ref()
        .map_or(cluster.sessions(), |decision| decision.sessions as usize);
    sessions >= cluster.source.min_sessions()
}

/// Counts the funnel per mistake class. `since_days` keeps records whose
/// timestamp falls within that many days before `now` (milliseconds).
/// Accepting or rejecting a cluster deletes its signals, so their count drops.
pub fn report(store: &Store, since_days: Option<u32>, now: i64) -> Result<Report> {
    let cutoff = since_days.map(|days| now.saturating_sub(i64::from(days).saturating_mul(DAY_MS)));
    let within = |ts: i64| cutoff.is_none_or(|cutoff| ts >= cutoff);

    let signals = store.signals()?;
    let rejections = store.rejections()?;
    let decisions = store.decisions()?;
    let classes: BTreeMap<String, &'static str> =
        evidence::cluster_decided(&signals, &rejections, &decisions)
            .into_iter()
            .map(|cluster| (cluster.id, cluster.class))
            .collect();

    let live_signals: Vec<SignalRow> = signals.into_iter().filter(|s| within(s.event.ts)).collect();
    let live_rejections: Vec<Rejection> = rejections.into_iter().filter(|r| within(r.ts)).collect();
    let live_decisions: Vec<Decision> = decisions.into_iter().filter(|d| within(d.ts)).collect();
    let clusters = evidence::cluster_decided(&live_signals, &live_rejections, &live_decisions);

    let mut report = empty(since_days);
    for signal in &live_signals {
        if let Some(index) = row_index(&signal.kind) {
            report.kinds[index].signals_captured += 1;
        }
    }
    let mut latest: HashMap<String, String> = HashMap::new();
    for (cluster, ts, outcome) in store.triage_outcomes()? {
        let class = classes.get(&cluster).copied().unwrap_or(UNKNOWN_CLASS);
        if let Some(index) = row_index(class) {
            let runs = report.kinds[index].triage_runs.get_or_insert(0);
            let ran = !outcome.starts_with(SKIPPED_PREFIX)
                && outcome != TriageOutcome::SpawnFailed.as_str();
            *runs += usize::from(within(ts) && ran);
        }
        latest.insert(cluster, outcome);
    }
    let proposals = store.proposals()?;
    let queued: HashMap<&str, Kind> = proposals
        .iter()
        .map(|row| (row.cluster.as_str(), row.kind))
        .collect();
    for cluster in clusters.iter().filter(|c| reached(c)) {
        let Some(index) = row_index(cluster.class) else {
            continue;
        };
        let row = &mut report.kinds[index];
        row.clusters_at_threshold += 1;
        let answer = queued.get(cluster.id.as_str()).copied();
        let decided = cluster.decision.is_some() || cluster.rejection.is_some();
        if !decided && answer != Some(Kind::Proposal) {
            let outcome = latest.get(&cluster.id).map(String::as_str);
            let in_repo = !cluster.repos().is_empty();
            row.not_drafted.count(answer.is_some(), outcome, in_repo);
        }
    }
    for proposal in proposals {
        if proposal.kind != Kind::Proposal || !within(proposal.ts) {
            continue;
        }
        let Some(index) = classes
            .get(&proposal.cluster)
            .and_then(|class| row_index(class))
            .or_else(|| row_index(UNKNOWN_CLASS))
        else {
            continue;
        };
        let row = &mut report.kinds[index];
        row.drafts += 1;
        if proposal.proven {
            row.proven += 1;
        }
        match proposal.state {
            State::Accepted => row.accepted += 1,
            State::Rejected => row.rejected += 1,
            State::Waiting => row.waiting += 1,
        }
    }
    Ok(report)
}

/// The report as plain text: one block per mistake class, `n/a` for triage runs
/// when the store holds none of the class.
pub fn text(report: &Report) -> String {
    let window = match report.since_days {
        Some(days) => format!("window: last {days} days"),
        None => "window: all records".to_owned(),
    };
    let mut lines = vec![window];
    for row in &report.kinds {
        lines.push(String::new());
        lines.push(row.kind.to_owned());
        let stages = [
            ("signals captured", Some(row.signals_captured)),
            ("clusters at threshold", Some(row.clusters_at_threshold)),
            ("triage runs", row.triage_runs),
            ("rule-shaped drafts", Some(row.drafts)),
            ("proven", Some(row.proven)),
            ("accepted from queue", Some(row.accepted)),
            ("rejected", Some(row.rejected)),
            ("waiting", Some(row.waiting)),
        ];
        for (label, count) in stages {
            let value = count.map_or(NOT_RECORDED.to_owned(), |count| count.to_string());
            lines.push(format!("  {label:<22}{value}"));
        }
        lines.push(format!("  {:<22}{}", "not drafted", row.not_drafted.text()));
    }
    lines.push(String::new());
    lines.push(ACCEPTED_NOTE.to_owned());
    if !report.rules.is_empty() {
        lines.push(String::new());
        lines.push(FIRES_TITLE.to_owned());
        for rule in &report.rules {
            lines.push(fires_line(rule));
            lines.extend(rule.refused.iter().flat_map(refused_lines));
        }
        let refusing: Vec<&Refused> = report.rules.iter().flat_map(|r| &r.refused).collect();
        if let Some(first) = refusing.first() {
            if refusing.iter().all(|refused| refused.count == 0) {
                lines.push(format!(
                    "No refused call is recorded here in the last {}.",
                    plural(first.days as usize, "day")
                ));
            }
        }
    }
    if !report.old_warnings.is_empty() {
        lines.push(String::new());
        lines.push(OLD_WARNINGS_TITLE.to_owned());
        for OldWarning { id, days } in &report.old_warnings {
            lines.push(format!("  {id}  {days} days"));
        }
    }
    lines.join("\n")
}

fn fires_line(rule: &RuleFires) -> String {
    match rule.last_fire.and_then(day) {
        Some(last) => format!("  {}  {}, last {last}", rule.id, rule.fires),
        None => format!("  {}  never fired", rule.id),
    }
}

/// What a person needs to judge one rule's refusals, and to change the rule.
fn refused_lines(refused: &Refused) -> Vec<String> {
    if refused.unexplained {
        return vec![UNEXPLAINED.to_owned()];
    }
    if refused.count == 0 {
        return Vec::new();
    }
    let sessions = match refused.sessions {
        0 => String::new(),
        sessions => format!(" in {}", plural(sessions, "session")),
    };
    let mut lines = vec![format!(
        "    refused {}{sessions} in the last {}; the latest:",
        plural(refused.count, "call"),
        plural(refused.days as usize, "day")
    )];
    lines.extend(refused.calls.iter().map(|call| {
        let day = day(call.ts).map(|day| day.to_string()).unwrap_or_default();
        format!("      {day}  {}", shown(&call.call))
    }));
    if let Some(narrow) = &refused.narrow {
        lines.push(format!("    if one was wrong, narrow the rule: {narrow}"));
    }
    lines.push(format!("    to turn it off: {}", refused.turn_off));
    lines
}

fn day(ms: i64) -> Option<Date> {
    let at = Timestamp::from_millisecond(ms).ok()?;
    Some(at.to_zoned(TimeZone::system()).date())
}

fn shown(call: &str) -> String {
    let line = visible(&one_line(call));
    match line.char_indices().nth(CALL_CHARS) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None => line,
    }
}

pub fn plural(count: usize, noun: &str) -> String {
    match count {
        1 => format!("1 {noun}"),
        _ => format!("{count} {noun}s"),
    }
}
