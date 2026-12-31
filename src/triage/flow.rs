use std::path::Path;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};

use crate::config::{Host, Triage};
use crate::evidence::{Cluster, CLASS_FAILURE};
use crate::host::is_command_tool;
use crate::signal;
use crate::store::Store;
use crate::triage::code::{self, Code};
use crate::triage::draft::{similar_commands, Engine};
use crate::triage::host::{answer_from, control_invocation, invocation};
use crate::triage::prompt::{
    build_prompt_failures, commands_block, failures_block, messages_block, turns_block,
    AgentMessage, Failure, Occurrence, PromptInput, Turn, MAX_OCCURRENCES, MAX_TURN_ACTIONS,
};
use crate::triage::proof::{prove, requires_proof, workdir_sentinels};
use crate::triage::run::Runner;
use crate::triage::verdict::{Answer, Verdict};

/// Successful calls searched after a failure for a similar command.
const LATER_SUCCESSES: usize = 50;
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(120);

/// The host and agent a triage call uses. `host` picks the host; without it
/// the default target's host. A per-host key wins, else `triage.default` applies
/// when it names that host.
pub fn target(triage: &Triage, host: Option<Host>) -> Result<(Host, String)> {
    let host = host.unwrap_or(triage.default.host);
    let per_host = match host {
        Host::Claude => &triage.claude,
        Host::Codex => &triage.codex,
        Host::Pi => &triage.pi,
        Host::Opencode => &triage.opencode,
    };
    if let Some(target) = per_host {
        return Ok((host, target.agent.clone()));
    }
    if triage.default.host == host {
        return Ok((host, triage.default.agent.clone()));
    }
    bail!(
        "no triage target for host `{}`: set triage.{} or a triage.default for it",
        host.as_str(),
        host.as_str()
    )
}

/// The prompt's view of one evidence cluster.
pub fn prompt_input(cluster: &Cluster) -> PromptInput {
    PromptInput {
        class: cluster.class,
        tool: cluster.tool.clone(),
        pattern: cluster.pattern.clone(),
        sessions: cluster.sessions(),
        occurrences: cluster
            .occurrences
            .iter()
            .map(|o| Occurrence {
                host: o.event.host.clone(),
                ts: o.event.ts,
                signals: o.signals.clone(),
                summary: o.event.summary.clone(),
            })
            .collect(),
    }
}

/// The turn each of a user-correction cluster's prompts answered, for the
/// occurrences the prompt lists. Other classes have no corrected turn.
pub fn corrected_turns(store: &Store, cluster: &Cluster) -> Result<Vec<Turn>> {
    if cluster.class != signal::USER_CORRECTION {
        return Ok(Vec::new());
    }
    cluster
        .occurrences
        .iter()
        .take(MAX_OCCURRENCES)
        .map(|occurrence| {
            let event = &occurrence.event;
            let actions = store
                .turn_before(&event.host, &event.session_id, event.id, MAX_TURN_ACTIONS)?
                .into_iter()
                .map(|action| (action.tool.unwrap_or(action.kind), action.summary))
                .collect();
            Ok(Turn {
                ts: event.ts,
                actions,
            })
        })
        .collect()
}

/// What the agent last said before each prompt of a user-correction cluster,
/// where the store holds it, for the newest `MAX_OCCURRENCES`.
pub fn agent_messages(store: &Store, cluster: &Cluster) -> Result<Vec<AgentMessage>> {
    if cluster.class != signal::USER_CORRECTION {
        return Ok(Vec::new());
    }
    let skipped = cluster.occurrences.len().saturating_sub(MAX_OCCURRENCES);
    let mut messages = Vec::new();
    for occurrence in &cluster.occurrences[skipped..] {
        let ts = occurrence.event.ts;
        if let Some(text) = store.agent_message(occurrence.event.id)? {
            messages.push(AgentMessage { ts, text });
        }
    }
    Ok(messages)
}

/// The error output of a failure cluster's calls, and the next similar command
/// that succeeded after each. Other classes have none, and without
/// `error_output` no call shows its output.
pub fn failed_calls(store: &Store, cluster: &Cluster, error_output: bool) -> Result<Vec<Failure>> {
    if cluster.class != CLASS_FAILURE {
        return Ok(Vec::new());
    }
    let skipped = cluster.occurrences.len().saturating_sub(MAX_OCCURRENCES);
    cluster.occurrences[skipped..]
        .iter()
        .map(|occurrence| {
            let event = &occurrence.event;
            let runs_commands = event.tool.as_deref().is_some_and(is_command_tool);
            let next_success = if runs_commands {
                store
                    .later_successes(event, LATER_SUCCESSES)?
                    .into_iter()
                    .find(|command| similar_commands(&event.summary, command))
            } else {
                None
            };
            Ok(Failure {
                ts: event.ts,
                error: if error_output {
                    store.error_output(event.id)?
                } else {
                    None
                },
                next_success,
            })
        })
        .collect()
}

/// A fresh empty directory, unique per call, removed when dropped.
struct Workdir(tempfile::TempDir);

impl Workdir {
    fn create() -> Result<Self> {
        tempfile::Builder::new()
            .prefix("oncebitten-triage-")
            .tempdir()
            .map(Workdir)
            .context("cannot create triage workdir")
    }

    fn path(&self) -> &Path {
        self.0.path()
    }
}

/// One triage call end to end: prompt, hooks-off proof where the host needs
/// it, the call, and the verdict. Every error means "could not run" or a
/// refused host; the caller exits 2.
pub fn run(
    runner: &dyn Runner,
    host: Host,
    agent: &str,
    input: &PromptInput,
    timeout: Duration,
) -> Result<Verdict> {
    run_answer(runner, host, agent, input, timeout).map(|answer| answer.verdict)
}

/// Asks the host about one cluster. With `send_code`, the prompt carries the
/// changed code of the cluster's sessions, and a draft must quote an added line
/// of it. Without code the prompt and the answer check are today's.
pub fn ask_cluster(
    runner: &dyn Runner,
    host: Host,
    agent: &str,
    store: &Store,
    cluster: &Cluster,
    triage: &Triage,
    timeout: Duration,
) -> Result<Answer> {
    ask_cluster_with_context(
        runner, host, agent, store, cluster, triage, "", false, timeout,
    )
}

/// `ask_cluster` with a context block of existing rules and past rejections, and
/// with the stored error output of failed calls when `error_output` is set.
#[allow(clippy::too_many_arguments)]
pub fn ask_cluster_with_context(
    runner: &dyn Runner,
    host: Host,
    agent: &str,
    store: &Store,
    cluster: &Cluster,
    triage: &Triage,
    context: &str,
    error_output: bool,
    timeout: Duration,
) -> Result<Answer> {
    let code = if triage.send_code {
        code::collect(store, &cluster.occurrences, triage.max_code_bytes)?
    } else {
        Code::default()
    };
    let corrected = corrected_turns(store, cluster)?;
    let turns = turns_block(&corrected);
    let failures = commands_block(&corrected)
        + &messages_block(&agent_messages(store, cluster)?)
        + &failures_block(&failed_calls(store, cluster, error_output)?);
    let answer = run_answer_full(
        runner,
        host,
        agent,
        &prompt_input(cluster),
        context,
        &turns,
        &failures,
        &code,
        timeout,
    )?;
    if let Some(draft) = &answer.draft {
        // Diff and steer fixtures hold paths or a recorded event, not code.
        let holds_code = !matches!(draft.engine, Engine::Diff | Engine::Steer);
        if !code.is_empty() && holds_code && !code.quoted_by(&draft.bad.content) {
            bail!(
                "could not run: the drafted bad fixture quotes no changed lines of the code sent to triage"
            );
        }
    }
    Ok(answer)
}

/// `run`, keeping the rule the host drafted beside its verdict.
pub fn run_answer(
    runner: &dyn Runner,
    host: Host,
    agent: &str,
    input: &PromptInput,
    timeout: Duration,
) -> Result<Answer> {
    run_answer_with_context(runner, host, agent, input, "", timeout)
}

/// `run_answer` with the changed code appended to the prompt.
pub fn run_answer_with_code(
    runner: &dyn Runner,
    host: Host,
    agent: &str,
    input: &PromptInput,
    code: &Code,
    timeout: Duration,
) -> Result<Answer> {
    run_answer_full(runner, host, agent, input, "", "", "", code, timeout)
}

/// `run_answer` with a context block (existing rules, past rejections) placed
/// before the cluster details. An empty `context` adds nothing.
pub fn run_answer_with_context(
    runner: &dyn Runner,
    host: Host,
    agent: &str,
    input: &PromptInput,
    context: &str,
    timeout: Duration,
) -> Result<Answer> {
    run_answer_full(
        runner,
        host,
        agent,
        input,
        context,
        "",
        "",
        &Code::default(),
        timeout,
    )
}

/// `run_answer` with a context block, the corrected turns, the failed calls and the changed code.
#[allow(clippy::too_many_arguments)]
fn run_answer_full(
    runner: &dyn Runner,
    host: Host,
    agent: &str,
    input: &PromptInput,
    context: &str,
    turns: &str,
    failures: &str,
    code: &Code,
    timeout: Duration,
) -> Result<Answer> {
    let workdir = Workdir::create()?;
    let dir = workdir.path();
    let prompt = build_prompt_failures(input, context, turns, failures, &code.diff);
    let triage = invocation(host, agent, &prompt, dir)?;
    let captured = if requires_proof(host) {
        let sentinels = workdir_sentinels(host, dir, &dir.join("markers"));
        let control = control_invocation(host, agent, &prompt, dir)?;
        prove(runner, &control, &triage, dir, timeout, &sentinels).map_err(anyhow::Error::new)?
    } else {
        runner
            .run(&triage, dir, timeout)
            .map_err(|err| anyhow!("{err}"))?
    };
    answer_from(&triage, &captured).context("could not run: host output is not a verdict")
}

#[cfg(test)]
mod workdir_tests {
    use super::Workdir;

    /// Concurrent triage calls in one process must never share a workdir.
    /// A pid-plus-clock name collided on macOS, whose clock ticks in
    /// microseconds.
    #[test]
    fn concurrent_workdirs_are_distinct_and_exist() {
        let dirs: Vec<Workdir> = std::thread::scope(|s| {
            let handles: Vec<_> = (0..64).map(|_| s.spawn(Workdir::create)).collect();
            handles
                .into_iter()
                .map(|h| h.join().unwrap().unwrap())
                .collect()
        });
        let mut paths: Vec<_> = dirs.iter().map(|d| d.path().to_path_buf()).collect();
        assert!(paths.iter().all(|p| p.is_dir()));
        paths.sort();
        paths.dedup();
        assert_eq!(paths.len(), 64);
    }
}
