use std::fs;
use std::path::{Path, PathBuf};

use oncebitten::proof;
use oncebitten::proposals::State;
use oncebitten::rule::load_rule;
use oncebitten::store::{Kind, ProposalRow, Store};
use serde_json::{json, Value};

use crate::support::{approval_secret, both, code, stderr, stdout, Repo};

const ID: &str = "c1";
const ACCEPT: &str = "oncebitten proposals accept c1";
const PROMOTE: &str = "oncebitten rules promote local/no-sudo";
const ATTENDED: (&str, &str) = ("CLAUDE_CODE_SESSION_ATTENDED", "1");
const UNATTENDED: (&str, &str) = ("CLAUDE_CODE_SESSION_ATTENDED", "0");
const HEADLESS: (&str, &str) = ("CLAUDE_CODE_ENTRYPOINT", "sdk-cli");

/// A repository with the shipped example `name` waiting as proposal `c1`.
fn waiting(name: &str) -> Repo {
    let repo = Repo::new();
    let dir = repo.add_local_example(name, "proposed");
    let rule = load_rule(&dir).unwrap();
    if name == "no-sudo" {
        proof::replay_steer(&rule, &PathBuf::from(env!("CARGO_BIN_EXE_oncebitten")));
    }
    let db = repo.root.path().join("data/oncebitten/events.db");
    fs::create_dir_all(db.parent().unwrap()).unwrap();
    let row = ProposalRow {
        cluster: ID.into(),
        ts: 1,
        repo: repo.project().to_string_lossy().into_owned(),
        kind: Kind::Proposal,
        state: State::Waiting,
        rule: Some(name.into()),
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
    };
    Store::open(&db).unwrap().insert_proposal(&row).unwrap();
    repo
}

/// `no-sudo`, active and only reminding.
fn reminding() -> Repo {
    let repo = Repo::new();
    let dir = repo.add_local_example("no-sudo", "active");
    set_action(&repo, "inform");
    let rule = load_rule(&dir).unwrap();
    proof::replay_steer(&rule, &PathBuf::from(env!("CARGO_BIN_EXE_oncebitten")));
    repo
}

fn rule_text(repo: &Repo) -> String {
    fs::read_to_string(repo.local_rule_dir("no-sudo").join("rule.toml")).unwrap()
}

fn set_action(repo: &Repo, action: &str) {
    let text = rule_text(repo).replace("action = \"deny\"", &format!("action = \"{action}\""));
    fs::write(repo.local_rule_dir("no-sudo").join("rule.toml"), text).unwrap();
}

fn is_active(repo: &Repo) -> bool {
    rule_text(repo).contains("status = \"active\"")
}

fn hook(repo: &Repo, host: &str, mode: &str, env: &[(&str, &str)], command: &str) -> Value {
    hook_in(repo, &repo.project(), host, mode, env, command)
}

fn hook_in(
    repo: &Repo,
    cwd: &Path,
    host: &str,
    mode: &str,
    env: &[(&str, &str)],
    command: &str,
) -> Value {
    let payload = json!({
        "session_id": "s",
        "cwd": cwd,
        "permission_mode": mode,
        "hook_event_name": "PreToolUse",
        "tool_name": "Bash",
        "tool_input": {"command": command},
    });
    let output = repo.run_with_stdin(&["steer", "--host", host], env, &payload.to_string());
    assert_eq!(code(&output), 0, "{}", both(&output));
    serde_json::from_slice(&output.stdout).unwrap_or(Value::Null)
}

fn decision(answer: &Value) -> &str {
    let decision = &answer["hookSpecificOutput"]["permissionDecision"];
    decision.as_str().unwrap_or("none")
}

fn reason(answer: &Value) -> &str {
    let reason = &answer["hookSpecificOutput"]["permissionDecisionReason"];
    reason.as_str().unwrap_or_default()
}

#[test]
fn a_person_at_a_session_that_skips_prompts_is_still_asked() {
    let repo = waiting("no-sudo");
    let answer = hook(&repo, "claude", "bypassPermissions", &[ATTENDED], ACCEPT);
    assert_eq!(decision(&answer), "ask", "{answer}");
    let secret = approval_secret(&answer);
    let yes = [("CLAUDECODE", "1"), ("ONCEBITTEN_APPROVAL", &*secret)];
    let accepted = repo.run(&["proposals", "accept", ID], &yes);
    assert_eq!(code(&accepted), 0, "{}", both(&accepted));
    assert!(is_active(&repo));
}

#[test]
fn a_session_nobody_attends_is_refused_with_the_command_to_paste() {
    let repo = waiting("no-sudo");
    let modes = [
        "default",
        "plan",
        "acceptEdits",
        "auto",
        "bypassPermissions",
    ];
    for mode in modes {
        for env in [
            &[UNATTENDED][..],
            &[HEADLESS][..],
            &[ATTENDED, HEADLESS][..],
        ] {
            let answer = hook(&repo, "claude", mode, env, ACCEPT);
            assert_eq!(decision(&answer), "deny", "{mode} {env:?} {answer}");
            assert!(reason(&answer).contains("proposals accept c1"), "{answer}");
        }
    }
    for (host, mode, env) in [
        ("claude", "bypassPermissions", &[][..]),
        ("claude", "dontAsk", &[ATTENDED][..]),
        ("codex", "default", &[ATTENDED][..]),
    ] {
        let answer = hook(&repo, host, mode, env, ACCEPT);
        assert_eq!(decision(&answer), "deny", "{host} {mode} {answer}");
    }
    let cursor = hook(&repo, "cursor", "default", &[ATTENDED], ACCEPT);
    assert_eq!(cursor["permission"], "deny", "{cursor}");
    assert!(!repo.root.path().join("data/oncebitten/approvals").exists());
}

#[test]
fn an_accept_beside_anything_else_is_refused_and_says_to_run_it_alone() {
    let repo = waiting("no-sudo");
    for command in [
        "cd . && oncebitten proposals accept c1",
        "true; oncebitten proposals accept c1",
        "oncebitten proposals accept c1 & true",
        "oncebitten proposals accept c1\ntrue",
        "oncebitten proposals accept c1 2>&1 | tail -5",
        "yes | oncebitten proposals accept c1",
        "oncebitten proposals accept c1 > /tmp/out",
        "oncebitten proposals accept c1 --yes",
        "oncebitten proposals accept c1 c1",
        "oncebitten proposals accept c1 --deny --remind",
        "bash -c 'oncebitten proposals accept c1'",
        "env -u CLAUDECODE oncebitten proposals accept c1",
        "CLAUDECODE= oncebitten proposals accept c1",
        "ONCEBITTEN_APPROVAL=guess oncebitten proposals accept c1",
        "echo $(oncebitten proposals accept c1)",
        "$(touch x)/oncebitten proposals accept c1",
    ] {
        let answer = hook(&repo, "claude", "default", &[ATTENDED], command);
        assert_eq!(decision(&answer), "deny", "{command}: {answer}");
        let said = reason(&answer);
        assert!(said.contains("Run it alone"), "{command}: {said}");
        assert!(said.contains("proposals accept c1"), "{command}: {said}");
    }
    assert!(!repo.root.path().join("data/oncebitten/approvals").exists());
    for command in [
        " oncebitten proposals accept c1 --deny ",
        "oncebitten proposals accept --remind c1",
        "/usr/local/bin/oncebitten proposals accept c1",
        "'/opt/my tools/oncebitten' proposals accept c1",
        "C:/tools/oncebitten.exe proposals accept c1",
    ] {
        let answer = hook(&repo, "claude", "default", &[ATTENDED], command);
        assert_eq!(decision(&answer), "ask", "{command}: {answer}");
    }
}

#[test]
fn an_unknown_id_gets_no_question_and_accepts_nothing() {
    let repo = waiting("no-sudo");
    let command = "oncebitten proposals accept unknown";
    let answer = hook(&repo, "claude", "default", &[ATTENDED], command);
    assert_eq!(answer, Value::Null);
    let accepted = repo.run(&["proposals", "accept", "unknown"], &[("CLAUDECODE", "1")]);
    assert_eq!(code(&accepted), 2, "{}", both(&accepted));
    assert!(!is_active(&repo));
}

#[test]
fn a_command_the_hook_cannot_see_accepts_nothing() {
    let repo = waiting("no-sudo");
    let answer = hook(&repo, "claude", "default", &[ATTENDED], "ob accept c1");
    assert_eq!(answer, Value::Null);
    for env in [
        &[("CLAUDECODE", "1")][..],
        &[("ONCEBITTEN_APPROVAL", "guess")][..],
        &[][..],
    ] {
        let refused = repo.run(&["proposals", "accept", ID], env);
        assert_eq!(code(&refused), 2, "{}", both(&refused));
        assert!(!is_active(&repo));
    }
}

#[test]
fn the_question_shows_what_it_matches_where_and_the_hash_that_show_prints() {
    for (name, matches) in [("no-sudo", "sudo"), ("py-utcnow", "utcnow")] {
        let repo = waiting(name);
        let answer = hook(&repo, "claude", "default", &[ATTENDED], ACCEPT);
        let said = reason(&answer);
        let hash = proof::dir_hash(&repo.local_rule_dir(name)).unwrap();
        let hash = format!("contents: sha256 {hash}");
        for part in [name, "effect: ", "applies: in ", "matches:", matches, &hash] {
            assert!(said.contains(part), "{part}: {said}");
        }
        // Claude Code shows about the first 11 lines of a question.
        assert!(said.lines().nth(1).unwrap().contains(&hash), "{said}");
        let shown = repo.run(&["proposals", "show", ID], &[]);
        assert!(stdout(&shown).contains(&hash), "{}", both(&shown));
    }
}

#[test]
fn an_edited_proposal_asks_again_with_another_hash() {
    let repo = waiting("no-sudo");
    let before = hook(&repo, "claude", "default", &[ATTENDED], ACCEPT);
    set_action(&repo, "inform");
    let secret = approval_secret(&before);
    let yes = [("CLAUDECODE", "1"), ("ONCEBITTEN_APPROVAL", &*secret)];
    let refused = repo.run(&["proposals", "accept", ID], &yes);
    assert_eq!(code(&refused), 2, "{}", both(&refused));
    assert!(!is_active(&repo));
    let after = hook(&repo, "claude", "default", &[ATTENDED], ACCEPT);
    assert_eq!(decision(&after), "ask", "{after}");
    assert_ne!(reason(&before), reason(&after));
}

#[test]
fn a_yes_makes_a_reminder_block_and_covers_only_that_rule() {
    let repo = reminding();
    let promote = ["rules", "promote", "local/no-sudo"];
    let refused = repo.run(&promote, &[("CLAUDECODE", "1")]);
    assert_eq!(code(&refused), 2, "{}", both(&refused));
    assert!(stderr(&refused).contains("Only a person can make a rule block"));

    let hidden = format!("cd . && {PROMOTE}");
    let answer = hook(&repo, "claude", "default", &[ATTENDED], &hidden);
    assert_eq!(decision(&answer), "deny", "{answer}");
    assert!(reason(&answer).contains("Run it alone"), "{answer}");
    let answer = hook(&repo, "claude", "default", &[UNATTENDED], PROMOTE);
    assert_eq!(decision(&answer), "deny", "{answer}");

    for mode in ["default", "bypassPermissions"] {
        let repo = reminding();
        let answer = hook(&repo, "claude", mode, &[ATTENDED], PROMOTE);
        assert_eq!(decision(&answer), "ask", "{answer}");
        for part in [
            "Make this rule block?",
            "no-sudo",
            "matches: ",
            "contents: sha256 ",
        ] {
            assert!(reason(&answer).contains(part), "{part}: {answer}");
        }
        let secret = approval_secret(&answer);
        let yes = [("CLAUDECODE", "1"), ("ONCEBITTEN_APPROVAL", &*secret)];
        let promoted = repo.run(&promote, &yes);
        assert_eq!(code(&promoted), 0, "{}", both(&promoted));
        assert!(rule_text(&repo).contains("action = \"deny\""));
    }
}

#[cfg(unix)]
#[test]
fn a_yes_holds_when_the_session_reached_the_project_through_a_link() {
    let repo = reminding();
    let link = repo.root.path().join("link");
    std::os::unix::fs::symlink(repo.project(), &link).unwrap();
    let answer = hook_in(&repo, &link, "claude", "default", &[ATTENDED], PROMOTE);
    assert_eq!(decision(&answer), "ask", "{answer}");
    let secret = approval_secret(&answer);
    let yes = [("CLAUDECODE", "1"), ("ONCEBITTEN_APPROVAL", &*secret)];
    let promoted = repo.run(&["rules", "promote", "local/no-sudo"], &yes);
    assert_eq!(code(&promoted), 0, "{}", both(&promoted));
}

#[test]
fn turning_a_rule_off_stays_refused_where_prompts_are_skipped() {
    let repo = reminding();
    let retire = "oncebitten rules retire no-sudo --reason r";
    let answer = hook(&repo, "claude", "bypassPermissions", &[ATTENDED], retire);
    assert_eq!(decision(&answer), "deny", "{answer}");
    let answer = hook(&repo, "claude", "default", &[UNATTENDED], retire);
    assert_eq!(decision(&answer), "deny", "{answer}");
}
