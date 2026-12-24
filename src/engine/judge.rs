//! The judge engine: a model checks the changed lines against one rubric. A
//! finding counts only when its quote appears on the line it cites.

use std::collections::HashMap;
use std::fmt::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result};
use serde::Deserialize;

use crate::check;
use crate::config::{self, Inputs};
use crate::engine::{decide, diff, Finding, Outcome};
use crate::needs;
use crate::redact::tokens;
use crate::registry::Resolved;
use crate::rule::{Check, Rule};
use crate::sources;
use crate::triage::host::{claude_json_invocation, claude_structured_output};
use crate::triage::run::{ProcessRunner, Runner};

/// Largest rendered changed-line text sent to the model, in bytes.
pub const MAX_INPUT_BYTES: usize = 100_000;
const TIMEOUT: Duration = Duration::from_secs(300);
const CONTEXT_LINES: &str = "-U3";
/// Shortest quote that grounds a finding, in characters; a shorter one matches almost any line.
pub const MIN_QUOTE_CHARS: usize = 3;
const SCHEMA: &str = r#"{"type":"object","additionalProperties":false,"required":["findings"],"properties":{"findings":{"type":"array","items":{"type":"object","additionalProperties":false,"required":["path","line","quote","why"],"properties":{"path":{"type":"string"},"line":{"type":"integer","minimum":1},"quote":{"type":"string"},"why":{"type":"string"}}}}}}"#;

/// The outcome of one judge rule, and how many of its findings were ungrounded.
#[derive(Debug, PartialEq, Eq)]
pub struct Judged {
    pub outcome: Outcome,
    pub dropped: usize,
}

/// A changed file's new-side lines, as the model reads them.
#[derive(Debug, PartialEq, Eq)]
pub struct Source {
    pub path: String,
    pub lines: Vec<NewLine>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct NewLine {
    pub number: usize,
    pub text: String,
    /// False for a context line, which the diff shows but the change did not add.
    pub added: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Answer {
    findings: Vec<Reported>,
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Reported {
    pub path: String,
    pub line: usize,
    pub quote: String,
    pub why: String,
}

/// Runs the judge rule `resolved` on the changed paths between `from` and `to`.
pub fn run(
    inputs: &Inputs,
    repo: &Path,
    from: &str,
    to: &str,
    resolved: &Resolved,
    changed: &[String],
    settings: &config::Judge,
) -> Judged {
    let Check::Judge { files, .. } = &resolved.rule.check else {
        return could_not_run(format!("{} is not a judge rule", resolved.id));
    };
    let missing = needs::unmet_with(resolved, settings);
    if !missing.is_empty() {
        return could_not_run(format!("needs unmet: {}", missing.join("; ")));
    }
    let sources = match collect(inputs, repo, from, to, files, changed) {
        Ok(sources) => sources,
        Err(error) => return could_not_run(format!("{error:#}")),
    };
    let model = resolved.rule.needs.model.as_deref().unwrap_or_default();
    judge_sources(&resolved.rule, model, &sources, settings)
}

/// Asks the backend `model` whether `sources` break `rule`'s rubric, and
/// keeps the grounded findings. No sources is clean without a call.
pub fn judge_sources(
    rule: &Rule,
    model: &str,
    sources: &[Source],
    settings: &config::Judge,
) -> Judged {
    let Check::Judge { rubric, .. } = &rule.check else {
        return could_not_run(format!("{} is not a judge rule", rule.id));
    };
    if sources.is_empty() {
        return judged(Outcome::Clean, 0);
    }
    let sources = &without_tokens(sources);
    let rubric = &tokens(rubric);
    let input = render(sources);
    if input.len() > MAX_INPUT_BYTES {
        return could_not_run(format!(
            "changed lines are {} bytes, over the {MAX_INPUT_BYTES}-byte cap",
            input.len()
        ));
    }
    let answer = match model {
        needs::HS_DECIDE => decide::ask(&settings.decide_url, rubric, sources),
        _ => ask(rubric, &input),
    };
    match answer {
        Ok(reported) => {
            let (findings, dropped) = ground(reported, sources);
            let outcome = if findings.is_empty() {
                Outcome::Clean
            } else {
                Outcome::Fired(findings)
            };
            judged(outcome, dropped)
        }
        Err(error) => could_not_run(format!("{error:#}")),
    }
}

fn judged(outcome: Outcome, dropped: usize) -> Judged {
    Judged { outcome, dropped }
}

fn could_not_run(reason: String) -> Judged {
    judged(Outcome::CouldNotRun(reason), 0)
}

/// The new-side lines of each changed path in scope that has any.
fn collect(
    inputs: &Inputs,
    repo: &Path,
    from: &str,
    to: &str,
    files: &[String],
    changed: &[String],
) -> Result<Vec<Source>> {
    let scope = diff::glob_set(files).map_err(anyhow::Error::msg)?;
    let renamed = rename_sources(inputs, repo, from, to)?;
    let mut sources = Vec::new();
    for path in changed.iter().filter(|path| scope.is_match(path)) {
        let mut args = vec![
            "--literal-pathspecs",
            "diff",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--text",
            "-M",
            CONTEXT_LINES,
            from,
            to,
            "--",
        ];
        // Both sides of a rename must be in the pathspec for git to pair them.
        args.extend(renamed.get(path).map(String::as_str));
        args.push(path);
        let diff = sources::git_bytes(&inputs.vars, repo, &args)?;
        let lines = new_side_lines(&String::from_utf8_lossy(&diff));
        if !lines.is_empty() {
            sources.push(Source {
                path: path.clone(),
                lines,
            });
        }
    }
    Ok(sources)
}

/// Maps each path renamed between `from` and `to` to its old path.
fn rename_sources(
    inputs: &Inputs,
    repo: &Path,
    from: &str,
    to: &str,
) -> Result<HashMap<String, String>> {
    let names = check::git_names(
        inputs,
        repo,
        &["diff", "-z", "--name-status", "-M", from, to],
    )?;
    let mut renamed = HashMap::new();
    let mut tokens = names.into_iter();
    while let Some(status) = tokens.next() {
        if status.starts_with('R') {
            let (Some(old), Some(new)) = (tokens.next(), tokens.next()) else {
                break;
            };
            renamed.insert(new, old);
        } else {
            tokens.next();
        }
    }
    Ok(renamed)
}

/// The new-side lines of every hunk in one file's unified diff.
pub fn new_side_lines(diff: &str) -> Vec<NewLine> {
    let mut lines = Vec::new();
    let mut next = None;
    for line in diff.lines() {
        if let Some(header) = line.strip_prefix("@@") {
            next = new_start(header);
            continue;
        }
        let Some(number) = next else { continue };
        match line.as_bytes().first() {
            Some(b'+') => {
                lines.push(NewLine {
                    number,
                    text: line[1..].to_owned(),
                    added: true,
                });
                next = Some(number + 1);
            }
            // `diff.suppressBlankEmpty` writes an empty context line as "".
            Some(b' ') | None => {
                lines.push(NewLine {
                    number,
                    text: line.get(1..).unwrap_or_default().to_owned(),
                    added: false,
                });
                next = Some(number + 1);
            }
            Some(b'-' | b'\\') => {}
            _ => next = None,
        }
    }
    lines
}

/// The first new-side line number in a hunk header such as ` -1,3 +5,4 @@`.
fn new_start(header: &str) -> Option<usize> {
    header
        .split_whitespace()
        .find_map(|token| token.strip_prefix('+'))?
        .split(',')
        .next()?
        .parse()
        .ok()
}

/// `sources` as they may leave the machine. The findings quote these lines too.
fn without_tokens(sources: &[Source]) -> Vec<Source> {
    let clean = |source: &Source| {
        let texts: Vec<&str> = source.lines.iter().map(|line| line.text.as_str()).collect();
        let text = tokens(&texts.join("\n"));
        let lines = source.lines.iter().zip(text.split('\n'));
        Source {
            path: source.path.clone(),
            lines: lines
                .map(|(line, text)| NewLine {
                    number: line.number,
                    text: text.to_owned(),
                    added: line.added,
                })
                .collect(),
        }
    };
    sources.iter().map(clean).collect()
}

pub fn render(sources: &[Source]) -> String {
    let mut text = String::new();
    for source in sources {
        let _ = writeln!(text, "== {}", source.path);
        for line in &source.lines {
            let tag = if line.added { "" } else { " (context)" };
            let _ = writeln!(text, "{}{tag}: {}", line.number, line.text);
        }
    }
    text
}

fn prompt(rubric: &str, input: &str) -> String {
    format!(
        "Check the changed lines below against this rule:\n{rubric}\n\n\
         Report a finding only for a line without \"(context)\" that breaks the rule. \
         Copy the quote exactly from that line. Answer with JSON only, shaped \
         {{\"findings\":[{{\"path\":\"...\",\"line\":12,\"quote\":\"...\",\"why\":\"...\"}}]}}, \
         or {{\"findings\":[]}} when no line breaks the rule.\n\n\
         Changed lines, with new-side line numbers:\n{input}"
    )
}

/// Sends the rule and the changed lines to the model and parses its findings.
fn ask(rubric: &str, input: &str) -> Result<Vec<Reported>> {
    let invocation = claude_json_invocation(SCHEMA, &prompt(rubric, input));
    let workdir = tempfile::tempdir().context("creating the judge's working directory")?;
    let captured = ProcessRunner
        .run(&invocation, workdir.path(), TIMEOUT)
        .map_err(anyhow::Error::from)?;
    let structured =
        claude_structured_output(&captured.stdout).context("malformed judge output")?;
    let answer: Answer =
        serde_json::from_value(structured).context("malformed judge output: wrong shape")?;
    Ok(answer.findings)
}

/// Keeps the findings whose trimmed quote, at least [`MIN_QUOTE_CHARS`] long, is part of the cited added line.
pub fn ground(reported: Vec<Reported>, sources: &[Source]) -> (Vec<Finding>, usize) {
    let mut kept = Vec::new();
    let mut dropped = 0;
    for finding in reported {
        let quote = finding.quote.trim();
        let cited = sources
            .iter()
            .find(|source| source.path == finding.path)
            .and_then(|source| source.lines.iter().find(|line| line.number == finding.line));
        match cited {
            Some(line)
                if line.added
                    && quote.chars().count() >= MIN_QUOTE_CHARS
                    && line.text.contains(quote) =>
            {
                kept.push(Finding {
                    path: Some(PathBuf::from(&finding.path)),
                    line: Some(finding.line),
                    message: finding.why,
                    text: Some(quote.to_owned()),
                });
            }
            _ => dropped += 1,
        }
    }
    (kept, dropped)
}
