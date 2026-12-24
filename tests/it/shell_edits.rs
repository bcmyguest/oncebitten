use crate::support;

use std::path::Path;
use std::time::Duration;

use oncebitten::config::Inputs;
use oncebitten::host::Host;
use oncebitten::post_edit;
use serde_json::{json, Value};
use support::{both, code, stdout, Repo};

const CLAUDE_PRE: &str = include_str!("../fixtures/claude/PreToolUse.json");
const CLAUDE_POST: &str = include_str!("../fixtures/claude/PostToolUse.json");
const CLAUDE_FAILED: &str = include_str!("../fixtures/claude/PostToolUseFailure.json");
const CODEX_PRE: &str = include_str!("../fixtures/codex/PreToolUse.json");
const CODEX_POST: &str = include_str!("../fixtures/codex/PostToolUse.json");
const GOOD: &str = "import datetime\n";
const BAD: &str = "import datetime\n\nx = datetime.datetime.utcnow()\n";
const MANY: usize = 300;

fn utcnow_repo() -> Repo {
    let repo = Repo::new();
    repo.add_example("py-utcnow", "active");
    repo.write("app.py", GOOD);
    repo.commit_all("init");
    repo
}

/// A recorded payload, for this repository and one tool call.
fn payload(recorded: &str, cwd: &Path, call: &str) -> String {
    let mut value: Value = serde_json::from_str(recorded).unwrap();
    value["session_id"] = json!("s1");
    value["cwd"] = json!(cwd);
    value["tool_use_id"] = json!(call);
    value.to_string()
}

fn hook(repo: &Repo, args: &[&str], payload: &str) -> String {
    let output = repo.run_with_stdin(args, &[], payload);
    assert_eq!(code(&output), 0, "{}", both(&output));
    assert!(output.stderr.is_empty(), "{}", both(&output));
    stdout(&output)
}

/// What Claude is told about a command that does `work`.
fn told(repo: &Repo, work: impl FnOnce()) -> String {
    let dir = repo.project();
    let steer = ["steer", "--host", "claude"];
    hook(repo, &steer, &payload(CLAUDE_PRE, &dir, "call"));
    work();
    let post = ["post-edit", "--host", "claude"];
    hook(repo, &post, &payload(CLAUDE_POST, &dir, "call"))
}

fn reason(output: &str) -> String {
    let value: Value =
        serde_json::from_str(output).unwrap_or_else(|_| panic!("not JSON: {output:?}"));
    assert_eq!(value["decision"], "block", "{value}");
    value["reason"].as_str().unwrap().to_owned()
}

fn claude_write(repo: &Repo, rel: &str) -> String {
    let payload = json!({
        "session_id": "s1",
        "hook_event_name": "PostToolUse",
        "cwd": repo.project(),
        "tool_name": "Write",
        "tool_input": {"file_path": repo.project().join(rel).components().collect::<std::path::PathBuf>(), "content": ""},
        "tool_response": {"success": true},
    });
    let post = ["post-edit", "--host", "claude"];
    hook(repo, &post, &payload.to_string())
}

#[cfg(unix)]
fn sh(repo: &Repo, line: &str) {
    let config = repo.root.path().join("empty.gitconfig");
    let status = std::process::Command::new("sh")
        .args(["-c", line])
        .current_dir(repo.project())
        .env("GIT_CONFIG_GLOBAL", config)
        .status()
        .unwrap();
    assert!(status.success(), "{line}");
}

#[cfg(unix)]
#[test]
fn every_way_a_command_writes_a_file_is_told() {
    for line in [
        "cat >> app.py <<'EOF'\nx = datetime.datetime.utcnow()\nEOF",
        "sed -i.bak 's/^import datetime$/import datetime; x = datetime.datetime.utcnow()/' app.py",
        "echo 'x = datetime.datetime.utcnow()' | tee -a app.py > /dev/null",
        "echo 'echo \"x = datetime.datetime.utcnow()\" >> app.py' > w.sh && sh w.sh",
        "echo 'x = datetime.datetime.utcnow()' >> app.py && git commit -qam work",
        "echo 'x = datetime.datetime.utcnow()' >> app.py && git add app.py",
        "echo 'x = datetime.datetime.utcnow()' >> app.py && git commit -qa --amend -m init",
        "git checkout -qb topic && echo 'x = datetime.datetime.utcnow()' >> app.py && git commit -qam work",
        "mkdir -p 'new dir' && echo 'x = datetime.datetime.utcnow()' > 'new dir/app.py'",
    ] {
        let repo = utcnow_repo();
        let reason = reason(&told(&repo, || sh(&repo, line)));
        assert!(reason.contains("app.py:"), "{line}: {reason}");
        assert!(reason.contains("py-utcnow"), "{line}: {reason}");
    }
}

#[test]
fn a_failed_command_that_wrote_a_bad_line_is_told() {
    let repo = utcnow_repo();
    let dir = repo.project();
    let steer = ["steer", "--host", "claude"];
    hook(&repo, &steer, &payload(CLAUDE_PRE, &dir, "call"));
    repo.write("app.py", BAD);
    let post = ["post-edit", "--host", "claude"];
    let output = hook(&repo, &post, &payload(CLAUDE_FAILED, &dir, "call"));
    let value: Value = serde_json::from_str(&output).unwrap();
    let answer = &value["hookSpecificOutput"];
    assert_eq!(answer["hookEventName"], "PostToolUseFailure", "{value}");
    let context = answer["additionalContext"].as_str().unwrap();
    assert!(context.contains("app.py:3: py-utcnow"), "{context}");
}

#[test]
fn codex_is_told_as_added_context() {
    let repo = utcnow_repo();
    let dir = repo.project();
    let steer = ["steer", "--host", "codex"];
    hook(&repo, &steer, &payload(CODEX_PRE, &dir, "call"));
    repo.write("app.py", BAD);
    let post = ["post-edit", "--host", "codex"];
    let output = hook(&repo, &post, &payload(CODEX_POST, &dir, "call"));
    let value: Value = serde_json::from_str(&output).unwrap();
    let context = &value["hookSpecificOutput"]["additionalContext"];
    assert!(context.as_str().unwrap().contains("app.py:3"), "{value}");
}

/// Copilot names no call in its payloads.
#[test]
fn copilot_is_told_of_each_of_two_parallel_commands() {
    let repo = utcnow_repo();
    let payload = |command: &str, done: bool| {
        let mut value = json!({
            "sessionId": "s1",
            "cwd": repo.project(),
            "toolName": "bash",
            "toolArgs": json!({"command": command}).to_string(),
        });
        if done {
            value["toolResult"] = json!({"resultType": "success", "textResultForLlm": ""});
        }
        value.to_string()
    };
    let steer = ["steer", "--host", "copilot"];
    let post = ["post-edit", "--host", "copilot"];
    hook(&repo, &steer, &payload("one", false));
    repo.write("one.py", BAD);
    hook(&repo, &steer, &payload("two", false));
    let one = hook(&repo, &post, &payload("one", true));
    assert!(one.contains("one.py:3"), "{one}");
    repo.write("two.py", BAD);
    let two = hook(&repo, &post, &payload("two", true));
    assert!(two.contains("two.py:3") && !two.contains("one.py"), "{two}");
}

#[test]
fn a_command_that_changes_nothing_is_silent_about_a_dirty_file() {
    let repo = utcnow_repo();
    repo.write("app.py", BAD);
    repo.write("new.py", BAD);
    assert_eq!(told(&repo, || {}), "");
    assert_eq!(told(&repo, || drop(repo.commit_all("theirs"))), "");
}

#[test]
fn a_hit_is_told_once() {
    let repo = utcnow_repo();
    let first = reason(&told(&repo, || repo.write("app.py", BAD)));
    assert!(first.contains("app.py:3"), "{first}");
    assert_eq!(told(&repo, || {}), "");
    let moved = format!("# moved\n{BAD}");
    assert_eq!(told(&repo, || repo.write("app.py", &moved)), "");
    let second = format!("{moved}y = datetime.datetime.utcnow()\n");
    let second = reason(&told(&repo, || repo.write("app.py", &second)));
    assert!(second.contains("app.py:5"), "{second}");
    assert!(!second.contains("app.py:4"), "{second}");
}

#[test]
fn a_hit_that_was_fixed_and_comes_back_is_told_again() {
    let repo = utcnow_repo();
    reason(&told(&repo, || repo.write("app.py", BAD)));
    assert_eq!(told(&repo, || repo.write("app.py", GOOD)), "");
    reason(&told(&repo, || repo.write("app.py", BAD)));
}

#[test]
fn a_hit_the_edit_tool_told_is_not_told_after_a_command() {
    let repo = utcnow_repo();
    repo.write("src/app.py", BAD);
    reason(&claude_write(&repo, "src/app.py"));
    let more = format!("{BAD}y = 1\n");
    assert_eq!(told(&repo, || repo.write("src/app.py", &more)), "");
    reason(&claude_write(&repo, "src/app.py"));
}

#[test]
fn a_told_hit_is_not_repeated_after_a_check_that_ran_out_of_time() {
    let repo = utcnow_repo();
    reason(&told(&repo, || repo.write("app.py", BAD)));
    let dir = repo.project();
    let steer = ["steer", "--host", "claude"];
    hook(&repo, &steer, &payload(CLAUDE_PRE, &dir, "late"));
    repo.write("app.py", &format!("{BAD}y = 1\n"));
    let at = |name: &str| repo.root.path().join(name).display().to_string();
    let inputs = Inputs {
        cwd: dir.clone(),
        vars: [
            ("XDG_CONFIG_HOME", at("config")),
            ("XDG_DATA_HOME", at("data")),
            ("GIT_CONFIG_GLOBAL", at("empty.gitconfig")),
            ("PATH", std::env::var("PATH").unwrap()),
        ]
        .into_iter()
        .map(|(name, value)| (name.to_owned(), value))
        .collect(),
    };
    let late = post_edit::run(
        Host::Claude,
        &payload(CLAUDE_POST, &dir, "late"),
        &inputs,
        Duration::ZERO,
    );
    assert!(late.unwrap().unwrap().contains("not checked"));
    let more = format!("{BAD}y = 2\n");
    assert_eq!(told(&repo, || repo.write("app.py", &more)), "");
}

#[test]
fn a_baselined_hit_stays_silent_when_a_command_rewrites_its_file() {
    let repo = utcnow_repo();
    repo.write("app.py", BAD);
    let output = repo.run_with_yes(&["baseline", "update"]);
    assert_eq!(code(&output), 0, "{}", both(&output));
    repo.commit_all("baseline");
    let longer = format!("{BAD}y = 1\n");
    assert_eq!(told(&repo, || repo.write("app.py", &longer)), "");
}

/// A repository whose branch `other` adds `MANY` files with a hit each.
fn with_other_branch() -> Repo {
    let repo = utcnow_repo();
    repo.git(&["checkout", "-q", "-b", "other"]);
    for n in 0..MANY {
        repo.write(&format!("many/f{n}.py"), &format!("{BAD}n = {n}\n"));
    }
    repo.commit_all("other");
    repo.git(&["checkout", "-q", "main"]);
    repo
}

#[test]
fn git_commands_that_bring_other_work_are_silent() {
    let cases: [&[&str]; 8] = [
        &["checkout", "-q", "other"],
        &["merge", "-q", "other"],
        &["merge", "-q", "--no-ff", "--no-edit", "other"],
        &["merge", "-q", "--no-commit", "--no-ff", "other"],
        &["cherry-pick", "other"],
        &["cherry-pick", "-n", "other"],
        &["pull", "-q", ".", "other"],
        &["checkout", "-q", "other", "--", "many"],
    ];
    for args in cases {
        let repo = with_other_branch();
        assert_eq!(told(&repo, || drop(repo.git(args))), "", "{args:?}");
    }
}

#[test]
fn a_stash_and_a_reset_are_silent() {
    let repo = with_other_branch();
    repo.git(&["checkout", "-q", "other"]);
    let reset = || drop(repo.git(&["reset", "-q", "HEAD~1"]));
    assert_eq!(told(&repo, reset), "");
    let push = || drop(repo.git(&["stash", "push", "-q", "-u"]));
    assert_eq!(told(&repo, push), "");
    let pop = || drop(repo.git(&["stash", "pop", "-q"]));
    assert_eq!(told(&repo, pop), "");
}

#[test]
fn a_merge_that_stops_on_a_conflict_is_silent() {
    let repo = with_other_branch();
    repo.git(&["checkout", "-q", "other"]);
    repo.write("app.py", "import os\n");
    repo.commit_all("theirs");
    repo.git(&["checkout", "-q", "main"]);
    repo.write("app.py", "import re\n");
    repo.commit_all("ours");
    let merge = || {
        let output = std::process::Command::new("git")
            .args(["merge", "-q", "other"])
            .current_dir(repo.project())
            .output()
            .unwrap();
        assert!(!output.status.success());
    };
    assert_eq!(told(&repo, merge), "");
}

#[test]
fn a_bad_line_committed_after_a_merge_in_one_command_is_told_alone() {
    let repo = with_other_branch();
    let work = || {
        repo.git(&["merge", "-q", "--no-ff", "--no-edit", "other"]);
        repo.write("app.py", BAD);
        repo.commit_all("mine");
    };
    let reason = reason(&told(&repo, work));
    assert!(reason.contains("app.py:3"), "{reason}");
    assert!(!reason.contains("many/"), "{reason}");
}

#[test]
fn a_command_that_writes_many_bad_files_gets_a_short_answer() {
    let repo = utcnow_repo();
    let work = || {
        for n in 0..MANY {
            repo.write(&format!("many/f{n}.py"), BAD);
        }
    };
    let reason = reason(&told(&repo, work));
    let hits = reason.matches(": py-utcnow: ").count();
    assert!((1..=20).contains(&hits), "{hits} hits: {reason}");
    assert!(reason.contains("oncebitten check"), "{reason}");
    assert!(reason.lines().count() < 70, "{reason}");
}

#[test]
fn a_linked_worktree_is_checked_where_the_command_ran() {
    let repo = utcnow_repo();
    let linked = repo.root.path().join("linked");
    let linked_arg = linked.to_str().unwrap();
    repo.git(&["worktree", "add", "-q", "-b", "linked", linked_arg]);
    let steer = ["steer", "--host", "claude"];
    hook(&repo, &steer, &payload(CLAUDE_PRE, &linked, "call"));
    std::fs::write(linked.join("app.py"), BAD).unwrap();
    let post = ["post-edit", "--host", "claude"];
    let output = hook(&repo, &post, &payload(CLAUDE_POST, &linked, "call"));
    assert!(reason(&output).contains("app.py:3"), "{output}");
}

#[test]
fn an_install_from_an_older_version_is_named_by_doctor_and_mended() {
    for (host, dir, file, old, new) in [
        (
            "claude",
            ".claude",
            ".claude/settings.json",
            "Edit|Write|MultiEdit",
            "Edit|Write|MultiEdit|Bash|PowerShell",
        ),
        (
            "codex",
            ".codex",
            ".codex/hooks.json",
            "apply_patch|Edit|Write",
            "apply_patch|Edit|Write|Bash",
        ),
    ] {
        let repo = utcnow_repo();
        std::fs::create_dir_all(repo.root.path().join("home").join(dir)).unwrap();
        let command = format!("oncebitten post-edit --host {host}");
        let theirs = json!({"type": "command", "command": "theirs"});
        let ours = json!({"type": "command", "command": command});
        let before = json!({"hooks": {"PostToolUse": [{"matcher": old, "hooks": [theirs, ours]}]}});
        repo.write(file, &before.to_string());

        let doctor = both(&repo.run(&["doctor"], &[]));
        let line = format!("warn  post-edit {host}: ");
        let at = doctor.find(&line).unwrap_or_else(|| panic!("{doctor}"));
        assert!(doctor[at..].contains("shell command"), "{doctor}");
        let fix = format!("oncebitten hooks install --host {host} --scope project");
        assert!(doctor[at..].contains(&fix), "{doctor}");

        let install = ["hooks", "install", "--host", host, "--scope", "project"];
        assert_eq!(code(&repo.run(&install, &[])), 0);
        let text = std::fs::read_to_string(repo.project().join(file)).unwrap();
        let value: Value = serde_json::from_str(&text).unwrap();
        let groups = value["hooks"]["PostToolUse"].as_array().unwrap();
        let of = |command: &str| -> Vec<&str> {
            groups
                .iter()
                .filter(|group| group["hooks"].to_string().contains(command))
                .map(|group| group["matcher"].as_str().unwrap_or_default())
                .collect()
        };
        assert_eq!(of("theirs"), [old], "{text}");
        assert_eq!(of("post-edit"), [new], "{text}");

        let again = repo.run(&install, &[]);
        assert!(stdout(&again).starts_with("unchanged"), "{}", both(&again));
        let doctor = both(&repo.run(&["doctor"], &[]));
        let line = format!("ok    post-edit {host}: hook in");
        assert!(doctor.contains(&line), "{doctor}");
    }
}
