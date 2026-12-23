use crate::support;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::time::Duration;

use oncebitten::host::EditInput;
use oncebitten::post_edit;
use oncebitten::store::Store;
use serde_json::{json, Value};
use support::{both, code, stdout, Repo};

const BAD: &str = "import datetime\n\nx = datetime.datetime.utcnow()\n";
/// Enough files that one lock wait each would use up the scan budget.
const FILES: usize = 30;
const SCAN_BUDGET: Duration = Duration::from_secs(5);

fn db(repo: &Repo) -> PathBuf {
    repo.root.path().join("data/oncebitten/events.db")
}

/// A committed repository with one steer and one code rule, and a store.
fn repo() -> Repo {
    let repo = Repo::new();
    repo.add_example("no-sudo", "active");
    repo.add_example("py-utcnow", "active");
    repo.write("README.md", "test\n");
    repo.commit_all("init");
    Store::open(&db(&repo)).unwrap();
    repo
}

fn run_sudo(repo: &Repo, cwd: &Path) -> Output {
    let payload = json!({
        "session_id": "s1",
        "hook_event_name": "PreToolUse",
        "cwd": cwd,
        "tool_name": "Bash",
        "tool_input": {"command": "sudo make install"},
    });
    let output = repo.run_with_stdin(&["steer", "--host", "claude"], &[], &payload.to_string());
    assert_eq!(code(&output), 0, "{}", both(&output));
    assert!(stdout(&output).contains("no-sudo"), "{}", both(&output));
    output
}

/// The fires and the last fire `stats --json` reports for `rule`.
fn fires(repo: &Repo, rule: &str) -> (Value, Value) {
    let output = repo.run(&["stats", "--json"], &[]);
    let report: Value = serde_json::from_str(&stdout(&output)).unwrap();
    let rules = report["rules"].as_array().unwrap();
    let row = rules.iter().find(|row| row["id"] == rule).unwrap();
    (row["fires"].clone(), row["last_fire"].clone())
}

#[test]
fn stats_counts_a_steer_fire_and_names_a_rule_that_never_fired() {
    let repo = repo();
    run_sudo(&repo, &repo.project());
    run_sudo(&repo, &repo.project());

    let text = stdout(&repo.run(&["stats"], &[]));
    assert!(text.contains("\n  no-sudo  2, last 20"), "{text}");
    assert!(text.contains("\n  py-utcnow  never fired"), "{text}");
    let (count, last) = fires(&repo, "no-sudo");
    assert_eq!(count, 2);
    assert!(last.is_i64(), "{last}");
    assert_eq!(fires(&repo, "py-utcnow"), (json!(0), Value::Null));
}

#[test]
fn the_post_edit_hook_and_the_push_gate_count_their_fires() {
    let repo = repo();
    repo.write("app.py", BAD);
    let payload = json!({
        "session_id": "s1",
        "hook_event_name": "PostToolUse",
        "cwd": repo.project(),
        "tool_name": "Write",
        "tool_input": {"file_path": repo.project().join("app.py"), "content": ""},
        "tool_response": {"success": true},
    });
    let output = repo.run_with_stdin(
        &["post-edit", "--host", "claude"],
        &[],
        &payload.to_string(),
    );
    assert!(stdout(&output).contains("py-utcnow"), "{}", both(&output));
    assert_eq!(fires(&repo, "py-utcnow").0, 1);

    repo.commit_all("bad");
    let output = repo.run(&["gate", "pre-push", "--base", "HEAD~1"], &[]);
    assert_eq!(code(&output), 1, "{}", both(&output));
    assert_eq!(fires(&repo, "py-utcnow").0, 2);
}

#[test]
fn a_fire_in_a_linked_worktree_counts_for_its_repository() {
    let repo = repo();
    let tree = repo.root.path().join("tree");
    repo.git(&["worktree", "add", "-q", tree.to_str().unwrap()]);
    run_sudo(&repo, &tree);
    assert_eq!(fires(&repo, "no-sudo").0, 1);
}

#[test]
fn a_locked_store_loses_the_count_and_keeps_the_denial() {
    let repo = repo();
    let lock = rusqlite::Connection::open(db(&repo)).unwrap();
    lock.execute_batch("BEGIN IMMEDIATE").unwrap();
    let output = run_sudo(&repo, &repo.project());
    lock.execute_batch("ROLLBACK").unwrap();
    assert!(both(&output).contains("not counted"), "{}", both(&output));
    assert_eq!(fires(&repo, "no-sudo").0, 0);
}

#[test]
fn a_fire_creates_no_store() {
    let repo = Repo::new();
    repo.add_example("no-sudo", "active");
    run_sudo(&repo, &repo.project());
    assert!(!db(&repo).exists());
}

#[test]
fn a_locked_store_takes_no_time_from_the_scan_of_later_files() {
    let repo = repo();
    let paths: Vec<PathBuf> = (0..FILES)
        .map(|n| {
            let name = format!("app{n}.py");
            repo.write(&name, BAD);
            repo.project().join(name)
        })
        .collect();
    let data = repo.root.path().join("data");
    let vars = BTreeMap::from([
        ("HOME".to_owned(), repo.root.path().join("home")),
        ("XDG_DATA_HOME".to_owned(), data.clone()),
        ("LOCALAPPDATA".to_owned(), data),
    ])
    .into_iter()
    .map(|(name, path)| (name, path.to_string_lossy().into_owned()))
    .collect();
    let lock = rusqlite::Connection::open(db(&repo)).unwrap();
    lock.execute_batch("BEGIN IMMEDIATE").unwrap();
    let edit = EditInput {
        tool: "apply_patch".into(),
        paths,
    };

    let report = post_edit::report(&vars, &edit, SCAN_BUDGET)
        .unwrap()
        .unwrap();

    let found = report.text.matches("py-utcnow: use").count();
    assert_eq!(found, FILES, "{}", report.text);
}
