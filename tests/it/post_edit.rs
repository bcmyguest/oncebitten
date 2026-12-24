use crate::support;

use std::collections::BTreeMap;
use std::time::Duration;

use oncebitten::config::Inputs;
use oncebitten::host::Host;
use oncebitten::post_edit;
use serde_json::{json, Value};
use support::{both, code, stdout, Repo};

const BAD: &str = "import datetime\n\nx = datetime.datetime.utcnow()\n";
const FIXED: &str = "import datetime\n\nx = datetime.datetime.now(datetime.UTC)\n";

fn utcnow_repo() -> Repo {
    let repo = Repo::new();
    repo.add_example("py-utcnow", "active");
    repo.write("README.md", "test\n");
    repo.commit_all("init");
    repo
}

fn claude_write(repo: &Repo, rel: &str) -> String {
    json!({
        "session_id": "s1",
        "hook_event_name": "PostToolUse",
        "cwd": repo.project(),
        "tool_name": "Write",
        "tool_input": {"file_path": repo.project().join(rel), "content": ""},
        "tool_response": {"success": true},
    })
    .to_string()
}

fn post_edit(repo: &Repo, host: &str, payload: &str) -> String {
    let output = repo.run_with_stdin(&["post-edit", "--host", host], &[], payload);
    assert_eq!(code(&output), 0, "{}", both(&output));
    stdout(&output)
}

fn parsed(text: &str) -> Value {
    serde_json::from_str(text.trim()).unwrap_or_else(|_| panic!("not JSON: {text}"))
}

#[test]
fn claude_write_of_a_bad_file_blocks_with_the_rule_id_and_line() {
    let repo = utcnow_repo();
    repo.write("src/app.py", BAD);
    let output = parsed(&post_edit(
        &repo,
        "claude",
        &claude_write(&repo, "src/app.py"),
    ));
    assert_eq!(output["decision"], "block", "{output}");
    let reason = output["reason"].as_str().unwrap();
    assert!(
        reason.contains("src/app.py:3: py-utcnow: use datetime.now(UTC)"),
        "{reason}"
    );
}

#[test]
fn an_unknown_example_in_the_config_leaves_the_other_rules_running() {
    let repo = utcnow_repo();
    repo.write(
        ".oncebitten/config.toml",
        "[rules]\nuse_examples = [\"no-such-example\"]\n",
    );
    repo.write("src/app.py", BAD);

    let output = parsed(&post_edit(
        &repo,
        "claude",
        &claude_write(&repo, "src/app.py"),
    ));

    assert_eq!(output["decision"], "block", "{output}");
}

#[test]
fn claude_write_of_the_fixed_file_prints_nothing() {
    let repo = utcnow_repo();
    repo.write("src/app.py", FIXED);
    assert_eq!(
        post_edit(&repo, "claude", &claude_write(&repo, "src/app.py")),
        ""
    );
}

#[test]
fn baselined_finding_is_suppressed() {
    let repo = utcnow_repo();
    repo.write("src/old.py", BAD);
    repo.commit_all("old violation");
    let update = repo.run(&["baseline", "update", "--yes"], &[]);
    assert_eq!(code(&update), 0, "{}", both(&update));
    assert_eq!(
        post_edit(&repo, "claude", &claude_write(&repo, "src/old.py")),
        ""
    );
}

#[test]
fn edit_of_a_file_no_rule_covers_prints_nothing() {
    let repo = utcnow_repo();
    repo.write("README.md", "changed\n");
    let payload = json!({
        "session_id": "s1",
        "hook_event_name": "PostToolUse",
        "cwd": repo.project(),
        "tool_name": "Edit",
        "tool_input": {"file_path": repo.project().join("README.md"), "old_string": "test", "new_string": "changed"},
    })
    .to_string();
    assert_eq!(post_edit(&repo, "claude", &payload), "");
}

#[test]
fn codex_apply_patch_gets_the_finding_as_additional_context() {
    let repo = utcnow_repo();
    repo.write("src/app.py", BAD);
    let payload = json!({
        "session_id": "s1",
        "hook_event_name": "PostToolUse",
        "cwd": repo.project(),
        "tool_name": "apply_patch",
        "tool_input": {"command": "*** Begin Patch\n*** Add File: src/app.py\n+x\n*** End Patch\n"},
        "tool_response": "Success",
    })
    .to_string();
    let output = parsed(&post_edit(&repo, "codex", &payload));
    assert_eq!(output["hookSpecificOutput"]["hookEventName"], "PostToolUse");
    assert!(output["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap()
        .contains("py-utcnow"));
    assert!(output.get("decision").is_none(), "{output}");
}

#[test]
fn copilot_and_pi_get_the_finding_in_their_own_keys() {
    let repo = utcnow_repo();
    repo.write("src/app.py", BAD);
    let copilot = json!({
        "sessionId": "s1",
        "cwd": repo.project(),
        "toolName": "edit",
        "toolArgs": json!({"path": "src/app.py"}).to_string(),
        "toolResult": {"resultType": "success", "textResultForLlm": "ok"},
    })
    .to_string();
    let output = parsed(&post_edit(&repo, "copilot", &copilot));
    assert!(output["additionalContext"]
        .as_str()
        .unwrap()
        .contains("py-utcnow"));

    let pi = json!({
        "hook_event_name": "tool_result",
        "cwd": repo.project(),
        "toolName": "write",
        "input": {"path": "src/app.py", "content": BAD},
    })
    .to_string();
    let output = parsed(&post_edit(&repo, "pi", &pi));
    assert!(output["context"].as_str().unwrap().contains("py-utcnow"));
}

#[test]
fn cursor_and_opencode_print_nothing() {
    let repo = utcnow_repo();
    repo.write("src/app.py", BAD);
    let payload = claude_write(&repo, "src/app.py");
    assert_eq!(post_edit(&repo, "cursor", &payload), "");
    assert_eq!(post_edit(&repo, "opencode", &payload), "");
}

#[test]
fn rules_past_the_budget_are_named_as_skipped() {
    let repo = utcnow_repo();
    repo.write("src/app.py", BAD);
    let vars: BTreeMap<String, String> = [
        ("HOME", repo.root.path().join("home")),
        ("XDG_CONFIG_HOME", repo.root.path().join("xdg-config")),
        ("XDG_DATA_HOME", repo.root.path().join("data")),
        (
            "GIT_CONFIG_GLOBAL",
            repo.root.path().join("empty.gitconfig"),
        ),
    ]
    .into_iter()
    .map(|(name, value)| (name.to_owned(), value.display().to_string()))
    .chain(
        std::env::var("PATH")
            .ok()
            .map(|path| ("PATH".to_owned(), path)),
    )
    .collect();
    let inputs = Inputs {
        cwd: repo.project(),
        vars,
    };
    let output = post_edit::run(
        Host::Claude,
        &claude_write(&repo, "src/app.py"),
        &inputs,
        Duration::ZERO,
    )
    .unwrap()
    .unwrap();
    let output = parsed(&output);
    assert!(output.get("decision").is_none(), "{output}");
    let context = output["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap();
    assert!(
        context.contains("not checked within the 2 s budget")
            && context.contains("py-utcnow on src/app.py"),
        "{context}"
    );
}

#[test]
fn hooks_install_adds_and_uninstall_removes_the_post_edit_hook() {
    let repo = utcnow_repo();
    let install = repo.run(
        &["hooks", "install", "--host", "claude", "--scope", "project"],
        &[],
    );
    assert_eq!(code(&install), 0, "{}", both(&install));
    let settings = repo.project().join(".claude/settings.json");
    let value: Value = serde_json::from_str(&std::fs::read_to_string(&settings).unwrap()).unwrap();
    let group = value["hooks"]["PostToolUse"]
        .as_array()
        .unwrap()
        .iter()
        .find(|group| group["hooks"][0]["command"] == "oncebitten post-edit --host claude")
        .unwrap_or_else(|| panic!("{value}"));
    assert_eq!(group["matcher"], "Edit|Write|MultiEdit|Bash|PowerShell");

    let again = repo.run(
        &["hooks", "install", "--host", "claude", "--scope", "project"],
        &[],
    );
    assert!(stdout(&again).starts_with("unchanged"), "{}", both(&again));

    let uninstall = repo.run(
        &[
            "hooks",
            "uninstall",
            "--host",
            "claude",
            "--scope",
            "project",
        ],
        &[],
    );
    assert_eq!(code(&uninstall), 0, "{}", both(&uninstall));
    let text = std::fs::read_to_string(&settings).unwrap();
    assert!(!text.contains("post-edit"), "{text}");
}

#[test]
fn hooks_install_writes_the_pi_post_edit_extension_and_notes_cursor_has_none() {
    let repo = utcnow_repo();
    let install = repo.run(
        &["hooks", "install", "--host", "pi", "--scope", "project"],
        &[],
    );
    assert_eq!(code(&install), 0, "{}", both(&install));
    let script = repo
        .project()
        .join(".pi/extensions/oncebitten-post-edit.js");
    let text = std::fs::read_to_string(&script).unwrap();
    assert!(
        text.contains("\"oncebitten post-edit --host pi\""),
        "{text}"
    );

    let cursor = repo.run(
        &["hooks", "install", "--host", "cursor", "--scope", "project"],
        &[],
    );
    assert_eq!(code(&cursor), 0, "{}", both(&cursor));
    assert!(
        stdout(&cursor).contains("no post-edit hook on cursor"),
        "{}",
        both(&cursor)
    );
}

#[test]
fn a_check_without_a_message_gives_the_rules_sentence_once() {
    let repo = utcnow_repo();
    let dir = repo.rule_dir("py-utcnow");
    let text = std::fs::read_to_string(dir.join("check.yml")).unwrap();
    let kept: Vec<&str> = text
        .lines()
        .filter(|line| !line.starts_with("message:"))
        .collect();
    std::fs::write(dir.join("check.yml"), kept.join("\n")).unwrap();
    let sentence = oncebitten::rule::load_rule(&dir).unwrap().description;
    repo.write("app.py", BAD);
    let said = post_edit(&repo, "claude", &claude_write(&repo, "app.py"));
    assert!(
        said.contains(&format!("app.py:3: py-utcnow: {sentence}")),
        "{said}"
    );
    assert_eq!(said.matches(&sentence).count(), 1, "{said}");
}
