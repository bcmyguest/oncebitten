use crate::support;

use std::fs;
use std::path::PathBuf;

use oncebitten::proof::{self, BackendKind, PROOF_FILE};
use oncebitten::replay::{LocalRunner, Verdict};
use oncebitten::rule::load_rule;
use support::{both, code, stderr, stdout, Repo};

const CHECKER: &str = env!("CARGO_BIN_EXE_oncebitten-checker");
const BAD: &str = "import datetime\nstamp = datetime.datetime.utcnow()\n";
const OTHER_BAD: &str = "import datetime\nwhen = datetime.utcnow()\n";
/// The OASIS SARIF 2.1.0 schema, errata 01, vendored unchanged.
const SARIF_SCHEMA: &str = include_str!("../fixtures/sarif-schema-2.1.0.json");

/// Writes a proof for a project rule. The local runner stands in for the
/// sandbox here; tests/it/proof.rs covers the real OpenShell path.
fn prove(repo: &Repo, id: &str) {
    let rule = load_rule(&repo.rule_dir(id)).unwrap();
    let replayed = proof::replay_rule(
        &rule,
        &PathBuf::from(CHECKER),
        &LocalRunner,
        BackendKind::OpenShell,
    );
    assert_eq!(replayed.verdict, Verdict::Proven);
}

/// A repo on branch `main` with an active, proven py-utcnow rule and a
/// rules.lock, plus a `feature` branch checked out.
fn gated_repo() -> Repo {
    let repo = Repo::new();
    repo.add_example("py-utcnow", "active");
    prove(&repo, "py-utcnow");
    repo.write("src/app.py", "x = 1\n");
    let sync = repo.run(&["rules", "sync"], &[]);
    assert_eq!(code(&sync), 0, "{}", both(&sync));
    repo.commit_all("base");
    repo.git(&["checkout", "-q", "-b", "feature"]);
    repo
}

fn pr(repo: &Repo) -> std::process::Output {
    repo.run(&["gate", "pr", "--base", "main"], &[])
}

fn write_baseline(repo: &Repo, entries: serde_json::Value) {
    let text = serde_json::to_string_pretty(&serde_json::json!({ "entries": entries })).unwrap();
    repo.write(".oncebitten/baseline.json", &text);
}

#[test]
fn pr_is_clean_without_violations() {
    let repo = gated_repo();
    repo.write("src/app.py", "x = 2\n");
    repo.commit_all("change");

    let output = pr(&repo);

    assert_eq!(code(&output), 0, "{}", both(&output));
}

#[test]
fn pr_fails_on_a_new_violation() {
    let repo = gated_repo();
    repo.write("src/app.py", BAD);
    repo.commit_all("bad");

    let output = pr(&repo);

    assert_eq!(code(&output), 1, "{}", both(&output));
    assert!(
        stdout(&output).contains("py-utcnow:") && stdout(&output).contains("src/app.py"),
        "{}",
        both(&output)
    );
}

#[test]
fn pr_ignores_violations_outside_the_changed_paths() {
    let repo = Repo::new();
    repo.add_example("py-utcnow", "active");
    prove(&repo, "py-utcnow");
    repo.write("src/old.py", BAD);
    repo.run(&["rules", "sync"], &[]);
    repo.commit_all("base");
    repo.git(&["checkout", "-q", "-b", "feature"]);
    repo.write("src/new.py", "x = 1\n");
    repo.commit_all("clean change");

    let output = pr(&repo);

    assert_eq!(code(&output), 0, "{}", both(&output));
}

#[test]
fn pr_checks_only_committed_changes() {
    let repo = gated_repo();
    repo.write("src/untracked.py", BAD);

    let output = pr(&repo);

    assert_eq!(code(&output), 0, "{}", both(&output));
}

#[test]
fn pr_with_a_missing_proof_exits_2_naming_the_rule() {
    let repo = gated_repo();
    fs::remove_file(repo.rule_dir("py-utcnow").join(PROOF_FILE)).unwrap();
    repo.commit_all("drop proof");

    let output = pr(&repo);

    assert_eq!(code(&output), 2, "{}", both(&output));
    assert!(
        stderr(&output).contains("error: py-utcnow: no replay proof"),
        "{}",
        both(&output)
    );
}

#[test]
fn pr_with_a_stale_proof_exits_2() {
    let repo = gated_repo();
    repo.write(
        ".oncebitten/rules/py-utcnow/corpus/more.py",
        "import datetime\n",
    );
    repo.commit_all("edit rule");

    let output = pr(&repo);

    assert_eq!(code(&output), 2, "{}", both(&output));
    assert!(
        stderr(&output).contains("py-utcnow: stale replay proof"),
        "{}",
        both(&output)
    );
}

#[test]
fn proposed_rules_need_no_proof() {
    let repo = Repo::new();
    repo.add_example("py-utcnow", "proposed");
    repo.run(&["rules", "sync"], &[]);
    repo.commit_all("base");
    repo.git(&["checkout", "-q", "-b", "feature"]);
    repo.write("src/app.py", BAD);
    repo.commit_all("bad");

    let output = pr(&repo);

    assert_eq!(code(&output), 0, "{}", both(&output));
}

#[test]
fn pr_ignores_the_local_layer() {
    let repo = Repo::new();
    repo.write("src/app.py", "x = 1\n");
    let sync = repo.run(&["rules", "sync"], &[]);
    assert_eq!(code(&sync), 0, "{}", both(&sync));
    repo.commit_all("base");
    repo.git(&["checkout", "-q", "-b", "feature"]);
    // An active diff rule that the change would fire, in the local layer only.
    let dir = ".oncebitten/rules.local/diagram";
    repo.write(
        &format!("{dir}/rule.toml"),
        r#"id = "diagram"
description = "update the diagram with the API"
mode = "block"
status = "active"
engine = "diff"
when_changed = ["src/**"]
require_changed = ["docs/diagram.md"]
"#,
    );
    repo.write(&format!("{dir}/fixtures/bad.diff"), "src/app.py\n");
    repo.write(
        &format!("{dir}/fixtures/fixed.diff"),
        "src/app.py\ndocs/diagram.md\n",
    );
    repo.write("src/app.py", "x = 9\n");
    repo.commit_all("change");

    let output = pr(&repo);

    assert_eq!(code(&output), 0, "{}", both(&output));
}

#[test]
fn pr_needs_rules_lock() {
    let repo = gated_repo();
    fs::remove_file(repo.project().join(".oncebitten").join("rules.lock")).unwrap();
    repo.commit_all("drop lock");

    let output = pr(&repo);

    assert_eq!(code(&output), 2, "{}", both(&output));
    assert!(stderr(&output).contains("rules.lock"), "{}", both(&output));
}

#[test]
fn pr_needs_base() {
    let repo = gated_repo();

    let output = repo.run(&["gate", "pr"], &[]);

    assert_eq!(code(&output), 2, "{}", both(&output));
}

#[test]
fn pre_push_warns_on_a_missing_proof_and_continues() {
    let repo = gated_repo();
    fs::remove_file(repo.rule_dir("py-utcnow").join(PROOF_FILE)).unwrap();
    repo.write("src/app.py", BAD);
    repo.commit_all("bad");

    let output = repo.run(&["gate", "pre-push", "--base", "main"], &[]);

    assert_eq!(code(&output), 1, "{}", both(&output));
    assert!(
        stderr(&output).contains("warning: py-utcnow: no replay proof"),
        "{}",
        both(&output)
    );
}

#[test]
fn pre_push_warns_and_passes_when_clean() {
    let repo = gated_repo();
    fs::remove_file(repo.rule_dir("py-utcnow").join(PROOF_FILE)).unwrap();
    repo.commit_all("drop proof");

    let output = repo.run(&["gate", "pre-push", "--base", "main"], &[]);

    assert_eq!(code(&output), 0, "{}", both(&output));
    assert!(stderr(&output).contains("warning:"), "{}", both(&output));
}

/// pre-commit sets these refs in the pre-push stage.
#[test]
fn pre_push_reads_the_pre_commit_refs() {
    let repo = gated_repo();
    let main = repo.git(&["rev-parse", "main"]);
    repo.write("src/app.py", BAD);
    let bad = repo.commit_all("bad");
    repo.write("src/other.py", "y = 1\n");
    let head = repo.commit_all("other");

    let pushed_bad = repo.run(
        &["gate", "pre-push"],
        &[("PRE_COMMIT_FROM_REF", &main), ("PRE_COMMIT_TO_REF", &bad)],
    );
    let pushed_other = repo.run(
        &["gate", "pre-push"],
        &[("PRE_COMMIT_FROM_REF", &bad), ("PRE_COMMIT_TO_REF", &head)],
    );

    assert_eq!(code(&pushed_bad), 1, "{}", both(&pushed_bad));
    assert_eq!(code(&pushed_other), 0, "{}", both(&pushed_other));
}

#[test]
fn pre_push_falls_back_to_the_upstream() {
    let repo = gated_repo();
    repo.git(&["branch", "-q", "--set-upstream-to", "main"]);
    repo.write("src/app.py", BAD);
    repo.commit_all("bad");

    let output = repo.run(&["gate", "pre-push"], &[]);

    assert_eq!(code(&output), 1, "{}", both(&output));
}

#[test]
fn pre_push_without_base_or_upstream_checks_all_tracked_files() {
    let repo = Repo::new();
    repo.add_example("py-utcnow", "active");
    prove(&repo, "py-utcnow");
    repo.write("src/old.py", BAD);
    repo.commit_all("base");

    let output = repo.run(&["gate", "pre-push"], &[]);

    assert_eq!(code(&output), 1, "{}", both(&output));
}

#[test]
fn baselined_violation_passes_and_a_new_one_fails() {
    let repo = gated_repo();
    write_baseline(
        &repo,
        serde_json::json!([{
            "rule": "py-utcnow",
            "path": "src/app.py",
            "sha256": proof::text_sha256("datetime.datetime.utcnow()"),
        }]),
    );
    repo.land_on_main("known");
    repo.write("src/app.py", BAD);
    repo.commit_all("known hit");

    let known = pr(&repo);
    repo.write("src/app.py", &format!("{BAD}{OTHER_BAD}"));
    repo.commit_all("new");
    let new = pr(&repo);

    assert_eq!(code(&known), 0, "{}", both(&known));
    assert!(
        stderr(&known).contains("1 known violation"),
        "{}",
        both(&known)
    );
    assert_eq!(code(&new), 1, "{}", both(&new));
    assert!(stdout(&new).contains(":4:"), "{}", both(&new));
    assert!(!stdout(&new).contains(":2:"), "{}", both(&new));
}

#[test]
fn baseline_entry_is_tied_to_its_path() {
    let repo = gated_repo();
    write_baseline(
        &repo,
        serde_json::json!([{
            "rule": "py-utcnow",
            "path": "src/app.py",
            "sha256": proof::text_sha256("datetime.datetime.utcnow()"),
        }]),
    );
    repo.land_on_main("elsewhere");
    repo.write("src/moved.py", BAD);
    repo.commit_all("hit");

    let output = pr(&repo);

    assert_eq!(code(&output), 1, "{}", both(&output));
}

#[test]
fn unreadable_baseline_exits_2() {
    let repo = gated_repo();
    repo.write(".oncebitten/baseline.json", "not json");
    repo.commit_all("broken");

    let output = pr(&repo);

    assert_eq!(code(&output), 2, "{}", both(&output));
}

const NATIVE: &str = r#"id = "git-fails"
description = "fails while git rejects the flag"
mode = "block"
status = "active"
engine = "native"
command = ["git", "--no-such-flag"]
fired_exit_codes = [129]
"#;

#[test]
fn native_rule_is_never_baselined_and_needs_no_proof() {
    let repo = gated_repo();
    repo.add_rule("git-fails", NATIVE);
    repo.land_on_main("native");
    let fired = pr(&repo);

    write_baseline(&repo, serde_json::json!([{ "rule": "git-fails" }]));
    repo.land_on_main("baseline");
    let still = pr(&repo);

    assert_eq!(code(&fired), 1, "{}", both(&fired));
    assert!(!stderr(&fired).contains("proof"), "{}", both(&fired));
    assert_eq!(code(&still), 1, "{}", both(&still));
    assert!(
        stderr(&still).contains("warning: baseline entry for git-fails ignored"),
        "{}",
        both(&still)
    );
}

#[test]
fn diff_rule_violations_are_never_baselined() {
    let repo = gated_repo();
    repo.add_rule(
        "diagram",
        r#"id = "diagram"
description = "update the diagram with the API"
mode = "block"
status = "active"
engine = "diff"
when_changed = ["src/**"]
require_changed = ["docs/diagram.md"]
"#,
    );
    repo.write(
        ".oncebitten/rules/diagram/fixtures/bad.diff",
        "src/app.py\n",
    );
    repo.write(
        ".oncebitten/rules/diagram/fixtures/fixed.diff",
        "src/app.py\ndocs/diagram.md\n",
    );
    repo.write(
        ".oncebitten/rules/diagram/corpus/unrelated.diff",
        "README.md\n",
    );
    prove(&repo, "diagram");
    write_baseline(&repo, serde_json::json!([{ "rule": "diagram" }]));
    repo.land_on_main("diff");
    repo.write("src/app.py", "x = 9\n");
    repo.commit_all("change");

    let output = pr(&repo);

    assert_eq!(code(&output), 1, "{}", both(&output));
    assert!(stdout(&output).contains("diagram:"), "{}", both(&output));
}

#[test]
fn diff_rule_without_a_proof_exits_2_at_pr() {
    let repo = gated_repo();
    repo.add_rule(
        "diagram",
        r#"id = "diagram"
description = "update the diagram with the API"
mode = "block"
status = "active"
engine = "diff"
when_changed = ["src/**"]
require_changed = ["docs/diagram.md"]
"#,
    );
    repo.write("src/app.py", "x = 9\n");
    repo.commit_all("diff");

    let output = pr(&repo);

    assert_eq!(code(&output), 2, "{}", both(&output));
    assert!(
        both(&output).contains("diagram: no replay proof"),
        "{}",
        both(&output)
    );
}

#[test]
fn steer_rules_do_not_gate() {
    let repo = gated_repo();
    repo.add_rule("git-fails", &NATIVE.replace("block", "steer"));
    repo.land_on_main("steer");

    let output = pr(&repo);

    assert_eq!(code(&output), 0, "{}", both(&output));
}

#[test]
fn rule_fixtures_do_not_trip_the_gate() {
    let repo = gated_repo();
    repo.add_rule("git-fails", &NATIVE.replace("block", "steer"));
    let fixtures = repo.rule_dir("git-fails").join("fixtures");
    fs::remove_file(fixtures.join("bad.diff")).unwrap();
    fs::write(fixtures.join("bad.py"), BAD).unwrap();
    repo.commit_all("add a rule with a bad fixture");

    let output = pr(&repo);

    assert_eq!(code(&output), 0, "{}", both(&output));
}

/// This repo's own gate job must sync rules at the locked commits before the gate.
#[test]
fn ci_workflow_syncs_frozen_before_the_pr_gate() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let text = fs::read_to_string(root.join(".github/workflows/ci.yml")).unwrap();
    let sync = text.find("rules sync --frozen");
    let gate = text.find("gate pr --base ");
    assert!(
        matches!((sync, gate), (Some(sync), Some(gate)) if sync < gate),
        "ci.yml must run rules sync --frozen before the pr gate"
    );
}

/// A newer commit cancels the older run of its own pull request; a run on main is never cancelled.
#[test]
fn ci_workflow_cancels_only_older_runs_of_the_same_pull_request() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let text = fs::read_to_string(root.join(".github/workflows/ci.yml")).unwrap();
    let wanted = "concurrency:
  group: ci-${{ github.event.pull_request.number || github.run_id }}
  cancel-in-progress: ${{ github.event_name == 'pull_request' }}
";
    assert!(text.replace("\r\n", "\n").contains(wanted));
}

/// The pre-commit hook and every CI template must call commands that exist.
#[test]
fn hook_and_templates_call_real_gate_commands() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let hooks = fs::read_to_string(root.join(".pre-commit-hooks.yaml")).unwrap();
    let entries: Vec<&str> = hooks
        .lines()
        .filter_map(|line| line.trim().strip_prefix("entry: "))
        .collect();
    assert_eq!(entries.len(), 3);
    assert_eq!(entries[1], "packaging/git/pre-push.sh");
    assert_eq!(entries[0], entries[2]);
    let script = fs::read_to_string(root.join(entries[1])).unwrap();
    // pre-commit on Windows cannot start `#!/bin/sh`.
    assert!(script.starts_with("#!/usr/bin/env sh\n"));
    assert!(script.contains(&format!("exec {} \"$@\"", entries[0])));
    let mut args: Vec<&str> = entries[0].split_whitespace().skip(1).collect();
    assert_eq!(args, ["gate", "pre-push"]);
    assert!(hooks.contains("stages: [pre-push]"));
    args.push("--help");
    let repo = Repo::new();
    let help = repo.run(&args, &[]);
    assert_eq!(code(&help), 0, "{}", both(&help));

    for template in ["github-actions.yml", "gitlab-ci.yml", "azure-pipelines.yml"] {
        let text = fs::read_to_string(root.join("templates").join(template)).unwrap();
        assert!(
            text.contains("oncebitten gate pr --base "),
            "{template} must run the pr gate"
        );
        let version = env!("CARGO_PKG_VERSION");
        assert!(
            text.contains(&format!("/v{version}/install.sh"))
                && text.contains(&format!("ONCEBITTEN_VERSION={version} ")),
            "{template} must pin release {version}"
        );
        let sync = text.find("oncebitten rules sync --frozen");
        let gate = text.find("oncebitten gate pr --base ");
        assert!(
            matches!((sync, gate), (Some(sync), Some(gate)) if sync < gate),
            "{template} must run rules sync --frozen before the pr gate"
        );
    }
    let help = repo.run(&["gate", "pr", "--help"], &[]);
    assert_eq!(code(&help), 0, "{}", both(&help));
}

#[test]
fn pre_push_fires_an_active_local_block_rule() {
    let repo = gated_repo();
    repo.add_local_rule(
        "diagram",
        r#"id = "diagram"
description = "update the diagram with the API"
mode = "block"
status = "active"
engine = "diff"
when_changed = ["src/**"]
require_changed = ["docs/diagram.md"]
"#,
    );
    repo.write("src/app.py", "x = 9\n");
    repo.commit_all("change");

    let output = repo.run(&["gate", "pre-push", "--base", "main"], &[]);

    assert_eq!(code(&output), 1, "{}", both(&output));
    assert!(both(&output).contains("local/diagram"), "{}", both(&output));
}

#[test]
fn pr_ignores_the_local_baseline_and_pre_push_honours_it_for_local_rules() {
    let known_locally = |repo: &Repo, rule: &str| {
        repo.write("src/app.py", BAD);
        let entries = serde_json::json!({ "entries": [{
            "rule": rule,
            "path": "src/app.py",
            "sha256": proof::text_sha256("datetime.datetime.utcnow()"),
        }]});
        repo.write(".oncebitten/baseline.local.json", &entries.to_string());
        repo.commit_all("known locally");
    };
    let push = |repo: &Repo| repo.run(&["gate", "pre-push", "--base", "main"], &[]);

    let shared = gated_repo();
    known_locally(&shared, "py-utcnow");
    let pr = pr(&shared);
    assert_eq!(code(&pr), 1, "{}", both(&pr));
    let pushed = push(&shared);
    assert_eq!(code(&pushed), 1, "{}", both(&pushed));

    let local = gated_repo();
    fs::remove_dir_all(local.rule_dir("py-utcnow")).unwrap();
    local.add_local_example("py-utcnow", "active");
    known_locally(&local, "local/py-utcnow");
    let pushed = push(&local);
    assert_eq!(code(&pushed), 0, "{}", both(&pushed));
    fs::remove_file(local.project().join(".oncebitten/baseline.local.json")).unwrap();
    let pushed = push(&local);
    assert_eq!(code(&pushed), 1, "{}", both(&pushed));
}

fn pr_json(repo: &Repo) -> (std::process::Output, serde_json::Value) {
    let output = repo.run(&["gate", "pr", "--base", "main", "--format", "json"], &[]);
    let report = serde_json::from_str(&stdout(&output))
        .unwrap_or_else(|error| panic!("{error}: {}", both(&output)));
    (output, report)
}

#[test]
fn json_clean_pr_reports_every_rule_clean() {
    let repo = gated_repo();
    repo.write("src/app.py", "x = 2\n");
    repo.commit_all("change");
    let base = repo.git(&["rev-parse", "main"]);

    let (output, report) = pr_json(&repo);

    assert_eq!(code(&output), 0, "{}", both(&output));
    assert_eq!(report["version"], 1);
    assert_eq!(report["stage"], "pr");
    assert_eq!(report["range"]["from"], base.as_str());
    assert_eq!(report["range"]["to"], "HEAD");
    assert_eq!(report["exit_code"], 0);
    assert_eq!(
        report["rules"],
        serde_json::json!([{ "id": "py-utcnow", "outcome": "clean" }])
    );
    assert_eq!(report["proofs"], serde_json::json!([]));
}

#[test]
fn json_new_violation_reports_a_relative_path_and_line() {
    let repo = gated_repo();
    repo.write("src/app.py", BAD);
    repo.commit_all("bad");

    let (output, report) = pr_json(&repo);

    assert_eq!(code(&output), 1, "{}", both(&output));
    assert_eq!(report["exit_code"], 1);
    let rule = &report["rules"][0];
    assert_eq!(rule["id"], "py-utcnow");
    assert_eq!(rule["outcome"], "fired");
    assert_eq!(rule["findings"][0]["path"], "src/app.py");
    assert_eq!(rule["findings"][0]["line"], 2);
}

#[test]
fn json_stdout_holds_only_the_document() {
    let repo = gated_repo();
    repo.write("src/app.py", BAD);
    repo.commit_all("bad");

    let (output, report) = pr_json(&repo);

    let text = stdout(&output);
    assert!(text.trim_start().starts_with('{'), "{}", both(&output));
    assert_eq!(
        text.trim_end(),
        serde_json::to_string_pretty(&report).unwrap()
    );
}

#[test]
fn json_missing_proof_exits_2_with_a_proof_entry() {
    let repo = gated_repo();
    fs::remove_file(repo.rule_dir("py-utcnow").join(PROOF_FILE)).unwrap();
    repo.commit_all("drop proof");

    let (output, report) = pr_json(&repo);

    assert_eq!(code(&output), 2, "{}", both(&output));
    assert_eq!(report["exit_code"], 2);
    let proof = &report["proofs"][0];
    assert_eq!(proof["id"], "py-utcnow");
    assert_eq!(proof["status"], "missing");
    assert_eq!(proof["reason"], serde_json::Value::Null);
    assert!(
        proof["message"]
            .as_str()
            .unwrap()
            .contains("no replay proof"),
        "{report}"
    );
}

#[test]
fn json_native_rule_without_its_binary_could_not_run() {
    let repo = gated_repo();
    repo.add_rule(
        "absent",
        r#"id = "absent"
description = "runs a tool that is not installed"
mode = "block"
status = "active"
engine = "native"
command = ["oncebitten-no-such-tool"]
fired_exit_codes = [1]
"#,
    );
    repo.land_on_main("native");

    let (output, report) = pr_json(&repo);

    assert_eq!(code(&output), 2, "{}", both(&output));
    let rule = report["rules"]
        .as_array()
        .unwrap()
        .iter()
        .find(|rule| rule["id"] == "absent")
        .unwrap();
    assert_eq!(rule["outcome"], "could-not-run");
    assert!(
        rule["reason"]
            .as_str()
            .unwrap()
            .contains("oncebitten-no-such-tool"),
        "{report}"
    );
}

#[test]
fn json_pre_push_over_all_tracked_files() {
    let repo = Repo::new();
    repo.add_example("py-utcnow", "active");
    prove(&repo, "py-utcnow");
    repo.write("src/old.py", BAD);
    repo.commit_all("base");

    let output = repo.run(&["gate", "pre-push", "--format", "json"], &[]);
    let report: serde_json::Value = serde_json::from_str(&stdout(&output)).unwrap();

    assert_eq!(code(&output), 1, "{}", both(&output));
    assert_eq!(report["stage"], "pre-push");
    assert_eq!(report["range"], "all-tracked");
}

#[test]
fn json_run_failure_prints_errors() {
    let repo = gated_repo();
    repo.write(".oncebitten/baseline.json", "not json");
    repo.commit_all("broken");

    let (output, report) = pr_json(&repo);

    assert_eq!(code(&output), 2, "{}", both(&output));
    assert_eq!(report["version"], 1);
    assert_eq!(report["stage"], "pr");
    assert_eq!(report["exit_code"], 2);
    assert!(!report["errors"].as_array().unwrap().is_empty(), "{report}");
}

fn pr_sarif(repo: &Repo) -> (std::process::Output, serde_json::Value) {
    sarif(repo, &["gate", "pr", "--base", "main", "--format", "sarif"])
}

/// Runs a gate command with `--format sarif` and checks its log against the SARIF schema.
fn sarif(repo: &Repo, args: &[&str]) -> (std::process::Output, serde_json::Value) {
    let output = repo.run(args, &[]);
    let log = serde_json::from_str(&stdout(&output))
        .unwrap_or_else(|error| panic!("{error}: {}", both(&output)));
    let schema: serde_json::Value = serde_json::from_str(SARIF_SCHEMA).unwrap();
    let validator = jsonschema::validator_for(&schema).unwrap();
    let errors: Vec<String> = validator
        .iter_errors(&log)
        .map(|error| format!("{} at {}", error, error.instance_path()))
        .collect();
    assert!(errors.is_empty(), "{errors:#?}\n{log:#}");
    (output, log)
}

#[test]
fn sarif_uri_percent_encodes_each_path_segment() {
    let repo = gated_repo();
    repo.write("src/my dir/100% a#1.py", BAD);
    repo.commit_all("odd name");

    let (output, log) = pr_sarif(&repo);

    assert_eq!(code(&output), 1, "{}", both(&output));
    let location = &log["runs"][0]["results"][0]["locations"][0]["physicalLocation"];
    assert_eq!(
        location["artifactLocation"],
        serde_json::json!({ "uri": "src/my%20dir/100%25%20a%231.py", "uriBaseId": "%SRCROOT%" })
    );
}

#[test]
fn sarif_pre_push_skipped_rule_validates_against_the_schema() {
    let repo = gated_repo();
    repo.add_rule(
        "online",
        r#"id = "online"
description = "needs a host"
mode = "block"
status = "active"
engine = "native"
command = ["oncebitten-no-such-tool"]
fired_exit_codes = [1]

[needs]
network = ["example.invalid:443"]
"#,
    );
    repo.commit_all("needs");

    let (output, log) = sarif(
        &repo,
        &["gate", "pre-push", "--base", "main", "--format", "sarif"],
    );

    assert_eq!(code(&output), 0, "{}", both(&output));
    let rules = &log["runs"][0]["tool"]["driver"]["rules"];
    assert!(
        rules
            .as_array()
            .unwrap()
            .iter()
            .any(|rule| rule["id"] == "online"),
        "{log}"
    );
}

#[test]
fn sarif_clean_pr_lists_the_rule_and_no_results() {
    let repo = gated_repo();
    repo.write("src/app.py", "x = 2\n");
    repo.commit_all("change");

    let (output, log) = pr_sarif(&repo);

    assert_eq!(code(&output), 0, "{}", both(&output));
    assert_eq!(log["version"], "2.1.0");
    let run = &log["runs"][0];
    assert_eq!(run["results"], serde_json::json!([]));
    assert_eq!(
        run["tool"]["driver"]["rules"],
        serde_json::json!([{ "id": "py-utcnow" }])
    );
    assert_eq!(run["invocations"][0]["exitCode"], 0);
    assert_eq!(run["invocations"][0]["executionSuccessful"], true);
}

#[test]
fn sarif_new_violation_has_a_location() {
    let repo = gated_repo();
    repo.write("src/app.py", BAD);
    repo.commit_all("bad");

    let (output, log) = pr_sarif(&repo);

    assert_eq!(code(&output), 1, "{}", both(&output));
    let run = &log["runs"][0];
    assert_eq!(run["invocations"][0]["exitCode"], 1);
    let result = &run["results"][0];
    assert_eq!(result["ruleId"], "py-utcnow");
    let location = &result["locations"][0]["physicalLocation"];
    assert_eq!(location["artifactLocation"]["uri"], "src/app.py");
    assert_eq!(location["region"]["startLine"], 2);
}

#[test]
fn sarif_stdout_holds_only_the_document() {
    let repo = gated_repo();
    repo.write("src/app.py", BAD);
    repo.commit_all("bad");

    let (output, log) = pr_sarif(&repo);

    assert_eq!(
        stdout(&output).trim_end(),
        serde_json::to_string_pretty(&log).unwrap()
    );
}

#[test]
fn sarif_native_rule_without_its_binary_is_an_execution_notification() {
    let repo = gated_repo();
    repo.add_rule(
        "absent",
        r#"id = "absent"
description = "runs a tool that is not installed"
mode = "block"
status = "active"
engine = "native"
command = ["oncebitten-no-such-tool"]
fired_exit_codes = [1]
"#,
    );
    repo.land_on_main("native");

    let (output, log) = pr_sarif(&repo);

    assert_eq!(code(&output), 2, "{}", both(&output));
    let invocation = &log["runs"][0]["invocations"][0];
    assert_eq!(invocation["executionSuccessful"], false);
    let notification = invocation["toolExecutionNotifications"]
        .as_array()
        .unwrap()
        .iter()
        .find(|notification| notification["associatedRule"]["id"] == "absent")
        .unwrap();
    assert_eq!(notification["level"], "error");
    assert!(
        notification["message"]["text"]
            .as_str()
            .unwrap()
            .contains("oncebitten-no-such-tool"),
        "{log}"
    );
}

#[test]
fn sarif_run_failure_prints_errors() {
    let repo = gated_repo();
    repo.write(".oncebitten/baseline.json", "not json");
    repo.commit_all("broken");

    let (output, log) = pr_sarif(&repo);

    assert_eq!(code(&output), 2, "{}", both(&output));
    assert_eq!(log["version"], "2.1.0");
    let run = &log["runs"][0];
    assert_eq!(run["results"], serde_json::json!([]));
    let invocation = &run["invocations"][0];
    assert_eq!(invocation["exitCode"], 2);
    assert_eq!(invocation["executionSuccessful"], false);
    assert_eq!(
        invocation["toolExecutionNotifications"][0]["level"],
        "error"
    );
}

#[test]
fn sarif_missing_proof_is_a_configuration_notification() {
    let repo = gated_repo();
    fs::remove_file(repo.rule_dir("py-utcnow").join(PROOF_FILE)).unwrap();
    repo.commit_all("drop proof");

    let (output, log) = pr_sarif(&repo);

    assert_eq!(code(&output), 2, "{}", both(&output));
    let notification = &log["runs"][0]["invocations"][0]["toolConfigurationNotifications"][0];
    assert_eq!(notification["level"], "error");
    assert_eq!(notification["associatedRule"]["id"], "py-utcnow");
    assert!(
        notification["message"]["text"]
            .as_str()
            .unwrap()
            .contains("no replay proof"),
        "{log}"
    );
}

#[test]
fn sarif_expired_exception_is_a_configuration_warning() {
    let repo = gated_repo();
    repo.write(
        ".oncebitten/exceptions.toml",
        "[[exception]]\nrule = \"py-utcnow\"\npaths = [\"src/legacy/**\"]\nreason = \"legacy code\"\nexpires = \"2000-01-01\"\n",
    );
    repo.land_on_main("exception");
    repo.write("src/legacy/old.py", BAD);
    repo.commit_all("legacy");

    let (output, log) = pr_sarif(&repo);

    assert_eq!(code(&output), 1, "{}", both(&output));
    let notifications = log["runs"][0]["invocations"][0]["toolConfigurationNotifications"]
        .as_array()
        .unwrap();
    assert_eq!(notifications.len(), 1, "{log}");
    assert_eq!(notifications[0]["level"], "warning");
    assert_eq!(
        notifications[0]["message"]["text"],
        "expired exception: py-utcnow on src/legacy/** until 2000-01-01: legacy code"
    );
}

#[test]
fn sarif_run_properties_hold_stage_range_and_counts() {
    let repo = gated_repo();
    repo.write(
        ".oncebitten/exceptions.toml",
        "[[exception]]\nrule = \"py-utcnow\"\npaths = [\"src/legacy/**\"]\nreason = \"legacy code\"\nexpires = \"2999-01-01\"\n",
    );
    write_baseline(
        &repo,
        serde_json::json!([{
            "rule": "py-utcnow",
            "path": "src/app.py",
            "sha256": proof::text_sha256("datetime.datetime.utcnow()"),
        }]),
    );
    repo.land_on_main("known and excepted");
    repo.write("src/legacy/old.py", BAD);
    repo.write("src/app.py", BAD);
    repo.commit_all("hits");

    let (output, log) = pr_sarif(&repo);

    assert_eq!(code(&output), 0, "{}", both(&output));
    let properties = &log["runs"][0]["properties"];
    assert_eq!(properties["stage"], "pr");
    assert_eq!(properties["known"], 1);
    assert_eq!(properties["excepted"], 1);
    assert!(properties["range"]["from"].is_string(), "{log}");
    assert!(properties["range"]["to"].is_string(), "{log}");
}

/// Every shipped rule that needs a proof stands on the gate's own rerun: no warning, no `gate pr` failure.
#[test]
fn a_shipped_example_needs_no_proof_file() {
    let repo = Repo::new();
    let ids = [
        "arch-diagram",
        "js-moment",
        "no-foreground-wait",
        "no-sudo",
        "py-no-print",
        "py-utcnow",
        "ts-no-as-any",
        "ui-screenshot",
    ];
    repo.write(
        ".oncebitten/config.toml",
        &format!("[rules]\nuse_examples = {ids:?}\n"),
    );
    repo.run(&["rules", "sync"], &[]);
    repo.commit_all("examples");
    repo.git(&["checkout", "-q", "-b", "topic"]);
    repo.write("notes.txt", "x\n");
    repo.commit_all("notes");

    for stage in ["pre-push", "pr"] {
        let output = repo.run(&["gate", stage, "--base", "main"], &[]);
        assert_eq!(code(&output), 0, "{stage}: {}", both(&output));
        assert!(
            !both(&output).contains("proof"),
            "{stage}: {}",
            both(&output)
        );
    }
    let doctor = repo.run(&["doctor"], &[]);
    assert_eq!(
        stdout(&doctor).matches("proof examples/").count(),
        stdout(&doctor).matches(": valid").count(),
        "{}",
        both(&doctor)
    );
}

#[test]
fn pre_push_names_the_baseline_file_that_matched() {
    const SHARED: &str = ".oncebitten/baseline.json";
    const LOCAL: &str = ".oncebitten/baseline.local.json";
    let known = |shared: bool, local: bool| {
        let repo = Repo::new();
        if shared {
            repo.add_example("py-utcnow", "active");
        }
        if local {
            repo.add_local_example("py-utcnow", "active");
            let file = repo.local_rule_dir("py-utcnow").join("rule.toml");
            let text = fs::read_to_string(&file).unwrap();
            fs::write(&file, text.replace("\"py-utcnow\"", "\"clock\"")).unwrap();
            fs::rename(
                repo.local_rule_dir("py-utcnow"),
                repo.local_rule_dir("clock"),
            )
            .unwrap();
        }
        repo.write("src/app.py", BAD);
        repo.commit_all("known");
        let update = repo.run(&["baseline", "update", "--yes"], &[]);
        assert_eq!(code(&update), 0, "{}", both(&update));
        if shared {
            repo.commit_all("baseline");
        }
        let output = repo.run(&["gate", "pre-push"], &[]);
        assert_eq!(code(&output), 0, "{}", both(&output));
        let said = stderr(&output);
        said.lines()
            .find(|line| line.contains("known violation"))
            .unwrap_or_else(|| panic!("{said}"))
            .to_owned()
    };
    assert!(known(true, false).ends_with(&format!("matched {SHARED}")));
    assert!(known(false, true).ends_with(&format!("matched {LOCAL}")));
    assert!(known(true, true).ends_with(&format!("matched {SHARED} and {LOCAL}")));
}

/// Git's empty tree, so `check` reads every file.
const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

/// A gated py-utcnow whose check has `message` in place of the shipped one.
fn repo_with_message(message: &str) -> Repo {
    let repo = Repo::new();
    let file = repo.add_example("py-utcnow", "active").join("check.yml");
    let text = fs::read_to_string(&file).unwrap();
    let kept: Vec<&str> = text
        .lines()
        .filter(|line| !line.starts_with("message:"))
        .collect();
    fs::write(&file, format!("{}\n{message}", kept.join("\n"))).unwrap();
    repo.write("src/app.py", BAD);
    repo.commit_all("bad");
    repo
}

fn sentence(repo: &Repo) -> String {
    load_rule(&repo.rule_dir("py-utcnow")).unwrap().description
}

#[test]
fn a_refused_push_gives_the_rules_sentence_when_the_check_has_no_message() {
    let repo = repo_with_message("");
    let sentence = sentence(&repo);
    for args in [
        &["gate", "pre-push"][..],
        &["check", "--base", EMPTY_TREE][..],
    ] {
        let output = repo.run(args, &[]);
        assert_eq!(code(&output), 1, "{}", both(&output));
        let line = format!("py-utcnow: src/app.py:2: {sentence}");
        assert!(stdout(&output).contains(&line), "{}", both(&output));
        assert_eq!(both(&output).matches(&sentence).count(), 1);
    }
    let json = repo.run(&["gate", "pre-push", "--format", "json"], &[]);
    assert!(stdout(&json).contains(&sentence), "{}", both(&json));
}

#[test]
fn a_refused_push_gives_the_rules_sentence_beside_another_message() {
    let repo = repo_with_message("message: found one\n");
    let output = repo.run(&["gate", "pre-push"], &[]);
    let line = format!("py-utcnow: {}", sentence(&repo));
    assert!(stdout(&output).contains("app.py:2: found one"));
    assert!(
        stderr(&output).lines().any(|said| said == line),
        "{}",
        both(&output)
    );
}

#[test]
fn known_violations_are_said_not_to_count() {
    let repo = repo_with_message("message: found one\n");
    let update = repo.run(&["baseline", "update", "--yes"], &[]);
    assert_eq!(code(&update), 0, "{}", both(&update));
    repo.commit_all("baseline");
    let output = repo.run(&["gate", "pre-push"], &[]);
    assert!(
        stderr(&output).contains(
            "not counted, they were there before: 1 known violation(s) matched .oncebitten/baseline.json"
        ),
        "{}",
        both(&output)
    );
}
