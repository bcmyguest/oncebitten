use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};

use crate::config;
use crate::host::{self, Host};
use crate::signal;
use crate::store::{self, Store};

const HISTORY_LIMIT: usize = 500;
pub const DAY_MS: i64 = 24 * 60 * 60 * 1000;
const TRIAGE_ENV: &str = "ONCEBITTEN_TRIAGE";
/// Set by a launcher to say who writes this session's prompts: `agent` for
/// every prompt, `agent-brief` for the session's first prompt only.
pub const PROMPT_SOURCE_ENV: &str = "ONCEBITTEN_PROMPT_SOURCE";
/// Windows process creation flags that free the triage child from the hook's
/// console and Ctrl+C group.
#[cfg(windows)]
const DETACHED_PROCESS: u32 = 0x0000_0008;
#[cfg(windows)]
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

pub fn run(host: &str, payload: &str, db: &Path, ts: i64) -> Result<Option<i64>> {
    run_with(host, payload, db, ts, signal::DEFAULT_CORRECTION_LEXICON)
}

pub fn run_with<P: AsRef<str>>(
    host: &str,
    payload: &str,
    db: &Path,
    ts: i64,
    lexicon: &[P],
) -> Result<Option<i64>> {
    record(
        host,
        payload,
        db,
        ts,
        lexicon,
        &[],
        None,
        &Provenance::default(),
    )
}

/// Who wrote a session's prompts, as far as capture can tell. A relayed or
/// agent-written prompt is never a user correction.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Provenance {
    /// Prompt prefixes that mark a relayed frame.
    pub relay_markers: Vec<String>,
    /// Line prefixes that mark a person's message inside a relayed frame.
    pub person_markers: Vec<String>,
    /// Every prompt in this process comes from an agent.
    pub agent_prompts: bool,
    /// The session's first prompt comes from an agent: a task brief.
    pub agent_brief: bool,
}

impl Provenance {
    /// From `capture.relayed_prompt_markers`, `capture.person_markers` and `ONCEBITTEN_PROMPT_SOURCE`.
    pub fn new(
        relay_markers: Vec<String>,
        person_markers: Vec<String>,
        source: Option<&str>,
    ) -> Self {
        Provenance {
            relay_markers,
            person_markers,
            agent_prompts: source == Some("agent"),
            agent_brief: source == Some("agent-brief"),
        }
    }

    /// Whether a prompt can correct the agent. The prompt that opens a session
    /// sets a task, so it counts only when it states a rule.
    fn can_correct(&self, event: &store::NewEvent, opens_session: bool) -> bool {
        let states_rule =
            !signal::matched_phrases(&event.summary, signal::STATED_RULE_PHRASES).is_empty();
        !(self.agent_prompts || (opens_session && (self.agent_brief || !states_rule)))
    }
}

/// `run_with`, and first deletes events older than `ttl_days` before `ts`.
pub fn run_expiring<P: AsRef<str>>(
    host: &str,
    payload: &str,
    db: &Path,
    ts: i64,
    lexicon: &[P],
    test_commands: &[String],
    ttl_days: u32,
) -> Result<Option<i64>> {
    run_provenanced(
        host,
        payload,
        db,
        ts,
        lexicon,
        test_commands,
        ttl_days,
        &Provenance::default(),
    )
}

/// `run_expiring`, dropping user corrections from prompts `provenance` says cannot be one.
#[allow(clippy::too_many_arguments)]
pub fn run_provenanced<P: AsRef<str>>(
    host: &str,
    payload: &str,
    db: &Path,
    ts: i64,
    lexicon: &[P],
    test_commands: &[String],
    ttl_days: u32,
    provenance: &Provenance,
) -> Result<Option<i64>> {
    record(
        host,
        payload,
        db,
        ts,
        lexicon,
        test_commands,
        Some(ttl_days),
        provenance,
    )
}

#[allow(clippy::too_many_arguments)]
fn record<P: AsRef<str>>(
    host: &str,
    payload: &str,
    db: &Path,
    ts: i64,
    lexicon: &[P],
    test_commands: &[String],
    ttl_days: Option<u32>,
    provenance: &Provenance,
) -> Result<Option<i64>> {
    let host = Host::parse(host)?;
    let Some(mut event) = host::normalize(host, payload, ts)? else {
        return Ok(None);
    };
    let mut relayed_only = false;
    if event.kind == signal::KIND_PROMPT
        && signal::is_relayed(&event.summary, &provenance.relay_markers)
    {
        let words = signal::person_words(
            &event.summary,
            &provenance.relay_markers,
            &provenance.person_markers,
        );
        relayed_only = words.is_empty();
        if !relayed_only {
            event.summary = words;
        }
    }
    let store = Store::open(db)?;
    if let Some(days) = ttl_days {
        store.expire(ts - i64::from(days) * DAY_MS)?;
    }
    let history = store.session_history(&event.host, &event.session_id, HISTORY_LIMIT)?;
    let mut signals = signal::derive_configured(&event, &history, lexicon, test_commands);
    if event.kind == signal::KIND_PROMPT
        && signals.iter().any(|s| s.kind == signal::USER_CORRECTION)
        && (relayed_only
            || !provenance.can_correct(&event, !store.has_prompt(&event.host, &event.session_id)?))
    {
        signals.retain(|s| s.kind != signal::USER_CORRECTION);
    }
    let capture = store::Capture {
        git_head: event.repo.as_deref().and_then(git_head),
        tool_use_id: tool_use_id(payload),
    };
    store.record_captured(&event, &signals, &capture)
}

fn tool_use_id(payload: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(payload).ok()?;
    value["tool_use_id"].as_str().map(str::to_string)
}

/// The commit `HEAD` names in `repo`, from `git rev-parse`. `None` when git is
/// missing or the repo has no commit yet. Capture never fails on it.
fn git_head(repo: &str) -> Option<String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["rev-parse", "--verify", "-q", "HEAD"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let head = String::from_utf8(output.stdout).ok()?;
    let head = head.trim();
    (!head.is_empty()).then(|| head.to_string())
}

pub fn run_from_process(host: &str) -> Result<()> {
    if std::env::var(TRIAGE_ENV).as_deref() == Ok("1") {
        // Drain stdin so the host never sees a broken pipe from this hook.
        let _ = std::io::copy(&mut std::io::stdin(), &mut std::io::sink());
        return Ok(());
    }
    let mut payload = String::new();
    std::io::stdin()
        .read_to_string(&mut payload)
        .context("cannot read hook payload from stdin")?;
    let db = store::events_db_path()?;
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .context("system clock is before the unix epoch")?
        .as_millis() as i64;
    let loaded = config::load_for_hook(&config::Inputs::from_process()?)?;
    let lexicon: Vec<String> = loaded
        .config
        .capture
        .correction_phrases
        .into_iter()
        .chain(loaded.config.capture.extra_correction_phrases)
        .collect();
    let test_commands = loaded.config.capture.test_commands;
    let ttl_days = loaded.config.evidence.ttl_days;
    let source = std::env::var(PROMPT_SOURCE_ENV).ok();
    let provenance = Provenance::new(
        loaded.config.capture.relayed_prompt_markers,
        loaded.config.capture.person_markers,
        source.as_deref(),
    );
    let recorded = run_provenanced(
        host,
        &payload,
        &db,
        ts,
        &lexicon,
        &test_commands,
        ttl_days,
        &provenance,
    )?;
    if let (Some(event_id), true) = (recorded, loaded.config.triage.background) {
        if let Err(error) = start_background_triage(
            &db,
            event_id,
            &loaded.config.triage,
            &loaded.config.triggers,
            ts,
        ) {
            eprintln!("oncebitten capture: background triage not started: {error:#}");
        }
    }
    Ok(())
}

/// Starts one detached `oncebitten triage --queue` per cluster this event
/// brought to its threshold, while the day's budget lasts. Each spawn first
/// claims a `started` row, counted and inserted atomically against the budget;
/// a failed spawn rewrites it to `spawn-failed`. A spawn past the budget
/// records `skipped: budget` and starts nothing. Capture never waits for the child.
fn start_background_triage(
    db: &Path,
    event_id: i64,
    triage: &config::Triage,
    triggers: &config::Triggers,
    now: i64,
) -> Result<()> {
    let store = Store::open(db)?;
    let mut due = crate::proposals::due_gated(&store, event_id, triggers)?;
    if let Some(repo) = store.event_repo(event_id)?.as_deref().map(Path::new) {
        if let Some(root) = config::repo_root(repo) {
            let mut picked = crate::proposals::pickup(&store, &root, triggers)?;
            picked.retain(|p| !due.iter().any(|d| d.cluster == p.cluster));
            picked.append(&mut due);
            due = picked;
        }
    }
    if due.is_empty() {
        return Ok(());
    }
    let day = store::local_day_start_ms(now)?;
    let exe = crate::hooks::current_exe()?;
    let already_skipped: Vec<String> = store
        .budget_skipped()?
        .into_iter()
        .map(|run| run.cluster)
        .collect();
    for item in due {
        let host_name = Some(item.host.as_str());
        let Some(run) =
            store.claim_triage_run(&item.cluster, host_name, now, day, triage.max_per_day)?
        else {
            if !already_skipped.contains(&item.cluster) {
                store.record_triage(
                    &item.cluster,
                    host_name,
                    now,
                    store::TriageOutcome::SkippedBudget,
                )?;
            }
            continue;
        };
        let mut command = Command::new(&exe);
        command.args(["triage", &item.cluster, "--queue"]);
        let host = config::Host::parse(&item.host)
            .filter(|host| crate::triage::flow::target(triage, Some(*host)).is_ok());
        if let Some(host) = host {
            command.args(["--host", host.as_str()]);
        }
        command
            .current_dir(&item.repo)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        detach(&mut command);
        if command.spawn().is_err() {
            store.set_triage_outcome(run, store::TriageOutcome::SpawnFailed)?;
        }
    }
    Ok(())
}

#[cfg(unix)]
fn detach(command: &mut Command) {
    use std::os::unix::process::CommandExt;
    command.process_group(0);
}

#[cfg(windows)]
fn detach(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    command.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
}

#[cfg(not(any(unix, windows)))]
fn detach(_command: &mut Command) {}
