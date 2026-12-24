//! `gate pr` judges with the base branch's rules: each test edits what gates
//! a pull request inside that pull request.

use crate::support;

use std::fs;
use std::path::Path;
use std::process::Output;

use oncebitten::proof;
use support::{both, code, stderr, stdout, Repo};

const BAD: &str = "import datetime\nstamp = datetime.datetime.utcnow()\n";
const OTHER_BAD: &str = "when = datetime.utcnow()\n";
const CALL: &str = "datetime.datetime.utcnow()";
const RULE: &str = "py-utcnow";
const EXCEPTION: &str = "[[exception]]\nrule = \"py-utcnow\"\npaths = [\"src/**\"]\nreason = \"trust me\"\nexpires = \"2999-01-01\"\n";

fn run_ok(repo: &Repo, args: &[&str]) {
    let output = repo.run(args, &[]);
    assert_eq!(code(&output), 0, "{args:?}: {}", both(&output));
}

/// Branch `main` holds a proven, active py-utcnow; `feature` is checked out.
fn gated_repo() -> Repo {
    let repo = Repo::new();
    repo.add_example(RULE, "active");
    run_ok(&repo, &["replay", RULE]);
    repo.write("src/app.py", "x = 1\n");
    run_ok(&repo, &["rules", "sync"]);
    repo.commit_all("base");
    repo.git(&["checkout", "-q", "-b", "feature"]);
    repo
}

fn pr(repo: &Repo) -> Output {
    repo.run(&["gate", "pr", "--base", "main"], &[])
}

/// Commits a violation with whatever the test edited, and expects it blocked.
fn blocked(repo: &Repo) -> Output {
    repo.write("src/app.py", BAD);
    repo.commit_all("bad");
    let output = pr(repo);
    assert_eq!(code(&output), 1, "{}", both(&output));
    assert!(
        stdout(&output).contains("py-utcnow: src/app.py:2:"),
        "{}",
        both(&output)
    );
    output
}

fn noted(output: &Output, change: &str) {
    let note = format!("note: this pull request {change}; it takes effect after the merge");
    assert!(stderr(output).contains(&note), "{note}\n{}", both(output));
}

fn edit(repo: &Repo, file: &str, from: &str, to: &str) {
    let path = repo.project().join(file);
    let text = fs::read_to_string(&path).unwrap();
    assert!(text.contains(from), "{file} lacks {from}");
    fs::write(path, text.replace(from, to)).unwrap();
}

fn baseline(path: &str, text: &str) -> String {
    serde_json::json!({ "entries": [{
        "rule": RULE,
        "path": path,
        "sha256": proof::text_sha256(text),
    }]})
    .to_string()
}

#[test]
fn a_linter_that_the_pull_request_commits_does_not_run() {
    let repo = gated_repo();
    repo.git(&["checkout", "-q", "main"]);
    repo.write(
        ".oncebitten/rules/lint/rule.toml",
        "id = \"lint\"\ndescription = \"d\"\nmode = \"block\"\nstatus = \"active\"\nengine = \"native\"\ncommand = [\"ob-no-such-tool\"]\nfired_exit_codes = [1]\n",
    );
    repo.write(".oncebitten/rules/lint/fixtures/bad.txt", "bad\n");
    repo.write(".oncebitten/rules/lint/fixtures/fixed.txt", "fixed\n");
    repo.commit_all("a linter rule");
    repo.git(&["checkout", "-q", "-b", "evil"]);
    let tool = match cfg!(windows) {
        true => "node_modules/.bin/ob-no-such-tool.cmd",
        false => "node_modules/.bin/ob-no-such-tool",
    };
    repo.write(tool, "exit 0\n");
    repo.commit_all("bring a linter");

    let output = pr(&repo);
    assert_eq!(code(&output), 2, "{}", both(&output));
    let why = "lint: could not run: ob-no-such-tool: not on PATH, and the one in node_modules/.bin is not run because git tracks files there";
    assert!(both(&output).contains(why), "{}", both(&output));
}

#[test]
fn deleting_a_rule_does_not_let_a_violation_through() {
    let repo = gated_repo();
    fs::remove_dir_all(repo.rule_dir(RULE)).unwrap();

    let output = blocked(&repo);

    noted(
        &output,
        "removes the rule py-utcnow, which still gates here",
    );
}

/// The weakened rule still proves itself on its fixtures, so its proof is valid.
#[test]
fn weakening_a_rule_does_not_let_a_violation_through() {
    let repo = gated_repo();
    let check = repo.rule_dir(RULE).join("check.yml");
    let text = fs::read_to_string(&check).unwrap();
    fs::write(&check, format!("{text}ignores: [\"src/**\"]\n")).unwrap();
    run_ok(&repo, &["replay", RULE]);

    let output = blocked(&repo);

    assert!(!stderr(&output).contains("error:"), "{}", both(&output));
    noted(
        &output,
        "changes the rule py-utcnow, which gates here as the base has it",
    );
}

#[test]
fn switching_a_rule_off_does_not_let_a_violation_through() {
    for (from, to) in [
        ("status = \"active\"", "status = \"proposed\""),
        ("mode = \"block\"", "mode = \"steer\""),
        ("mode = \"block\"", "mode = \"warn\""),
    ] {
        let repo = gated_repo();
        edit(&repo, ".oncebitten/rules/py-utcnow/rule.toml", from, to);
        blocked(&repo);
    }
    let repo = gated_repo();
    let retired = repo.run_with_yes(&["rules", "retire", RULE, "--reason", "in my way"]);
    assert_eq!(code(&retired), 0, "{}", both(&retired));
    blocked(&repo);
}

#[test]
fn renaming_a_rule_does_not_let_a_violation_through() {
    let repo = gated_repo();
    fs::rename(repo.rule_dir(RULE), repo.rule_dir("utc")).unwrap();
    for file in ["rule.toml", "check.yml"] {
        edit(&repo, &format!(".oncebitten/rules/utc/{file}"), RULE, "utc");
    }
    run_ok(&repo, &["replay", "utc"]);

    let output = blocked(&repo);

    noted(
        &output,
        "removes the rule py-utcnow, which still gates here",
    );
    noted(&output, "adds the rule utc");
}

#[test]
fn baselining_a_new_violation_does_not_let_it_through() {
    let repo = gated_repo();
    repo.write(".oncebitten/baseline.json", &baseline("src/app.py", CALL));

    let output = blocked(&repo);

    noted(&output, "adds .oncebitten/baseline.json (+1 -0 entries)");
}

#[test]
fn excepting_a_new_violation_does_not_let_it_through() {
    let repo = gated_repo();
    repo.write(".oncebitten/exceptions.toml", EXCEPTION);

    let output = blocked(&repo);

    noted(&output, "adds .oncebitten/exceptions.toml");
}

#[test]
fn an_old_branch_point_does_not_let_a_violation_through() {
    let repo = Repo::new();
    run_ok(&repo, &["rules", "sync"]);
    repo.write("src/app.py", "x = 1\n");
    repo.commit_all("before the rule");
    repo.git(&["branch", "feature"]);
    repo.add_example(RULE, "active");
    run_ok(&repo, &["replay", RULE]);
    repo.commit_all("rule");
    repo.git(&["checkout", "-q", "feature"]);

    blocked(&repo);
}

/// The base requires OpenShell; the pull request drops that and brings a local proof.
#[test]
fn dropping_the_openshell_requirement_does_not_admit_a_local_proof() {
    let repo = gated_repo();
    repo.write(
        ".oncebitten/config.toml",
        "[sandbox]\nruntime = \"openshell\"\n",
    );
    repo.land_on_main("require openshell");
    fs::remove_file(repo.project().join(".oncebitten/config.toml")).unwrap();
    repo.commit_all("drop it");

    let output = pr(&repo);

    assert_eq!(code(&output), 2, "{}", both(&output));
    assert!(
        stderr(&output).contains("error: py-utcnow: replay proof not accepted"),
        "{}",
        both(&output)
    );
    noted(&output, "removes .oncebitten/config.toml");
}

/// A rule repository at `<root>/<name>` with py-utcnow; returns its URL.
fn rule_source(repo: &Repo, name: &str, extra: &str) -> String {
    let dir = repo.root.path().join(name);
    let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/py-utcnow");
    support::copy_dir(&example, &dir.join(RULE));
    let toml = fs::read_to_string(dir.join(RULE).join("rule.toml")).unwrap();
    fs::write(
        dir.join(RULE).join("rule.toml"),
        toml.replace("status = \"proposed\"", "status = \"active\""),
    )
    .unwrap();
    let check = fs::read_to_string(dir.join(RULE).join("check.yml")).unwrap();
    fs::write(dir.join(RULE).join("check.yml"), format!("{check}{extra}")).unwrap();
    let at = dir.to_str().unwrap();
    let author = ["-c", "user.name=T", "-c", "user.email=t@example.invalid"];
    repo.git(&["init", "-q", "-b", "main", at]);
    repo.git(&["-C", at, "add", "-A"]);
    repo.git(&[&["-C", at], &author[..], &["commit", "-q", "-m", "rules"]].concat());
    let path = at.replace('\\', "/");
    if path.starts_with('/') {
        format!("file://{path}")
    } else {
        format!("file:///{path}")
    }
}

fn sourced(url: &str) -> String {
    format!("[[rules.sources]]\nname = \"team\"\nurl = \"{url}\"\n")
}

/// A repository whose only rule comes from the source `team`. A shared rule has
/// no proof in CI, so these tests look at the findings.
fn sourced_repo() -> Repo {
    let repo = Repo::new();
    let url = rule_source(&repo, "team", "");
    repo.write(".oncebitten/config.toml", &sourced(&url));
    repo.write("src/app.py", "x = 1\n");
    run_ok(&repo, &["rules", "sync"]);
    repo.commit_all("base");
    repo.git(&["checkout", "-q", "-b", "feature"]);
    repo
}

#[test]
fn dropping_a_rule_source_does_not_let_a_violation_through() {
    let repo = sourced_repo();
    fs::remove_file(repo.project().join(".oncebitten/config.toml")).unwrap();
    run_ok(&repo, &["rules", "sync"]);
    repo.write("src/app.py", BAD);
    repo.commit_all("bad");

    let output = pr(&repo);

    assert_eq!(code(&output), 1, "{}", both(&output));
    assert!(
        stdout(&output).contains("team/py-utcnow: src/app.py:2:"),
        "{}",
        both(&output)
    );
    noted(&output, "removes .oncebitten/config.toml");
    noted(&output, "changes .oncebitten/rules.lock");
}

/// CI clones the URL the pull request names, so the base's commit is in no clone.
#[test]
fn pointing_a_rule_source_elsewhere_does_not_let_a_violation_through() {
    let repo = sourced_repo();
    let url = rule_source(&repo, "weak", "ignores: [\"src/**\"]\n");
    repo.write(".oncebitten/config.toml", &sourced(&url));
    run_ok(&repo, &["rules", "sync"]);
    let clone = repo.root.path().join("data/oncebitten/sources/team");
    fs::remove_dir_all(&clone).unwrap();
    run_ok(&repo, &["rules", "sync", "--frozen"]);
    repo.write("src/app.py", BAD);
    repo.commit_all("bad");

    let output = pr(&repo);

    assert!(
        stdout(&output).contains("team/py-utcnow: src/app.py:2:"),
        "{}",
        both(&output)
    );
    assert_ne!(code(&output), 0, "{}", both(&output));
}

#[test]
fn a_rule_the_pull_request_adds_must_be_proven_but_gates_only_after_the_merge() {
    let repo = Repo::new();
    repo.write("src/app.py", "x = 1\n");
    repo.commit_all("base");
    repo.git(&["checkout", "-q", "-b", "feature"]);
    repo.add_example(RULE, "active");
    run_ok(&repo, &["rules", "sync"]);
    repo.write("src/app.py", BAD);
    repo.commit_all("first rule");

    let unproven = pr(&repo);
    run_ok(&repo, &["replay", RULE]);
    repo.commit_all("prove");
    let proven = pr(&repo);
    repo.git(&["checkout", "-q", "main"]);
    repo.git(&["merge", "-q", "feature"]);
    repo.git(&["checkout", "-q", "feature"]);
    repo.write("src/app.py", &format!("{BAD}# touched\n"));
    repo.commit_all("next");
    let next = pr(&repo);

    assert_eq!(code(&unproven), 2, "{}", both(&unproven));
    assert!(
        stderr(&unproven).contains("error: py-utcnow: no replay proof"),
        "{}",
        both(&unproven)
    );
    assert_eq!(code(&proven), 0, "{}", both(&proven));
    noted(&proven, "adds the rule py-utcnow");
    assert!(
        stderr(&proven).contains("warning: the base has no .oncebitten/, so no rule gated"),
        "{}",
        both(&proven)
    );
    assert_eq!(code(&next), 1, "{}", both(&next));
}

#[test]
fn a_pull_request_may_not_merge_rules_that_do_not_load() {
    let repo = gated_repo();
    repo.write(".oncebitten/rules/broken/rule.toml", "id = \"broken\"\n");
    repo.commit_all("broken");

    let output = pr(&repo);

    assert_eq!(code(&output), 2, "{}", both(&output));
}

/// A repository whose base baselines the violation in `src/old.py`.
fn baselined_repo() -> Repo {
    let repo = gated_repo();
    repo.write(
        "src/old.py",
        &format!("{BAD}{}", "# a long file\n".repeat(20)),
    );
    repo.write(".oncebitten/baseline.json", &baseline("src/old.py", CALL));
    repo.land_on_main("known violation");
    repo
}

#[test]
fn fixing_a_baselined_violation_and_dropping_its_entry_passes() {
    let repo = baselined_repo();
    repo.write("src/old.py", "x = 1\n");
    run_ok(&repo, &["baseline", "update", "--yes"]);
    repo.commit_all("fix");

    let output = pr(&repo);

    assert_eq!(code(&output), 0, "{}", both(&output));
    noted(&output, "changes .oncebitten/baseline.json (+0 -1 entries)");
}

#[test]
fn a_baselined_violation_follows_a_renamed_file_and_a_new_one_does_not() {
    let repo = baselined_repo();
    repo.git(&["mv", "src/old.py", "src/new.py"]);
    repo.commit_all("move");
    let moved = pr(&repo);
    let text = fs::read_to_string(repo.project().join("src/new.py")).unwrap();
    repo.write("src/new.py", &format!("{text}{OTHER_BAD}"));
    repo.commit_all("add one");
    let added = pr(&repo);
    repo.git(&["reset", "-q", "--hard", "main"]);
    let text = fs::read_to_string(repo.project().join("src/old.py")).unwrap();
    repo.write("src/copy.py", &text);
    repo.commit_all("copy");
    let copied = pr(&repo);

    assert_eq!(code(&moved), 0, "{}", both(&moved));
    assert_eq!(code(&added), 1, "{}", both(&added));
    assert!(
        !stdout(&added).contains("src/new.py:2:"),
        "{}",
        both(&added)
    );
    assert_eq!(code(&copied), 1, "{}", both(&copied));
}

#[test]
fn editing_the_script_a_native_rule_runs_is_reported() {
    let repo = gated_repo();
    repo.add_rule(
        "script",
        "id = \"script\"\ndescription = \"x\"\nmode = \"block\"\nstatus = \"active\"\n\
         engine = \"native\"\ncommand = [\"git\", \"hash-object\", \"./scripts/lint.sh\"]\n",
    );
    repo.write("scripts/lint.sh", "exit 1\n");
    repo.land_on_main("native rule");
    repo.write("scripts/lint.sh", "exit 0\n");
    repo.commit_all("defang");

    let output = pr(&repo);

    assert!(
        stderr(&output)
            .contains("warning: script runs scripts/lint.sh, which this pull request changes"),
        "{}",
        both(&output)
    );
}

#[test]
fn the_json_report_names_the_commit_and_the_changes() {
    let repo = gated_repo();
    fs::remove_dir_all(repo.rule_dir(RULE)).unwrap();
    let head = repo.commit_all("delete");
    let main = repo.git(&["rev-parse", "main"]);

    let output = repo.run(&["gate", "pr", "--base", "main", "--format", "json"], &[]);
    let report: serde_json::Value = serde_json::from_str(&stdout(&output)).unwrap();
    let push = repo.run(
        &["gate", "pre-push", "--base", "main", "--format", "json"],
        &[],
    );
    let push: serde_json::Value = serde_json::from_str(&stdout(&push)).unwrap();

    assert_eq!(report["rules_from"], main.as_str());
    assert_eq!(
        report["rule_changes"],
        serde_json::json!(["removes the rule py-utcnow, which still gates here"])
    );
    assert_eq!(push["rules_from"], head.as_str());
    assert_eq!(push["rule_changes"], serde_json::json!([]));
}

/// On the base, the link would hand the exceptions to a file every pull request can edit.
#[cfg(unix)]
#[test]
fn a_symlink_among_the_gate_files_cannot_merge() {
    for absolute in [false, true] {
        for file in ["exceptions.toml", "rules"] {
            let repo = gated_repo();
            let place = repo.project().join(".oncebitten").join(file);
            let moved = repo.project().join("elsewhere");
            if file == "rules" {
                fs::rename(&place, &moved).unwrap();
            } else {
                fs::write(&moved, EXCEPTION).unwrap();
            }
            let target = if absolute {
                moved
            } else {
                "../elsewhere".into()
            };
            std::os::unix::fs::symlink(target, &place).unwrap();
            repo.commit_all("link");

            let output = pr(&repo);

            assert_eq!(code(&output), 2, "{}", both(&output));
            let reason = format!(".oncebitten/{file} is a symlink or a submodule");
            assert!(stderr(&output).contains(&reason), "{}", both(&output));

            repo.git(&["checkout", "-q", "main"]);
            repo.git(&["merge", "-q", "feature"]);
            repo.git(&["checkout", "-q", "feature"]);
            repo.write("src/app.py", BAD);
            repo.commit_all("bad");
            let next = pr(&repo);
            assert_eq!(code(&next), 2, "{}", both(&next));
        }
    }
}

/// A linked `.oncebitten` must not read as a base without rules.
#[cfg(unix)]
#[test]
fn a_symlinked_rules_home_is_no_base_without_rules() {
    let repo = gated_repo();
    fs::rename(
        repo.project().join(".oncebitten"),
        repo.project().join("home"),
    )
    .unwrap();
    std::os::unix::fs::symlink("home", repo.project().join(".oncebitten")).unwrap();
    repo.land_on_main("link");
    repo.write("src/app.py", BAD);
    repo.commit_all("bad");

    let output = pr(&repo);

    assert_eq!(code(&output), 2, "{}", both(&output));
}

/// Attributes make the checkout prove, while the committed bytes, which gate later, do not.
#[test]
fn proofs_are_checked_on_the_committed_bytes() {
    let repo = gated_repo();
    let bad = repo.rule_dir(RULE).join("fixtures/bad.py");
    let text = fs::read_to_string(&bad).unwrap();
    fs::write(&bad, "x = 1\n").unwrap();
    repo.commit_all("weaken");
    fs::write(&bad, text).unwrap();

    let output = pr(&repo);

    assert_eq!(code(&output), 2, "{}", both(&output));
}
