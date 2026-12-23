use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde_json::Value;

use crate::config::Host;
use crate::triage::verdict::{self, Answer, Verdict, SCHEMA};

/// Opens the error for a claude result marked `is_error`; claude's own text follows.
pub const CLAUDE_ERROR: &str = "claude reported an error";
const SCHEMA_FILE: &str = "schema.json";
const ANSWER_FILE: &str = "answer.json";
/// The agent name that means "the host's configured default model".
pub const DEFAULT_AGENT: &str = "default";
/// Inline settings for `claude --settings`. `--setting-sources project,local`
/// alone still runs project and local hooks; `disableAllHooks` turns them off.
pub const HOOKS_OFF_SETTINGS: &str = r#"{"disableAllHooks": true}"#;

/// One headless triage call, fully specified. Nothing here runs a process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invocation {
    pub program: String,
    pub args: Vec<String>,
    /// Files to create in the workdir before the call: (path, contents).
    pub files: Vec<(PathBuf, String)>,
    /// The file the host writes its answer to, when it writes one.
    pub answer_file: Option<PathBuf>,
    /// Written to the host's stdin, which is then closed. `None` closes stdin
    /// at once: some hosts block on an open stdin. The prompt goes here, not
    /// in `args`: Rust refuses a multi-line argument to a Windows `.cmd`
    /// wrapper, which is how npm installs hosts.
    pub stdin: Option<String>,
    /// The host may print its answer and keep running; the caller must parse
    /// the output and kill the process.
    pub streaming: bool,
    pub reader: Reader,
}

/// How the answer is read from what the host printed or wrote.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reader {
    ClaudeJson,
    CodexFile,
    OpenCodeJsonl,
}

/// What the runner captured from one call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Captured {
    pub stdout: String,
    /// Contents of `Invocation::answer_file`, if the host wrote it.
    pub answer: Option<String>,
}

/// Builds the command for `host` at `agent` (a model name, or `default`).
/// Hosts without a verified headless JSON call are rejected here.
pub fn invocation(host: Host, agent: &str, prompt: &str, workdir: &Path) -> Result<Invocation> {
    build(host, agent, prompt, workdir, true)
}

/// The same call with the hooks-off flags removed. The hooks-off proof runs it
/// first to show that its sentinels fire when hooks are on.
pub fn control_invocation(
    host: Host,
    agent: &str,
    prompt: &str,
    workdir: &Path,
) -> Result<Invocation> {
    build(host, agent, prompt, workdir, false)
}

fn build(
    host: Host,
    agent: &str,
    prompt: &str,
    workdir: &Path,
    hooks_off: bool,
) -> Result<Invocation> {
    let model = (agent != DEFAULT_AGENT).then_some(agent);
    match host {
        Host::Claude => Ok(claude(model, prompt, hooks_off, SCHEMA)),
        Host::Codex => Ok(codex(model, prompt, workdir, hooks_off)),
        Host::Opencode => Ok(opencode(model, prompt)),
        Host::Pi => bail!(
            "unsupported host `{}`: no verified headless JSON call (see docs/research/spike-triage.md)",
            host.as_str()
        ),
    }
}

/// A hooks-off `claude -p` call with the default model, whose structured
/// output must match `schema`. Read it with [`claude_structured_output`].
pub fn claude_json_invocation(schema: &str, prompt: &str) -> Invocation {
    claude(None, prompt, true, schema)
}

fn claude(model: Option<&str>, prompt: &str, hooks_off: bool, schema: &str) -> Invocation {
    let mut args = strings(&["-p", "--output-format", "json"]);
    if hooks_off {
        args.extend(strings(&["--setting-sources", "project,local"]));
        args.extend(strings(&["--settings", HOOKS_OFF_SETTINGS]));
    }
    args.extend(strings(&[
        "--disable-slash-commands",
        "--tools",
        "",
        "--json-schema",
        schema,
        "--no-session-persistence",
    ]));
    push_model(&mut args, "--model", model);
    Invocation {
        program: "claude".into(),
        args,
        files: Vec::new(),
        answer_file: None,
        stdin: Some(prompt.to_string()),
        streaming: false,
        reader: Reader::ClaudeJson,
    }
}

fn codex(model: Option<&str>, prompt: &str, workdir: &Path, hooks_off: bool) -> Invocation {
    let schema_path = workdir.join(SCHEMA_FILE);
    let answer_path = workdir.join(ANSWER_FILE);
    let mut args = strings(&["exec", "--skip-git-repo-check", "--json", "--ephemeral"]);
    if hooks_off {
        args.extend(strings(&["--disable", "hooks"]));
    }
    args.extend(strings(&["-s", "read-only"]));
    push_model(&mut args, "-m", model);
    args.push("--output-schema".into());
    args.push(path_arg(&schema_path));
    args.push("-o".into());
    args.push(path_arg(&answer_path));
    Invocation {
        program: "codex".into(),
        args,
        files: vec![(schema_path, SCHEMA.to_string())],
        answer_file: Some(answer_path),
        stdin: Some(prompt.to_string()),
        streaming: false,
        reader: Reader::CodexFile,
    }
}

fn opencode(model: Option<&str>, prompt: &str) -> Invocation {
    let mut args = strings(&["run", "--format", "json", "--agent", "plan"]);
    push_model(&mut args, "-m", model);
    Invocation {
        program: "opencode".into(),
        args,
        files: Vec::new(),
        answer_file: None,
        stdin: Some(prompt.to_string()),
        streaming: true,
        reader: Reader::OpenCodeJsonl,
    }
}

/// Reads the verdict from what the call printed or wrote. Anything else is an
/// error, which the caller reports as "could not run".
pub fn verdict_from(inv: &Invocation, captured: &Captured) -> Result<Verdict> {
    answer_from(inv, captured).map(|answer| answer.verdict)
}

/// Reads the verdict and its validated draft from what the call produced.
pub fn answer_from(inv: &Invocation, captured: &Captured) -> Result<Answer> {
    match inv.reader {
        Reader::ClaudeJson => claude_verdict(&captured.stdout),
        Reader::CodexFile => {
            let answer = captured
                .answer
                .as_deref()
                .context("codex wrote no answer file")?;
            verdict::parse_answer(answer)
        }
        Reader::OpenCodeJsonl => opencode_verdict(&captured.stdout),
    }
}

fn claude_verdict(stdout: &str) -> Result<Answer> {
    let structured = claude_structured_output(stdout)?;
    verdict::parse_answer(&structured.to_string())
}

/// The `structured_output` of the result entry claude printed.
pub fn claude_structured_output(stdout: &str) -> Result<Value> {
    let value: Value = serde_json::from_str(stdout).context("claude printed no JSON")?;
    let result = match &value {
        Value::Array(entries) => entries
            .iter()
            .rev()
            .find(|entry| entry["type"] == "result")
            .context("claude printed no result entry")?,
        _ => &value,
    };
    if result["is_error"] == true {
        match result["result"].as_str().map(str::trim) {
            Some(text) if !text.is_empty() => bail!("{CLAUDE_ERROR}: {text}"),
            _ => bail!("{CLAUDE_ERROR} without text"),
        }
    }
    let structured = &result["structured_output"];
    if structured.is_null() {
        bail!("claude result has no structured_output");
    }
    Ok(structured.clone())
}

/// Each text part is tried as a verdict; the first that parses wins.
fn opencode_verdict(stdout: &str) -> Result<Answer> {
    for line in stdout.lines() {
        let Ok(event) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if event["type"] != "text" {
            continue;
        }
        let text = event["part"]["text"]
            .as_str()
            .or_else(|| event["text"].as_str());
        if let Some(text) = text {
            if let Ok(answer) = verdict::parse_answer(&strip_fence(text)) {
                return Ok(answer);
            }
        }
    }
    bail!("opencode printed no verdict")
}

fn strip_fence(text: &str) -> String {
    let trimmed = text.trim();
    let inner = trimmed
        .strip_prefix("```json")
        .or_else(|| trimmed.strip_prefix("```"))
        .unwrap_or(trimmed);
    inner
        .strip_suffix("```")
        .unwrap_or(inner)
        .trim()
        .to_string()
}

fn push_model(args: &mut Vec<String>, flag: &str, model: Option<&str>) {
    if let Some(model) = model {
        args.push(flag.to_string());
        args.push(model.to_string());
    }
}

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_string()).collect()
}

fn path_arg(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}
