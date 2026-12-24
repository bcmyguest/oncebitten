//! `oncebitten post-edit`: after an agent edits or writes files, runs the
//! live per-file rules on them and hands the findings back to the agent in the
//! same turn, in the host's post-tool hook output.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use serde_json::json;

use crate::config::{self, Inputs};
use crate::fires;
use crate::host::{self, EditInput, Host};
use crate::live::{self, Scanned};
use crate::rule::Mode;

/// How long the rules may run per hook call; rules not started by then are named as skipped.
pub const BUDGET: Duration = Duration::from_secs(2);
const TRIAGE_ENV: &str = "ONCEBITTEN_TRIAGE";

/// What the scan found in the written files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub text: String,
    /// At least one finding the gate would fail on.
    pub fired: bool,
}

/// Reads a hook payload from stdin and prints the host's output, if any.
pub fn run_from_process(host: &str) -> Result<()> {
    let mut payload = String::new();
    let read = std::io::stdin().read_to_string(&mut payload);
    if std::env::var(TRIAGE_ENV).as_deref() == Ok("1") {
        return Ok(());
    }
    read.context("cannot read hook payload from stdin")?;
    let host = Host::parse(host)?;
    if let Some(output) = run(host, &payload, &Inputs::from_process()?, BUDGET)? {
        println!("{output}");
    }
    Ok(())
}

/// The host's hook output for `payload`; `None` when the payload is not an
/// edit, the host has no verified way to return text, or nothing was found.
pub fn run(host: Host, payload: &str, inputs: &Inputs, budget: Duration) -> Result<Option<String>> {
    if !supported(host) {
        return Ok(None);
    }
    let Some(edit) = host::normalize_edit(payload)? else {
        return Ok(None);
    };
    Ok(report(&inputs.vars, &edit, budget)?.map(|report| output(host, &report)))
}

/// Hosts whose documented post-tool output reaches the model in the same turn.
pub fn supported(host: Host) -> bool {
    matches!(host, Host::Claude | Host::Codex | Host::Copilot | Host::Pi)
}

/// Scans each written file that exists and holds UTF-8 text, within `budget`.
pub fn report(
    vars: &BTreeMap<String, String>,
    edit: &EditInput,
    budget: Duration,
) -> Result<Option<Report>> {
    let deadline = Instant::now() + budget;
    let mut scans = Vec::new();
    let mut fired: BTreeMap<PathBuf, Vec<String>> = BTreeMap::new();
    for path in &edit.paths {
        let Ok(text) = std::fs::read_to_string(path) else {
            continue;
        };
        if let Some(scanned) = live::scan_file(vars, path, &text, Some(deadline))? {
            let hit = scanned
                .results
                .iter()
                .filter(|result| result.hits.as_ref().is_ok_and(|hits| !hits.is_empty()));
            if let Some(repo) = config::repo_root(path) {
                fired
                    .entry(repo)
                    .or_default()
                    .extend(hit.map(|result| result.resolved.id.clone()));
            }
            scans.push(scanned);
        }
    }
    // After the scans, so that a locked store takes no time from their budget.
    for (repo, rules) in &fired {
        let rules: Vec<&str> = rules.iter().map(String::as_str).collect();
        fires::record(vars, repo, &rules);
    }
    Ok(render(&scans))
}

fn render(scans: &[Scanned]) -> Option<Report> {
    let mut findings = Vec::new();
    let mut warned = Vec::new();
    let mut failures = Vec::new();
    let mut skipped = Vec::new();
    for scanned in scans {
        for result in &scanned.results {
            let resolved = &result.resolved;
            match &result.hits {
                Ok(hits) => {
                    for hit in hits {
                        let at = match hit.finding.line {
                            Some(line) => format!("{}:{line}", scanned.rel),
                            None => scanned.rel.clone(),
                        };
                        let mut lines = vec![format!(
                            "{at}: {}: {}",
                            resolved.id,
                            hit.finding.message.trim()
                        )];
                        for extra in [hit.note.as_deref(), Some(&resolved.rule.description)]
                            .into_iter()
                            .flatten()
                            .map(str::trim)
                            .filter(|extra| !extra.is_empty())
                        {
                            lines.extend(extra.lines().map(|line| format!("  {line}")));
                        }
                        let into = match resolved.rule.mode {
                            Mode::Warn => &mut warned,
                            Mode::Block | Mode::Steer => &mut findings,
                        };
                        into.push(lines.join("\n"));
                    }
                }
                Err(reason) => failures.push(format!(
                    "{}: {} could not run: {reason}",
                    scanned.rel, resolved.id
                )),
            }
        }
        if !scanned.skipped.is_empty() {
            skipped.push(format!("{} on {}", scanned.skipped.join(", "), scanned.rel));
        }
    }
    if findings.is_empty() && warned.is_empty() && failures.is_empty() && skipped.is_empty() {
        return None;
    }
    let mut parts = Vec::new();
    if !findings.is_empty() {
        parts.push(format!(
            "oncebitten: the file you just wrote breaks project rules that fail the push gate. Fix each finding now:\n{}",
            findings.join("\n")
        ));
    }
    if !warned.is_empty() {
        parts.push(format!(
            "oncebitten: rules on trial match the file you just wrote. They do not fail the push gate. Fix each finding that is right:\n{}",
            warned.join("\n")
        ));
    }
    if !failures.is_empty() {
        parts.push(format!(
            "oncebitten: rules that could not run:\n{}",
            failures.join("\n")
        ));
    }
    if !skipped.is_empty() {
        parts.push(format!(
            "oncebitten: not checked within the {} s budget, so `oncebitten check` still runs them: {}",
            BUDGET.as_secs(),
            skipped.join("; ")
        ));
    }
    Some(Report {
        text: parts.join("\n\n"),
        fired: !findings.is_empty(),
    })
}

/// The report in the host's post-tool output form.
pub fn output(host: Host, report: &Report) -> String {
    match host {
        // `block` puts the reason next to the tool result as feedback; without a finding, context is enough.
        Host::Claude if report.fired => json!({"decision": "block", "reason": report.text}),
        // Codex `block` replaces the tool result, so findings go in as developer context.
        Host::Claude | Host::Codex => json!({
            "hookSpecificOutput": {
                "hookEventName": "PostToolUse",
                "additionalContext": report.text,
            }
        }),
        Host::Copilot => json!({"additionalContext": report.text}),
        // The pi extension appends `context` to the tool result's content.
        Host::Pi | Host::Cursor | Host::OpenCode => json!({"context": report.text}),
    }
    .to_string()
}
