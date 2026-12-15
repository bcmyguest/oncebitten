//! `oncebitten lsp`: a language server on stdio. It runs the rules `check`
//! runs on each opened, changed or saved file and publishes what the gate
//! would fail on as diagnostics, so an agent sees a violation when it writes
//! the file.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::Duration;

use anyhow::{anyhow, Result};
use lsp_server::{Connection, ErrorCode, Message, Notification, Response};
use lsp_types::notification::{
    DidChangeTextDocument, DidCloseTextDocument, DidOpenTextDocument, DidSaveTextDocument,
    LogMessage, Notification as _, PublishDiagnostics,
};
use lsp_types::{
    CodeDescription, Diagnostic, DiagnosticSeverity, DidChangeTextDocumentParams,
    DidCloseTextDocumentParams, DidOpenTextDocumentParams, DidSaveTextDocumentParams,
    LogMessageParams, MessageType, NumberOrString, Position, PublishDiagnosticsParams, Range,
    SaveOptions, ServerCapabilities, TextDocumentSyncCapability, TextDocumentSyncKind,
    TextDocumentSyncOptions, TextDocumentSyncSaveOptions, Url,
};
use serde_json::json;

use crate::baseline;
use crate::check::{self, Checked};
use crate::config::{self, Inputs};
use crate::engine::{astgrep, diff, native, Finding, Outcome};
use crate::exceptions;
use crate::gate;
use crate::proof;
use crate::registry::Resolved;
use crate::rule::Check;
use crate::rules::{self, Failure};

/// Quiet time after the last edit before the rules run.
const DEBOUNCE: Duration = Duration::from_millis(200);
const SOURCE: &str = "oncebitten";
/// Refs whose merge-base with `HEAD` diff rules compare the working tree with, in order.
const BASES: [&str; 2] = ["refs/remotes/origin/HEAD", "@{upstream}"];

/// A document to diagnose, or to clear when `text` is `None`.
struct Job {
    uri: Url,
    version: Option<i32>,
    text: Option<String>,
}

/// Serves on stdin and stdout until the client sends `exit`.
pub fn serve() -> Result<()> {
    let (connection, io) = Connection::stdio();
    serve_on(connection)?;
    io.join()?;
    Ok(())
}

/// Serves one client on `connection` until it sends `exit`.
pub fn serve_on(connection: Connection) -> Result<()> {
    let capabilities = ServerCapabilities {
        text_document_sync: Some(TextDocumentSyncCapability::Options(
            TextDocumentSyncOptions {
                open_close: Some(true),
                change: Some(TextDocumentSyncKind::FULL),
                save: Some(TextDocumentSyncSaveOptions::SaveOptions(SaveOptions {
                    include_text: Some(true),
                })),
                ..Default::default()
            },
        )),
        ..Default::default()
    };
    connection.initialize(serde_json::to_value(capabilities)?)?;
    let vars = config::collect_vars(std::env::vars_os())?;
    let (jobs, queue) = mpsc::channel();
    let sender = connection.sender.clone();
    let worker = thread::spawn(move || work(&queue, &sender, &vars));
    let mut texts: HashMap<Url, String> = HashMap::new();
    for message in &connection.receiver {
        match message {
            Message::Request(request) => {
                if connection.handle_shutdown(&request)? {
                    break;
                }
                connection.sender.send(Message::Response(Response::new_err(
                    request.id,
                    ErrorCode::MethodNotFound as i32,
                    format!("{} is not supported", request.method),
                )))?;
            }
            Message::Notification(notification) => {
                if let Some(job) = job(notification, &mut texts) {
                    jobs.send(job)?;
                }
            }
            Message::Response(_) => {}
        }
    }
    drop(jobs);
    worker
        .join()
        .map_err(|_| anyhow!("the diagnostics thread panicked"))?;
    Ok(())
}

/// The diagnostics for the file at `path` holding `text`: the findings of
/// every rule `check` runs that can run on one file, minus baselined and
/// excepted findings, as `gate pre-push` filters them. Judge rules, rules with
/// `[needs]` and native rules without `{files}` do not run. A file outside a
/// git repository, ignored by git or inside a rule directory gets none.
pub fn diagnostics(
    vars: &BTreeMap<String, String>,
    path: &Path,
    text: &str,
) -> Result<Vec<Diagnostic>> {
    let Some(dir) = path.parent() else {
        return Ok(Vec::new());
    };
    let Some(repo) = config::repo_root(dir) else {
        return Ok(Vec::new());
    };
    let Ok(inside) = path.strip_prefix(&repo) else {
        return Ok(Vec::new());
    };
    let rel = inside
        .components()
        .map(|part| part.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/");
    let inputs = Inputs {
        cwd: dir.to_path_buf(),
        vars: vars.clone(),
    };
    if check::without_rule_dirs(vec![rel.clone()]).is_empty() || ignored(&inputs, &repo, &rel)? {
        return Ok(Vec::new());
    }
    let rules = rules::load(&inputs, false).map_err(|failure| match failure {
        Failure::Invalid(errors) => anyhow!(
            "{}",
            errors
                .iter()
                .map(|error| format!("{error:#}"))
                .collect::<Vec<_>>()
                .join("; ")
        ),
        Failure::CouldNotRun(error) => error,
    })?;
    let baseline = baseline::read_all(&repo, false)?;
    let exceptions = exceptions::read(&repo)?;
    let today = exceptions::today();
    let mut changed: Option<Option<Vec<String>>> = None;
    let mut diagnostics = Vec::new();
    for resolved in rules.iter().filter(|resolved| check::runs(resolved, false)) {
        let located = match &resolved.rule.check {
            Check::AstGrep { file } => match astgrep::scan_source(file, &rel, text) {
                Ok(found) => Ok(found
                    .into_iter()
                    .map(|located| {
                        let range = Range::new(
                            position(text, located.span.start),
                            position(text, located.span.end),
                        );
                        let hint = located.note;
                        (located.finding, range, hint)
                    })
                    .collect()),
                Err(reason) => Err(reason),
            },
            Check::Native { command }
                if command.iter().any(|arg| arg == native::FILES_PLACEHOLDER)
                    && repo.join(inside).is_file() =>
            {
                let rule = &resolved.rule;
                outcome_findings(native::run_scoped(
                    command,
                    rule.files.as_deref(),
                    &rule.fired_exit_codes,
                    rule.fired_output_contains.as_deref(),
                    std::slice::from_ref(&rel),
                    &repo,
                ))
            }
            Check::Diff {
                when_changed,
                require_changed,
            } if triggers(when_changed, &rel) => {
                match changed.get_or_insert_with(|| changed_since_base(&inputs, &repo)) {
                    Some(paths) => {
                        outcome_findings(diff::run(when_changed, require_changed, paths))
                    }
                    None => Ok(Vec::new()),
                }
            }
            _ => Ok(Vec::new()),
        };
        match located {
            Ok(located) => diagnostics.extend(
                kept(resolved, &repo, &baseline, &exceptions, today, located)
                    .into_iter()
                    .flat_map(|(finding, range, note)| {
                        diagnose(resolved, &rel, &finding, range, note.as_deref())
                    }),
            ),
            Err(reason) => diagnostics.push(Diagnostic {
                range: Range::default(),
                severity: Some(DiagnosticSeverity::WARNING),
                message: format!("{} could not run: {}", resolved.id, reason),
                ..base_diagnostic(resolved)
            }),
        }
    }
    Ok(diagnostics)
}

type Located = (Finding, Range, Option<String>);

fn work(
    queue: &Receiver<Job>,
    sender: &crossbeam_channel::Sender<Message>,
    vars: &BTreeMap<String, String>,
) {
    while let Ok(first) = queue.recv() {
        let mut pending = vec![first];
        loop {
            match queue.recv_timeout(DEBOUNCE) {
                Ok(job) => {
                    pending.retain(|queued| queued.uri != job.uri);
                    pending.push(job);
                }
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
        for job in pending {
            let diagnostics = match (&job.text, job.uri.to_file_path()) {
                (Some(text), Ok(path)) => match diagnostics(vars, &path, text) {
                    Ok(diagnostics) => diagnostics,
                    Err(error) => {
                        log(
                            sender,
                            MessageType::ERROR,
                            format!("{}: {error:#}", path.display()),
                        );
                        Vec::new()
                    }
                },
                _ => Vec::new(),
            };
            let params = PublishDiagnosticsParams::new(job.uri, diagnostics, job.version);
            let notification = Notification::new(PublishDiagnostics::METHOD.to_owned(), params);
            if sender.send(Message::Notification(notification)).is_err() {
                return;
            }
        }
    }
}

fn log(sender: &crossbeam_channel::Sender<Message>, typ: MessageType, message: String) {
    let params = LogMessageParams { typ, message };
    // The client is gone when the send fails; nothing is left to tell.
    let _ = sender.send(Message::Notification(Notification::new(
        LogMessage::METHOD.to_owned(),
        params,
    )));
}

/// The job a document notification asks for; `texts` keeps the latest text of each open document.
fn job(notification: Notification, texts: &mut HashMap<Url, String>) -> Option<Job> {
    match notification.method.as_str() {
        DidOpenTextDocument::METHOD => {
            let params: DidOpenTextDocumentParams =
                serde_json::from_value(notification.params).ok()?;
            let document = params.text_document;
            texts.insert(document.uri.clone(), document.text.clone());
            Some(Job {
                uri: document.uri,
                version: Some(document.version),
                text: Some(document.text),
            })
        }
        DidChangeTextDocument::METHOD => {
            let params: DidChangeTextDocumentParams =
                serde_json::from_value(notification.params).ok()?;
            let text = params.content_changes.into_iter().last()?.text;
            texts.insert(params.text_document.uri.clone(), text.clone());
            Some(Job {
                uri: params.text_document.uri,
                version: Some(params.text_document.version),
                text: Some(text),
            })
        }
        DidSaveTextDocument::METHOD => {
            let params: DidSaveTextDocumentParams =
                serde_json::from_value(notification.params).ok()?;
            let uri = params.text_document.uri;
            let text = match params.text {
                Some(text) => text,
                None => texts.get(&uri).cloned()?,
            };
            texts.insert(uri.clone(), text.clone());
            Some(Job {
                uri,
                version: None,
                text: Some(text),
            })
        }
        DidCloseTextDocument::METHOD => {
            let params: DidCloseTextDocumentParams =
                serde_json::from_value(notification.params).ok()?;
            texts.remove(&params.text_document.uri);
            Some(Job {
                uri: params.text_document.uri,
                version: None,
                text: None,
            })
        }
        _ => None,
    }
}

/// Whether git ignores `rel`; `check` never sees an ignored file.
fn ignored(inputs: &Inputs, repo: &Path, rel: &str) -> Result<bool> {
    let listed = check::git_names(
        inputs,
        repo,
        &[
            "ls-files",
            "-z",
            "--others",
            "--ignored",
            "--exclude-standard",
            "--",
            rel,
        ],
    )?;
    Ok(!listed.is_empty())
}

fn triggers(when_changed: &[String], rel: &str) -> bool {
    diff::glob_set(when_changed).is_ok_and(|set| set.is_match(rel))
}

/// The working tree's changed paths since the merge-base of `HEAD` with the
/// first ref in [`BASES`] that resolves; `None` when none does.
fn changed_since_base(inputs: &Inputs, repo: &Path) -> Option<Vec<String>> {
    let base = BASES.iter().find_map(|base| {
        check::git_paths(inputs, repo, &["merge-base", base, "HEAD"])
            .ok()?
            .into_iter()
            .next()
    })?;
    check::changed_paths(inputs, repo, &base).ok()
}

fn outcome_findings(outcome: Outcome) -> Result<Vec<Located>, String> {
    match outcome {
        Outcome::Clean => Ok(Vec::new()),
        Outcome::Fired(findings) => Ok(findings
            .into_iter()
            .map(|finding| (finding, Range::default(), None))
            .collect()),
        Outcome::CouldNotRun(reason) => Err(reason),
    }
}

/// The findings the gate would still fail on: `apply_baseline` then
/// `exceptions::apply`, as `gate pre-push` runs them.
fn kept(
    resolved: &Resolved,
    repo: &Path,
    baseline: &baseline::Baseline,
    exceptions: &[exceptions::Exception],
    today: jiff::civil::Date,
    located: Vec<Located>,
) -> Vec<Located> {
    if located.is_empty() {
        return located;
    }
    let checked = vec![Checked {
        id: resolved.id.clone(),
        outcome: Outcome::Fired(
            located
                .iter()
                .map(|(finding, _, _)| finding.clone())
                .collect(),
        ),
    }];
    let (checked, _) = gate::apply_baseline(checked, &[resolved], repo, baseline);
    let (checked, _) = exceptions::apply(checked, exceptions, today);
    let survivors = match checked.into_iter().next().map(|item| item.outcome) {
        Some(Outcome::Fired(findings)) => findings,
        _ => return Vec::new(),
    };
    located
        .into_iter()
        .filter(|(finding, _, _)| survivors.contains(finding))
        .collect()
}

/// One diagnostic per finding. A native finding has no position, so each
/// output line that starts with `<rel>:<line>` becomes its own diagnostic at
/// that line; output with no such line becomes one diagnostic on the first line.
fn diagnose(
    resolved: &Resolved,
    rel: &str,
    finding: &Finding,
    range: Range,
    note: Option<&str>,
) -> Vec<Diagnostic> {
    let at_lines: Vec<(Range, &str)> = match &resolved.rule.check {
        Check::Native { .. } => finding
            .message
            .lines()
            .filter_map(|line| located_line(rel, line).map(|range| (range, line)))
            .collect(),
        _ => Vec::new(),
    };
    let pieces = if at_lines.is_empty() {
        vec![(range, finding.message.as_str())]
    } else {
        at_lines
    };
    pieces
        .into_iter()
        .map(|(range, message)| Diagnostic {
            range,
            message: describe(resolved, message, note),
            ..base_diagnostic(resolved)
        })
        .collect()
}

fn base_diagnostic(resolved: &Resolved) -> Diagnostic {
    let dir = proof::rule_dir(&resolved.rule);
    let dir = dunce::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    Diagnostic {
        severity: Some(DiagnosticSeverity::ERROR),
        code: Some(NumberOrString::String(resolved.id.clone())),
        code_description: Url::from_directory_path(&dir)
            .ok()
            .map(|href| CodeDescription { href }),
        source: Some(SOURCE.to_owned()),
        data: Some(json!({ "rule_dir": dir })),
        ..Default::default()
    }
}

/// The finding's message, the rule's fix hint and its description, each once.
fn describe(resolved: &Resolved, message: &str, note: Option<&str>) -> String {
    let mut lines = vec![message.trim()];
    for extra in [note.map(str::trim), Some(resolved.rule.description.trim())]
        .into_iter()
        .flatten()
    {
        if !extra.is_empty() && !lines.contains(&extra) {
            lines.push(extra);
        }
    }
    lines.join("\n")
}

/// The range of `<rel>:<line>[:<column>]` at the start of a tool's output
/// line, with 1-based numbers as compilers and linters print them.
fn located_line(rel: &str, line: &str) -> Option<Range> {
    let rest = line.strip_prefix("./").unwrap_or(line).strip_prefix(rel)?;
    let mut numbers = rest.strip_prefix(':')?.split(':');
    let row: u32 = numbers.next()?.trim().parse().ok()?;
    let column: u32 = numbers
        .next()
        .and_then(|column| column.trim().parse().ok())
        .unwrap_or(1);
    let start = Position::new(row.saturating_sub(1), column.saturating_sub(1));
    Some(Range::new(start, start))
}

/// The LSP position of byte `offset` in `text`: zero-based line and UTF-16 column.
fn position(text: &str, offset: usize) -> Position {
    let before = &text[..offset.min(text.len())];
    let line = before.matches('\n').count();
    let start = before.rfind('\n').map_or(0, |index| index + 1);
    let column = before[start..].encode_utf16().count();
    Position::new(
        u32::try_from(line).unwrap_or(u32::MAX),
        u32::try_from(column).unwrap_or(u32::MAX),
    )
}
