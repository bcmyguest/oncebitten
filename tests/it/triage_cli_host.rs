use crate::support;

use std::env;
use std::fs;
use std::iter;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use oncebitten::capture::DAY_MS;
use oncebitten::proposals;
use oncebitten::store::{NewEvent, Store, TriageOutcome};
use oncebitten::{evidence, signal};
use serde_json::Value;
use support::{both, code, stdout, Repo};
use tempfile::TempDir;

const CORRECTION: &str = "No, stop.\n\"Don't\" run 100% of ^ & | the \"suite\".\nTry again.";
const HOOKS_OFF: &str = r#"{"disableAllHooks": true}"#;
const REPLY: &str = r#"{"type":"result","is_error":false,"structured_output":{"repeatable":true,"user_correction":true,"root_cause":"The agent ignored an explicit stop request.","proposed_fix_kind":"none","generality":"general"}}"#;
const LIMIT_REPLY: &str =
    r#"{"type":"result","is_error":true,"result":"You've hit your weekly limit"}"#;
const BACKGROUND_ON: &str = "[triage]\nbackground = true\n";
const BACKGROUND_OFF: &str = "[triage]\nbackground = false\n";
const BACKGROUND_TIMEOUT: Duration = Duration::from_secs(60);
const POLL_INTERVAL: Duration = Duration::from_millis(200);

struct FakeHost {
    root: TempDir,
}

struct HostEnv {
    path: String,
    calls: String,
}

impl HostEnv {
    fn pairs(&self) -> [(&str, &str); 2] {
        [
            ("PATH", self.path.as_str()),
            ("FAKE_HOST_DIR", self.calls.as_str()),
        ]
    }
}

impl FakeHost {
    fn new() -> Self {
        let host = FakeHost {
            root: TempDir::new().unwrap(),
        };
        fs::create_dir_all(host.bin()).unwrap();
        fs::create_dir_all(host.calls()).unwrap();
        install(&host.bin());
        host
    }

    fn bin(&self) -> PathBuf {
        self.root.path().join("bin")
    }

    fn calls(&self) -> PathBuf {
        self.root.path().join("calls")
    }

    fn set_reply(&self, reply: &str) {
        fs::write(self.calls().join("reply"), reply).unwrap();
    }

    fn env(&self) -> HostEnv {
        HostEnv {
            path: path_with(&self.bin()),
            calls: self.calls().display().to_string(),
        }
    }

    fn call_count(&self) -> usize {
        fs::read_dir(self.calls())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().starts_with("stdin."))
            .count()
    }

    fn stdin_of(&self, call: usize) -> String {
        fs::read_to_string(self.calls().join(format!("stdin.{call}"))).unwrap()
    }

    fn args_of(&self, call: usize) -> Vec<String> {
        let text = fs::read_to_string(self.calls().join(format!("args.{call}"))).unwrap();
        serde_json::from_str(&text).unwrap()
    }
}

fn host_exe() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_fake-host"))
}

#[cfg(windows)]
fn install(bin: &Path) {
    let wrapper = format!("@echo off\r\n\"{}\" %*\r\n", host_exe().display());
    fs::write(bin.join("claude.cmd"), wrapper).unwrap();
}

#[cfg(not(windows))]
fn install(bin: &Path) {
    support::install_binary(host_exe(), &bin.join("claude"));
}

fn path_with(dir: &Path) -> String {
    let existing = env::var_os("PATH").unwrap_or_default();
    env::join_paths(iter::once(dir.to_path_buf()).chain(env::split_paths(&existing)))
        .unwrap()
        .into_string()
        .expect("PATH is UTF-8")
}

fn write_user_config(repo: &Repo, text: &str) {
    let dir = repo.root.path().join("xdg-config").join("oncebitten");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("config.toml"), text).unwrap();
}

fn prompt_payload(session: &str, cwd: &Path, prompt: &str) -> String {
    serde_json::json!({
        "session_id": session,
        "cwd": cwd.display().to_string(),
        "hook_event_name": "UserPromptSubmit",
        "prompt": prompt,
    })
    .to_string()
}

fn capture_correction(repo: &Repo, host: &HostEnv) -> std::process::Output {
    let opening = prompt_payload("s1", &repo.project(), "Add a test for the parser.");
    repo.run_with_stdin(&["capture", "--host", "claude"], &host.pairs(), &opening);
    let payload = prompt_payload("s1", &repo.project(), CORRECTION);
    repo.run_with_stdin(&["capture", "--host", "claude"], &host.pairs(), &payload)
}

fn cluster_id(repo: &Repo, host: &HostEnv) -> String {
    let out = repo.run(&["evidence", "list", "--all"], &host.pairs());
    assert_eq!(code(&out), 0, "{}", both(&out));
    stdout(&out)
        .lines()
        .find_map(|line| line.split_whitespace().next().map(str::to_owned))
        .expect("evidence list shows a cluster")
}

#[test]
fn triage_cli_asks_a_host_found_by_bare_name_on_path() {
    let repo = Repo::new();
    write_user_config(&repo, BACKGROUND_OFF);
    let host = FakeHost::new();
    host.set_reply(REPLY);
    let env = host.env();

    let captured = capture_correction(&repo, &env);
    assert_eq!(code(&captured), 0, "{}", both(&captured));
    let id = cluster_id(&repo, &env);

    let out = repo.run(&["triage", &id, "--host", "claude"], &env.pairs());
    assert_eq!(code(&out), 0, "{}", both(&out));
    let verdict: Value = serde_json::from_str(&stdout(&out)).expect("stdout is the verdict JSON");
    assert_eq!(verdict["proposed_fix_kind"], "none");

    assert_eq!(host.call_count(), 2);
    assert!(host.stdin_of(1).contains(CORRECTION));
    assert!(!host.args_of(0).iter().any(|arg| arg == HOOKS_OFF));
    assert!(host.args_of(1).iter().any(|arg| arg == HOOKS_OFF));
}

#[test]
fn the_error_output_switch_also_keeps_stored_output_from_the_host() {
    let repo = Repo::new();
    write_user_config(&repo, BACKGROUND_OFF);
    let host = FakeHost::new();
    host.set_reply(REPLY);
    let env = host.env();
    for session in ["s1", "s2"] {
        let payload = serde_json::json!({
            "session_id": session,
            "cwd": repo.project(),
            "hook_event_name": "PostToolUseFailure",
            "tool_name": "Bash",
            "tool_input": {"command": "make widgets"},
            "error": "no rule to make widgets",
        });
        let args = ["capture", "--host", "claude"];
        repo.run_with_stdin(&args, &env.pairs(), &payload.to_string());
    }
    let id = cluster_id(&repo, &env);
    let asked = || {
        let out = repo.run(&["triage", &id, "--host", "claude"], &env.pairs());
        assert_eq!(code(&out), 0, "{}", both(&out));
        host.stdin_of(host.call_count() - 1)
    };

    assert!(asked().contains("no rule to make widgets"));

    let off = format!("{BACKGROUND_OFF}[capture]\nerror_output = false\n");
    write_user_config(&repo, &off);
    let prompt = asked();
    assert!(prompt.contains("make widgets"), "{prompt}");
    assert!(!prompt.contains("no rule to make widgets"), "{prompt}");
}

#[test]
fn capture_starts_background_triage_and_queues_the_answer() {
    let repo = Repo::new();
    write_user_config(&repo, BACKGROUND_ON);
    let host = FakeHost::new();
    host.set_reply(REPLY);
    let env = host.env();

    let captured = capture_correction(&repo, &env);
    assert_eq!(code(&captured), 0, "{}", both(&captured));
    let id = cluster_id(&repo, &env);

    let deadline = Instant::now() + BACKGROUND_TIMEOUT;
    loop {
        let out = repo.run(&["proposals", "list"], &env.pairs());
        assert_eq!(code(&out), 0, "{}", both(&out));
        let listed = stdout(&out)
            .lines()
            .any(|line| line.split_whitespace().next() == Some(id.as_str()));
        if listed {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "no proposal row for {id} within {BACKGROUND_TIMEOUT:?}:\n{}",
            stdout(&out)
        );
        thread::sleep(POLL_INTERVAL);
    }
}

fn wait_for_failure_note(repo: &Repo, env: &HostEnv, id: &str) -> String {
    let deadline = Instant::now() + BACKGROUND_TIMEOUT;
    loop {
        let out = repo.run(&["proposals", "list"], &env.pairs());
        assert_eq!(code(&out), 0, "{}", both(&out));
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        if stderr.contains(id) {
            return stderr;
        }
        assert!(
            Instant::now() < deadline,
            "no failure note for {id} within {BACKGROUND_TIMEOUT:?}:\n{}",
            both(&out)
        );
        thread::sleep(POLL_INTERVAL);
    }
}

#[test]
fn a_failed_background_triage_is_reported_by_proposals_list() {
    let repo = Repo::new();
    write_user_config(&repo, BACKGROUND_ON);
    let host = FakeHost::new();
    host.set_reply("not json");
    let env = host.env();

    let captured = capture_correction(&repo, &env);
    assert_eq!(code(&captured), 0, "{}", both(&captured));
    let id = cluster_id(&repo, &env);

    let note = wait_for_failure_note(&repo, &env, &id);
    assert!(note.contains("triage failed"), "{note}");
    assert!(note.contains("claude"), "{note}");
    assert!(note.contains(&format!("oncebitten triage {id}")), "{note}");
    let listed = repo.run(&["proposals", "list"], &env.pairs());
    assert_eq!(stdout(&listed), "", "a failure is not a proposal");
}

#[test]
fn a_later_answer_clears_the_failure_note() {
    let repo = Repo::new();
    write_user_config(&repo, BACKGROUND_ON);
    let host = FakeHost::new();
    host.set_reply("not json");
    let env = host.env();

    let captured = capture_correction(&repo, &env);
    assert_eq!(code(&captured), 0, "{}", both(&captured));
    let id = cluster_id(&repo, &env);
    wait_for_failure_note(&repo, &env, &id);

    host.set_reply(REPLY);
    let retried = repo.run(&["triage", &id, "--host", "claude"], &env.pairs());
    assert_eq!(code(&retried), 0, "{}", both(&retried));

    let listed = repo.run(&["proposals", "list"], &env.pairs());
    let stderr = String::from_utf8_lossy(&listed.stderr);
    assert!(!stderr.contains("triage failed"), "{stderr}");
    assert!(stdout(&listed).contains(&id));
}

fn reply_with(fix_kind: &str, draft: Value) -> String {
    serde_json::json!({
        "type": "result",
        "is_error": false,
        "structured_output": {
            "repeatable": true,
            "user_correction": true,
            "root_cause": "The agent ignored an explicit stop request.",
            "proposed_fix_kind": fix_kind,
            "generality": "general",
            "draft": draft,
        },
    })
    .to_string()
}

fn prompt_draft(regex: &str) -> Value {
    let event = |prompt: &str| serde_json::json!({"event": "prompt", "prompt": prompt}).to_string();
    serde_json::json!({
        "id": "stop-means-stop",
        "description": "stop when the user says stop",
        "mode": "steer",
        "engine": "steer",
        "prompt": regex,
        "bad": {"name": "bad.json", "content": event("run the whole test suite")},
        "fixed": {"name": "fixed.json", "content": event("run the linter")},
        "corpus": [{"name": "rename.json", "content": event("rename the config module")}],
        "rationale": "Before you finish, confirm the user did not ask you to stop.",
    })
}

/// A repo whose correction cluster is queued as a finding, and its id.
fn queued_finding(host: &FakeHost) -> (Repo, String) {
    let repo = Repo::new();
    write_user_config(&repo, BACKGROUND_OFF);
    host.set_reply(REPLY);
    let env = host.env();
    let captured = capture_correction(&repo, &env);
    assert_eq!(code(&captured), 0, "{}", both(&captured));
    let id = cluster_id(&repo, &env);
    let out = repo.run(&["triage", &id, "--host", "claude"], &env.pairs());
    assert_eq!(code(&out), 0, "{}", both(&out));
    assert!(list_line(&repo, &env, &id).contains("finding"));
    (repo, id)
}

fn list_line(repo: &Repo, env: &HostEnv, id: &str) -> String {
    let out = repo.run(&["proposals", "list"], &env.pairs());
    assert_eq!(code(&out), 0, "{}", both(&out));
    stdout(&out)
        .lines()
        .find(|line| line.split_whitespace().next() == Some(id))
        .unwrap_or_else(|| panic!("no row for {id}:\n{}", both(&out)))
        .to_owned()
}

fn rules_dir(repo: &Repo) -> PathBuf {
    repo.project().join(".oncebitten").join("rules.local")
}

#[test]
fn a_manual_triage_upgrades_a_finding_to_a_proven_prompt_steer_proposal() {
    let host = FakeHost::new();
    let (repo, id) = queued_finding(&host);
    let env = host.env();

    host.set_reply(&reply_with(
        "agent-workflow",
        prompt_draft("(?i)test suite"),
    ));
    let out = repo.run(&["triage", &id, "--host", "claude"], &env.pairs());
    assert_eq!(code(&out), 0, "{}", both(&out));
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(
        stderr.contains("proposed a rule that passes its own examples"),
        "{stderr}"
    );

    let line = list_line(&repo, &env, &id);
    assert!(line.contains("stop-means-stop"), "{line}");
    assert!(!line.contains("finding"), "{line}");
    let text =
        fs::read_to_string(rules_dir(&repo).join("stop-means-stop").join("rule.toml")).unwrap();
    assert!(text.contains("at = \"stop\""), "{text}");
    assert!(text.contains("prompt = \"(?i)test suite\""), "{text}");
}

#[test]
fn a_manual_triage_without_a_draft_keeps_the_finding_and_says_so() {
    let host = FakeHost::new();
    let (repo, id) = queued_finding(&host);
    let env = host.env();

    let out = repo.run(&["triage", &id, "--host", "claude"], &env.pairs());
    assert_eq!(code(&out), 0, "{}", both(&out));
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(stderr.contains("stays a finding"), "{stderr}");
    assert!(list_line(&repo, &env, &id).contains("finding"));
    assert!(!rules_dir(&repo).exists());
}

#[test]
fn a_background_triage_of_a_queued_finding_does_nothing() {
    let host = FakeHost::new();
    let (repo, id) = queued_finding(&host);
    let env = host.env();
    let calls = host.call_count();

    host.set_reply(&reply_with(
        "agent-workflow",
        prompt_draft("(?i)test suite"),
    ));
    let out = repo.run(
        &["triage", &id, "--host", "claude", "--queue"],
        &env.pairs(),
    );
    assert_eq!(code(&out), 0, "{}", both(&out));
    assert_eq!(host.call_count(), calls, "the host was asked");
    assert!(list_line(&repo, &env, &id).contains("finding"));
    assert!(!rules_dir(&repo).exists());
}

#[test]
fn a_prompt_draft_that_fails_validation_could_not_run_and_writes_nothing() {
    let host = FakeHost::new();
    let (repo, id) = queued_finding(&host);
    let env = host.env();
    let both_kinds = {
        let mut draft = prompt_draft("(?i)test suite");
        draft["bad"]["content"] =
            serde_json::json!({"event": "tool", "tool": "Bash", "command": "cargo test"})
                .to_string()
                .into();
        draft
    };
    let cases = [
        ("does not compile", prompt_draft("(?i)test suite(")),
        ("matches fixed", prompt_draft("(?i)run the")),
        (
            "matches a corpus prompt",
            prompt_draft("(?i)test suite|rename"),
        ),
        ("misses bad", prompt_draft("(?i)changelog")),
        (
            "matches the empty string",
            prompt_draft("(?i)(test suite)?"),
        ),
        ("a command and a prompt", both_kinds),
    ];
    for (why, draft) in cases {
        host.set_reply(&reply_with("agent-workflow", draft));
        let out = repo.run(&["triage", &id, "--host", "claude"], &env.pairs());
        assert_eq!(code(&out), 2, "{why}: {}", both(&out));
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(stderr.contains("could not run"), "{why}: {stderr}");
        assert!(!rules_dir(&repo).exists(), "{why}");
        assert!(list_line(&repo, &env, &id).contains("finding"), "{why}");
    }
}

fn events_db(repo: &Repo) -> PathBuf {
    let dir = repo.root.path().join("data").join("oncebitten");
    fs::create_dir_all(&dir).unwrap();
    dir.join("events.db")
}

/// A failure cluster per command in the repository at `root`, each left behind
/// by a spent budget on an earlier day.
fn queue_commands(store: &Store, root: &Path, commands: &[&str]) {
    for command in commands {
        for session in ["q1", "q2"] {
            let event = NewEvent {
                ts: queued_at(),
                host: "claude".into(),
                session_id: format!("{session} {command}"),
                repo: Some(root.to_string_lossy().into_owned()),
                kind: signal::KIND_TOOL_ERROR.into(),
                tool: Some("Bash".into()),
                summary: (*command).into(),
            };
            store
                .record(&event, &signal::derive(&event, &[]))
                .unwrap()
                .unwrap();
        }
    }
    for cluster in evidence::load(store).unwrap() {
        let known = store.budget_skipped().unwrap();
        if !known.iter().any(|run| run.cluster == cluster.id) {
            store
                .record_triage(
                    &cluster.id,
                    Some("claude"),
                    queued_at(),
                    TriageOutcome::SkippedBudget,
                )
                .unwrap();
        }
    }
}

/// Two days ago: before today's budget, inside the evidence lifetime.
fn queued_at() -> i64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    now.as_millis() as i64 - 2 * DAY_MS
}

/// Runs started in the repository at `root` in the last day.
fn started(store: &Store, root: &Path) -> i64 {
    let runs =
        proposals::runs_by_repo(store, &evidence::load(store).unwrap(), queued_at() + DAY_MS)
            .unwrap();
    runs.get(&proposals::repo_key(root)).copied().unwrap_or(0)
}

fn plain_repo(repo: &Repo, name: &str) -> PathBuf {
    let root = repo.root.path().join(name);
    fs::create_dir_all(root.join(".git")).unwrap();
    root
}

fn capture_prompt(repo: &Repo, env: &HostEnv, cwd: &Path) {
    let session = cwd.to_string_lossy();
    let payload = prompt_payload(&session, cwd, "Add a test for the parser.");
    let out = repo.run_with_stdin(&["capture", "--host", "claude"], &env.pairs(), &payload);
    assert_eq!(code(&out), 0, "{}", both(&out));
}

#[test]
fn the_days_runs_are_shared_between_repositories() {
    let repo = Repo::new();
    write_user_config(&repo, "[triage]\nbackground = true\nmax_per_day = 4\n");
    let host = FakeHost::new();
    host.set_reply(REPLY);
    let store = Store::open(&events_db(&repo)).unwrap();
    let small = plain_repo(&repo, "small");
    let busy = ["cargo doc", "npm publish", "go vet", "make lint", "tox run"];
    queue_commands(&store, &repo.project(), &busy);
    queue_commands(&store, &small, &["bun install", "deno check"]);

    capture_prompt(&repo, &host.env(), &repo.project());

    assert_eq!(started(&store, &repo.project()), 2);
    assert_eq!(started(&store, &small), 2);
}

#[test]
fn a_repository_cannot_make_a_run_cost_more_or_ask_another_model() {
    let repo = Repo::new();
    write_user_config(&repo, "[triage]\nbackground = true\nmax_per_day = 1\n");
    repo.write(
        ".oncebitten/config.toml",
        "[triage]\ndefault = \"claude:opus\"\nclaude = \"claude:opus\"\nmax_per_day = 500\n",
    );
    let host = FakeHost::new();
    host.set_reply(REPLY);
    let env = host.env();
    let store = Store::open(&events_db(&repo)).unwrap();
    queue_commands(&store, &repo.project(), &["cargo doc", "npm publish"]);

    capture_prompt(&repo, &env, &repo.project());

    assert_eq!(started(&store, &repo.project()), 1);
    let deadline = Instant::now() + BACKGROUND_TIMEOUT;
    while store.proposals().unwrap().is_empty() {
        assert!(Instant::now() < deadline, "no background answer");
        thread::sleep(POLL_INTERVAL);
    }

    // By hand, over the day's budget: it runs, with the person's own model.
    let id = &evidence::load(&store).unwrap()[0].id;
    let by_hand = repo.run(&["triage", id], &env.pairs());
    assert_eq!(code(&by_hand), 0, "{}", both(&by_hand));
    assert_eq!(host.call_count(), 4);
    for call in 0..4 {
        let args = host.args_of(call);
        assert!(args.iter().any(|arg| arg == "haiku"), "{args:?}");
        assert!(!args.iter().any(|arg| arg == "opus"), "{args:?}");
    }
}

#[test]
fn a_repository_that_turned_background_triage_off_is_not_started_from_another() {
    let repo = Repo::new();
    write_user_config(&repo, BACKGROUND_ON);
    let host = FakeHost::new();
    host.set_reply(REPLY);
    let store = Store::open(&events_db(&repo)).unwrap();
    let off = plain_repo(&repo, "off");
    fs::create_dir_all(off.join(".oncebitten")).unwrap();
    fs::write(off.join(".oncebitten/config.toml"), BACKGROUND_OFF).unwrap();
    let on = plain_repo(&repo, "on");
    queue_commands(&store, &off, &["cargo doc"]);
    queue_commands(&store, &on, &["npm publish"]);

    capture_prompt(&repo, &host.env(), &repo.project());

    assert_eq!(started(&store, &off), 0);
    assert_eq!(started(&store, &on), 1);
}

#[test]
fn a_deleted_worktrees_queue_moves_to_its_main_repository() {
    let repo = Repo::new();
    write_user_config(&repo, BACKGROUND_ON);
    let host = FakeHost::new();
    host.set_reply(REPLY);
    repo.git(&["commit", "-q", "--allow-empty", "-m", "start"]);
    let tree = repo.root.path().join("tree");
    repo.git(&["worktree", "add", "-q", tree.to_str().unwrap()]);
    capture_prompt(&repo, &host.env(), &tree);
    let store = Store::open(&events_db(&repo)).unwrap();
    queue_commands(&store, &tree, &["cargo doc"]);
    fs::remove_dir_all(&tree).unwrap();

    capture_prompt(&repo, &host.env(), &plain_repo(&repo, "other"));

    assert_eq!(started(&store, &repo.project()), 1);
}

#[test]
fn capture_succeeds_when_the_worktree_table_cannot_be_written() {
    let repo = Repo::new();
    write_user_config(&repo, BACKGROUND_ON);
    let host = FakeHost::new();
    host.set_reply(REPLY);
    let env = host.env();
    repo.git(&["commit", "-q", "--allow-empty", "-m", "start"]);
    let tree = repo.root.path().join("tree");
    repo.git(&["worktree", "add", "-q", tree.to_str().unwrap()]);
    let db = events_db(&repo);
    drop(Store::open(&db).unwrap());
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute_batch(
            "DROP TABLE worktrees; \
             CREATE VIEW worktrees AS SELECT 'a' AS path, 'b' AS main;",
        )
        .unwrap();
    queue_commands(&Store::open(&db).unwrap(), &tree, &["cargo doc"]);

    capture_prompt(&repo, &env, &tree);

    let store = Store::open(&db).unwrap();
    assert_eq!(started(&store, &repo.project()), 1);
}

#[test]
fn a_usage_limit_is_reported_and_stops_further_background_runs() {
    let repo = Repo::new();
    write_user_config(&repo, BACKGROUND_ON);
    let host = FakeHost::new();
    host.set_reply(LIMIT_REPLY);
    let env = host.env();
    assert_eq!(code(&capture_correction(&repo, &env)), 0);
    let note = wait_for_failure_note(&repo, &env, "hit your weekly limit");
    assert!(
        note.contains("background triage waits for claude"),
        "{note}"
    );
    assert!(!note.contains("triage failed"), "{note}");

    let store = Store::open(&events_db(&repo)).unwrap();
    queue_commands(&store, &repo.project(), &["cargo doc"]);
    let before = started(&store, &repo.project());
    capture_prompt(&repo, &env, &repo.project());
    assert_eq!(started(&store, &repo.project()), before);
}

#[test]
fn a_cluster_the_limit_refused_goes_behind_one_it_has_not() {
    let repo = Repo::new();
    write_user_config(&repo, BACKGROUND_ON);
    let host = FakeHost::new();
    host.set_reply(LIMIT_REPLY);
    let store = Store::open(&events_db(&repo)).unwrap();
    let small = plain_repo(&repo, "small");
    queue_commands(&store, &small, &["cargo doc"]);
    let refused = store.budget_skipped().unwrap().remove(0).cluster;
    store
        .record_triage_failure(
            &refused,
            Some("claude"),
            queued_at(),
            "claude reported an error: You've hit your weekly limit",
        )
        .unwrap();
    queue_commands(&store, &repo.project(), &["npm publish", "go vet"]);

    capture_prompt(&repo, &host.env(), &repo.project());

    assert_eq!(started(&store, &small), 0);
    assert_eq!(started(&store, &repo.project()), 1);
}

/// Stores a prompt with the correction signal an older version gave it, and
/// leaves its cluster waiting. Returns the cluster id.
fn queue_correction(store: &Store, root: &Path, session: &str, ts: i64, prompt: &str) -> String {
    let event = NewEvent {
        ts,
        host: "claude".into(),
        session_id: session.into(),
        repo: Some(root.to_string_lossy().into_owned()),
        kind: signal::KIND_PROMPT.into(),
        tool: None,
        summary: prompt.into(),
    };
    let old = signal::Signal {
        kind: signal::USER_CORRECTION,
        detail: "do not".into(),
    };
    let id = store.record(&event, &[old]).unwrap().unwrap();
    let clusters = evidence::load(store).unwrap();
    let cluster = clusters
        .into_iter()
        .find(|c| c.occurrences.iter().any(|o| o.event.id == id))
        .unwrap();
    store
        .record_triage(
            &cluster.id,
            Some("claude"),
            ts,
            TriageOutcome::SkippedBudget,
        )
        .unwrap();
    cluster.id
}

/// Clusters that wait, each with whether the last pickup judged it no correction.
fn waiting(store: &Store) -> Vec<(String, bool)> {
    let runs = store.budget_skipped().unwrap();
    runs.into_iter()
        .map(|run| (run.cluster, run.not_correction))
        .collect()
}

#[test]
fn a_stored_correction_of_an_edit_before_a_turn_without_calls_keeps_its_run() {
    let repo = Repo::new();
    write_user_config(&repo, BACKGROUND_ON);
    let host = FakeHost::new();
    host.set_reply(REPLY);
    let store = Store::open(&events_db(&repo)).unwrap();
    let root = repo.project();
    let at = queued_at();
    for (kind, tool, summary) in [
        (signal::KIND_PROMPT, None, "write a lexer"),
        (signal::KIND_TOOL_OK, Some("Edit"), "src/lexer.rs"),
        (signal::KIND_PROMPT, None, "explain the tokenizer"),
    ] {
        let event = NewEvent {
            ts: at,
            host: "claude".into(),
            session_id: "a".into(),
            repo: Some(root.to_string_lossy().into_owned()),
            kind: kind.into(),
            tool: tool.map(str::to_owned),
            summary: summary.into(),
        };
        store.record(&event, &[]).unwrap();
    }
    let prompt = "Now add a test. Do not touch lexer.rs.";
    queue_correction(&store, &root, "a", at + 1, prompt);

    capture_prompt(&repo, &host.env(), &root);

    assert_eq!(waiting(&store), []);
    assert_eq!(started(&store, &root), 1);
}

#[test]
fn stored_prompts_that_are_no_corrections_get_no_run_until_the_settings_count_them() {
    let repo = Repo::new();
    write_user_config(&repo, BACKGROUND_ON);
    let host = FakeHost::new();
    host.set_reply(REPLY);
    let store = Store::open(&events_db(&repo)).unwrap();
    let root = repo.project();
    let at = queued_at();
    let brief = queue_correction(&store, &root, "a", at, "Fix the parser. Do not push.");
    let real = queue_correction(&store, &root, "a", at + 1, "do not skip the tests");
    let frame = "[temmo] 1 new message\n- [from-human] body=\"no, use tabs\"";
    let relayed = queue_correction(&store, &root, "a", at + 2, frame);

    capture_prompt(&repo, &host.env(), &root);

    assert_eq!(started(&store, &root), 1);
    let mut left = waiting(&store);
    left.sort();
    let mut noise = vec![(brief.clone(), true), (relayed, true)];
    noise.sort();
    assert_eq!(left, noise);
    assert!(!noise.iter().any(|(id, _)| *id == real));

    let settings = format!("{BACKGROUND_ON}[capture]\nperson_markers = [\"[from-human]\"]\n");
    write_user_config(&repo, &settings);
    capture_prompt(&repo, &host.env(), &plain_repo(&repo, "other"));

    assert_eq!(started(&store, &root), 2);
    assert_eq!(waiting(&store), [(brief, true)]);
}

#[test]
fn the_queue_starts_with_several_sessions_then_the_newest() {
    let repo = Repo::new();
    write_user_config(&repo, BACKGROUND_ON);
    let host = FakeHost::new();
    host.set_reply(REPLY);
    let store = Store::open(&events_db(&repo)).unwrap();
    let root = repo.project();
    let at = queued_at();
    let opener = |session: &str| {
        let event = NewEvent {
            ts: at,
            host: "claude".into(),
            session_id: session.into(),
            repo: Some(root.to_string_lossy().into_owned()),
            kind: signal::KIND_PROMPT.into(),
            tool: None,
            summary: "Add a test.".into(),
        };
        store.record(&event, &[]).unwrap();
    };
    for session in ["a", "b"] {
        opener(session);
    }
    let old = queue_correction(&store, &root, "a", at + 1, "do not skip the tests");
    queue_commands(&store, &root, &["cargo doc"]);
    let new = queue_correction(&store, &root, "b", at + 2, "do not rename the module");

    for (max, left) in [(1, vec![old.clone(), new]), (2, vec![old])] {
        write_user_config(&repo, &format!("{BACKGROUND_ON}max_per_day = {max}\n"));
        capture_prompt(
            &repo,
            &host.env(),
            &plain_repo(&repo, &format!("other{max}")),
        );
        let ids: Vec<String> = waiting(&store).into_iter().map(|(id, _)| id).collect();
        assert_eq!(ids, left);
    }
}

#[test]
fn a_repository_with_background_triage_off_still_moves_other_queues() {
    let repo = Repo::new();
    write_user_config(&repo, BACKGROUND_ON);
    let host = FakeHost::new();
    host.set_reply(REPLY);
    let store = Store::open(&events_db(&repo)).unwrap();
    let off = plain_repo(&repo, "off");
    fs::create_dir_all(off.join(".oncebitten")).unwrap();
    fs::write(off.join(".oncebitten/config.toml"), BACKGROUND_OFF).unwrap();
    let on = plain_repo(&repo, "on");
    queue_commands(&store, &off, &["cargo doc"]);
    queue_commands(&store, &on, &["npm publish"]);

    capture_prompt(&repo, &host.env(), &off);

    assert_eq!(started(&store, &off), 0);
    assert_eq!(started(&store, &on), 1);
}

#[test]
fn doctor_shows_failed_background_runs_and_their_reason() {
    const TOKEN: &str = "sk-ant-oat01-FAKEfakeFAKEfakeFAKEfake0123456789";
    let repo = Repo::new();
    write_user_config(&repo, BACKGROUND_ON);
    let host = FakeHost::new();
    host.set_reply(&format!(
        r#"{{"type":"result","is_error":true,"result":"Not logged in ({TOKEN}). Please run /login"}}"#
    ));
    let env = host.env();
    let learning = || {
        let calls = host.call_count();
        let out = both(&repo.run(&["doctor"], &env.pairs()));
        assert_eq!(host.call_count(), calls, "doctor must not call the model");
        assert!(!out.contains(TOKEN), "{out}");
        let from = out.find("background learning").unwrap();
        let from = out[..from].rfind('\n').map_or(0, |at| at + 1);
        let text = &out[from..];
        let next = text.find("triage claude").unwrap_or(text.len());
        text[..next].to_owned()
    };
    assert!(learning().starts_with("ok"), "{}", learning());

    let captured = capture_correction(&repo, &env);
    assert_eq!(code(&captured), 0, "{}", both(&captured));
    let id = cluster_id(&repo, &env);
    let note = wait_for_failure_note(&repo, &env, &id);
    assert!(!note.contains(TOKEN), "{note}");
    let shown = learning();
    assert!(shown.starts_with("warn"), "{shown}");
    for part in [
        "Not logged in",
        "CLAUDE_CODE_OAUTH_TOKEN",
        "/login",
        &format!("oncebitten triage {id}"),
    ] {
        assert!(shown.contains(part), "{part}: {shown}");
    }

    host.set_reply(REPLY);
    let retried = repo.run(&["triage", &id, "--host", "claude"], &env.pairs());
    assert_eq!(code(&retried), 0, "{}", both(&retried));
    assert!(learning().starts_with("ok"), "{}", learning());
}

#[test]
fn doctor_drops_a_failed_run_whose_evidence_was_rejected() {
    let repo = Repo::new();
    write_user_config(&repo, BACKGROUND_ON);
    let host = FakeHost::new();
    host.set_reply("not json");
    let env = host.env();
    capture_correction(&repo, &env);
    let id = cluster_id(&repo, &env);
    wait_for_failure_note(&repo, &env, &id);
    let doctor = || stdout(&repo.run(&["doctor"], &env.pairs()));
    assert!(doctor().contains("the last runs failed"), "{}", doctor());

    let rejected = repo.run(&["evidence", "reject", &id, "--reason", "x"], &env.pairs());
    assert_eq!(code(&rejected), 0, "{}", both(&rejected));
    assert!(!doctor().contains("the last runs failed"), "{}", doctor());
}
