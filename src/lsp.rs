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
    CodeDescription, Diagnostic, DiagnosticSeverity, LogMessageParams, MessageType, NumberOrString,
    Position, Range, SaveOptions, ServerCapabilities, TextDocumentSyncCapability,
    TextDocumentSyncKind, TextDocumentSyncOptions, TextDocumentSyncSaveOptions,
};
use percent_encoding::{utf8_percent_encode, AsciiSet, CONTROLS};
use serde::{Deserialize, Serialize};
use serde_json::json;
use url::Url;

use crate::config;
use crate::engine::Finding;
use crate::ignores;
use crate::live;
use crate::proof;
use crate::registry::Resolved;
use crate::rule::{Check, Mode};

/// Quiet time after the last edit before the rules run.
const DEBOUNCE: Duration = Duration::from_millis(200);
const SOURCE: &str = "oncebitten";
/// Characters `Url` leaves bare in a path and `lsp_types::Uri` refuses.
const BARE: &AsciiSet = &CONTROLS.add(b'[').add(b']').add(b'^').add(b'|');

/// A document to diagnose, or to clear when `text` is `None`.
struct Job {
    uri: Url,
    version: Option<i32>,
    text: Option<String>,
}

/// The fields the server reads from any document notification. `lsp_types::Uri`
/// refuses links some editors send, such as `file:///app/[id].py`, so `uri` is a `Url`.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DocumentParams {
    text_document: Document,
    #[serde(default)]
    content_changes: Vec<Change>,
    text: Option<String>,
}

#[derive(Deserialize)]
struct Document {
    uri: Url,
    version: Option<i32>,
    text: Option<String>,
}

#[derive(Deserialize)]
struct Change {
    text: String,
}

#[derive(Serialize)]
struct PublishParams {
    uri: Url,
    diagnostics: Vec<Diagnostic>,
    #[serde(skip_serializing_if = "Option::is_none")]
    version: Option<i32>,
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

/// The diagnostics for the file at `path` holding `text`: what
/// [`live::scan_file`] finds, one diagnostic per finding, and a warning for
/// each rule that could not run.
pub fn diagnostics(
    vars: &BTreeMap<String, String>,
    path: &Path,
    text: &str,
) -> Result<Vec<Diagnostic>> {
    let Some(scanned) = live::scan_file(vars, path, text, None)? else {
        return Ok(Vec::new());
    };
    let mut diagnostics = Vec::new();
    for result in &scanned.results {
        let resolved = &result.resolved;
        match &result.hits {
            Ok(hits) => diagnostics.extend(hits.iter().flat_map(|hit| {
                let range = hit.span.as_ref().map_or_else(Range::default, |span| {
                    Range::new(position(text, span.start), position(text, span.end))
                });
                diagnose(
                    resolved,
                    &scanned.rel,
                    &hit.finding,
                    range,
                    hit.note.as_deref(),
                )
            })),
            Err(reason) => diagnostics.push(Diagnostic {
                range: Range::default(),
                severity: Some(DiagnosticSeverity::WARNING),
                message: format!("{} could not run: {}", resolved.id, reason),
                ..base_diagnostic(resolved)
            }),
        }
    }
    for note in &scanned.ignores {
        let line = u32::try_from(note.line - 1).unwrap_or(u32::MAX);
        let start = Position::new(line, 0);
        diagnostics.extend(
            ignores::describe(std::slice::from_ref(note))
                .into_iter()
                .map(|message| Diagnostic {
                    range: Range::new(start, start),
                    severity: Some(DiagnosticSeverity::WARNING),
                    source: Some(SOURCE.to_owned()),
                    message,
                    ..Default::default()
                }),
        );
    }
    Ok(diagnostics)
}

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
            let params = PublishParams {
                uri: job.uri,
                diagnostics,
                version: job.version,
            };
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
    let method = notification.method.as_str();
    if !matches!(
        method,
        DidOpenTextDocument::METHOD
            | DidChangeTextDocument::METHOD
            | DidSaveTextDocument::METHOD
            | DidCloseTextDocument::METHOD
    ) {
        return None;
    }
    let params: DocumentParams = serde_json::from_value(notification.params).ok()?;
    let Document { uri, version, text } = params.text_document;
    let text = match method {
        DidOpenTextDocument::METHOD => text?,
        DidChangeTextDocument::METHOD => params.content_changes.into_iter().last()?.text,
        DidSaveTextDocument::METHOD => match params.text {
            Some(text) => text,
            None => texts.get(&uri).cloned()?,
        },
        _ => {
            texts.remove(&uri);
            return Some(Job {
                uri,
                version: None,
                text: None,
            });
        }
    };
    texts.insert(uri.clone(), text.clone());
    Some(Job {
        uri,
        version: version.filter(|_| method != DidSaveTextDocument::METHOD),
        text: Some(text),
    })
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
        severity: Some(match resolved.rule.mode {
            Mode::Warn => DiagnosticSeverity::WARNING,
            Mode::Block | Mode::Steer => DiagnosticSeverity::ERROR,
        }),
        code: Some(NumberOrString::String(resolved.id.clone())),
        code_description: Url::from_directory_path(&dir)
            .ok()
            .and_then(|url| {
                utf8_percent_encode(url.as_str(), BARE)
                    .to_string()
                    .parse()
                    .ok()
            })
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
