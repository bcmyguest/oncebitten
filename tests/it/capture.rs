use std::collections::HashSet;
use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use oncebitten::capture::{run, run_with, DAY_MS};
use oncebitten::config::Triggers;
use oncebitten::signal::{Signal, KIND_PROMPT, USER_CORRECTION};
use oncebitten::store::{NewEvent, Store, TriageOutcome};
use oncebitten::{evidence, proposals};
use tempfile::TempDir;

/// Counts from a store after months of daily use.
const BACKLOG_CLUSTERS: usize = 585;
const BACKLOG_REPOS: usize = 10;
const CAPTURE_ROUNDS: usize = 5;
const CAPTURE_ALLOWANCE: Duration = Duration::from_millis(20);
/// Fits a debug build on a slow runner, yet fails a capture that rescans the backlog per cluster.
const BACKLOG_ALLOWANCE: Duration = Duration::from_millis(100);
/// Held while timing, so the two timing tests do not slow each other.
static TIMING: Mutex<()> = Mutex::new(());
const BIN: &str = env!("CARGO_BIN_EXE_oncebitten");

fn prompt_payload(session: &str, prompt: &str) -> String {
    format!(
        r#"{{"session_id":"{session}","cwd":"/nowhere","hook_event_name":"UserPromptSubmit","prompt":"{prompt}"}}"#
    )
}

fn open_session(session: &str, db: &Path) {
    let opening = prompt_payload(session, "Add a test for the parser.");
    run("claude", &opening, db, 1).unwrap();
}

fn count(db: &Path, table: &str) -> i64 {
    rusqlite::Connection::open(db)
        .unwrap()
        .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
        .unwrap()
}

fn spawn_capture(home: &Path, host: &str, triage: Option<&str>) -> Child {
    let mut cmd = Command::new(BIN);
    cmd.args(["capture", "--host", host])
        .env("HOME", home)
        .env("XDG_DATA_HOME", home.join("data"))
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env_remove("ONCEBITTEN_TRIAGE")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(value) = triage {
        cmd.env("ONCEBITTEN_TRIAGE", value);
    }
    cmd.spawn().unwrap()
}

fn capture(home: &Path, host: &str, payload: &str, triage: Option<&str>) -> Output {
    let mut child = spawn_capture(home, host, triage);
    child
        .stdin
        .take()
        .unwrap()
        .write_all(payload.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

fn events_db(home: &Path) -> std::path::PathBuf {
    home.join("data").join("oncebitten").join("events.db")
}

#[test]
fn run_records_the_event_and_its_signals() {
    let dir = TempDir::new().unwrap();
    let db = dir.path().join("events.db");
    open_session("s1", &db);
    run("claude", &prompt_payload("s1", "No, stop"), &db, 5).unwrap();
    assert_eq!(count(&db, "events"), 2);
    assert_eq!(count(&db, "signals"), 1);
}

#[test]
fn run_with_an_unsupported_host_records_nothing() {
    let dir = TempDir::new().unwrap();
    let db = dir.path().join("events.db");
    assert!(run("codex", "{}", &db, 5).is_err());
    assert!(!db.exists());
}

#[test]
fn capture_records_into_the_user_data_dir_and_prints_nothing() {
    let home = TempDir::new().unwrap();
    let out = capture(home.path(), "claude", &prompt_payload("s1", "fine"), None);
    assert!(out.status.success());
    assert!(out.stdout.is_empty());
    assert!(out.stderr.is_empty());
    assert_eq!(count(&events_db(home.path()), "events"), 1);
}

#[test]
fn triage_switch_exits_zero_and_records_nothing_for_every_host() {
    use oncebitten::host::ALL_HOSTS;
    for host in ALL_HOSTS {
        let name = host.name();
        let home = TempDir::new().unwrap();
        let payload = prompt_payload("s1", "No, stop");
        let out = capture(home.path(), name, &payload, Some("1"));
        assert!(out.status.success(), "{name}: {out:?}");
        assert!(!events_db(home.path()).exists(), "{name} recorded an event");
    }
}

#[test]
fn the_same_payload_records_for_claude_without_the_switch() {
    let home = TempDir::new().unwrap();
    let out = capture(
        home.path(),
        "claude",
        &prompt_payload("s1", "No, stop"),
        None,
    );
    assert!(out.status.success());
    assert!(events_db(home.path()).exists());
}

#[test]
fn triage_switch_skips_capture_entirely() {
    let home = TempDir::new().unwrap();
    let out = capture(home.path(), "claude", &prompt_payload("s1", "x"), Some("1"));
    assert!(out.status.success());
    assert!(!events_db(home.path()).exists());
}

#[test]
fn errors_exit_zero_with_one_stderr_line() {
    let home = TempDir::new().unwrap();
    let out = capture(home.path(), "codex", "{}", None);
    assert!(out.status.success());
    assert!(out.stdout.is_empty());
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert_eq!(stderr.lines().count(), 1);
    assert!(stderr.contains("no session id"));
}

#[test]
fn malformed_stdin_exits_zero() {
    let home = TempDir::new().unwrap();
    let out = capture(home.path(), "claude", "not json", None);
    assert!(out.status.success());
    assert!(out.stdout.is_empty());
}

/// Baseline for `one_hundred_captures_stay_near_process_spawn_cost`: the two
/// process spawns every capture pays for, so machine load and slow spawns hit
/// both sides alike. One is the binary itself doing nothing; the other is the
/// `git rev-parse` capture runs for the session's cwd, which costs tens of
/// milliseconds on Windows.
fn timed_noop() -> Duration {
    let start = Instant::now();
    let out = Command::new(BIN)
        .arg("--version")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(out.status.success());
    Command::new("git")
        .args(["-C", "/nowhere", "rev-parse", "--verify", "-q", "HEAD"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    start.elapsed()
}

fn median(mut samples: Vec<Duration>) -> Duration {
    samples.sort();
    samples[samples.len() / 2]
}

/// Each round compares its captures with the spawns timed beside them, and most
/// rounds must pass: other tests running at the same time slow single rounds.
fn assert_captures_stay_near_spawn_cost(home: &Path, allowance: Duration) {
    let stored = events_db(home)
        .exists()
        .then(|| count(&events_db(home), "events"));
    let mut rounds = Vec::new();
    for round in 0..CAPTURE_ROUNDS {
        let mut captures = Vec::new();
        let mut baselines = Vec::new();
        for i in 0..100 / CAPTURE_ROUNDS {
            baselines.push(timed_noop());
            let payload = prompt_payload("s1", &format!("prompt {round} {i}"));
            let start = Instant::now();
            let out = capture(home, "claude", &payload, None);
            captures.push(start.elapsed());
            assert!(out.status.success());
        }
        let limit = median(baselines) * 3 + allowance;
        rounds.push((median(captures), limit));
    }
    let added = count(&events_db(home), "events") - stored.unwrap_or(0);
    assert_eq!(added, 100);
    let passed = rounds.iter().filter(|(capture, limit)| capture < limit);
    assert!(
        passed.count() > CAPTURE_ROUNDS / 2,
        "the median capture exceeds its limit in most rounds: {rounds:?}"
    );
}

/// Waiting clusters spread over repositories while claude is out of usage: the
/// capture reads them all and starts nothing.
fn fill_backlog(home: &Path) {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    let config = home.join("config/oncebitten");
    fs::create_dir_all(&config).unwrap();
    fs::write(config.join("config.toml"), "[triage]\nbackground = true\n").unwrap();
    let store = Store::open(&events_db(home)).unwrap();
    for repo in 0..BACKLOG_REPOS {
        fs::create_dir_all(home.join(format!("repo{repo}/.git"))).unwrap();
    }
    for n in 0..BACKLOG_CLUSTERS {
        let event = NewEvent {
            ts: now - DAY_MS + n as i64,
            host: "claude".into(),
            session_id: format!("old{n}"),
            repo: Some(
                home.join(format!("repo{}", n % BACKLOG_REPOS))
                    .display()
                    .to_string(),
            ),
            kind: KIND_PROMPT.into(),
            tool: None,
            summary: format!("No, not that, use option {n}"),
        };
        let correction = Signal {
            kind: USER_CORRECTION,
            detail: "no".into(),
        };
        store.record(&event, &[correction]).unwrap();
    }
    let clusters = evidence::load(&store).unwrap();
    for cluster in &clusters {
        store
            .record_triage(
                &cluster.id,
                Some("claude"),
                now - DAY_MS,
                TriageOutcome::SkippedBudget,
            )
            .unwrap();
    }
    let refused = "could not run: claude reported an error: You've hit your weekly limit";
    store
        .record_triage_failure(&clusters[0].id, Some("claude"), now, refused)
        .unwrap();
    assert!(store.usage_paused("claude", now).unwrap());
    let due = proposals::pickup(&store, &clusters, &|_| Some(Triggers::default())).unwrap();
    let repos: HashSet<_> = due.iter().map(|item| &item.repo).collect();
    assert_eq!((due.len(), repos.len()), (BACKLOG_CLUSTERS, BACKLOG_REPOS));
}

#[test]
fn one_hundred_captures_stay_near_process_spawn_cost() {
    let _turn = TIMING.lock().unwrap_or_else(PoisonError::into_inner);
    let home = TempDir::new().unwrap();
    assert_captures_stay_near_spawn_cost(home.path(), CAPTURE_ALLOWANCE);
}

#[test]
fn captures_with_a_triage_backlog_stay_near_process_spawn_cost() {
    let _turn = TIMING.lock().unwrap_or_else(PoisonError::into_inner);
    let home = TempDir::new().unwrap();
    fill_backlog(home.path());
    assert_captures_stay_near_spawn_cost(home.path(), BACKLOG_ALLOWANCE);
    let store = Store::open(&events_db(home.path())).unwrap();
    assert_eq!(store.triage_runs_since(0).unwrap(), 0);
}

#[test]
fn run_with_uses_the_given_lexicon() {
    let dir = TempDir::new().unwrap();
    let db = dir.path().join("events.db");
    open_session("s1", &db);
    run_with(
        "claude",
        &prompt_payload("s1", "use tabs"),
        &db,
        5,
        &["tabs"],
    )
    .unwrap();
    assert_eq!(count(&db, "signals"), 1);
    let none: [&str; 0] = [];
    open_session("s2", &db);
    run_with("claude", &prompt_payload("s2", "use tabs"), &db, 6, &none).unwrap();
    assert_eq!(count(&db, "signals"), 1);
}

#[test]
fn stored_correction_keeps_its_text_and_the_signal_names_only_the_phrase() {
    let dir = TempDir::new().unwrap();
    let db = dir.path().join("events.db");
    open_session("s1", &db);
    run(
        "claude",
        &prompt_payload("s1", "No, my private note"),
        &db,
        5,
    )
    .unwrap();
    let conn = rusqlite::Connection::open(&db).unwrap();
    let summary: String = conn
        .query_row("SELECT summary FROM events ORDER BY id DESC", [], |r| {
            r.get(0)
        })
        .unwrap();
    let detail: String = conn
        .query_row("SELECT detail FROM signals", [], |r| r.get(0))
        .unwrap();
    assert_eq!(summary, "No, my private note");
    assert_eq!(detail, "no,");
}

fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?} failed");
}

#[test]
fn capture_records_the_repo_head_for_an_event_in_a_git_repo() {
    let repo = TempDir::new().unwrap();
    git(repo.path(), &["init", "-q"]);
    git(
        repo.path(),
        &[
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "init",
        ],
    );
    let head = Command::new("git")
        .arg("-C")
        .arg(repo.path())
        .args(["rev-parse", "HEAD"])
        .output()
        .unwrap();
    let expected = String::from_utf8(head.stdout).unwrap().trim().to_string();
    let data = TempDir::new().unwrap();
    let db = data.path().join("events.db");
    let cwd = repo.path().display().to_string().replace('\\', "\\\\");
    let payload = format!(
        r#"{{"session_id":"s1","cwd":"{cwd}","hook_event_name":"UserPromptSubmit","prompt":"hello"}}"#
    );
    run("claude", &payload, &db, 1).unwrap();
    let stored: Option<String> = rusqlite::Connection::open(&db)
        .unwrap()
        .query_row("SELECT git_head FROM events", [], |r| r.get(0))
        .unwrap();
    assert_eq!(stored, Some(expected));
}

#[test]
fn capture_outside_a_repo_stores_no_head() {
    let data = TempDir::new().unwrap();
    let db = data.path().join("events.db");
    run("claude", &prompt_payload("s1", "hello"), &db, 1).unwrap();
    let stored: Option<String> = rusqlite::Connection::open(&db)
        .unwrap()
        .query_row("SELECT git_head FROM events", [], |r| r.get(0))
        .unwrap();
    assert_eq!(stored, None);
}

#[test]
fn hook_redelivery_of_one_tool_use_is_stored_once() {
    let data = TempDir::new().unwrap();
    let db = data.path().join("events.db");
    let payload = r#"{"session_id":"s1","cwd":"/nowhere","hook_event_name":"PostToolUse","tool_name":"Bash","tool_input":{"command":"cargo test"},"tool_response":{"stdout":"ok"},"tool_use_id":"toolu_9"}"#;
    run("claude", payload, &db, 1).unwrap();
    run("claude", payload, &db, 2).unwrap();
    assert_eq!(count(&db, "events"), 1);
}

#[test]
fn a_first_prompt_redelivered_after_it_is_stored_is_kept_once() {
    let data = TempDir::new().unwrap();
    let db = data.path().join("events.db");
    let payload = prompt_payload("s1", "No, stop");
    run("claude", &payload, &db, 1).unwrap();
    run("claude", &payload, &db, 2).unwrap();
    assert_eq!(count(&db, "events"), 1);
    assert_eq!(count(&db, "signals"), 0);
}

#[test]
fn two_hook_scopes_delivering_one_prompt_store_it_once() {
    let home = TempDir::new().unwrap();
    let payload = prompt_payload("s1", "No, stop");
    let mut children: Vec<Child> = (0..2)
        .map(|_| spawn_capture(home.path(), "claude", None))
        .collect();
    for child in &mut children {
        child
            .stdin
            .take()
            .unwrap()
            .write_all(payload.as_bytes())
            .unwrap();
    }
    for child in children {
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success(), "{out:?}");
    }
    assert_eq!(count(&events_db(home.path()), "events"), 1);
}
