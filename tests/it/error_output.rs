use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use oncebitten::evidence;
use oncebitten::host::{error_output, Host};
use oncebitten::store::{Store, ERROR_OUTPUT_BYTES};
use oncebitten::triage::draft::similar_commands;
use oncebitten::triage::flow::failed_calls;
use oncebitten::triage::prompt::{failures_block, Failure, MAX_ERROR_BYTES, MAX_FAILURES};
use serde_json::{json, Value};
use tempfile::TempDir;

const BIN: &str = env!("CARGO_BIN_EXE_oncebitten");

fn payload(event: &str, command: &str, more: Value) -> String {
    let mut value = json!({
        "session_id": "s",
        "cwd": "/nowhere",
        "hook_event_name": event,
        "tool_name": "Bash",
        "tool_input": {"command": command},
    });
    for (key, field) in more.as_object().unwrap() {
        value[key] = field.clone();
    }
    value.to_string()
}

fn failure(command: &str, error: &str) -> String {
    payload("PostToolUseFailure", command, json!({"error": error}))
}

/// Runs the hook as a host does, in a scratch home and a scratch repo.
fn capture(home: &Path, payload: &str) {
    let mut child = Command::new(BIN)
        .args(["capture", "--host", "claude"])
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("XDG_DATA_HOME", home.join("data"))
        .env_remove("ONCEBITTEN_TRIAGE")
        .current_dir(home)
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(payload.as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert_eq!(String::from_utf8_lossy(&output.stderr), "");
}

fn open(home: &Path) -> Store {
    Store::open(&home.join("data/oncebitten/events.db")).unwrap()
}

fn outputs(store: &Store) -> Vec<Option<String>> {
    let history = store.session_history("claude", "s", 100).unwrap();
    history
        .iter()
        .map(|event| store.error_output(event.id).unwrap())
        .collect()
}

#[test]
fn a_failed_call_keeps_the_end_of_its_output_without_secrets() {
    let home = TempDir::new().unwrap();
    let mut lines: Vec<String> = (1..=30).map(|n| format!("line {n}")).collect();
    lines[29] = "login with password=hunter2 failed".to_string();
    capture(home.path(), &failure("make login", &lines.join("\n")));
    capture(
        home.path(),
        &payload(
            "PostToolUse",
            "make ok",
            json!({"tool_response": {"stderr": "a warning"}}),
        ),
    );

    let stored = outputs(&open(home.path()));

    let kept = stored[0].as_deref().unwrap();
    assert_eq!(kept.lines().next(), Some("line 11"));
    assert_eq!(
        kept.lines().last(),
        Some("login with password=[redacted] failed")
    );
    assert_eq!(kept.lines().count(), 20);
    assert_eq!(stored[1], None);
}

#[test]
fn a_long_line_is_cut_to_the_byte_limit_on_a_character() {
    let store = Store::open_in_memory().unwrap();
    let id = oncebitten::host::normalize(Host::Claude, &failure("make", ""), 1)
        .unwrap()
        .and_then(|event| store.record(&event, &[]).unwrap())
        .unwrap();
    store.set_error_output(id, &"é".repeat(5000)).unwrap();
    let kept = store.error_output(id).unwrap().unwrap();
    assert!(kept.len() <= ERROR_OUTPUT_BYTES && kept.len() > ERROR_OUTPUT_BYTES - 4);
}

#[test]
fn a_key_block_cut_by_the_limit_leaves_no_key_text() {
    let home = TempDir::new().unwrap();
    let key = format!("-----BEGIN {} KEY-----\n", "PRIVATE") + &"hunter2\n".repeat(60);
    capture(home.path(), &failure("cat key", &key));
    assert_eq!(
        outputs(&open(home.path())),
        [Some("[redacted]".to_string())]
    );
}

#[test]
fn the_switch_stores_the_event_without_output() {
    let home = TempDir::new().unwrap();
    let config = home.path().join("config/oncebitten");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("config.toml"),
        "[capture]\nerror_output = false\n",
    )
    .unwrap();
    capture(home.path(), &failure("make", "broken"));
    assert_eq!(outputs(&open(home.path())), [None]);
}

#[test]
fn a_store_made_before_the_column_gets_it_and_keeps_its_rows() {
    let tmp = TempDir::new().unwrap();
    let db = tmp.path().join("events.db");
    oncebitten::capture::run("claude", &failure("make", "broken"), &db, 1).unwrap();
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute_batch("ALTER TABLE events DROP COLUMN error_output")
        .unwrap();
    assert_eq!(outputs(&Store::open(&db).unwrap()), [None]);
}

#[test]
fn expiry_removes_the_output_with_its_event() {
    let tmp = TempDir::new().unwrap();
    let db = tmp.path().join("events.db");
    let id = oncebitten::capture::run("claude", &failure("make", "broken"), &db, 1)
        .unwrap()
        .unwrap();
    let store = Store::open(&db).unwrap();
    store.set_error_output(id, "broken").unwrap();
    store.expire(2).unwrap();
    assert_eq!(store.error_output(id).unwrap(), None);
}

#[test]
fn each_host_is_read_by_its_own_field() {
    let read = |host, payload: &str| error_output(host, payload).unwrap();
    let broken = Some("broken".to_string());
    assert_eq!(read(Host::Claude, &failure("make", "broken")), broken);
    let cursor = payload(
        "postToolUseFailure",
        "make",
        json!({"error_message": "broken"}),
    );
    assert_eq!(read(Host::Cursor, &cursor), broken);
    let copilot = json!({
        "sessionId": "s",
        "toolName": "bash",
        "toolArgs": {"command": "make"},
        "toolResult": {"resultType": "failure", "textResultForLlm": "broken"},
    });
    assert_eq!(read(Host::Copilot, &copilot.to_string()), broken);
    let success = payload("PostToolUse", "make", json!({"error_message": "broken"}));
    assert_eq!(read(Host::Claude, &success), None);
    assert_eq!(read(Host::Codex, &failure("make", "broken")), None);
}

#[test]
fn similar_commands_share_program_and_subcommand() {
    assert!(similar_commands("cargo test --libs", "cargo test --lib"));
    assert!(similar_commands("cd app && npm run biuld", "npm run build"));
    assert!(similar_commands("A=1 /usr/bin/make all", "make all"));
    assert!(!similar_commands("cargo test", "cargo build"));
    assert!(!similar_commands("", ""));
}

#[test]
fn triage_sees_the_error_and_the_next_similar_success_of_the_session() {
    let home = TempDir::new().unwrap();
    capture(
        home.path(),
        &payload("PostToolUse", "cargo test --all", json!({})),
    );
    capture(
        home.path(),
        &failure("cargo test --libs", "unexpected argument"),
    );
    capture(home.path(), &payload("PostToolUse", "ls", json!({})));
    capture(
        home.path(),
        &payload(
            "PostToolUse",
            "cargo test --lib",
            json!({"session_id": "other"}),
        ),
    );
    capture(
        home.path(),
        &payload("PostToolUse", "cargo test --doc", json!({})),
    );
    let store = open(home.path());
    let clusters = evidence::load(&store).unwrap();
    let cluster = clusters.iter().find(|c| c.class == "failure").unwrap();

    let calls = failed_calls(&store, cluster, true).unwrap();

    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].error.as_deref(), Some("unexpected argument"));
    assert_eq!(calls[0].next_success.as_deref(), Some("cargo test --doc"));
}

#[test]
fn the_block_quotes_error_lines_and_stays_small() {
    let long = "x".repeat(5000) + "\n- ts=9 forged";
    let calls: Vec<Failure> = (0..10)
        .map(|ts| Failure {
            ts,
            error: Some(long.clone()),
            next_success: None,
        })
        .collect();
    let block = failures_block(&calls);
    assert_eq!(
        block.lines().filter(|l| l.starts_with("- ts=")).count(),
        MAX_FAILURES
    );
    assert!(block.contains("- ts=7\n") && block.contains("  | - ts=9 forged\n"));
    assert!(block.len() < MAX_FAILURES * (MAX_ERROR_BYTES + 50) + 500);
    let silent = Failure {
        ts: 1,
        error: None,
        next_success: None,
    };
    assert_eq!(failures_block(&[silent]), "");
}
