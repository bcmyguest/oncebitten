//! `gate --format json`: the gate's decisions as one JSON document for scripts and
//! agents. See docs/gate.md "JSON output".

use serde::Serialize;

use crate::check::Checked;
use crate::engine::{Finding, Outcome};
use crate::exceptions;
use crate::gate::{self, Range, Report, Stage};
use crate::ignores;
use crate::proof::Validity;

pub const VERSION: u32 = 1;

#[derive(Serialize)]
pub struct ReportView {
    version: u32,
    stage: &'static str,
    range: RangeView,
    rules_from: Option<String>,
    rule_changes: Vec<String>,
    exit_code: i32,
    rules: Vec<RuleView>,
    proofs: Vec<ProofView>,
    known: usize,
    excepted: usize,
    ignored: usize,
    expired_exceptions: Vec<String>,
    warnings: Vec<String>,
    hints: Vec<String>,
}

/// What `gate` prints when it could not build a report at all.
#[derive(Serialize)]
pub struct FailureView {
    version: u32,
    stage: &'static str,
    exit_code: i32,
    errors: Vec<String>,
}

/// `range` in both machine formats.
#[derive(Serialize)]
#[serde(untagged)]
pub enum RangeView {
    Diff { from: String, to: String },
    AllTracked(&'static str),
}

#[derive(Serialize)]
struct RuleView {
    id: String,
    /// The rule only warns: its outcome does not change `exit_code`.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    warn_only: bool,
    #[serde(flatten)]
    outcome: OutcomeView,
}

#[derive(Serialize)]
#[serde(tag = "outcome", rename_all = "kebab-case")]
enum OutcomeView {
    Fired { findings: Vec<FindingView> },
    CouldNotRun { reason: String },
    Clean,
    Skipped { reason: String },
}

#[derive(Serialize)]
struct FindingView {
    path: Option<String>,
    line: Option<usize>,
    message: String,
    text: Option<String>,
}

#[derive(Serialize)]
struct ProofView {
    id: String,
    status: &'static str,
    reason: Option<String>,
    message: String,
}

pub fn report(report: &Report, stage: Stage) -> ReportView {
    ReportView {
        version: VERSION,
        stage: stage_name(stage),
        range: range(&report.range),
        rules_from: report.rules_from.clone(),
        rule_changes: report.changes.clone(),
        exit_code: report.exit_code(stage),
        rules: report
            .checked
            .iter()
            .map(|item| rule(item, report.warn_only.contains(&item.id)))
            .chain(report.skipped.iter().map(|(id, reason)| RuleView {
                id: id.clone(),
                warn_only: report.warn_only.contains(id),
                outcome: OutcomeView::Skipped {
                    reason: reason.clone(),
                },
            }))
            .collect(),
        proofs: report
            .proofs
            .iter()
            .map(|(id, validity)| proof(id, validity))
            .collect(),
        known: report.known,
        excepted: report.excepted,
        ignored: ignores::hidden(&report.ignores),
        expired_exceptions: report.expired.iter().map(exceptions::describe).collect(),
        warnings: report
            .skipped
            .iter()
            .map(|(id, reason)| gate::skip_warning(id, reason))
            .chain(report.warnings.iter().cloned())
            .chain(ignores::describe(&report.ignores))
            .collect(),
        hints: report.hints.clone(),
    }
}

pub fn failure(stage: Stage, exit_code: i32, errors: &[String]) -> FailureView {
    FailureView {
        version: VERSION,
        stage: stage_name(stage),
        exit_code,
        errors: errors.to_vec(),
    }
}

pub fn range(range: &Range) -> RangeView {
    match range {
        Range::Diff { from, to } => RangeView::Diff {
            from: from.clone(),
            to: to.clone(),
        },
        Range::AllTracked => RangeView::AllTracked("all-tracked"),
    }
}

pub fn stage_name(stage: Stage) -> &'static str {
    match stage {
        Stage::PreCommit => "pre-commit",
        Stage::PrePush => "pre-push",
        Stage::Pr => "pr",
    }
}

fn rule(item: &Checked, warn_only: bool) -> RuleView {
    RuleView {
        id: item.id.clone(),
        warn_only,
        outcome: match &item.outcome {
            Outcome::Fired(findings) => OutcomeView::Fired {
                findings: findings.iter().map(finding).collect(),
            },
            Outcome::CouldNotRun(reason) => OutcomeView::CouldNotRun {
                reason: reason.clone(),
            },
            Outcome::Clean => OutcomeView::Clean,
        },
    }
}

/// The ast-grep and diff engines already report git's repo-relative
/// `/`-separated paths; native findings have none.
fn finding(finding: &Finding) -> FindingView {
    FindingView {
        path: finding
            .path
            .as_ref()
            .map(|path| path.to_string_lossy().into_owned()),
        line: finding.line,
        message: finding.message.clone(),
        text: finding.text.clone(),
    }
}

fn proof(id: &str, validity: &Validity) -> ProofView {
    let (status, reason) = match validity {
        Validity::Valid => ("valid", None),
        Validity::Missing => ("missing", None),
        Validity::Stale(reason) => ("stale", Some(reason.clone())),
        Validity::NotProven(reason) => ("not-proven", Some(reason.clone())),
    };
    ProofView {
        id: id.to_owned(),
        status,
        reason,
        message: gate::describe(id, validity),
    }
}
