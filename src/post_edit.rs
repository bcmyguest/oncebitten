//! `oncebitten post-edit`: after an agent writes files with an edit tool or a
//! shell command, runs the live per-file rules on them and hands the findings
//! back to the agent in the same turn, in the host's post-tool hook output.

use std::collections::{BTreeMap, HashMap};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use serde_json::json;

use crate::config::{self, Inputs};
use crate::fires;
use crate::host::{self, EditInput, Host};
use crate::ignores::{self, Note, MARKER};
use crate::live::{self, Hit, Scanned};
use crate::proof::text_sha256;
use crate::rule::{Check, Mode};
use crate::shell_edits::{self, Changed, Told};

/// How long the rules may run per hook call; rules not started by then are named as skipped.
pub const BUDGET: Duration = Duration::from_secs(2);
const TRIAGE_ENV: &str = "ONCEBITTEN_TRIAGE";
/// How many files of one shell command are scanned, and how many hits are told.
const MAX_FILES: usize = 100;
const MAX_HITS: usize = 20;
/// How many files the note on rules that did not run names.
const MAX_SKIPPED: usize = 5;
const EDIT_EVENT: &str = "PostToolUse";
const FAILED_EVENT: &str = "PostToolUseFailure";
/// Where [`Told`] keeps the rules that could not run.
const FAILURES: &str = "";

/// What wrote the files, for the words of the report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Writer {
    Edit,
    Shell,
}

/// What a report leaves out.
#[derive(Debug, Default)]
struct Left {
    files: usize,
    hits: usize,
}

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
/// edit or a shell command, the host has no verified way to return text, or
/// nothing new was found.
pub fn run(host: Host, payload: &str, inputs: &Inputs, budget: Duration) -> Result<Option<String>> {
    if !supported(host) {
        return Ok(None);
    }
    let vars = &inputs.vars;
    if let Some(call) = host::shell_after(payload)? {
        let Some(changed) = shell_edits::changed(vars, &call)? else {
            return Ok(None);
        };
        let session = call.session.as_deref();
        if changed.paths.is_empty() && !Told::any(vars, session)? {
            return Ok(None);
        }
        let mut told = Told::open(vars, session)?;
        let deadline = Instant::now() + budget;
        forget_fixed(vars, &changed, &mut told, deadline)?;
        let mut paths = changed.paths;
        let mut left = Left {
            files: paths.len().saturating_sub(MAX_FILES),
            hits: 0,
        };
        paths.truncate(MAX_FILES);
        let mut scans = scan(vars, &paths, deadline)?;
        keep_new(&mut scans, &mut told, &mut left);
        told.save()?;
        count_fires(vars, &scans);
        let event = if call.failed {
            FAILED_EVENT
        } else {
            EDIT_EVENT
        };
        let report = render(&scans, Writer::Shell, &left);
        return Ok(report.map(|report| output(host, &report, event)));
    }
    let Some(edit) = host::normalize_edit(payload)? else {
        return Ok(None);
    };
    let scans = scan(vars, &edit.paths, Instant::now() + budget)?;
    count_fires(vars, &scans);
    if let Err(error) = remember(vars, host::session(payload)?.as_deref(), &scans) {
        eprintln!("oncebitten post-edit: a later command may repeat these findings: {error:#}");
    }
    let report = render(&scans, Writer::Edit, &Left::default());
    Ok(report.map(|report| output(host, &report, EDIT_EVENT)))
}

/// Hosts whose documented post-tool output reaches the model in the same turn.
pub fn supported(host: Host) -> bool {
    matches!(host, Host::Claude | Host::Codex | Host::Copilot | Host::Pi)
}

/// Scans each written file that exists and holds UTF-8 text, until `deadline`.
pub fn report(
    vars: &BTreeMap<String, String>,
    edit: &EditInput,
    budget: Duration,
) -> Result<Option<Report>> {
    let scans = scan(vars, &edit.paths, Instant::now() + budget)?;
    count_fires(vars, &scans);
    Ok(render(&scans, Writer::Edit, &Left::default()))
}

/// A scanned file, with what the agent is told about it.
struct Written {
    path: PathBuf,
    text: String,
    scanned: Scanned,
}

impl Written {
    /// Whether every rule ran, so that a hit it does not hold is gone.
    fn complete(&self) -> bool {
        let mut results = self.scanned.results.iter();
        self.scanned.skipped.is_empty() && results.all(|result| result.hits.is_ok())
    }
}

fn scan(
    vars: &BTreeMap<String, String>,
    paths: &[PathBuf],
    deadline: Instant,
) -> Result<Vec<Written>> {
    let mut scans = Vec::new();
    for path in paths {
        let Ok(text) = std::fs::read_to_string(path) else {
            continue;
        };
        if let Some(scanned) = live::scan_file(vars, path, &text, Some(deadline))? {
            scans.push(Written {
                path: path.clone(),
                text,
                scanned,
            });
        }
    }
    Ok(scans)
}

/// Runs after the scans, so that a locked store takes no time from their budget.
fn count_fires(vars: &BTreeMap<String, String>, scans: &[Written]) {
    let mut fired: BTreeMap<PathBuf, Vec<&str>> = BTreeMap::new();
    for written in scans {
        let hit = written
            .scanned
            .results
            .iter()
            .filter(|result| result.hits.as_ref().is_ok_and(|hits| !hits.is_empty()));
        if let Some(repo) = config::repo_root(&written.path) {
            fired
                .entry(repo)
                .or_default()
                .extend(hit.map(|result| result.resolved.id.as_str()));
        }
    }
    for (repo, rules) in &fired {
        fires::record(vars, repo, rules);
    }
}

/// Forgets the told findings that are gone from a file git put back, which
/// no other scan sees, so that one that returns is told again.
fn forget_fixed(
    vars: &BTreeMap<String, String>,
    changed: &Changed,
    told: &mut Told,
    deadline: Instant,
) -> Result<()> {
    let mut paths: Vec<PathBuf> = told.paths();
    paths.retain(|path| {
        !path.as_os_str().is_empty() && !changed.paths.contains(path) && changed.touched(path)
    });
    let scans = scan(vars, &paths, deadline)?;
    for path in &paths {
        if scans
            .iter()
            .any(|written| written.path == *path && !written.complete())
        {
            continue;
        }
        let there: Vec<String> = scans
            .iter()
            .filter(|written| written.path == *path)
            .flat_map(hit_keys)
            .collect();
        let mut keys = told.of(path).to_vec();
        keys.retain(|key| there.contains(key));
        told.set(path, keys);
    }
    Ok(())
}

fn hit_keys(written: &Written) -> Vec<String> {
    let results = written.scanned.results.iter();
    results
        .flat_map(|result| {
            let id = &result.resolved.id;
            let hits = result.hits.iter().flatten();
            hits.map(move |hit| hit_key(id, hit, &written.text))
        })
        .chain(written.scanned.ignores.iter().map(note_key))
        .collect()
}

/// Drops what the agent already heard in this session and what is over
/// `MAX_HITS`, and records the rest as told.
fn keep_new(scans: &mut [Written], told: &mut Told, left: &mut Left) {
    let mut room = MAX_HITS;
    let mut failures = told.of(Path::new(FAILURES)).to_vec();
    for written in scans {
        let complete = written.complete();
        let mut before: HashMap<String, usize> = HashMap::new();
        for key in told.of(&written.path) {
            *before.entry(key.clone()).or_default() += 1;
        }
        let mut now = Vec::new();
        for result in &mut written.scanned.results {
            let id = &result.resolved.id;
            match &mut result.hits {
                Ok(hits) => hits.retain(|hit| {
                    let key = hit_key(id, hit, &written.text);
                    if let Some(count) = before.get_mut(&key).filter(|count| **count > 0) {
                        *count -= 1;
                        now.push(key);
                        return false;
                    }
                    if room == 0 {
                        left.hits += 1;
                        return false;
                    }
                    room -= 1;
                    now.push(key);
                    true
                }),
                Err(reason) => {
                    let key = text_sha256(&format!("{id}\n{reason}"));
                    if failures.contains(&key) {
                        result.hits = Ok(Vec::new());
                    } else {
                        failures.push(key);
                    }
                }
            }
        }
        written.scanned.ignores.retain(|note| {
            let key = note_key(note);
            let heard = before.get_mut(&key).filter(|count| **count > 0);
            let new = heard.map(|count| *count -= 1).is_none();
            now.push(key);
            new
        });
        if !complete {
            for (key, count) in before {
                now.extend(std::iter::repeat_n(key, count));
            }
        }
        told.set(&written.path, now);
    }
    told.set(Path::new(FAILURES), failures);
}

/// Records what an edit tool's report tells, all of it.
fn remember(
    vars: &BTreeMap<String, String>,
    session: Option<&str>,
    scans: &[Written],
) -> Result<()> {
    if scans.is_empty() {
        return Ok(());
    }
    let mut told = Told::open(vars, session)?;
    for written in scans {
        let mut keys = hit_keys(written);
        if !written.complete() {
            let mut heard = told.of(&written.path).to_vec();
            heard.retain(|key| !keys.contains(key));
            keys.extend(heard);
        }
        told.set(&written.path, keys);
    }
    told.save()
}

/// Names a hit by its rule and source line, which stay the same when lines above it move.
fn hit_key(id: &str, hit: &Hit, text: &str) -> String {
    let line = hit
        .finding
        .line
        .and_then(|line| text.lines().nth(line.checked_sub(1)?));
    let what = line.unwrap_or(&hit.finding.message).trim();
    text_sha256(&format!("{id}\n{what}"))
}

/// Names what a comment does, whatever line it is on.
fn note_key(note: &Note) -> String {
    text_sha256(&format!("{MARKER}\n{:?}", note.about))
}

fn render(scans: &[Written], writer: Writer, left: &Left) -> Option<Report> {
    let mut findings = Vec::new();
    let mut warned = Vec::new();
    let mut failures = Vec::new();
    let mut skipped = Vec::new();
    let notes: Vec<Note> = scans
        .iter()
        .flat_map(|written| written.scanned.ignores.clone())
        .collect();
    let listed = notes.len().min(MAX_HITS);
    let mut ignored = ignores::describe(&notes[..listed]);
    if notes.len() > listed {
        ignored.push(format!("{} more are not listed", notes.len() - listed));
    }
    let mut can_ignore = false;
    for Written { scanned, .. } in scans {
        for result in &scanned.results {
            let resolved = &result.resolved;
            match &result.hits {
                Ok(hits) => {
                    can_ignore |=
                        !hits.is_empty() && matches!(resolved.rule.check, Check::AstGrep { .. });
                    for hit in hits {
                        let at = match hit.finding.line {
                            Some(line) => format!("{}:{line}", scanned.rel),
                            None => scanned.rel.clone(),
                        };
                        let sentence = resolved.rule.description.trim();
                        let message = match hit.finding.message.trim() {
                            "" => sentence,
                            message => message,
                        };
                        let mut lines = vec![format!("{at}: {}: {message}", resolved.id)];
                        for extra in [hit.note.as_deref(), Some(sentence)]
                            .into_iter()
                            .flatten()
                            .map(str::trim)
                            .filter(|extra| !extra.is_empty() && *extra != message)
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
    if findings.is_empty()
        && warned.is_empty()
        && failures.is_empty()
        && skipped.is_empty()
        && ignored.is_empty()
    {
        return None;
    }
    if skipped.len() > MAX_SKIPPED {
        let more = skipped.len() - MAX_SKIPPED;
        skipped.truncate(MAX_SKIPPED);
        skipped.push(format!("{more} more files"));
    }
    let (breaks, matches) = match writer {
        Writer::Edit => (
            "the file you just wrote breaks project rules",
            "rules on trial match the file you just wrote",
        ),
        Writer::Shell => (
            "the shell command you just ran wrote code that breaks project rules",
            "rules on trial match code the shell command you just ran wrote",
        ),
    };
    let mut parts = Vec::new();
    if !findings.is_empty() {
        parts.push(format!(
            "oncebitten: {breaks} that fail the push gate. Fix each finding now:\n{}",
            findings.join("\n")
        ));
    }
    if !warned.is_empty() {
        parts.push(format!(
            "oncebitten: {matches}. They do not fail the push gate. Fix each finding that is right:\n{}",
            warned.join("\n")
        ));
    }
    if can_ignore {
        parts.push(format!(
            "oncebitten: where a code rule is wrong at one place, a comment on that line or the line above ignores it: `{MARKER} <rule>: <reason>`. A check or push of this file then warns with your reason."
        ));
    }
    if !ignored.is_empty() {
        parts.push(format!(
            "oncebitten: ignore comments, which a check or push of this file also shows:\n{}",
            ignored.join("\n")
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
    if left.hits > 0 {
        parts.push(format!(
            "oncebitten: {} more hits are not listed; `oncebitten check` shows them",
            left.hits
        ));
    }
    if left.files > 0 {
        parts.push(format!(
            "oncebitten: the command changed {} more files, which were not checked; run `oncebitten check`",
            left.files
        ));
    }
    Some(Report {
        text: parts.join("\n\n"),
        fired: !findings.is_empty(),
    })
}

/// The report in the form the host reads on `event`.
fn output(host: Host, report: &Report, event: &str) -> String {
    match host {
        // `block` puts the reason next to the tool result as feedback; without a finding, context is enough.
        Host::Claude if report.fired && event == EDIT_EVENT => {
            json!({"decision": "block", "reason": report.text})
        }
        // Codex `block` replaces the tool result, so findings go in as developer context.
        Host::Claude | Host::Codex => json!({
            "hookSpecificOutput": {
                "hookEventName": event,
                "additionalContext": report.text,
            }
        }),
        Host::Copilot => json!({"additionalContext": report.text}),
        // The pi extension appends `context` to the tool result's content.
        Host::Pi | Host::Cursor | Host::OpenCode => json!({"context": report.text}),
    }
    .to_string()
}
