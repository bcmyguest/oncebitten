//! `oncebitten doctor`: read-only checks of an installation and a repository,
//! one line each, with a fix for every warning and failure.

use std::collections::BTreeSet;
use std::fmt;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{anyhow, Result};

use crate::baseline;
use crate::check;
use crate::codex_trust;
use crate::config::{self, Inputs, Loaded, Platform, Runtime};
use crate::engine::native::{self, find_on_path, spawn_path};
use crate::evidence;
use crate::exceptions;
use crate::fires::{self, Refused};
use crate::gate;
use crate::hooks::{self, HookKind, Scope, ALL_HOOK_KINDS};
use crate::host::{Host, ALL_HOSTS};
use crate::learning::{self, State};
use crate::lockfile;
use crate::needs;
use crate::precision;
use crate::proof::Validity;
use crate::redact::redact;
use crate::registry::Resolved;
use crate::rule::{Check, Mode, Status};
use crate::rules::{self, Failure};
use crate::setup::{self, PushStep};
use crate::signal::ALL_SIGNALS;
use crate::stats::plural;
use crate::store::{self, Probe, Store, TriageFailure};

/// The first release with the `pre-push` stage name the gate hook uses.
pub const MIN_PRE_COMMIT: (u64, u64, u64) = (3, 2, 0);
const FAILED_RUNS_SHOWN: usize = 3;
/// What Claude Code answers without a sign-in.
const SIGNED_OUT: &str = "Not logged in";
const SIGN_IN_HINT: &str = "Claude Code gives its hooks no CLAUDE_CODE_OAUTH_TOKEN, so a background run needs the sign-in that `claude` stores with /login";
const PRE_COMMIT: &str = "pre-commit";
const PRE_COMMIT_CONFIG: &str = ".pre-commit-config.yaml";
/// The first prek release with the `pre-push` hook type (prek CHANGELOG, 0.1.5).
pub const MIN_PREK: (u64, u64, u64) = (0, 1, 5);
const PREK: &str = "prek";
const UVX: &str = "uvx";
const PRE_COMMIT_FIX: &str = "install pre-commit 3.2.0 or later (pip install pre-commit; \
     https://pre-commit.com/#install), or prek (uv tool install prek), \
     or run it through uv with uvx prek install --hook-type pre-push \
     (uv: https://docs.astral.sh/uv/getting-started/installation/)";
const GATE_HOOK_IDS: [&str; 3] = [
    "oncebitten-gate",
    "oncebitten-gate-system",
    "oncebitten-gate-python",
];
/// Tokens that precede the program name in `uvx oncebitten` or `cargo run --bin oncebitten`.
const LAUNCHERS: [&str; 4] = ["uvx", "npx", "run", "--bin"];
const OPENSHELL: &str = "openshell";
pub const OPENSHELL_INSTALL: &str =
    "curl -LsSf https://raw.githubusercontent.com/NVIDIA/OpenShell/main/install.sh | sh \
     (https://docs.nvidia.com/openshell/latest/about/installation)";
/// Printed when `sandbox.runtime = "openshell"` and a draft finds no CLI.
pub const OPENSHELL_MISSING: &str = "openshell is not on PATH: sandbox.runtime = \"openshell\", \
     so this rule stays unproven until oncebitten replay runs it in OpenShell; see oncebitten doctor";
const DOCKER: &str = "docker";
/// Install commands for programs oncebitten or its rules run, from each
/// tool's official install page.
const INSTALLERS: &[(&str, &str)] = &[
    (
        "cargo",
        "install Rust with curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh \
         (https://rustup.rs)",
    ),
    (
        "ruff",
        "uv tool install ruff@latest (https://docs.astral.sh/ruff/installation/)",
    ),
    (
        "lint-imports",
        "uv add --dev import-linter (https://import-linter.readthedocs.io/)",
    ),
    (
        DOCKER,
        "install Docker: https://docs.docker.com/get-started/get-docker/",
    ),
    (
        "claude",
        "curl -fsSL https://claude.ai/install.sh | bash (https://code.claude.com/docs/en/setup)",
    ),
    (
        "codex",
        "npm install -g @openai/codex (https://github.com/openai/codex)",
    ),
    (
        "opencode",
        "curl -fsSL https://opencode.ai/v2/install | bash (https://opencode.ai/docs/)",
    ),
    (
        "pi",
        "curl -fsSL https://pi.dev/install.sh | sh \
         (https://github.com/badlogic/pi-mono/tree/main/packages/coding-agent)",
    ),
];
const NO_GATEWAY: &str = "No gateway configured";
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(50);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Ok,
    Warn,
    Fail,
}

impl Level {
    pub fn as_str(self) -> &'static str {
        match self {
            Level::Ok => "ok",
            Level::Warn => "warn",
            Level::Fail => "fail",
        }
    }
}

/// One check's verdict. `fix` is set for every warning and failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub level: Level,
    pub check: String,
    pub message: String,
    pub fix: Option<String>,
}

impl fmt::Display for Line {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:<4}  {}: {}",
            self.level.as_str(),
            self.check,
            self.message
        )?;
        if let Some(fix) = &self.fix {
            write!(f, " (fix: {fix})")?;
        }
        Ok(())
    }
}

fn ok(check: impl Into<String>, message: impl Into<String>) -> Line {
    Line {
        level: Level::Ok,
        check: check.into(),
        message: message.into(),
        fix: None,
    }
}

fn warn(check: impl Into<String>, message: impl Into<String>, fix: impl Into<String>) -> Line {
    Line {
        level: Level::Warn,
        check: check.into(),
        message: message.into(),
        fix: Some(fix.into()),
    }
}

fn fail(check: impl Into<String>, message: impl Into<String>, fix: impl Into<String>) -> Line {
    Line {
        level: Level::Fail,
        check: check.into(),
        message: message.into(),
        fix: Some(fix.into()),
    }
}

/// Exit 1 when any check failed, else 0.
pub fn exit_code(lines: &[Line]) -> i32 {
    i32::from(lines.iter().any(|line| line.level == Level::Fail))
}

/// Runs every check. Reads files and runs `git rev-parse`, `pre-commit --version`,
/// `prek --version`, `openshell status` and `--version` of each user hook's binary;
/// writes and installs nothing.
pub fn run(inputs: &Inputs, gateway: Option<&str>) -> Vec<Line> {
    let mut lines = Vec::new();
    let loaded = match config::load(inputs) {
        Ok(loaded) => {
            lines.push(ok("config", "loads"));
            for warning in &loaded.warnings {
                lines.push(warn("config", warning, "see oncebitten config path"));
            }
            Some(loaded)
        }
        Err(error) => {
            lines.push(fail(
                "config",
                format!("{error:#}"),
                "correct the file named above; oncebitten config path lists them",
            ));
            None
        }
    };
    let config_loads = loaded.is_some();
    let runtime = loaded
        .as_ref()
        .map_or_else(Runtime::default, |l| l.config.sandbox.runtime);
    let repo = config::repo_root(&inputs.cwd);
    lines.push(pre_commit(inputs, repo.as_deref()));
    match &repo {
        Some(repo) => {
            lines.push(pre_commit_config(inputs, repo));
            lines.push(git_push_hook(inputs, repo));
            if config_loads {
                lines.push(lockfile_matches(inputs, repo));
                lines.extend(rules_and_proofs(
                    inputs,
                    repo,
                    &loaded
                        .as_ref()
                        .map(|l| l.config.judge.clone())
                        .unwrap_or_default(),
                    runtime,
                ));
            }
            lines.extend(exception_lines(repo));
            lines.extend(baseline_lines(repo));
        }
        None => lines.push(fail(
            "repository",
            "not inside a git repository",
            "run oncebitten doctor from a git checkout",
        )),
    }
    lines.extend(everywhere(inputs, runtime));
    let project = repo.as_deref().unwrap_or(&inputs.cwd);
    lines.extend(capture_hooks(inputs, project));
    lines.push(evidence_store(inputs));
    lines.extend(refused_calls(inputs));
    lines.push(match (runtime, gateway) {
        (Runtime::Local, None) => ok("replay", "runs on this machine, within limits"),
        _ => openshell(gateway),
    });
    if let Some(loaded) = &loaded {
        lines.push(background_learning(inputs, loaded));
        lines.extend(triage_hosts(loaded));
    }
    lines
}

fn background_learning(inputs: &Inputs, loaded: &Loaded) -> Line {
    let check = "background learning";
    let said = learning::state_at(inputs, loaded)
        .and_then(|state| Ok((state, learning::describe(inputs, loaded, state)?)));
    let (state, text) = match said {
        Ok(said) => said,
        Err(error) => {
            return warn(check, format!("{error:#}"), "see the evidence store line");
        }
    };
    let text = text.replace("\n  ", "; ");
    if state != State::On {
        return ok(check, text);
    }
    if let Some(program) = learning::missing_program(&loaded.config) {
        return warn(check, text, install_hint(program));
    }
    match failed_runs(inputs) {
        Ok(runs) if runs.is_empty() => ok(check, text),
        Ok(runs) => {
            let shown: Vec<String> = runs.iter().map(failed_run).collect();
            let text = format!("{text}; the last runs failed: {}", shown.join("; "));
            warn(check, text, failed_run_hint(&runs))
        }
        Err(error) => warn(check, format!("{error:#}"), "see the evidence store line"),
    }
}

/// Reads what the runs recorded, so it costs no model call. A cluster that expired or was
/// rejected cannot run again, so its failure is history.
fn failed_runs(inputs: &Inputs) -> Result<Vec<TriageFailure>> {
    let path = store::events_db_path_for(&inputs.vars, Platform::current())?;
    if !matches!(store::probe(&path)?, Probe::Current) {
        return Ok(Vec::new());
    }
    let store = Store::open_read_only(&path)?;
    let mut runs = store.failed_triage_runs()?;
    if !runs.is_empty() {
        let clusters = evidence::load(&store)?;
        runs.retain(|run| {
            let mut known = clusters.iter().filter(|one| one.id == run.cluster);
            known.any(|one| one.rejection.is_none())
        });
        runs.truncate(FAILED_RUNS_SHOWN);
    }
    Ok(runs)
}

fn failed_run(run: &TriageFailure) -> String {
    let when = jiff::Timestamp::from_millisecond(run.ts).map_or_else(
        |_| run.ts.to_string(),
        |ts| {
            let local = ts.to_zoned(jiff::tz::TimeZone::system());
            local.strftime("%Y-%m-%d %H:%M").to_string()
        },
    );
    format!(
        "{when} {} {}: {}",
        run.host.as_deref().unwrap_or("unknown host"),
        run.cluster,
        redact(&run.error)
    )
}

fn failed_run_hint(runs: &[TriageFailure]) -> String {
    let name = hooks::command_name();
    let retry: Vec<String> = runs
        .iter()
        .map(|run| format!("{name} triage {}", run.cluster))
        .collect();
    let retry = format!("to try again, in your terminal: {}", retry.join("; "));
    match runs.iter().any(|run| run.error.contains(SIGNED_OUT)) {
        true => format!("{SIGN_IN_HINT}; {retry}"),
        false => retry,
    }
}

/// The hook runner: pre-commit, else prek, else uvx, which runs either. A git
/// hook that calls the gate itself needs none.
fn pre_commit(inputs: &Inputs, repo: Option<&Path>) -> Line {
    let pre_commit = match runner_version(PRE_COMMIT, MIN_PRE_COMMIT, "the pre-push stage name") {
        Ok(version) => return ok(PRE_COMMIT, format!("version {version}")),
        Err(problem) => problem,
    };
    let prek = match runner_version(PREK, MIN_PREK, "the pre-push hook type") {
        Ok(version) => return ok(PRE_COMMIT, format!("prek version {version}")),
        Err(problem) => problem,
    };
    if find_on_path(UVX).is_some() {
        return ok(
            PRE_COMMIT,
            "uvx on PATH; the hook runs as uvx prek or uvx pre-commit",
        );
    }
    if let Some(Ok(PushStep::Present(hook))) =
        repo.map(|repo| setup::plan_push(inputs, repo, false))
    {
        if setup::calls_gate(&hook) {
            return ok(PRE_COMMIT, "not needed: the git hook runs the gate itself");
        }
    }
    fail(
        PRE_COMMIT,
        format!("{pre_commit}; {}; uvx not on PATH", named(PREK, &prek)),
        PRE_COMMIT_FIX,
    )
}

/// `problem` led by `program`: probe errors name it already, version errors do not.
fn named(program: &str, problem: &str) -> String {
    match problem.starts_with(program) {
        true => problem.to_owned(),
        false => format!("{program} {problem}"),
    }
}

/// `program --version` as `X.Y.Z` when at least `min`, else what is wrong.
fn runner_version(program: &str, min: (u64, u64, u64), lacks: &str) -> Result<String, String> {
    let output = probe(program, &["--version"]).map_err(|error| format!("{error:#}"))?;
    let Some(version) = parse_version(&output) else {
        return Err(format!("cannot read a version in `{}`", output.trim()));
    };
    let (major, minor, patch) = version;
    let shown = format!("{major}.{minor}.{patch}");
    if version < min {
        return Err(format!("version {shown} lacks {lacks}"));
    }
    Ok(shown)
}

/// The first `X.Y.Z` in `text`, such as `pre-commit 4.6.0`.
pub fn parse_version(text: &str) -> Option<(u64, u64, u64)> {
    text.split_whitespace().find_map(|word| {
        let mut parts = word.split('.').map(|part| part.parse::<u64>().ok());
        match (parts.next(), parts.next(), parts.next()) {
            (Some(Some(major)), Some(Some(minor)), Some(Some(patch))) => {
                Some((major, minor, patch))
            }
            _ => None,
        }
    })
}

fn pre_commit_config(inputs: &Inputs, repo: &Path) -> Line {
    let check = "gate config";
    let fix = "run oncebitten setup, or add the oncebitten-gate hook to .pre-commit-config.yaml (docs/gate.md), \
               then run pre-commit install --hook-type pre-push \
               (with prek: prek install --hook-type pre-push)";
    if let Ok(PushStep::Present(hook)) = setup::plan_push(inputs, repo, false) {
        if setup::calls_gate(&hook) {
            return ok(check, "not needed: the git hook runs the gate itself");
        }
    }
    let path = repo.join(PRE_COMMIT_CONFIG);
    let Ok(text) = std::fs::read_to_string(&path) else {
        return fail(check, format!("no {PRE_COMMIT_CONFIG}"), fix);
    };
    match gate_hook(&text) {
        Some(id) => ok(check, format!("{id} in {PRE_COMMIT_CONFIG}")),
        None => fail(
            check,
            format!(
                "{PRE_COMMIT_CONFIG} lists none of oncebitten-gate, oncebitten-gate-system \
                 or oncebitten-gate-python, and no hook whose entry runs oncebitten gate"
            ),
            fix,
        ),
    }
}

/// Warns rather than fails: a CI checkout has no git hook, and `gate pr` is the guarantee.
fn git_push_hook(inputs: &Inputs, repo: &Path) -> Line {
    let check = "git pre-push";
    match setup::plan_push(inputs, repo, false) {
        Ok(PushStep::Present(path)) => ok(
            check,
            format!("{} runs prek, pre-commit or the gate", path.display()),
        ),
        Ok(PushStep::Run(command)) => warn(check, setup::PUSH_UNCHECKED, command.join(" ")),
        Ok(PushStep::Write { .. }) => warn(check, setup::PUSH_UNCHECKED, "oncebitten setup"),
        Ok(PushStep::Manual(hook)) => {
            warn(check, setup::PUSH_UNCHECKED, setup::push_by_hand(&hook))
        }
        Ok(PushStep::Failed(command)) => warn(check, setup::PUSH_UNCHECKED, command),
        Err(error) => warn(check, format!("{error:#}"), "run oncebitten doctor again"),
    }
}

/// The oncebitten gate hook id a `.pre-commit-config.yaml` lists, read as
/// text: the file is YAML, and this needs one `id:` line, not a YAML parser.
pub fn gate_hook_id(text: &str) -> Option<&'static str> {
    text.lines().find_map(|line| {
        let line = line.split('#').next().unwrap_or_default().trim();
        let value = line
            .trim_start_matches('-')
            .trim_start()
            .strip_prefix("id:")?;
        let value = value.trim().trim_matches(|c| c == '"' || c == '\'');
        GATE_HOOK_IDS.into_iter().find(|id| *id == value)
    })
}

/// The id of the hook that runs the gate: a published id, or a hook whose
/// `entry:` runs `oncebitten gate` (a local hook, `cargo run -- gate`, `uvx`).
/// Read as text, as `gate_hook_id` is: no YAML crate is a dependency.
pub fn gate_hook(text: &str) -> Option<String> {
    if let Some(id) = gate_hook_id(text) {
        return Some(id.to_string());
    }
    let mut current = "local hook".to_string();
    for line in text.lines() {
        let line = line.split(" #").next().unwrap_or_default().trim();
        let line = line.trim_start_matches('-').trim_start();
        if let Some(id) = line.strip_prefix("id:") {
            current = unquote(id).to_string();
        } else if let Some(entry) = line.strip_prefix("entry:") {
            if entry_runs_gate(unquote(entry)) {
                return Some(current);
            }
        }
    }
    None
}

fn unquote(value: &str) -> &str {
    value.trim().trim_matches(|c| c == '"' || c == '\'')
}

/// True when the command runs the `oncebitten` program (first token, or after a
/// launcher such as `uvx` or `--bin`) and its next argument, past any `--`, is `gate`.
fn entry_runs_gate(entry: &str) -> bool {
    let tokens: Vec<&str> = entry.split_whitespace().collect();
    tokens.iter().enumerate().any(|(i, token)| {
        let name = token.rsplit(['/', '\\']).next().unwrap_or_default();
        let name = name.strip_suffix(".exe").unwrap_or(name);
        let launched = i == 0 || LAUNCHERS.contains(&tokens[i - 1]);
        name == "oncebitten"
            && launched
            && tokens[i + 1..]
                .iter()
                .find(|next| **next != "--")
                .is_some_and(|next| *next == "gate")
    })
}

fn lockfile_matches(inputs: &Inputs, repo: &Path) -> Line {
    let check = "rules.lock";
    let sync = "run oncebitten rules sync and commit .oncebitten/rules.lock";
    let path = lockfile::path(repo);
    if !path.exists() {
        return warn(check, "missing; only gate pr, the CI check, needs it", sync);
    }
    let result = config::load(inputs).and_then(|loaded| {
        let lock = lockfile::read(repo)?;
        rules::pair_locked(&loaded.config.rules.sources, &lock).map(|pinned| pinned.len())
    });
    match result {
        Ok(count) => ok(check, format!("pins all {count} configured source(s)")),
        Err(error) => fail(check, format!("{error:#}"), sync),
    }
}

/// How many active rules block, warn and remind: `: 1 blocks, 2 reminds`.
fn effects(active: &[&Resolved]) -> String {
    let mut counts = std::collections::BTreeMap::new();
    for entry in active {
        *counts.entry(entry.rule.effect()).or_insert(0) += 1;
    }
    let parts: Vec<String> = counts
        .iter()
        .map(|(effect, count)| format!("{count} {}", effect.as_str()))
        .collect();
    match parts.is_empty() {
        true => String::new(),
        false => format!(": {}", parts.join(", ")),
    }
}

/// Whether the rule refuses a push when it cannot run.
fn stops_pushes(entry: &Resolved) -> bool {
    entry.rule.mode == Mode::Block && check::runs(entry, false)
}

fn rules_and_proofs(
    inputs: &Inputs,
    repo: &Path,
    judge: &config::Judge,
    runtime: Runtime,
) -> Vec<Line> {
    let resolved = match rules::load(inputs, false) {
        Ok(resolved) => resolved,
        Err(Failure::Invalid(errors)) => {
            return errors
                .iter()
                .map(|error| {
                    fail(
                        "rules",
                        format!("{error:#}"),
                        "correct the rule; oncebitten rules validate lists every error",
                    )
                })
                .collect();
        }
        Err(Failure::CouldNotRun(error)) => {
            return vec![fail(
                "rules",
                format!("{error:#}"),
                "run oncebitten rules sync",
            )]
        }
    };
    let active: Vec<_> = resolved
        .iter()
        .filter(|entry| entry.rule.status == Status::Active)
        .collect();
    let mut lines = vec![ok(
        "rules",
        format!(
            "{} rule(s) validate, {} active{}",
            resolved.len(),
            active.len(),
            effects(&active)
        ),
    )];
    let mut programs: Vec<(&str, &Resolved)> = Vec::new();
    let mut replay_needed = false;
    for entry in active {
        if !entry.rule.needs.is_empty() {
            lines.push(needs_line(entry, judge));
        }
        if matches!(entry.rule.check, Check::Judge { .. }) {
            lines.push(precision_line(entry, judge));
        }
        if let Check::Native { command } = &entry.rule.check {
            if let Some(program) = command.first() {
                match programs.iter_mut().find(|(seen, _)| seen == program) {
                    Some((_, first)) if stops_pushes(entry) && !stops_pushes(first) => {
                        *first = entry;
                    }
                    Some(_) => {}
                    None => programs.push((program, entry)),
                }
            }
        }
        if !gate::needs_proof(&entry.rule.check) {
            continue;
        }
        let check = format!("proof {}", entry.id);
        let fix = format!("run oncebitten replay {} and commit proof.json", entry.id);
        let validity = gate::proof_validity(entry, runtime);
        replay_needed |= validity != Validity::Valid;
        match validity {
            Validity::Valid => lines.push(ok(check, "valid")),
            invalid if gate::proved(std::slice::from_ref(entry)).len() == 1 => {
                lines.push(fail(check, gate::describe(&entry.id, &invalid), fix))
            }
            invalid => lines.push(warn(check, gate::describe(&entry.id, &invalid), fix)),
        }
    }
    for (program, entry) in programs {
        // A path such as ./scripts/lint lives in the repository, not on PATH.
        if program.contains(['/', '\\']) {
            continue;
        }
        let why = format!("rule {} runs it", entry.id);
        lines.push(match native::find_program(program, repo) {
            Ok(found) => {
                let place = match found.strip_prefix(repo) {
                    Ok(inside) => inside.display().to_string(),
                    Err(_) => "on PATH".to_owned(),
                };
                ok(program, format!("{place}; {why}"))
            }
            Err(missing) if stops_pushes(entry) => fail(
                program,
                format!("{missing}; {why}, and refuses the push"),
                check::way_out(inputs, repo, entry),
            ),
            Err(missing) => warn(program, format!("{missing}; {why}"), install_hint(program)),
        });
    }
    if replay_needed && runtime == Runtime::Openshell {
        lines.push(tool(DOCKER, "replay builds its sandbox image with it"));
    }
    lines
}

/// The person's own rules for every directory; no line when there are none.
fn everywhere(inputs: &Inputs, runtime: Runtime) -> Vec<Line> {
    let check = "rules everywhere";
    let (rules, errors) = rules::everywhere(&inputs.vars);
    let mut lines: Vec<Line> = errors
        .iter()
        .map(|error| fail(check, format!("{error:#}"), "correct or delete that rule"))
        .collect();
    let folder = rules
        .first()
        .and_then(|entry| entry.rule.file.ancestors().nth(2));
    let Some(folder) = folder else {
        return lines;
    };
    let active: Vec<_> = rules
        .iter()
        .filter(|entry| entry.rule.status == Status::Active)
        .collect();
    lines.push(ok(
        check,
        format!(
            "{} active{}; in {}",
            active.len(),
            effects(&active),
            folder.display()
        ),
    ));
    for entry in active {
        match gate::proof_validity(entry, runtime) {
            Validity::Valid => {}
            invalid => lines.push(warn(
                format!("proof {}", entry.id),
                gate::describe(&entry.id, &invalid),
                format!("run oncebitten replay {}", entry.id),
            )),
        }
    }
    lines
}

/// `ok` when the rule's `[needs]` are met, else `warn`. Pre-push and check skip
/// such a rule; `gate pr` runs it and exits 2 while a need is unmet.
fn needs_line(entry: &Resolved, judge: &config::Judge) -> Line {
    let check = format!("needs {}", entry.id);
    let missing = needs::unmet_with(entry, judge);
    if missing.is_empty() {
        return ok(
            check,
            format!("met: {}", needs::describe(&entry.rule.needs)),
        );
    }
    warn(
        check,
        format!("not met: {}", missing.join("; ")),
        "make the missing tool or host available; pre-push and check skip this rule meanwhile",
    )
}

/// `ok` when the judge rule's precision gate passes, else `warn`: `gate pr` skips it meanwhile.
fn precision_line(entry: &Resolved, judge: &config::Judge) -> Line {
    let check = format!("precision {}", entry.id);
    match precision::inactive_reason(&entry.rule, judge) {
        None => ok(check, "gate passes"),
        Some(reason) => warn(
            check,
            reason,
            "gate pr skips this rule until the gate passes",
        ),
    }
}

/// `ok` when `program` is on PATH, else `warn` with its install command.
/// Doctor only reports; it never installs.
fn tool(program: &str, why: &str) -> Line {
    if find_on_path(program).is_some() {
        return ok(program, format!("on PATH; {why}"));
    }
    warn(
        program,
        format!("not on PATH; {why}"),
        install_hint(program),
    )
}

pub fn install_hint(program: &str) -> String {
    INSTALLERS
        .iter()
        .find(|(name, _)| *name == program)
        .map_or_else(
            || format!("install {program} and put it on PATH"),
            |(_, hint)| (*hint).to_owned(),
        )
}

/// One line per triage host the configuration names; the built-in default
/// target counts only when a layer sets it.
fn triage_hosts(loaded: &config::Loaded) -> Vec<Line> {
    let triage = &loaded.config.triage;
    let explicit_default = loaded
        .origins
        .get("triage.default")
        .is_some_and(|origin| *origin != config::Origin::Default);
    let mut hosts = Vec::new();
    if explicit_default {
        hosts.push(triage.default.host);
    }
    for target in [&triage.claude, &triage.codex, &triage.pi, &triage.opencode]
        .into_iter()
        .flatten()
    {
        if !hosts.contains(&target.host) {
            hosts.push(target.host);
        }
    }
    hosts
        .into_iter()
        .map(|host| {
            let program = host.as_str();
            let check = format!("triage {program}");
            if find_on_path(program).is_some() {
                return ok(check, format!("{program} on PATH"));
            }
            warn(
                check,
                format!("{program} not on PATH; triage runs it"),
                install_hint(program),
            )
        })
        .collect()
}

/// One warning per baseline entry the gate ignores; nothing when there are none.
fn baseline_lines(repo: &Path) -> Vec<Line> {
    let check = "baseline";
    match baseline::read_all(repo, false) {
        Ok(found) => baseline::ignored(&found)
            .map(|entry| {
                warn(
                    check,
                    format!("entry for {} is ignored", entry.rule),
                    format!("delete it; {}", baseline::NATIVE_HINT),
                )
            })
            .collect(),
        Err(error) => vec![fail(
            check,
            format!("{error:#}"),
            "correct the baseline file or run oncebitten baseline update",
        )],
    }
}

fn exception_lines(repo: &Path) -> Vec<Line> {
    let check = "exceptions";
    let found = match exceptions::read(repo) {
        Ok(found) => found,
        Err(error) => {
            return vec![fail(
                check,
                format!("{error:#}"),
                "correct .oncebitten/exceptions.toml; see docs/lifecycle.md",
            )]
        }
    };
    let today = exceptions::today();
    let expired: Vec<_> = found.iter().filter(|e| !e.is_live(today)).collect();
    if expired.is_empty() {
        return vec![ok(check, format!("{} live", found.len()))];
    }
    expired
        .into_iter()
        .map(|exception| {
            warn(
                check,
                format!("expired: {}", exceptions::describe(exception)),
                "fix the violations and delete the entry, or set a later expires",
            )
        })
        .collect()
}

fn capture_hooks(inputs: &Inputs, project: &Path) -> Vec<Line> {
    let Some(home) = config::home_dir(&inputs.vars, Platform::current()) else {
        return vec![warn(
            "capture",
            "no absolute home directory in HOME, USERPROFILE or HOMEDRIVE+HOMEPATH",
            "set HOME",
        )];
    };
    let mut lines = Vec::new();
    for host in ALL_HOSTS {
        if !setup::host_detected(host, &home) {
            lines.push(ok(format!("capture {}", host.name()), "not installed"));
            continue;
        }
        let plugin = setup::plugin_installed(host, &home, project, &inputs.vars);
        lines.push(host_hook(
            inputs,
            HookKind::Capture,
            host,
            &home,
            project,
            plugin,
        ));
        lines.push(host_hook(
            inputs,
            HookKind::PostEdit,
            host,
            &home,
            project,
            plugin,
        ));
        lines.extend(duplicate_hooks(inputs, host, &home, project, plugin));
        lines.extend(hook_versions(inputs, host, &home, project, plugin));
        if host == Host::Codex {
            lines.extend(codex_trust_line(inputs, &home, project, plugin));
        }
        lines.push(host_signals(host));
    }
    lines
}

/// Warns when Codex skips oncebitten's hooks; nothing when none is installed.
fn codex_trust_line(inputs: &Inputs, home: &Path, project: &Path, plugin: bool) -> Option<Line> {
    let check = "hook trust codex";
    let config = setup::codex_config(home, &inputs.vars);
    if plugin && !codex_trust::plugin_trusted(&config, setup::PLUGIN_ID_PREFIX) {
        return Some(warn(
            check,
            "Codex skips the plugin's hooks: not trusted yet, so no rule acts in Codex",
            codex_trust::FIX,
        ));
    }
    let skipped = setup::codex_skips(home, project, &inputs.vars);
    if !skipped.is_empty() {
        let which = codex_trust::describe(&skipped);
        return Some(warn(
            check,
            format!("Codex skips {which}"),
            codex_trust::FIX,
        ));
    }
    let installed = ALL_HOOK_KINDS
        .into_iter()
        .any(|kind| !installed_hooks(inputs, kind, Host::Codex, home, project).is_empty());
    (plugin || installed).then(|| ok(check, "Codex runs the oncebitten hooks"))
}

/// Fails when `host` runs a hook from more than one place, once per event each.
fn duplicate_hooks(
    inputs: &Inputs,
    host: Host,
    home: &Path,
    project: &Path,
    plugin: bool,
) -> Option<Line> {
    let mut twice: Vec<(String, Vec<&str>)> = Vec::new();
    let mut installed = Vec::new();
    for kind in ALL_HOOK_KINDS {
        let mut places = Vec::new();
        if plugin && setup::plugin_kinds(host).contains(&kind) {
            places.push("the plugin".to_owned());
        }
        for (scope, path) in installed_hooks(inputs, kind, host, home, project) {
            let place = path.display().to_string();
            if !places.contains(&place) {
                places.push(place.clone());
                installed.push((scope, kind.name(), place, places.len() > 1));
            }
        }
        if places.len() > 1 {
            let places = places.join(" and ");
            match twice.iter_mut().find(|(seen, _)| *seen == places) {
                Some((_, kinds)) => kinds.push(kind.name()),
                None => twice.push((places, vec![kind.name()])),
            }
        }
    }
    let (scope, _, file, _) = installed.iter().find(|(.., extra)| *extra)?;
    let here = || installed.iter().filter(|(at, ..)| at == scope);
    // `hooks uninstall` removes every kind, also one that runs only from this file.
    let fix = if here().all(|(.., extra)| *extra) {
        let scope = match scope {
            Scope::User => "user",
            Scope::Project => "project",
        };
        format!(
            "oncebitten hooks uninstall --host {} --scope {scope}",
            host.name()
        )
    } else {
        let extra: Vec<&str> = here()
            .filter(|(.., extra)| *extra)
            .map(|(_, kind, ..)| *kind)
            .collect();
        format!(
            "remove the oncebitten {} hook from {file}",
            extra.join(", ")
        )
    };
    let runs: Vec<String> = twice
        .iter()
        .map(|(places, kinds)| format!("{} runs from {places}", kinds.join(", ")))
        .collect();
    Some(fail(
        format!("hooks {}", host.name()),
        format!("{}, so every event runs it more than once", runs.join("; ")),
        fix,
    ))
}

/// The files that hold oncebitten's `kind` hook; `host_hook` reports the unreadable ones.
fn installed_hooks(
    inputs: &Inputs,
    kind: HookKind,
    host: Host,
    home: &Path,
    project: &Path,
) -> Vec<(Scope, PathBuf)> {
    [Scope::User, Scope::Project]
        .into_iter()
        .filter_map(|scope| {
            let path =
                hooks::hook_target(kind, host, scope, home, project, &inputs.vars).ok()??;
            hooks::has_hook(kind, host, &path)
                .unwrap_or(false)
                .then_some((scope, path))
        })
        .collect()
}

/// Warns for each hook that runs an oncebitten older than this one, or none at all.
fn hook_versions(
    inputs: &Inputs,
    host: Host,
    home: &Path,
    project: &Path,
    plugin: bool,
) -> Vec<Line> {
    let check = format!("hook version {}", host.name());
    let own = env!("CARGO_PKG_VERSION");
    let behind = |version: &str| {
        parse_version(version)
            .zip(parse_version(own))
            .is_some_and(|(theirs, ours)| theirs < ours)
    };
    let mut lines = Vec::new();
    if plugin && host == Host::Claude {
        if let Some((id, version)) = setup::claude_plugin_version(home, project, &inputs.vars) {
            if behind(&version) {
                lines.push(warn(
                    &check,
                    format!("the plugin is {version}; this command is {own}"),
                    format!("claude plugin update {id}"),
                ));
            }
        }
    }
    let mut seen = BTreeSet::new();
    for kind in ALL_HOOK_KINDS {
        // `duplicate_hooks` reports a file beside the plugin.
        if plugin && setup::plugin_kinds(host).contains(&kind) {
            continue;
        }
        for (scope, path) in installed_hooks(inputs, kind, host, home, project) {
            // A project hook runs what is on PATH.
            if scope == Scope::Project {
                continue;
            }
            let Ok(Some(program)) = hooks::hook_program(kind, host, &path) else {
                continue;
            };
            if !seen.insert(program.clone()) {
                continue;
            }
            let problem = match probe(&program, &["--version"]) {
                Ok(output) if behind(&output) => {
                    format!("runs {}; this command is {own}", output.trim())
                }
                Ok(_) => continue,
                Err(error) => format!("does not run: {error:#}"),
            };
            lines.push(warn(
                &check,
                format!("the {} hook in {} {problem}", kind.name(), path.display()),
                format!(
                    "oncebitten hooks install --host {} --scope user",
                    host.name()
                ),
            ));
        }
    }
    lines
}

/// The signals a host can produce, from `Host::capabilities`; the rest need
/// events the host never reports.
fn host_signals(host: Host) -> Line {
    let can = host.capabilities().signals();
    let cannot: Vec<&str> = ALL_SIGNALS
        .into_iter()
        .filter(|signal| !can.contains(signal))
        .collect();
    let mut message = format!("produces {}", can.join(", "));
    if !cannot.is_empty() {
        message.push_str(&format!("; cannot produce {}", cannot.join(", ")));
    }
    ok(format!("signals {}", host.name()), message)
}

/// Whether a found host runs oncebitten's `kind` hook: from its plugin, or
/// from `hooks install` at user or project scope.
fn host_hook(
    inputs: &Inputs,
    kind: HookKind,
    host: Host,
    home: &Path,
    project: &Path,
    plugin: bool,
) -> Line {
    let check = format!("{} {}", kind.name(), host.name());
    if plugin && setup::plugin_kinds(host).contains(&kind) {
        return ok(check, "the oncebitten plugin runs it");
    }
    let fix = format!(
        "oncebitten hooks install --host {} --scope user",
        host.name()
    );
    let mut errors = Vec::new();
    for scope in [Scope::User, Scope::Project] {
        match hooks::hook_target(kind, host, scope, home, project, &inputs.vars) {
            Ok(None) => {
                let why = hooks::post_edit_limits(host).unwrap_or("no such hook on this host");
                return ok(check, format!("unsupported: {why}"));
            }
            Ok(Some(path)) => match hooks::has_hook(kind, host, &path) {
                Ok(true) => {
                    if kind == HookKind::PostEdit && !hooks::sees_shell(host, &path).unwrap_or(true)
                    {
                        let scope = match scope {
                            Scope::User => "user",
                            Scope::Project => "project",
                        };
                        return warn(
                            check,
                            format!(
                                "the hook in {} is from an older version and does not run after a shell command",
                                path.display()
                            ),
                            format!(
                                "oncebitten hooks install --host {} --scope {scope}",
                                host.name()
                            ),
                        );
                    }
                    return ok(check, format!("hook in {}", path.display()));
                }
                Ok(false) => {}
                Err(error) => errors.push(format!("{error:#}")),
            },
            Err(error) => errors.push(format!("{error:#}")),
        }
    }
    match errors.is_empty() {
        true => warn(
            check,
            format!("host found, {} hook not installed", kind.name()),
            fix,
        ),
        false => warn(check, errors.join("; "), fix),
    }
}

fn evidence_store(inputs: &Inputs) -> Line {
    let check = "evidence store";
    let path = match store::events_db_path_for(&inputs.vars, Platform::current()) {
        Ok(path) => path,
        Err(error) => return fail(check, format!("{error:#}"), "set XDG_DATA_HOME or HOME"),
    };
    let shown = path.display();
    match store::probe(&path) {
        Ok(Probe::Current | Probe::Older(_)) if store::readable_by_others(&path) => warn(
            check,
            format!("other accounts can read {shown}"),
            format!("the next capture makes it private; if this stays, chmod 600 {shown}"),
        ),
        Ok(Probe::Current) => ok(check, format!("opens: {shown}")),
        Ok(Probe::Missing) => ok(check, format!("empty; the first capture creates {shown}")),
        Ok(Probe::Older(version)) => ok(
            check,
            format!("schema {version} at {shown}; the next capture upgrades it"),
        ),
        Ok(Probe::Newer(version)) => fail(
            check,
            format!("schema {version} at {shown} comes from a newer oncebitten"),
            "upgrade oncebitten",
        ),
        Err(error) => fail(
            check,
            format!("{error:#}"),
            format!("move {shown} aside; capture starts a new store"),
        ),
    }
}

/// Points to the refused calls, so that a person judges them. `None` without a
/// store or a repository, which other lines report.
fn refused_calls(inputs: &Inputs) -> Option<Line> {
    let check = "refused calls";
    config::repo_root(&inputs.cwd)?;
    let path = store::events_db_path_for(&inputs.vars, Platform::current()).ok()?;
    if !matches!(store::probe(&path), Ok(Probe::Current)) {
        return None;
    }
    let rules = Store::open_read_only(&path)
        .and_then(|store| fires::here(&store, inputs, None))
        .ok()?;
    let refused: Vec<Refused> = rules.into_iter().filter_map(|rule| rule.refused).collect();
    let days = refused.first()?.days;
    let window = format!("in the last {}", plural(days as usize, "day"));
    let calls: usize = refused.iter().map(|refused| refused.count).sum();
    let rules = refused.iter().filter(|refused| refused.count > 0).count();
    Some(ok(
        check,
        match calls {
            0 => format!("none recorded here {window}"),
            _ => format!(
                "{calls} by {} here {window}; judge whether they were right: {} stats",
                plural(rules, "rule"),
                hooks::command_name()
            ),
        },
    ))
}

/// The stderr line for a draft that needs OpenShell: a PATH lookup, no process.
pub fn openshell_notice(needs_sandbox: bool, on_path: bool) -> Option<&'static str> {
    (needs_sandbox && !on_path).then_some(OPENSHELL_MISSING)
}

/// Whether the OpenShell CLI is on `PATH`.
pub fn openshell_on_path() -> bool {
    find_on_path(OPENSHELL).is_some()
}

fn openshell(gateway: Option<&str>) -> Line {
    let check = "openshell";
    let install = if cfg!(windows) {
        format!(
            "OpenShell runs on Windows only inside WSL 2: install WSL 2, then OpenShell \
             ({OPENSHELL_INSTALL}) and oncebitten inside it (docs/rules.md#replay)"
        )
    } else {
        format!(
            "install the OpenShell CLI: {OPENSHELL_INSTALL}; see docs/rules.md#replay; \
             or set sandbox.runtime = \"local\" to replay without it"
        )
    };
    if find_on_path(OPENSHELL).is_none() {
        return warn(check, "not on PATH; replay needs it", install);
    }
    let mut args = Vec::new();
    if let Some(endpoint) = gateway {
        args.extend(["--gateway-endpoint", endpoint]);
    }
    args.push("status");
    match probe(OPENSHELL, &args) {
        // `openshell status` exits 0 when no gateway is configured.
        Ok(out) if out.contains(NO_GATEWAY) => warn(
            check,
            "no gateway configured; replay fails with No active gateway",
            "register one with openshell gateway add <endpoint>, or pass --gateway <endpoint>",
        ),
        Ok(_) => ok(check, "gateway reachable"),
        Err(error) => warn(
            check,
            format!("gateway unreachable: {error:#}"),
            "run openshell doctor to diagnose the gateway, or pass --gateway <endpoint>",
        ),
    }
}

/// Runs `program args` with a deadline and returns its stdout. A missing
/// program, a non-zero exit or a timeout is an error.
fn probe(program: &str, args: &[&str]) -> Result<String> {
    let mut child = Command::new(spawn_path(program))
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| anyhow!("{program}: {error}"))?;
    let deadline = Instant::now() + PROBE_TIMEOUT;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(anyhow!(
                "{program} gave no answer in {}s",
                PROBE_TIMEOUT.as_secs()
            ));
        }
        std::thread::sleep(POLL);
    };
    let mut stdout = String::new();
    let mut stderr = String::new();
    if let Some(mut pipe) = child.stdout.take() {
        pipe.read_to_string(&mut stdout)?;
    }
    if let Some(mut pipe) = child.stderr.take() {
        pipe.read_to_string(&mut stderr)?;
    }
    if !status.success() {
        let detail = stderr
            .lines()
            .chain(stdout.lines())
            .find(|l| !l.trim().is_empty());
        return Err(anyhow!(
            "{program} {} exited with {status}{}",
            args.join(" "),
            detail
                .map(|d| format!(": {}", d.trim()))
                .unwrap_or_default()
        ));
    }
    Ok(stdout)
}
