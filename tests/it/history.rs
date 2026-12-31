//! `learn --history`: what it reads from past Claude Code sessions, keeps and drafts.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use jiff::Timestamp;
use oncebitten::steer::SteerEvent;
use oncebitten::store::Store;
use rusqlite::Connection;
use serde_json::{json, Value};

use crate::support::{both, code, stdout, Repo};

const DAY: i64 = 24 * 60 * 60 * 1000;
const LEARN: [&str; 2] = ["learn", "--history"];
const STASH: &str = "git stash push -q -m x file";
const CORRECTION: &str = "no, don't use git stash, commit to a branch instead";
const REPLY: &str = r#"{"type":"result","is_error":false,"structured_output":{"repeatable":true,"user_correction":true,"root_cause":"The agent stashed shared work.","proposed_fix_kind":"none","generality":"general"}}"#;
const DRAFT_WAIT: Duration = Duration::from_secs(60);

fn now() -> i64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    since.as_millis() as i64
}

/// Whether a line says `before` and then the command, by name or, off `PATH`, by its path.
fn names_the_command(said: &str, before: &str) -> bool {
    said.lines().any(|line| {
        line.split_once(before)
            .is_some_and(|(_, command)| command.ends_with(&LEARN.join(" ")))
    })
}

fn with(mut line: Value, extra: Value) -> Value {
    for (key, value) in extra.as_object().unwrap() {
        line[key] = value.clone();
    }
    line
}

struct Session<'a> {
    id: &'a str,
    cwd: PathBuf,
    /// When its first line was written; each further line is a second later.
    start: i64,
    lines: Vec<Value>,
}

impl<'a> Session<'a> {
    fn new(id: &'a str, cwd: &Path, days_ago: i64) -> Self {
        Session {
            id,
            cwd: cwd.to_path_buf(),
            start: now() - days_ago * DAY,
            lines: Vec::new(),
        }
    }

    fn at(&self, line: usize) -> i64 {
        self.start + line as i64 * 1000
    }

    fn line(mut self, extra: Value) -> Self {
        let at = Timestamp::from_millisecond(self.at(self.lines.len())).unwrap();
        let line = json!({
            "uuid": format!("{}-{}", self.id, self.lines.len()),
            "sessionId": self.id,
            "cwd": self.cwd,
            "timestamp": at.to_string(),
            "isSidechain": false,
            "entrypoint": "cli",
        });
        self.lines.push(with(line, extra));
        self
    }

    fn typed(self, text: &str) -> Self {
        self.said(text, json!({}))
    }

    fn said(self, text: &str, extra: Value) -> Self {
        let line = json!({"type": "user", "message": {"role": "user", "content": text}});
        self.line(with(line, extra))
    }

    fn called(self, call: &str, command: &str) -> Self {
        let block =
            json!({"type": "tool_use", "id": call, "name": "Bash", "input": {"command": command}});
        self.line(json!({"type": "assistant", "message": {"content": [block]}}))
    }

    fn answered(self, call: &str, error: bool, text: &str, extra: Value) -> Self {
        let block =
            json!({"type": "tool_result", "tool_use_id": call, "is_error": error, "content": text});
        let line = json!({"type": "user", "message": {"role": "user", "content": [block]}});
        self.line(with(line, extra))
    }

    fn ran(self, call: &str, command: &str) -> Self {
        self.called(call, command)
            .answered(call, false, "done", json!({}))
    }

    fn failed(self, call: &str, command: &str) -> Self {
        self.called(call, command)
            .answered(call, true, "Exit code 1", json!({}))
    }

    /// Work, the mistake, and the person's correction.
    fn corrected(self, command: &str, correction: &str) -> Self {
        let call = format!("call-{}", self.id);
        self.typed("save the work in progress")
            .ran(&call, command)
            .typed(correction)
    }

    fn text(&self) -> String {
        let lines: Vec<String> = self.lines.iter().map(Value::to_string).collect();
        lines.join("\n") + "\n"
    }
}

/// A home with past sessions and a fake `claude`.
struct Past {
    repo: Repo,
    host: PathBuf,
}

impl Past {
    fn new() -> Self {
        let repo = Repo::new();
        let host = repo.root.path().join("host");
        fs::create_dir_all(host.join("bin")).unwrap();
        install(&host.join("bin"));
        let past = Past { repo, host };
        past.reply(REPLY);
        past
    }

    /// Forgets earlier calls and sets the next answers.
    fn reply(&self, reply: &str) {
        let calls = self.host.join("calls");
        let _ = fs::remove_dir_all(&calls);
        fs::create_dir_all(&calls).unwrap();
        fs::write(calls.join("reply"), reply).unwrap();
    }

    fn user_config(&self, text: &str) {
        let dir = self.repo.root.path().join("xdg-config/oncebitten");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("config.toml"), text).unwrap();
    }

    /// Another repository next to the first.
    fn other(&self, name: &str) -> PathBuf {
        let dir = self.repo.root.path().join(name);
        fs::create_dir_all(&dir).unwrap();
        let made = Command::new("git").args(["init", "-q"]).arg(&dir).status();
        assert!(made.unwrap().success());
        dir
    }

    fn claude(&self) -> PathBuf {
        self.repo.root.path().join("home").join(".claude")
    }

    fn write_to(&self, claude: &Path, session: &Session) {
        let dir = claude.join("projects").join("folder");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(format!("{}.jsonl", session.id)), session.text()).unwrap();
    }

    fn write(&self, session: &Session) {
        self.write_to(&self.claude(), session);
    }

    fn run_env(&self, args: &[&str], more: &[(&str, &str)]) -> Output {
        let dirs = env::var_os("PATH").unwrap_or_default();
        let dirs = std::iter::once(self.host.join("bin")).chain(env::split_paths(&dirs));
        let path = env::join_paths(dirs).unwrap().into_string().unwrap();
        let calls = self.host.join("calls").display().to_string();
        let mut vars = vec![("PATH", path.as_str()), ("FAKE_HOST_DIR", calls.as_str())];
        vars.extend(more);
        self.repo.run(args, &vars)
    }

    fn learn(&self, flags: &[&str]) -> String {
        let output = self.run_env(&[&LEARN[..], flags].concat(), &[]);
        assert_eq!(code(&output), 0, "{}", both(&output));
        stdout(&output)
    }

    fn store(&self) -> PathBuf {
        self.repo.root.path().join("data/oncebitten/events.db")
    }

    fn rows(&self, query: &str) -> Vec<String> {
        let store = rusqlite::Connection::open(self.store()).unwrap();
        let mut query = store.prepare(query).unwrap();
        let rows = query.query_map([], |row| row.get::<_, String>(0)).unwrap();
        rows.map(Result::unwrap).collect()
    }

    fn corrections(&self) -> Vec<String> {
        self.rows(
            "SELECT e.summary FROM events e JOIN signals s ON s.event_id = e.id \
             WHERE s.kind = 'user-correction' ORDER BY e.ts",
        )
    }

    fn capture(&self, payload: &Value) {
        let args = ["capture", "--host", "claude"];
        let text = payload.to_string();
        let output = self.repo.run_with_stdin(&args, &[("PATH", "")], &text);
        assert_eq!(code(&output), 0, "{}", both(&output));
    }

    fn stdin(&self, call: usize) -> String {
        fs::read_to_string(self.host.join(format!("calls/stdin.{call}"))).unwrap()
    }

    /// Waits until `runs` background runs queued their answer.
    fn drafted(&self, runs: usize) {
        let start = Instant::now();
        while self.rows("SELECT cluster FROM proposals").len() < runs {
            assert!(start.elapsed() < DRAFT_WAIT, "no draft in time");
            thread::sleep(Duration::from_millis(100));
        }
    }
}

#[cfg(windows)]
fn install(bin: &Path) {
    let wrapper = format!(
        "@echo off\r\n\"{}\" %*\r\n",
        env!("CARGO_BIN_EXE_fake-host")
    );
    fs::write(bin.join("claude.cmd"), wrapper).unwrap();
}

#[cfg(not(windows))]
fn install(bin: &Path) {
    let host = Path::new(env!("CARGO_BIN_EXE_fake-host"));
    crate::support::install_binary(host, &bin.join("claude"));
}

#[test]
fn a_dry_run_counts_what_it_found_and_stores_nothing() {
    let past = Past::new();
    let project = past.repo.project();
    past.write(&Session::new("s1", &project, 3).corrected(STASH, CORRECTION));
    past.write(&Session::new("s2", &project, 2).failed("c1", "make widgets"));
    past.write(&Session::new("s3", &project, 1).failed("c2", "make widgets"));

    let said = past.learn(&["--dry-run"]);
    for part in [
        "3 sessions",
        "1 correction",
        "1 repeated mistake",
        "Codex, Cursor, Copilot, opencode and Pi",
        "dry run: nothing stored, nothing sent",
    ] {
        assert!(said.contains(part), "{part}: {said}");
    }
    assert!(!said.contains("git stash"), "only counts: {said}");
    assert!(!past.store().exists());
}

#[test]
fn a_dry_run_reads_an_older_store_and_leaves_it_as_it_is() {
    let past = Past::new();
    let project = past.repo.project();
    past.write(&Session::new("s1", &project, 3).corrected(STASH, CORRECTION));
    drop(Store::open(&past.store()).unwrap());
    let old = Connection::open(past.store()).unwrap();
    old.execute_batch(
        "DROP TABLE worktrees; PRAGMA journal_mode = DELETE; PRAGMA user_version = 3;",
    )
    .unwrap();
    drop(old);
    let before = fs::read(past.store()).unwrap();

    let said = past.learn(&["--dry-run"]);
    assert!(said.contains("1 correction"), "{said}");
    assert!(said.contains("dry run: nothing stored"), "{said}");
    assert!(
        before == fs::read(past.store()).unwrap(),
        "the store changed"
    );
}

#[test]
fn without_a_terminal_it_stops_after_the_preview_and_an_agent_cannot_say_yes() {
    let past = Past::new();
    past.write(&Session::new("s1", &past.repo.project(), 3).corrected(STASH, CORRECTION));

    let said = past.learn(&[]);
    assert!(said.contains("1 correction"), "{said}");
    assert!(names_the_command(&said, "in your own terminal: "), "{said}");
    assert!(!past.store().exists());

    let output = past.run_env(&["learn", "--history", "--yes"], &[("CLAUDECODE", "1")]);
    assert_eq!(code(&output), 2);
    let said = both(&output);
    assert!(said.contains("CLAUDECODE is set"), "{said}");
    assert!(!past.store().exists());
}

#[test]
fn a_yes_stores_the_original_time_and_session_once_and_asks_for_a_draft() {
    let past = Past::new();
    let session = Session::new("s1", &past.repo.project(), 3).corrected(STASH, CORRECTION);
    past.write(&session);

    let said = past.learn(&["--yes"]);
    assert!(said.contains("drafting from 1"), "{said}");
    let events = "SELECT session_id || ' ' || ts || ' ' || kind FROM events ORDER BY ts";
    let stored = past.rows(events);
    let wanted = [
        format!("s1 {} prompt", session.at(0)),
        format!("s1 {} tool-ok", session.at(2)),
        format!("s1 {} prompt", session.at(3)),
    ];
    assert_eq!(stored, wanted);
    past.drafted(1);
    let asked = past.stdin(1);
    assert!(asked.contains(CORRECTION), "{asked}");
    assert!(asked.contains(STASH), "{asked}");

    let again = past.learn(&["--yes"]);
    assert!(again.contains("nothing new"), "{again}");
    assert_eq!(past.rows(events), stored);
}

#[test]
fn what_live_capture_holds_is_not_stored_again() {
    let past = Past::new();
    let project = past.repo.project();
    let session = Session {
        start: now() - 5000,
        ..Session::new("s1", &project, 0)
    };
    past.write(&session.corrected(STASH, CORRECTION));
    let prompt = |text: &str| {
        json!({
            "session_id": "s1", "cwd": project,
            "hook_event_name": "UserPromptSubmit", "prompt": text,
        })
    };
    past.capture(&prompt("save the work in progress"));
    past.capture(&json!({
        "session_id": "s1", "cwd": project, "hook_event_name": "PostToolUse",
        "tool_name": "Bash", "tool_use_id": "call-s1", "tool_input": {"command": STASH},
    }));
    past.capture(&prompt(CORRECTION));
    let count = "SELECT CAST(COUNT(*) AS TEXT) FROM events";
    assert_eq!(past.rows(count), ["3"]);

    let said = past.learn(&["--yes"]);
    assert!(said.contains("nothing new"), "{said}");
    assert_eq!(past.rows(count), ["3"]);
}

/// What the agent showed, and what it only thought.
fn showed<'a>(session: Session<'a>, text: &str) -> Session<'a> {
    let blocks = json!([{"type": "text", "text": text}]);
    let hidden = json!([{"type": "thinking", "thinking": "hidden plan"}]);
    session
        .line(json!({"type": "assistant", "message": {"content": blocks}}))
        .line(json!({"type": "assistant", "message": {"content": hidden}}))
}

const AGENT_MESSAGES: &str =
    "SELECT coalesce(agent_message, '-') FROM events WHERE kind = 'prompt' ORDER BY ts";

#[test]
fn the_agents_last_message_is_stored_with_a_past_correction_and_reaches_triage() {
    let past = Past::new();
    let session = Session::new("s1", &past.repo.project(), 2)
        .typed("save the work in progress")
        .ran("c1", STASH);
    past.write(&showed(session, "I stashed the shared files.").typed(CORRECTION));

    past.learn(&["--yes"]);

    assert_eq!(
        past.rows(AGENT_MESSAGES),
        ["-", "I stashed the shared files."]
    );
    past.drafted(1);
    assert!(past.stdin(1).contains("  | I stashed the shared files.\n"));
    assert!(!past.stdin(1).contains("hidden plan"));
}

#[test]
fn a_correction_the_hook_stored_gains_the_message_and_is_counted_as_recorded() {
    let past = Past::new();
    let session = Session::new("s1", &past.repo.project(), 0)
        .typed("save the work in progress")
        .ran("c1", STASH);
    let session = showed(session, "I stashed the shared files.").typed(CORRECTION);
    past.write(&session);
    for prompt in ["save the work in progress", CORRECTION] {
        past.capture(&json!({
            "session_id": "s1",
            "cwd": past.repo.project(),
            "hook_event_name": "UserPromptSubmit",
            "prompt": prompt,
        }));
    }
    let recorded = "1 mistake already recorded";

    let said = past.learn(&["--dry-run"]);
    assert!(said.contains(&format!("left out:\n  {recorded}")), "{said}");
    assert_eq!(past.rows(AGENT_MESSAGES), ["-", "-"]);

    past.write(
        &Session::new("s2", &past.repo.project(), 1)
            .corrected("rm -r build", "no, don't delete the build folder again"),
    );
    let said = past.learn(&["--yes"]);
    assert!(said.contains(recorded), "{said}");
    let kept = past.rows(
        "SELECT agent_message FROM events WHERE session_id = 's1' AND agent_message IS NOT NULL",
    );
    assert_eq!(kept, ["I stashed the shared files."]);
}

#[test]
fn a_correction_only_the_store_calls_one_gains_the_message_too() {
    let past = Past::new();
    let odd = "tabs, please, not spaces";
    let session = Session::new("s1", &past.repo.project(), 0).typed("format the file");
    past.write(&showed(session, "I used spaces.").typed(odd));
    past.user_config("[capture]\nextra_correction_phrases = [\"tabs, please\"]\n");
    for prompt in ["format the file", odd] {
        past.capture(&json!({
            "session_id": "s1",
            "cwd": past.repo.project(),
            "hook_event_name": "UserPromptSubmit",
            "prompt": prompt,
        }));
    }
    past.user_config("");
    past.write(&Session::new("s2", &past.repo.project(), 1).corrected(STASH, CORRECTION));

    past.learn(&["--yes"]);

    assert_eq!(past.rows(AGENT_MESSAGES), ["-", "-", "-", "I used spaces."]);
}

#[test]
fn text_no_person_typed_is_left_out_and_counted_by_reason() {
    let past = Past::new();
    let project = past.repo.project();
    let mut session = Session::new("s1", &project, 3)
        .typed("save the work")
        .ran("c1", STASH);
    for extra in [
        json!({"isSidechain": true}),
        json!({"isCompactSummary": true}),
        json!({"isMeta": true}),
        json!({"origin": {"kind": "task-notification"}}),
        json!({"origin": {"kind": "peer"}, "isMeta": true}),
        json!({"promptSource": "sdk"}),
        json!({"origin": {"kind": "something-new"}}),
    ] {
        session = session.said("no, that is wrong, don't use git stash", extra);
    }
    let session = session
        .typed("<command-name>/undo</command-name> that is wrong")
        .typed("[Request interrupted by user]")
        .called("c2", "make wrong")
        .answered("c2", true, "refused", json!({"toolDenialKind": "user"}))
        .called("c3", "make wrong")
        .answered(
            "c3",
            true,
            "<tool_use_error>bad</tool_use_error>",
            json!({}),
        );
    past.write(&session);
    let folder = past.claude().join("projects").join("folder");
    let torn = format!("{}not json\n", session.text());
    fs::write(folder.join("s1.jsonl"), torn).unwrap();
    let copy = Session::new("s1", &project, 3).typed("save the work");
    fs::write(folder.join("s1-copy.jsonl"), copy.text()).unwrap();
    let agents = folder.join("s1").join("subagents");
    fs::create_dir_all(&agents).unwrap();
    let brief = Session::new("s9", &project, 3).corrected(STASH, CORRECTION);
    fs::write(agents.join("agent-1.jsonl"), brief.text()).unwrap();

    let said = past.learn(&["--dry-run"]);
    for part in [
        "nothing new",
        "1 subagent transcript",
        "1 subagent message",
        "1 summary of a compacted session",
        "1 note Claude Code added",
        "1 task notification",
        "1 message from another agent",
        "1 prompt a program sent",
        "1 slash command",
        "1 interruption",
        "2 tool calls that never ran",
        "1 line in an unknown format",
        "1 unreadable line",
        "1 copied line",
    ] {
        assert!(said.contains(part), "{part}: {said}");
    }
}

#[test]
fn a_session_belongs_to_the_repository_of_its_folder() {
    let past = Past::new();
    let project = past.repo.project();
    past.repo.write("a.txt", "a");
    past.repo.commit_all("first");
    let tree = past.repo.root.path().join("tree");
    let args = ["worktree", "add", "-q", tree.to_str().unwrap()];
    past.repo.git(&args);
    let gone = past.repo.root.path().join("gone");
    let loose = past.repo.root.path().join("loose");
    fs::create_dir_all(&loose).unwrap();
    past.write(&Session::new("s1", &project, 3).failed("c1", "make widgets"));
    past.write(&Session::new("s2", &tree, 3).failed("c2", "make widgets"));
    past.write(&Session::new("s3", &gone, 3).corrected(STASH, CORRECTION));
    past.write(&Session::new("s4", &loose, 3).corrected(STASH, CORRECTION));
    past.write(&Session::new("s5", &past.other("second"), 3).corrected(STASH, CORRECTION));

    let said = past.learn(&["--dry-run"]);
    assert!(said.contains("2 sessions"), "{said}");
    assert!(said.contains("1 repeated mistake"), "{said}");
    assert!(!said.contains("second"), "{said}");

    let said = past.learn(&["--dry-run", "--all"]);
    let gone = "1 session whose folder no longer exists";
    assert!(said.contains(gone), "{said}");
    let outside = "1 session outside a git repository";
    assert!(said.contains(outside), "{said}");
    let found = |name: &str, counts: &str| {
        said.lines()
            .any(|line| line.contains(name) && line.contains(counts))
    };
    assert!(found("project", "2 sessions"), "{said}");
    assert!(found("second", "1 session"), "{said}");

    let output = past.repo.run_in(&loose, &LEARN);
    assert_eq!(code(&output), 2);
    assert!(both(&output).contains("--all"), "{}", both(&output));
}

#[test]
fn since_bounds_the_sessions_and_an_old_mistake_needs_a_repeat() {
    let past = Past::new();
    let project = past.repo.project();
    past.write(&Session::new("s1", &project, 40).corrected(STASH, CORRECTION));
    let since = ["--dry-run", "--since", "60d"];
    let said = past.learn(&since);
    assert!(said.contains("evidence.ttl_days"), "{said}");
    assert!(!said.contains("1 correction"), "{said}");

    past.user_config("[evidence]\nttl_days = 90\n");
    let said = past.learn(&since);
    assert!(said.contains("nothing new"), "{said}");
    assert!(said.contains("1 mistake older than 30 days"), "{said}");

    past.write(&Session::new("s2", &project, 35).corrected(STASH, CORRECTION));
    let said = past.learn(&since);
    assert!(said.contains("1 correction"), "{said}");
}

#[test]
fn claude_config_dir_names_the_folder_to_read() {
    let past = Past::new();
    let claude = past.repo.root.path().join("elsewhere");
    let session = Session::new("s1", &past.repo.project(), 3).corrected(STASH, CORRECTION);
    past.write_to(&claude, &session);
    let said = past.learn(&["--dry-run"]);
    assert!(said.contains("no past Claude Code session"), "{said}");

    let args = ["learn", "--history", "--dry-run"];
    let output = past.run_env(&args, &[("CLAUDE_CONFIG_DIR", claude.to_str().unwrap())]);
    let said = stdout(&output);
    assert!(said.contains("1 correction"), "{}", both(&output));
}

#[test]
fn the_daily_limit_holds_and_corrections_that_name_a_call_go_first() {
    let past = Past::new();
    past.user_config("[triage]\nmax_per_day = 1\n");
    let project = past.repo.project();
    let named = "no, never run the stash command here";
    let complaint = "that is wrong, I hate this";
    past.write(&Session::new("s1", &project, 9).corrected(STASH, named));
    past.write(&Session::new("s2", &project, 1).corrected(STASH, complaint));
    past.write(&Session::new("s3", &project, 2).failed("c1", "make widgets"));
    past.write(&Session::new("s4", &project, 3).failed("c2", "make widgets"));

    let said = past.learn(&["--yes"]);
    assert!(said.contains("drafting from 1"), "{said}");
    assert!(said.contains("2 more wait for the next day"), "{said}");
    assert!(said.contains("oncebitten learn --history"), "{said}");
    past.drafted(1);
    assert!(past.stdin(1).contains(named), "{}", past.stdin(1));
    let places = past.rows("SELECT cluster FROM history_clusters ORDER BY place");
    let shown = past.run_env(&["evidence", "show", &places[2]], &[]);
    assert!(stdout(&shown).contains(complaint), "{}", both(&shown));
}

#[test]
fn a_draft_for_one_project_shows_the_model_nothing_of_another() {
    let past = Past::new();
    let other = past.other("secret-client");
    let project = past.repo.project();
    past.write(&Session::new("s1", &other, 3).corrected("acme deploy", CORRECTION));
    past.write(&Session::new("s2", &project, 2).corrected(STASH, CORRECTION));
    let private = "no, never call acme undeploy";
    past.write(&Session::new("s3", &other, 4).corrected("acme undeploy", private));

    past.learn(&["--yes"]);
    past.drafted(1);
    let nothing_private = || {
        for asked in [past.stdin(0), past.stdin(1)] {
            for private in ["acme", "secret-client"] {
                assert!(!asked.contains(private), "{private}: {asked}");
            }
        }
        assert!(past.stdin(1).contains(STASH), "{}", past.stdin(1));
    };
    nothing_private();
    assert_eq!(past.corrections(), [CORRECTION]);

    let here = past.rows("SELECT cluster FROM proposals").remove(0);
    // The other project's evidence joins the store; a later run here must not see it.
    for (at, text) in ["save it", private, CORRECTION].iter().enumerate() {
        past.capture(&json!({
            "session_id": "s7", "cwd": other,
            "hook_event_name": "UserPromptSubmit", "prompt": text,
        }));
        past.capture(&json!({
            "session_id": "s7", "cwd": other, "hook_event_name": "PostToolUse",
            "tool_name": "Bash", "tool_use_id": format!("t{at}"),
            "tool_input": {"command": "acme deploy"},
        }));
    }
    let theirs = past.rows(
        "SELECT cluster FROM proposals UNION SELECT cluster FROM triage_runs WHERE cluster NOT IN \
         (SELECT cluster FROM proposals)",
    );
    assert!(theirs.contains(&here));
    past.reply(REPLY);
    past.run_env(&["triage", &here], &[]);
    nothing_private();
}

#[test]
fn a_mistake_in_two_projects_is_proposed_once_for_every_project() {
    let past = Past::new();
    let other = past.other("second");
    past.write(&Session::new("s1", &past.repo.project(), 3).corrected(STASH, CORRECTION));
    past.write(&Session::new("s2", &other, 2).corrected(STASH, CORRECTION));
    let event = |command: &str| {
        let event = SteerEvent::Tool {
            tool: "Bash".into(),
            command: Some(command.into()),
            paths: Vec::new(),
        };
        serde_json::to_string(&event).unwrap()
    };
    let answer = json!({
        "repeatable": true,
        "user_correction": true,
        "root_cause": "The agent ran `git stash push` in a shared checkout.",
        "proposed_fix_kind": "agent-workflow",
        "generality": "general",
        "draft": {
            "id": "no-stash",
            "description": "keep to the safe command",
            "mode": "steer",
            "engine": "steer",
            "bad": {"name": "bad.json", "content": event("git stash push")},
            "fixed": {"name": "fixed.json", "content": event("git switch -c wip")},
            "rationale": "A stash takes other sessions' edits too. Use your own branch.",
            "trigger": null,
        },
    });
    let reply = json!({"type": "result", "is_error": false, "structured_output": answer});
    past.reply(&reply.to_string());

    let said = past.learn(&["--dry-run", "--all"]);
    let both_projects = "in more than one project: 1 correction";
    assert!(said.contains(both_projects), "{said}");
    past.learn(&["--yes", "--all"]);
    past.drafted(1);
    let asked = past.stdin(1);
    assert!(asked.contains("several projects"), "{asked}");
    let ids = past.rows("SELECT cluster FROM proposals");
    assert_eq!(ids.len(), 1);
    let shown = stdout(&past.run_env(&["proposals", "show", &ids[0]], &[]));
    assert!(shown.contains("applies: everywhere"), "{shown}");
    let from = shown.lines().find(|line| line.starts_with("learned in: "));
    let from = from.unwrap_or_else(|| panic!("{shown}"));
    assert!(
        from.contains("project") && from.contains("second"),
        "{from}"
    );
    assert!(!past.repo.project().join(".oncebitten").exists());
    assert!(!other.join(".oncebitten").exists());
}

#[test]
fn setup_names_the_command_and_its_yes_reads_nothing() {
    let past = Past::new();
    past.write(&Session::new("s1", &past.repo.project(), 3).corrected(STASH, CORRECTION));
    let output = past.run_env(&["setup", "--yes"], &[]);
    let line = "past sessions: not read; to learn from them: ";
    let said = stdout(&output);
    assert!(names_the_command(&said, line), "{}", both(&output));
    assert!(!past.store().exists() || past.corrections().is_empty());
}

#[cfg(unix)]
mod asked {
    use super::*;

    const QUESTION: &str = "Learn from your past Claude Code sessions?";
    const NONE: [&str; 0] = [];

    fn person(past: &Past, args: &str, answers: &str) -> String {
        let built = Path::new(env!("CARGO_BIN_EXE_oncebitten"));
        let built = built.parent().unwrap().display();
        let bin = past.host.join("bin");
        let path = format!("{}:{built}:/usr/bin:/bin", bin.display());
        let calls = past.host.join("calls").display().to_string();
        let vars = [("PATH", path.as_str()), ("FAKE_HOST_DIR", &calls)];
        past.repo
            .at_terminal(&format!("oncebitten {args}"), answers, &vars)
    }

    fn with_a_correction() -> Past {
        let past = Past::new();
        past.write(&Session::new("s1", &past.repo.project(), 3).corrected(STASH, CORRECTION));
        past
    }

    #[test]
    fn a_person_sees_the_strongest_corrections_and_a_no_stores_none() {
        let past = with_a_correction();
        let said = person(&past, "learn --history", "n\n");
        for part in [
            CORRECTION,
            "it runs your own claude (haiku) on your account",
            "at most 10 runs a day",
            "nothing stored",
        ] {
            assert!(said.contains(part), "{part}: {said}");
        }
        assert_eq!(past.corrections(), NONE);
    }

    #[test]
    fn setup_asks_once_and_not_now_is_the_default() {
        let past = with_a_correction();
        let said = person(&past, "setup", "y\ny\n\n");
        for choice in ["1  This project", "2  All projects", "3  Not now"] {
            assert!(said.contains(choice), "{choice}: {said}");
        }
        assert_eq!(past.corrections(), NONE);
        let again = person(&past, "setup", "1\ny\n");
        assert!(!again.contains(QUESTION), "{again}");
        assert_eq!(past.corrections(), NONE);
    }

    #[test]
    fn setup_learns_from_this_project_after_a_second_yes() {
        let past = with_a_correction();
        let said = person(&past, "setup", "y\ny\n1\ny\n");
        assert!(said.contains("drafting from 1"), "{said}");
        assert_eq!(past.corrections(), [CORRECTION]);
        past.drafted(1);
    }

    #[test]
    fn project_setup_offers_only_this_project() {
        let past = with_a_correction();
        let said = person(&past, "setup --scope project", "y\ny\n\n");
        assert!(said.contains("1  This project"), "{said}");
        assert!(!said.contains("All projects"), "{said}");
    }

    #[test]
    fn without_background_learning_setup_only_names_the_command() {
        let past = with_a_correction();
        let said = person(&past, "setup", "y\nn\n1\ny\n");
        assert!(!said.contains(QUESTION), "{said}");
        assert!(said.contains("oncebitten learn --history"), "{said}");
    }

    #[test]
    fn a_repository_reached_through_a_link_is_one_project() {
        let past = Past::new();
        let real = past.repo.project();
        let link = past.repo.root.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        for folders in [[&link, &link], [&real, &real], [&link, &real]] {
            for (id, folder) in ["s1", "s2"].into_iter().zip(folders) {
                past.write(&Session::new(id, folder, 3).corrected(STASH, CORRECTION));
            }
            for from in [&link, &real] {
                for flags in [&["--dry-run"][..], &["--dry-run", "--all"]] {
                    let output = past.repo.run_in(from, &[&LEARN[..], flags].concat());
                    let said = stdout(&output);
                    let line = said.lines().find(|line| line.starts_with("  /"));
                    let line = line.unwrap_or_else(|| panic!("{folders:?}: {}", both(&output)));
                    assert!(
                        line.ends_with("project: 1 correction from 2 sessions"),
                        "{line}"
                    );
                    assert!(said.contains("in 1 project\n"), "{said}");
                    assert!(!said.contains("more than one project"), "{said}");
                }
            }
        }
        past.learn(&["--yes", "--all"]);
        past.drafted(1);
        assert!(!past.stdin(1).contains("several projects"));
    }
}

mod deleted {
    use super::*;

    const HEAD: &str = "Preparing worktree (new branch 'wip')\nHEAD is now at 1a2b3c4 first";
    const COUNTED: &str = "1 of them ran in a git worktree since deleted";
    const LEFT_OUT: &str = "1 session whose folder no longer exists";

    fn with_a_commit() -> Past {
        let past = Past::new();
        past.repo.write("a.txt", "a");
        past.repo.write("sub/b.txt", "b");
        past.repo.commit_all("first");
        past
    }

    fn tree(past: &Past) -> PathBuf {
        past.repo.root.path().join("tree")
    }

    /// A session in `cwd` that ran `command` four days ago and got `output`.
    fn asked(past: &Past, id: &str, cwd: &Path, command: &str, output: &str) {
        let call = format!("add-{id}");
        let session = Session::new(id, cwd, 4)
            .typed("start a branch")
            .called(&call, command)
            .answered(&call, false, output, json!({}));
        past.write(&session);
    }

    /// A session with a correction in a folder that is gone, on `branch`.
    fn worked(past: &Past, cwd: &Path, branch: &str, days_ago: i64) {
        let mut session = Session::new("gone", cwd, days_ago).corrected(STASH, CORRECTION);
        for line in &mut session.lines {
            line["gitBranch"] = json!(branch);
        }
        past.write(&session);
    }

    fn add(path: &Path) -> String {
        format!("git worktree add -b wip '{}' | tail -1", path.display())
    }

    fn all(past: &Past) -> String {
        past.learn(&["--dry-run", "--all"])
    }

    fn read_with_its_repository(past: &Past) {
        for said in [all(past), past.learn(&["--dry-run"])] {
            assert!(said.contains(COUNTED), "{said}");
            assert!(said.contains("project: 1 correction"), "{said}");
            assert!(!said.contains("no longer exist"), "{said}");
        }
    }

    fn left_out(past: &Past) {
        let said = all(past);
        assert!(said.contains(LEFT_OUT), "{said}");
        assert!(!said.contains("since deleted"), "{said}");
        assert!(!said.contains("1 correction"), "{said}");
        let said = past.learn(&["--dry-run"]);
        assert!(!said.contains("1 correction"), "{said}");
    }

    #[test]
    fn the_command_that_made_the_worktree_proves_its_repository() {
        let past = with_a_commit();
        asked(&past, "s1", &past.repo.project(), &add(&tree(&past)), HEAD);
        worked(&past, &tree(&past), "other", 3);
        read_with_its_repository(&past);
    }

    #[test]
    fn a_relative_path_and_a_subfolder_count_too() {
        let past = with_a_commit();
        let command = "cd sub && git -C .. worktree add -b wip ../tree";
        asked(&past, "s1", &past.repo.project(), command, HEAD);
        worked(&past, &tree(&past).join("sub"), "other", 3);
        read_with_its_repository(&past);
    }

    #[test]
    fn a_subagent_may_have_made_the_worktree() {
        let past = with_a_commit();
        let agents = past.claude().join("projects/folder/s1/subagents");
        fs::create_dir_all(&agents).unwrap();
        let session = Session::new("s1", &past.repo.project(), 4)
            .called("c", &add(&tree(&past)))
            .answered("c", false, HEAD, json!({}));
        fs::write(agents.join("agent-1.jsonl"), session.text()).unwrap();
        worked(&past, &tree(&past), "other", 3);
        read_with_its_repository(&past);
    }

    #[test]
    fn a_hidden_answer_needs_the_branch_the_command_made() {
        let past = with_a_commit();
        asked(
            &past,
            "s1",
            &past.repo.project(),
            &add(&tree(&past)),
            "done",
        );
        worked(&past, &tree(&past), "wip", 3);
        read_with_its_repository(&past);
        worked(&past, &tree(&past), "other", 3);
        left_out(&past);
    }

    #[test]
    fn a_worktree_git_still_lists_proves_its_repository() {
        let past = with_a_commit();
        let tree = tree(&past);
        past.repo
            .git(&["worktree", "add", "-q", tree.to_str().unwrap()]);
        fs::remove_dir_all(&tree).unwrap();
        past.write(&Session::new("s1", &past.repo.project(), 4).typed("hello"));
        worked(&past, &tree, "tree", 3);
        read_with_its_repository(&past);
    }

    #[test]
    fn a_worktree_capture_saw_proves_its_repository() {
        let past = with_a_commit();
        let tree = tree(&past);
        let path = tree.to_str().unwrap();
        past.repo.git(&["worktree", "add", "-q", path]);
        past.capture(&json!({
            "session_id": "live", "cwd": tree,
            "hook_event_name": "UserPromptSubmit", "prompt": "hello",
        }));
        past.repo.git(&["worktree", "remove", path]);
        worked(&past, &tree, "tree", 3);
        read_with_its_repository(&past);
    }

    #[test]
    fn a_name_or_a_failed_or_later_command_proves_nothing() {
        let past = with_a_commit();
        let project = past.repo.project();
        let tree = tree(&past);
        worked(&past, &tree, "wip", 3);
        left_out(&past);
        let elsewhere = past.repo.root.path().join("else/tree");
        asked(&past, "s1", &project, &add(&elsewhere), HEAD);
        left_out(&past);
        let fatal = "Preparing worktree (new branch 'wip')\nfatal: it already exists";
        asked(&past, "s1", &project, &add(&tree), fatal);
        left_out(&past);
        let reset = format!("{}; git reset --hard", add(&tree));
        asked(
            &past,
            "s1",
            &project,
            &reset,
            "HEAD is now at 1a2b3c4 first",
        );
        worked(&past, &tree, "other", 3);
        left_out(&past);
        asked(&past, "s1", &project, &add(&tree), HEAD);
        worked(&past, &tree, "wip", 9);
        left_out(&past);
    }

    #[test]
    fn a_folder_two_repositories_fit_is_left_out() {
        let past = with_a_commit();
        let tree = tree(&past);
        worked(&past, &tree, "wip", 3);
        asked(&past, "s1", &past.repo.project(), &add(&tree), HEAD);
        read_with_its_repository(&past);
        asked(&past, "s2", &past.other("second"), &add(&tree), HEAD);
        left_out(&past);
        let clone = format!(
            "git clone -q https://example.com/x.git '{}'",
            tree.display()
        );
        asked(&past, "s2", &past.repo.project(), &clone, "");
        left_out(&past);
    }

    #[test]
    fn a_repository_inside_the_worktree_is_not_its_repository() {
        let past = with_a_commit();
        past.other("project/nested");
        asked(&past, "s1", &past.repo.project(), &add(&tree(&past)), HEAD);
        for inside in ["nested", "unknown"] {
            worked(&past, &tree(&past).join(inside), "wip", 3);
            left_out(&past);
        }
    }

    #[test]
    fn a_shell_that_moved_before_the_command_proves_nothing() {
        let past = with_a_commit();
        let second = past.other("second");
        let mut session = Session::new("s1", &past.repo.project(), 4)
            .called("c1", "cd ../second")
            .called("c2", "git worktree add -b wip ../tree")
            .answered("c1", false, "", json!({}))
            .answered("c2", false, HEAD, json!({}));
        for line in &mut session.lines[2..] {
            line["cwd"] = json!(second);
        }
        past.write(&session);
        worked(&past, &tree(&past), "wip", 3);
        left_out(&past);
    }

    #[test]
    fn a_yes_drafts_in_the_repository_and_keeps_which_one_it_was() {
        let past = with_a_commit();
        let tree = tree(&past);
        asked(&past, "s1", &past.repo.project(), &add(&tree), HEAD);
        worked(&past, &tree, "wip", 3);
        past.learn(&["--yes"]);
        past.drafted(1);
        assert!(past.stdin(1).contains(CORRECTION), "{}", past.stdin(1));
        let repos = past.rows("SELECT DISTINCT repo FROM events WHERE session_id = 'gone'");
        assert_eq!(repos, [tree.display().to_string()]);
        let known = past.rows("SELECT main FROM worktrees");
        let project = fs::canonicalize(past.repo.project()).unwrap();
        assert_eq!(known, [project.to_string_lossy()]);
    }
}
