use crate::support;

use std::path::PathBuf;

use oncebitten::store::Store;
use serde_json::{json, Value};
use support::{both, code, fake_token, stdout, Repo};

type Payload = fn(String) -> Value;

const DAY_MS: i64 = 24 * 60 * 60 * 1000;
const NOTHING: &str = "No refused call is recorded here in the last 30 days.";
const WRITE_RULE: &str = "id = \"no-write\"\ndescription = \"d\"\nmode = \"steer\"\n\
status = \"active\"\nengine = \"steer\"\n[steer]\naction = \"deny\"\nmessage = \"m\"\n\
[steer.trigger]\ntool = \"write\"\n";
const ASK_RULE: &str = "id = \"ask-npm\"\ndescription = \"d\"\nmode = \"steer\"\n\
status = \"active\"\nengine = \"steer\"\n[steer]\naction = \"deny\"\non_opaque = \"ask\"\n\
message = \"m\"\n[steer.trigger]\ntool = \"bash\"\ncommand = '^npm install'\n";
const INFORM_RULE: &str = "id = \"tell-make\"\ndescription = \"d\"\nmode = \"steer\"\n\
status = \"active\"\nengine = \"steer\"\n[steer]\naction = \"inform\"\nmessage = \"m\"\n\
[steer.trigger]\ntool = \"bash\"\ncommand = '^make'\n";

fn db(repo: &Repo) -> PathBuf {
    repo.root.path().join("data/oncebitten/events.db")
}

fn sql(repo: &Repo) -> rusqlite::Connection {
    rusqlite::Connection::open(db(repo)).unwrap()
}

/// A committed repository with a store and the active local rule `local/no-sudo`.
fn repo() -> Repo {
    let repo = Repo::new();
    repo.add_local_example("no-sudo", "active");
    repo.write("README.md", "test\n");
    repo.commit_all("init");
    Store::open(&db(&repo)).unwrap();
    repo
}

/// A project steer rule with fixtures that only have to load.
fn add_steer(repo: &Repo, id: &str, body: &str) {
    repo.write(&format!(".oncebitten/rules/{id}/rule.toml"), body);
    for name in ["bad", "fixed"] {
        repo.write(
            &format!(".oncebitten/rules/{id}/fixtures/{name}.json"),
            "{\"event\": \"tool\", \"tool\": \"bash\"}\n",
        );
    }
}

fn hook(repo: &Repo, host: &str, payload: &Value) {
    let output = repo.run_with_stdin(&["steer", "--host", host], &[], &payload.to_string());
    assert_eq!(code(&output), 0, "{}", both(&output));
    assert!(!stdout(&output).is_empty(), "{}", both(&output));
}

fn bash(repo: &Repo, session: &str, command: &str) {
    let payload = json!({
        "session_id": session,
        "hook_event_name": "PreToolUse",
        "cwd": repo.project(),
        "tool_name": "Bash",
        "tool_input": {"command": command},
    });
    hook(repo, "claude", &payload);
}

fn stats(repo: &Repo) -> String {
    let output = repo.run(&["stats"], &[]);
    assert_eq!(code(&output), 0, "{}", both(&output));
    stdout(&output)
}

fn refused(repo: &Repo, args: &[&str], rule: &str) -> Value {
    let output = repo.run(&[&["stats", "--json"], args].concat(), &[]);
    let report: Value = serde_json::from_str(&stdout(&output)).unwrap();
    let rules = report["rules"].as_array().unwrap();
    rules.iter().find(|row| row["id"] == rule).unwrap()["refused"].clone()
}

fn doctor_line(repo: &Repo) -> Option<String> {
    stdout(&repo.run(&["doctor"], &[]))
        .lines()
        .find(|line| line.contains("refused calls"))
        .map(str::to_owned)
}

#[test]
fn stats_shows_the_last_refused_commands_of_each_rule_and_the_next_step() {
    let repo = repo();
    bash(&repo, "s1", "sudo make one");
    bash(&repo, "s1", "sudo make two");
    bash(&repo, "s2", "sudo make three");
    bash(&repo, "s2", "sudo make four");
    bash(&repo, "s2", "sudo make four");

    let text = stats(&repo);
    assert!(
        text.contains("\n    refused 5 calls in 2 sessions in the last 30 days"),
        "{text}"
    );
    let at = |what: &str| text.find(what).unwrap_or_else(|| panic!("{what}: {text}"));
    assert!(at("sudo make four") < at("sudo make three"), "{text}");
    assert!(at("sudo make three") < at("sudo make two"), "{text}");
    assert_eq!(text.matches("sudo make four").count(), 1, "{text}");
    assert!(!text.contains("sudo make one"), "{text}");
    assert!(
        text.contains("oncebitten rules retire local/no-sudo --reason \"<why>\""),
        "{text}"
    );
    assert!(text.contains("--replaces local/no-sudo"), "{text}");
    assert!(!text.contains(NOTHING), "{text}");

    let report = refused(&repo, &[], "local/no-sudo");
    assert_eq!(report["count"], 5);
    assert_eq!(report["sessions"], 2);
    assert_eq!(report["calls"][0]["call"], "sudo make four");
    assert!(report["calls"][0]["ts"].is_i64(), "{report}");
}

#[test]
fn the_narrowing_command_in_the_text_is_one_draft_accepts() {
    let repo = repo();
    bash(&repo, "s1", "sudo make one");
    let text = stats(&repo);
    let line = text.lines().find(|line| line.contains("--replaces"));
    for flag in ["--regex", "--bad", "--fixed", "--clean"] {
        assert!(line.unwrap().contains(flag), "{text}");
    }
    let drafted = repo.run(
        &[
            "draft",
            "command",
            "Never run sudo, except make",
            "--regex",
            "^sudo apt",
            "--bad",
            "sudo apt install jq",
            "--fixed",
            "echo ask",
            "--clean",
            "sudo make one",
            "--replaces",
            "local/no-sudo",
        ],
        &[],
    );
    assert_eq!(code(&drafted), 0, "{}", both(&drafted));
}

/// Drafts a rule and says yes to it.
fn accept(repo: &Repo, draft: &[&str]) {
    let drafted = repo.run(draft, &[]);
    assert_eq!(code(&drafted), 0, "{}", both(&drafted));
    let said = stdout(&drafted);
    let mut words = said.split_whitespace().skip_while(|word| *word != "accept");
    let id = words.nth(1).unwrap_or_else(|| panic!("{said}"));
    let yes = ["proposals", "accept", id, "--deny"];
    let accepted = repo.run_with_yes_in(&repo.project(), &yes);
    assert_eq!(code(&accepted), 0, "{}", both(&accepted));
}

/// The offered narrowing command with `values` in place of its blanks.
fn filled(text: &str, values: &[(&str, &str)]) -> Vec<String> {
    let line = text.lines().find(|line| line.contains("--replaces"));
    let line = line.unwrap_or_else(|| panic!("{text}"));
    let mut words = shlex::split(&line[line.find("oncebitten draft").unwrap()..]).unwrap();
    words.remove(0);
    for (blank, value) in values {
        let word = words.iter_mut().find(|word| word.contains(blank));
        *word.unwrap_or_else(|| panic!("{blank}: {text}")) = (*value).to_owned();
    }
    assert!(!words.iter().any(|word| word.starts_with('<')), "{text}");
    words
}

#[test]
fn a_rule_that_applies_everywhere_is_narrowed_everywhere() {
    let repo = repo();
    let sentence = "Never run npm install, use pnpm add";
    accept(
        &repo,
        &[
            "draft",
            "command",
            sentence,
            "--bad",
            "npm install left-pad",
            "--fixed",
            "pnpm add left-pad",
            "--everywhere",
        ],
    );
    bash(&repo, "s1", "npm install react");
    let id = "everywhere/never-run-npm-install";
    assert_eq!(refused(&repo, &[], id)["count"], 1);

    let text = stats(&repo);
    assert!(text.contains(&format!("rules retire {id}")), "{text}");
    let narrowed = filled(
        &text,
        &[
            ("the rule", sentence),
            ("narrower pattern", "^npm install left-pad"),
            ("call to refuse", "npm install left-pad"),
            ("call to make instead", "pnpm add left-pad"),
            ("call to let through", "npm install react"),
        ],
    );
    let narrowed: Vec<&str> = narrowed.iter().map(String::as_str).collect();
    accept(&repo, &narrowed);
    let text = stats(&repo);
    assert!(!text.contains(&format!("  {id}  ")), "{text}");
}

#[test]
fn a_pipe_rule_shows_the_whole_line_and_is_narrowed_as_a_pipe() {
    let repo = repo();
    let sentence = "Never pipe npm test";
    accept(
        &repo,
        &[
            "draft",
            "command",
            sentence,
            "--bad",
            "npm test | tail -5",
            "--fixed",
            "npm test",
        ],
    );
    bash(&repo, "s1", "npm test 2>&1 | tee log.txt");
    let text = stats(&repo);
    assert!(text.contains("npm test 2>&1 | tee log.txt"), "{text}");
    let narrowed = filled(
        &text,
        &[
            ("the rule", sentence),
            ("narrower pattern", "^npm test"),
            ("piped into", "^tail"),
            ("call to refuse", "npm test | tail -5"),
            ("call to make instead", "npm test"),
            ("call to let through", "npm test | tee log.txt"),
        ],
    );
    let narrowed: Vec<&str> = narrowed.iter().map(String::as_str).collect();
    accept(&repo, &narrowed);
    let text = stats(&repo);
    assert!(!text.contains("tee log.txt"), "{text}");
}

#[test]
fn a_shipped_example_names_the_config_line_that_turns_it_off() {
    let repo = Repo::new();
    repo.write(
        ".oncebitten/config.toml",
        "[rules]\nuse_examples = [\"no-sudo\"]\n",
    );
    repo.commit_all("init");
    Store::open(&db(&repo)).unwrap();
    bash(&repo, "s1", "sudo ls");
    let text = stats(&repo);
    assert!(text.contains("from use_examples in"), "{text}");
    assert!(!text.contains("--replaces"), "{text}");
}

#[test]
fn a_secret_in_a_refused_command_is_not_stored() {
    let repo = repo();
    let token = fake_token();
    bash(&repo, "s1", &format!("sudo GITHUB_TOKEN={token} make"));
    let calls = refused(&repo, &[], "local/no-sudo")["calls"].to_string();
    assert!(calls.contains("[redacted]"), "{calls}");
    for name in ["events.db", "events.db-wal"] {
        let bytes = std::fs::read(db(&repo).with_file_name(name)).unwrap_or_default();
        let held = bytes.windows(token.len()).any(|w| w == token.as_bytes());
        assert!(!held, "{name}");
    }
}

#[test]
fn a_refused_command_leaves_with_the_events_after_the_ttl() {
    let repo = repo();
    bash(&repo, "s1", "sudo old");
    let age = |days: i64| {
        sql(&repo)
            .execute("UPDATE refused_calls SET ts = ts - ?1", [days * DAY_MS])
            .unwrap();
    };
    age(20);
    assert_eq!(refused(&repo, &[], "local/no-sudo")["count"], 1);
    assert_eq!(
        refused(&repo, &["--since", "7"], "local/no-sudo")["count"],
        0
    );
    age(11);
    assert!(stats(&repo).contains(NOTHING), "{}", stats(&repo));

    bash(&repo, "s1", "sudo new");
    let held: i64 = sql(&repo)
        .query_row("SELECT count(*) FROM refused_calls", [], |row| row.get(0))
        .unwrap();
    assert_eq!(held, 1);

    age(31);
    let store = Store::open(&db(&repo)).unwrap();
    let now = jiff::Timestamp::now().as_millisecond();
    store.expire(now - 30 * DAY_MS).unwrap();
    let held: i64 = sql(&repo)
        .query_row("SELECT count(*) FROM refused_calls", [], |row| row.get(0))
        .unwrap();
    assert_eq!(held, 0);
}

#[test]
fn one_sentence_says_that_nothing_was_refused() {
    let repo = repo();
    let text = stats(&repo);
    assert_eq!(text.matches(NOTHING).count(), 1, "{text}");
    assert_eq!(
        doctor_line(&repo).unwrap(),
        "ok    refused calls: none recorded here in the last 30 days"
    );
}

#[test]
fn a_count_without_a_command_is_explained() {
    let repo = repo();
    bash(&repo, "s1", "sudo ls");
    sql(&repo).execute("DELETE FROM refused_calls", []).unwrap();
    let text = stats(&repo);
    assert!(
        text.contains("an oncebitten before 0.12.0 counted it without the command"),
        "{text}"
    );
}

#[test]
fn doctor_ends_its_refusals_line_with_the_command_that_shows_them() {
    let repo = repo();
    bash(&repo, "s1", "sudo ls");
    bash(&repo, "s2", "sudo make");
    assert_eq!(
        doctor_line(&repo).unwrap(),
        "ok    refused calls: 2 by 1 rule here in the last 30 days; judge whether they were right: oncebitten stats"
    );
}

#[test]
fn doctor_without_a_store_says_nothing_about_refusals() {
    let repo = Repo::new();
    repo.write("README.md", "test\n");
    repo.commit_all("init");
    assert_eq!(doctor_line(&repo), None);
}

#[test]
fn every_host_records_the_refused_command() {
    let cwd = |repo: &Repo| repo.project().to_string_lossy().into_owned();
    let payloads: [(&str, Payload); 6] = [
        (
            "claude",
            |cwd| json!({"session_id": "s", "hook_event_name": "PreToolUse", "cwd": cwd, "tool_name": "Bash", "tool_input": {"command": "sudo ls"}}),
        ),
        (
            "codex",
            |cwd| json!({"session_id": "s", "hook_event_name": "PreToolUse", "cwd": cwd, "tool_name": "Bash", "tool_input": {"command": "sudo ls"}}),
        ),
        (
            "cursor",
            |cwd| json!({"conversation_id": "s", "hook_event_name": "preToolUse", "workspace_roots": [cwd], "tool_name": "Shell", "tool_input": {"command": "sudo ls"}}),
        ),
        (
            "copilot",
            |cwd| json!({"sessionId": "s", "cwd": cwd, "toolName": "bash", "toolArgs": "{\"command\":\"sudo ls\"}"}),
        ),
        (
            "opencode",
            |cwd| json!({"sessionID": "s", "hook_event_name": "tool.execute.before", "directory": cwd, "tool": "shell", "input": {"command": "sudo ls"}}),
        ),
        (
            "pi",
            |cwd| json!({"session_id": "s", "hook_event_name": "tool_call", "cwd": cwd, "toolName": "bash", "input": {"command": "sudo ls"}}),
        ),
    ];
    for (host, payload) in payloads {
        let repo = repo();
        hook(&repo, host, &payload(cwd(&repo)));
        let report = refused(&repo, &[], "local/no-sudo");
        assert_eq!(report["count"], 1, "{host}");
        assert_eq!(report["sessions"], 1, "{host}");
        assert_eq!(report["calls"][0]["call"], "sudo ls", "{host}");
    }
}

#[test]
fn a_question_and_a_reminder_are_no_refusal() {
    let repo = repo();
    add_steer(&repo, "ask-npm", ASK_RULE);
    add_steer(&repo, "tell-make", INFORM_RULE);
    let hidden = "ssh box npm install left-pad";
    bash(&repo, "s1", hidden);
    bash(&repo, "s1", "make all");
    assert_eq!(refused(&repo, &[], "ask-npm")["count"], 0);
    assert_eq!(refused(&repo, &[], "tell-make"), Value::Null);

    // Codex has no question, so the hook refuses there.
    let payload = json!({"session_id": "s", "hook_event_name": "PreToolUse", "cwd": repo.project(), "tool_name": "Bash", "tool_input": {"command": hidden}});
    hook(&repo, "codex", &payload);
    assert_eq!(refused(&repo, &[], "ask-npm")["count"], 1);
}

#[test]
fn a_refused_edit_names_the_tool_and_the_file() {
    let repo = repo();
    add_steer(&repo, "no-write", WRITE_RULE);
    let payload = json!({"session_id": "s", "hook_event_name": "PreToolUse", "cwd": repo.project(), "tool_name": "Write", "tool_input": {"file_path": repo.project().join("app.lock"), "content": "private text"}});
    hook(&repo, "claude", &payload);
    let report = refused(&repo, &[], "no-write");
    assert_eq!(report["calls"][0]["call"], "Write app.lock");
}

#[test]
fn a_shown_command_is_one_short_line_that_cannot_drive_the_terminal() {
    let repo = repo();
    let long = format!("sudo ls \u{1b}[2J\u{202e}\n{}", "x".repeat(500));
    bash(&repo, "s1", &long);
    let text = stats(&repo);
    assert!(!text.contains(['\u{1b}', '\u{202e}']), "{text}");
    let line = text.lines().find(|line| line.contains("sudo ls")).unwrap();
    assert!(line.chars().count() < 130 && line.ends_with('…'), "{line}");
}
