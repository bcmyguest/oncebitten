use crate::support;

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use oncebitten::config::Inputs;
use oncebitten::evidence;
use oncebitten::lifecycle;
use oncebitten::proof::{self, BackendKind, Validity};
use oncebitten::replay::LocalRunner;
use oncebitten::rule::{load_rule, Mode};
use oncebitten::store::{Kind, Outcome, ProposalRow, State, Store};
use serde_json::{json, Value};
use support::{both, code, stderr, stdout, Repo};

const BAD: &str = "import datetime\n\nx = datetime.datetime.utcnow()\n";
const HINT: &str = "oncebitten rules promote py-utcnow";
const DAY_MS: i64 = 24 * 60 * 60 * 1000;

fn db(repo: &Repo) -> PathBuf {
    repo.root.path().join("data/oncebitten/events.db")
}

/// A proven, active `py-utcnow` in warn mode, and a last commit that breaks it.
fn repo() -> Repo {
    let repo = Repo::new();
    let dir = repo.add_example("py-utcnow", "active");
    let file = dir.join("rule.toml");
    let text = fs::read_to_string(&file).unwrap();
    assert!(text.contains("mode = \"block\""));
    fs::write(
        &file,
        text.replace("mode = \"block\"", "mode = \"warn\" # on trial"),
    )
    .unwrap();
    proof::replay_rule(
        &load_rule(&dir).unwrap(),
        &PathBuf::from(env!("CARGO_BIN_EXE_oncebitten-checker")),
        &LocalRunner,
        BackendKind::OpenShell,
    );
    assert_eq!(code(&repo.run(&["rules", "sync"], &[])), 0);
    repo.commit_all("init");
    repo.write("app.py", BAD);
    repo.commit_all("bad");
    Store::open(&db(&repo)).unwrap();
    repo
}

fn inputs(repo: &Repo) -> Inputs {
    let home = repo.root.path().join("home").to_string_lossy().into_owned();
    // Windows finds the user config and data through the last two.
    let vars = ["HOME", "APPDATA", "LOCALAPPDATA"];
    Inputs {
        cwd: repo.project(),
        vars: BTreeMap::from(vars.map(|name| (name.to_owned(), home.clone()))),
    }
}

/// A push is judged by the rules its commit holds.
fn amend(repo: &Repo) {
    repo.git(&["add", "-A"]);
    repo.git(&["commit", "-q", "--amend", "--no-edit"]);
}

fn push(repo: &Repo, format: &str) -> std::process::Output {
    let args = ["gate", "pre-push", "--base", "HEAD~1", "--format", format];
    repo.run(&args, &[])
}

#[test]
fn a_warn_rule_prints_its_finding_and_passes_until_it_is_promoted() {
    let repo = repo();
    let line = "warning: py-utcnow: app.py:3:";
    for args in [
        &["check", "--base", "HEAD~1"][..],
        &["gate", "pre-push", "--base", "HEAD~1"],
        &["gate", "pr", "--base", "HEAD~1"],
    ] {
        let output = repo.run(args, &[]);
        assert_eq!(code(&output), 0, "{args:?} {}", both(&output));
        assert!(stdout(&output).contains(line), "{args:?} {}", both(&output));
    }

    let file = lifecycle::promote(&inputs(&repo), "py-utcnow").unwrap();
    assert!(fs::read_to_string(&file)
        .unwrap()
        .contains("mode = \"block\""));
    let rule = load_rule(file.parent().unwrap()).unwrap();
    assert_eq!(rule.mode, Mode::Block);
    assert_eq!(proof::validity(&rule), Validity::Valid);
    amend(&repo);
    let output = push(&repo, "text");
    assert_eq!(code(&output), 1, "{}", both(&output));
    assert!(
        stdout(&output).starts_with("py-utcnow: "),
        "{}",
        both(&output)
    );
    assert!(lifecycle::promote(&inputs(&repo), "py-utcnow").is_err());
}

#[test]
fn a_warn_rule_without_a_proof_passes_the_pull_request_gate_until_it_blocks() {
    let repo = repo();
    let dir = repo.project().join(".oncebitten/rules/py-utcnow");
    fs::remove_file(dir.join("proof.json")).unwrap();
    let args = ["gate", "pr", "--base", "HEAD~1"];
    let output = repo.run(&args, &[]);
    assert_eq!(code(&output), 0, "{}", both(&output));
    let line = "warning: py-utcnow: no replay proof";
    assert!(stderr(&output).contains(line), "{}", both(&output));

    lifecycle::promote(&inputs(&repo), "py-utcnow").unwrap();
    let output = repo.run(&args, &[]);
    assert_eq!(code(&output), 2, "{}", both(&output));
}

#[test]
fn a_warn_rule_that_could_not_run_does_not_fail_the_push() {
    let repo = repo();
    let body = "description = \"d\"\nmode = \"warn\"\nstatus = \"active\"\nengine = \"native\"\ncommand = [\"no-such-tool-here\"]\n";
    repo.add_rule("lint", &format!("id = \"lint\"\n{body}"));
    amend(&repo);
    let output = push(&repo, "text");
    assert_eq!(code(&output), 0, "{}", both(&output));
    assert!(
        stderr(&output).contains("warning: lint: could not run"),
        "{}",
        both(&output)
    );
}

#[test]
fn the_machine_formats_mark_a_warning() {
    let repo = repo();
    let output = push(&repo, "json");
    let report: Value = serde_json::from_str(&stdout(&output)).unwrap();
    assert_eq!(report["exit_code"], 0);
    assert_eq!(report["rules"][0]["outcome"], "fired");
    assert_eq!(report["rules"][0]["warn_only"], true);
    let log: Value = serde_json::from_str(&stdout(&push(&repo, "sarif"))).unwrap();
    assert_eq!(log["runs"][0]["results"][0]["level"], "warning");
    assert_eq!(log["runs"][0]["invocations"][0]["exitCode"], 0);
}

#[test]
fn the_agent_hears_that_a_warning_does_not_fail_the_push() {
    let repo = repo();
    let payload = json!({
        "session_id": "s1",
        "hook_event_name": "PostToolUse",
        "cwd": repo.project(),
        "tool_name": "Write",
        "tool_input": {"file_path": repo.project().join("app.py"), "content": ""},
        "tool_response": {"success": true},
    });
    let args = ["post-edit", "--host", "claude"];
    let output = repo.run_with_stdin(&args, &[], &payload.to_string());
    let answer: Value = serde_json::from_str(&stdout(&output)).unwrap();
    assert!(answer.get("decision").is_none(), "{answer}");
    let text = answer["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap();
    assert!(text.contains("do not fail the push gate"), "{text}");
    assert!(text.contains("app.py:3: py-utcnow"), "{text}");
}

#[test]
fn rules_list_suggests_promote_after_three_fires_and_never_promotes() {
    let repo = repo();
    for fires in 1..=3 {
        assert_eq!(code(&push(&repo, "text")), 0);
        let listed = repo.run(&["rules", "list"], &[]);
        assert_eq!(code(&listed), 0, "{}", both(&listed));
        assert!(stdout(&listed).contains("py-utcnow  warn  active"));
        assert_eq!(
            stderr(&listed).contains(HINT),
            fires == 3,
            "{fires} {}",
            both(&listed)
        );
    }
}

#[test]
fn an_agent_cannot_promote() {
    let repo = repo();
    for env in [&[][..], &[("CLAUDECODE", "1")][..]] {
        let output = repo.run(&["rules", "promote", "py-utcnow"], env);
        assert_eq!(code(&output), 2, "{}", both(&output));
        assert!(stderr(&output).contains(HINT), "{}", both(&output));
        let named = stderr(&output).contains("CLAUDECODE is set");
        assert_eq!(named, !env.is_empty(), "{}", both(&output));
    }
    let rule = load_rule(&repo.rule_dir("py-utcnow")).unwrap();
    assert_eq!(rule.mode, Mode::Warn);
}

/// Records that proposal `cluster` became the rule `rule` in `of`, `days` ago.
fn accepted(repo: &Repo, cluster: &str, rule: &str, of: &str, days: i64) {
    let ts = jiff::Timestamp::now().as_millisecond() - days * DAY_MS;
    let store = Store::open(&db(repo)).unwrap();
    store
        .insert_proposal(&ProposalRow {
            cluster: cluster.into(),
            ts,
            repo: of.into(),
            kind: Kind::Proposal,
            state: State::Accepted,
            rule: Some(rule.into()),
            dir: None,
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
    evidence::decide(&store, cluster, Outcome::Accepted, Some(rule), None, ts, 0).unwrap();
}

#[test]
fn stats_lists_a_rule_of_this_repository_that_only_warned_for_over_60_days() {
    let repo = repo();
    let here = oncebitten::proposals::repo_key(&repo.project());
    accepted(&repo, "c0", "py-utcnow", "/elsewhere", 200);
    accepted(&repo, "c1", "py-utcnow", &here, 59);
    let old = |repo: &Repo| {
        let output = repo.run(&["stats", "--json"], &[]);
        let report: Value = serde_json::from_str(&stdout(&output)).unwrap();
        report["old_warnings"].clone()
    };
    assert_eq!(old(&repo), json!([]));

    let repo = self::repo();
    let here = oncebitten::proposals::repo_key(&repo.project());
    accepted(&repo, "c1", "py-utcnow", &here, 61);
    assert_eq!(old(&repo), json!([{"id": "py-utcnow", "days": 61}]));
    let text = stdout(&repo.run(&["stats"], &[]));
    assert!(text.ends_with("  py-utcnow  61 days\n"), "{text}");
}
