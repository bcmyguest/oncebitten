use crate::support;

use std::fs;
use std::path::PathBuf;

use oncebitten::proof;
use oncebitten::proposals::State;
use oncebitten::rule::load_rule;
use oncebitten::store::{Kind, ProposalRow, Store};
use serde_json::{json, Value};
use support::{approval_secret, both, code, stderr, Repo};

const ID: &str = "c1";
const ACCEPT: &str = "oncebitten proposals accept c1 --deny";

/// A repository with the shipped `no-sudo` rule waiting as proposal `c1`.
fn waiting() -> Repo {
    let repo = Repo::new();
    let dir = repo.add_local_example("no-sudo", "proposed");
    let rule = load_rule(&dir).unwrap();
    proof::replay_steer(&rule, &PathBuf::from(env!("CARGO_BIN_EXE_oncebitten")));
    let db = repo.root.path().join("data/oncebitten/events.db");
    fs::create_dir_all(db.parent().unwrap()).unwrap();
    Store::open(&db)
        .unwrap()
        .insert_proposal(&ProposalRow {
            cluster: ID.into(),
            ts: 1,
            repo: repo.project().to_string_lossy().into_owned(),
            kind: Kind::Proposal,
            state: State::Waiting,
            rule: Some("no-sudo".into()),
            dir: Some(dir),
            proven: true,
            note: None,
            verdict: "{}".into(),
            rationale: None,
            occurrences: vec![],
            target: None,
            commit: None,
            pr_url: None,
            hits: None,
        })
        .unwrap();
    repo
}

/// The steer hook's answer to an agent that is about to run `command`.
fn hook(repo: &Repo, host: &str, mode: Option<&str>, command: &str) -> Value {
    let mut payload = json!({
        "session_id": "s",
        "cwd": repo.project(),
        "hook_event_name": "PreToolUse",
        "tool_name": "Bash",
        "tool_input": {"command": command},
    });
    if let Some(mode) = mode {
        payload["permission_mode"] = json!(mode);
    }
    let output = repo.run_with_stdin(&["steer", "--host", host], &[], &payload.to_string());
    assert_eq!(code(&output), 0, "{}", both(&output));
    serde_json::from_slice(&output.stdout).unwrap_or(Value::Null)
}

fn accept(repo: &Repo, env: &[(&str, &str)]) -> std::process::Output {
    repo.run(&["proposals", "accept", ID, "--deny"], env)
}

fn is_active(repo: &Repo) -> bool {
    fs::read_to_string(repo.local_rule_dir("no-sudo").join("rule.toml"))
        .unwrap()
        .contains("status = \"active\"")
}

#[test]
fn accept_without_a_person_is_refused_and_names_the_command() {
    let repo = waiting();
    for env in [&[][..], &[("CLAUDECODE", "1")][..]] {
        let refused = accept(&repo, env);
        assert_eq!(code(&refused), 2, "{}", both(&refused));
        assert!(stderr(&refused).contains(ACCEPT), "{}", both(&refused));
        assert!(!is_active(&repo));
    }
}

#[test]
fn claude_asks_the_person_with_the_rule_and_the_yes_accepts_once() {
    let repo = waiting();
    let answer = hook(&repo, "claude", Some("default"), ACCEPT);
    let output = &answer["hookSpecificOutput"];
    assert_eq!(output["permissionDecision"], "ask", "{answer}");
    let shown = output["permissionDecisionReason"].as_str().unwrap();
    for part in ["no-sudo", "bad:", "fixed:", "blocks the agent's command"] {
        assert!(shown.contains(part), "{shown}");
    }
    let secret = approval_secret(&answer);
    let yes = [("CLAUDECODE", "1"), ("ONCEBITTEN_APPROVAL", &secret)];
    let accepted = accept(&repo, &yes);
    assert_eq!(code(&accepted), 0, "{}", both(&accepted));
    assert!(is_active(&repo));

    let blocked = hook(&repo, "claude", Some("default"), "sudo true");
    assert_eq!(
        blocked["hookSpecificOutput"]["permissionDecision"], "deny",
        "{blocked}"
    );
}

#[test]
fn a_host_or_mode_that_cannot_ask_refuses_and_leaves_no_approval() {
    let repo = waiting();
    for (host, mode) in [
        ("claude", Some("bypassPermissions")),
        ("claude", Some("dontAsk")),
        ("claude", None),
        ("codex", Some("default")),
    ] {
        let answer = hook(&repo, host, mode, ACCEPT);
        let output = &answer["hookSpecificOutput"];
        assert_eq!(output["permissionDecision"], "deny", "{host} {mode:?}");
        let reason = output["permissionDecisionReason"].as_str().unwrap();
        assert!(reason.contains(ACCEPT), "{reason}");
        assert_eq!(code(&accept(&repo, &[])), 2);
    }
    assert!(!is_active(&repo));
}

#[test]
fn a_rule_changed_after_the_question_needs_a_new_answer() {
    let repo = waiting();
    let secret = approval_secret(&hook(&repo, "claude", Some("default"), ACCEPT));
    let fixed = repo.local_rule_dir("no-sudo").join("fixtures/fixed.json");
    let text = fs::read_to_string(&fixed).unwrap();
    fs::write(&fixed, format!("{text} \n")).unwrap();
    let yes = [("ONCEBITTEN_APPROVAL", secret.as_str())];
    assert_eq!(code(&accept(&repo, &yes)), 2);
    assert!(!is_active(&repo));
}

#[test]
fn an_open_or_refused_question_accepts_nothing_by_itself() {
    let repo = waiting();
    let answer = hook(&repo, "claude", Some("default"), ACCEPT);
    for env in [&[][..], &[("ONCEBITTEN_APPROVAL", "guess")][..]] {
        assert_eq!(code(&accept(&repo, env)), 2);
    }
    assert!(!is_active(&repo));

    hook(&repo, "claude", Some("default"), "ls");
    let secret = approval_secret(&answer);
    let yes = [("ONCEBITTEN_APPROVAL", secret.as_str())];
    let accepted = accept(&repo, &yes);
    assert_eq!(code(&accepted), 0, "{}", both(&accepted));
}

#[test]
fn a_yes_to_a_reminder_does_not_turn_on_a_block() {
    let repo = waiting();
    let secret = repo.ask_to_accept(ID);
    let yes = [("ONCEBITTEN_APPROVAL", secret.as_str())];
    assert_eq!(code(&accept(&repo, &yes)), 2);
    assert!(!is_active(&repo));
}

#[test]
fn a_question_keeps_the_rest_of_the_tool_input() {
    let repo = waiting();
    let payload = json!({
        "session_id": "s", "cwd": repo.project(), "permission_mode": "default",
        "hook_event_name": "PreToolUse", "tool_name": "Bash",
        "tool_input": {"command": ACCEPT, "timeout": 5000},
    });
    let output = repo.run_with_stdin(&["steer", "--host", "claude"], &[], &payload.to_string());
    let answer: Value = serde_json::from_slice(&output.stdout).unwrap();
    let input = &answer["hookSpecificOutput"]["updatedInput"];
    assert_eq!(input["timeout"], 5000, "{answer}");
    assert!(input["command"].as_str().unwrap().ends_with(ACCEPT));
}

#[test]
fn wrapped_accepts_are_seen_and_other_commands_are_not() {
    let repo = waiting();
    for command in [
        "bash -c 'oncebitten proposals accept c1 --deny'",
        "true && /usr/local/bin/oncebitten proposals accept --deny c1",
        "env -u CLAUDECODE oncebitten proposals accept c1 --deny",
        "oncebitten proposals accept c1 --deny 2>&1 | tail -5",
    ] {
        let answer = hook(&repo, "claude", Some("default"), command);
        assert_eq!(
            answer["hookSpecificOutput"]["permissionDecision"], "ask",
            "{command}"
        );
    }
    for command in [
        "oncebitten proposals show c1",
        "oncebitten proposals accept unknown",
        "echo 'then run proposals accept c1'",
    ] {
        assert_eq!(
            hook(&repo, "claude", Some("default"), command),
            Value::Null,
            "{command}"
        );
    }
}

#[cfg(unix)]
#[test]
fn a_person_at_a_terminal_accepts_directly_and_an_agent_there_does_not() {
    let repo = waiting();
    let exe = env!("CARGO_BIN_EXE_oncebitten");
    let line = format!("{exe} proposals accept {ID} --deny");
    let args: Vec<&str> = if cfg!(target_os = "macos") {
        vec!["-q", "/dev/null", "/bin/sh", "-c", &line]
    } else {
        vec!["-qec", &line, "/dev/null"]
    };
    let in_terminal = |agent: bool| {
        let mut command = std::process::Command::new("script");
        command
            .args(&args)
            .current_dir(repo.project())
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", repo.root.path().join("home"))
            .env("XDG_CONFIG_HOME", repo.root.path().join("xdg-config"))
            .env("XDG_DATA_HOME", repo.root.path().join("data"));
        if agent {
            command.env("CLAUDECODE", "1");
        }
        command.output().unwrap()
    };
    let as_agent = in_terminal(true);
    assert!(
        support::stdout(&as_agent).contains("CLAUDECODE is set"),
        "{as_agent:?}"
    );
    assert!(!is_active(&repo));
    let as_person = in_terminal(false);
    assert!(is_active(&repo), "{as_person:?}");
}
