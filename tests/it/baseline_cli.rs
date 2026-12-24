use crate::support;

use std::fs;
use std::path::PathBuf;

use oncebitten::proof::{self, BackendKind};
use oncebitten::replay::{LocalRunner, Verdict};
use oncebitten::rule::load_rule;
use serde_json::{json, Value};
use support::{approval_secret, both, code, stderr, stdout, Repo};

const CHECKER: &str = env!("CARGO_BIN_EXE_oncebitten-checker");
const CALL: &str = "datetime.datetime.utcnow()";
const PRINT: &str = "print(z)";
const NATIVE: &str = r#"id = "git-fails"
description = "fails while git rejects the flag"
mode = "block"
status = "active"
engine = "native"
command = ["git", "--no-such-flag"]
fired_exit_codes = [129]
"#;

fn baseline_path(repo: &Repo) -> PathBuf {
    repo.project().join(".oncebitten").join("baseline.json")
}

fn read_baseline(repo: &Repo) -> Value {
    serde_json::from_str(&fs::read_to_string(baseline_path(repo)).unwrap()).unwrap()
}

fn update(repo: &Repo) {
    let output = repo.run(&["baseline", "update", "--yes"], &[]);
    assert_eq!(code(&output), 0, "{}", both(&output));
}

fn utcnow_repo() -> Repo {
    let repo = Repo::new();
    repo.add_example("py-utcnow", "active");
    let rule = load_rule(&repo.rule_dir("py-utcnow")).unwrap();
    let replayed = proof::replay_rule(
        &rule,
        &PathBuf::from(CHECKER),
        &LocalRunner,
        BackendKind::OpenShell,
    );
    assert_eq!(replayed.verdict, Verdict::Proven);
    let sync = repo.run(&["rules", "sync"], &[]);
    assert_eq!(code(&sync), 0, "{}", both(&sync));
    repo
}

#[test]
fn update_records_each_distinct_match_sorted() {
    let repo = utcnow_repo();
    repo.write(
        "src/b.py",
        &format!("import datetime\nx = {CALL}\ny = {CALL}\n"),
    );
    repo.write("src/a.py", &format!("import datetime\nz = {CALL}\n"));
    repo.commit_all("violations");

    update(&repo);

    let hash = proof::text_sha256(CALL);
    assert_eq!(
        read_baseline(&repo),
        json!({ "entries": [
            { "rule": "py-utcnow", "path": "src/a.py", "sha256": hash, "count": 1 },
            { "rule": "py-utcnow", "path": "src/b.py", "sha256": hash, "count": 2 },
        ]})
    );
}

#[test]
fn update_says_how_many_findings_it_allowed_and_where() {
    let repo = utcnow_repo();
    repo.write("src/a.py", &format!("import datetime\nz = {CALL}\n"));
    repo.commit_all("one");
    update(&repo);
    repo.write(
        "src/b.py",
        &format!("import datetime\nx = {CALL}\ny = {CALL}\n"),
    );
    repo.commit_all("two more");

    let second = stdout(&repo.run(&["baseline", "update", "--yes"], &[]));
    let third = stdout(&repo.run(&["baseline", "update", "--yes"], &[]));

    assert!(
        second.ends_with(
            "allowed 2 finding(s) in 1 file(s) that no longer fail the gate:\n  src/b.py: 2 (py-utcnow)\n"
        ),
        "{second}"
    );
    assert!(third.contains("allowed no finding"), "{third}");

    repo.write(
        "src/b.py",
        &format!("import datetime\nx = {CALL}\ny = {CALL}\nz = {CALL}\n"),
    );
    let one_more = stdout(&repo.run(&["baseline", "update", "--yes"], &[]));
    assert!(one_more.contains("allowed 1 finding(s)"), "{one_more}");

    let file = ".oncebitten/baseline.json";
    let mut old = read_baseline(&repo);
    for entry in old["entries"].as_array_mut().unwrap() {
        entry.as_object_mut().unwrap().remove("count");
    }
    repo.write(file, &old.to_string());
    let uncounted = stdout(&repo.run(&["baseline", "update", "--yes"], &[]));
    assert!(uncounted.contains("src/b.py: 2 ("), "{uncounted}");
    assert!(uncounted.contains("without a count"), "{uncounted}");
}

#[test]
fn update_is_stable() {
    let repo = utcnow_repo();
    repo.write("src/a.py", &format!("import datetime\nz = {CALL}\n"));
    repo.add_rule("git-fails", NATIVE);
    repo.commit_all("violations");

    update(&repo);
    let first = fs::read(baseline_path(&repo)).unwrap();
    update(&repo);

    assert_eq!(fs::read(baseline_path(&repo)).unwrap(), first);
    assert!(first.ends_with(b"\n"));
}

#[test]
fn updated_baseline_lets_the_gate_pass() {
    let repo = utcnow_repo();
    repo.write("src/a.py", &format!("import datetime\nz = {CALL}\n"));
    repo.commit_all("base");
    repo.git(&["checkout", "-q", "-b", "feature"]);
    repo.write("src/a.py", &format!("import datetime\nw = 1\nz = {CALL}\n"));
    repo.commit_all("move it");
    let before = repo.run(&["gate", "pr", "--base", "main"], &[]);

    update(&repo);
    repo.land_on_main("baseline");
    let after = repo.run(&["gate", "pr", "--base", "main"], &[]);

    assert_eq!(code(&before), 1, "{}", both(&before));
    assert_eq!(code(&after), 0, "{}", both(&after));
}

#[test]
fn update_drops_fixed_violations() {
    let repo = utcnow_repo();
    repo.write("src/a.py", &format!("import datetime\nz = {CALL}\n"));
    repo.commit_all("bad");
    update(&repo);
    repo.write("src/a.py", "z = 1\n");
    repo.commit_all("fixed");

    update(&repo);

    assert_eq!(read_baseline(&repo), json!({ "entries": [] }));
}

#[test]
fn update_skips_native_and_diff_rules() {
    let repo = utcnow_repo();
    repo.add_rule("git-fails", NATIVE);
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
    repo.commit_all("rules");

    let output = repo.run(&["baseline", "update", "--yes"], &[]);

    assert_eq!(code(&output), 0, "{}", both(&output));
    assert!(!both(&output).contains("git-fails"), "{}", both(&output));
    assert_eq!(read_baseline(&repo), json!({ "entries": [] }));
}

#[test]
fn update_succeeds_when_a_native_rule_cannot_run() {
    let repo = utcnow_repo();
    repo.add_rule(
        "missing-tool",
        &NATIVE
            .replace("git-fails", "missing-tool")
            .replace("\"git\", \"--no-such-flag\"", "\"oncebitten-no-such-tool\""),
    );
    repo.write("src/a.py", &format!("import datetime\nz = {CALL}\n"));
    repo.commit_all("rules");

    let output = repo.run(&["baseline", "update", "--yes"], &[]);

    assert_eq!(code(&output), 0, "{}", both(&output));
    assert_eq!(read_baseline(&repo)["entries"].as_array().unwrap().len(), 1);
}

#[test]
fn update_skips_steer_and_proposed_rules() {
    let repo = Repo::new();
    repo.add_example("py-utcnow", "proposed");
    repo.add_rule("git-fails", &NATIVE.replace("block", "steer"));
    repo.write("src/a.py", &format!("import datetime\nz = {CALL}\n"));
    repo.commit_all("rules");

    update(&repo);

    assert_eq!(read_baseline(&repo), json!({ "entries": [] }));
}

#[test]
fn update_writes_nothing_when_a_rule_could_not_run() {
    let repo = utcnow_repo();
    repo.add_rule(
        "broken",
        "id = \"broken\"\ndescription = \"unparseable check\"\nmode = \"block\"\n\
         status = \"active\"\nengine = \"ast-grep\"\nlanguage = \"python\"\n",
    );
    repo.write(".oncebitten/rules/broken/check.yml", "rule: [\n");
    repo.commit_all("broken");

    let output = repo.run(&["baseline", "update", "--yes"], &[]);

    assert_eq!(code(&output), 2, "{}", both(&output));
    assert!(both(&output).contains("broken"), "{}", both(&output));
    assert!(!baseline_path(&repo).exists());
}

fn local_baseline_path(repo: &Repo) -> PathBuf {
    repo.project()
        .join(".oncebitten")
        .join("baseline.local.json")
}

#[test]
fn update_splits_local_rule_entries_into_the_local_file() {
    let repo = utcnow_repo();
    repo.add_local_example("py-no-print", "active");
    repo.write(
        "src/a.py",
        &format!("import datetime\nz = {CALL}\n{PRINT}\n"),
    );
    repo.commit_all("violations");

    update(&repo);

    let hash = proof::text_sha256(CALL);
    assert_eq!(
        read_baseline(&repo),
        json!({ "entries": [{ "rule": "py-utcnow", "path": "src/a.py", "sha256": hash, "count": 1 }] })
    );
    let local: Value =
        serde_json::from_str(&fs::read_to_string(local_baseline_path(&repo)).unwrap()).unwrap();
    assert_eq!(
        local,
        json!({ "entries": [{
            "rule": "local/py-no-print",
            "path": "src/a.py",
            "sha256": proof::text_sha256(PRINT),
            "count": 1,
        }] })
    );
}

#[test]
fn update_creates_no_local_file_without_local_entries() {
    let repo = utcnow_repo();
    repo.write("src/a.py", &format!("import datetime\nz = {CALL}\n"));
    repo.commit_all("violations");

    update(&repo);

    assert!(!local_baseline_path(&repo).exists());
}

#[test]
fn update_ignores_the_local_file_even_for_a_hand_made_local_rule() {
    let repo = utcnow_repo();
    repo.write("src/a.py", &format!("{PRINT}\n"));
    repo.commit_all("violation");
    let dir = ".oncebitten/rules.local/py-no-print";
    let example = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/py-no-print");
    for file in ["check.yml", "fixtures/bad.py", "fixtures/fixed.py"] {
        repo.write(
            &format!("{dir}/{file}"),
            &fs::read_to_string(example.join(file)).unwrap(),
        );
    }
    let toml = fs::read_to_string(example.join("rule.toml")).unwrap();
    repo.write(
        &format!("{dir}/rule.toml"),
        &toml.replace("\"proposed\"", "\"active\""),
    );
    let gitignore = repo.project().join(".oncebitten").join(".gitignore");
    let _ = fs::remove_file(&gitignore);

    update(&repo);

    assert_eq!(
        fs::read_to_string(&gitignore).unwrap(),
        "rules.local/\nbaseline.local.json\n"
    );
    assert!(local_baseline_path(&repo).exists());
}

#[test]
fn an_agent_cannot_allow_new_findings_without_a_yes() {
    let repo = utcnow_repo();
    repo.write("src/a.py", &format!("import datetime\nz = {CALL}\n"));
    repo.commit_all("one");
    for env in [
        &[][..],
        &[("CLAUDECODE", "1")][..],
        &[("CLAUDECODE", "1"), ("ONCEBITTEN_APPROVAL", "guess")][..],
    ] {
        let refused = repo.run(&["baseline", "update"], env);
        assert_eq!(code(&refused), 2, "{}", both(&refused));
        for part in [
            "in their own terminal: oncebitten baseline update",
            "src/a.py",
        ] {
            assert!(stderr(&refused).contains(part), "{}", both(&refused));
        }
        assert!(!baseline_path(&repo).exists());
    }
    // The flag for scripts opens nothing in an agent's shell.
    let flagged = repo.run(&["baseline", "update", "--yes"], &[("CLAUDECODE", "1")]);
    assert_eq!(code(&flagged), 2, "{}", both(&flagged));
    assert!(!baseline_path(&repo).exists());

    let allowed = repo.run_with_yes(&["baseline", "update"]);
    assert_eq!(code(&allowed), 0, "{}", both(&allowed));
    assert_eq!(read_baseline(&repo)["entries"].as_array().unwrap().len(), 1);
}

#[test]
fn a_script_allows_new_findings_with_the_flag() {
    let repo = utcnow_repo();
    repo.write("src/a.py", &format!("import datetime\nz = {CALL}\n"));
    repo.commit_all("one");

    let written = repo.run(&["baseline", "update", "--yes"], &[]);

    assert_eq!(code(&written), 0, "{}", both(&written));
    assert!(baseline_path(&repo).exists());
}

#[test]
fn an_update_that_only_removes_entries_needs_no_yes() {
    let repo = utcnow_repo();
    repo.write(
        "src/a.py",
        &format!("import datetime\nx = {CALL}\ny = {CALL}\n"),
    );
    repo.commit_all("two");
    update(&repo);
    repo.write("src/a.py", &format!("import datetime\nx = {CALL}\n"));

    let fewer = repo.run(&["baseline", "update"], &[("CLAUDECODE", "1")]);

    assert_eq!(code(&fewer), 0, "{}", both(&fewer));
    assert_eq!(read_baseline(&repo)["entries"][0]["count"], 1);
}

#[test]
fn a_yes_to_the_baseline_covers_only_the_findings_it_showed() {
    let repo = utcnow_repo();
    repo.write("src/a.py", &format!("import datetime\nz = {CALL}\n"));
    let ask = || {
        let payload = json!({
            "session_id": "s",
            "cwd": repo.project(),
            "permission_mode": "default",
            "hook_event_name": "PreToolUse",
            "tool_name": "Bash",
            "tool_input": {"command": "oncebitten baseline update"},
        });
        let output = repo.run_with_stdin(&["steer", "--host", "claude"], &[], &payload.to_string());
        stdout(&output)
    };
    repo.commit_all("one");
    let answer: Value = serde_json::from_str(&ask()).unwrap();
    let shown = answer["hookSpecificOutput"]["permissionDecisionReason"].to_string();
    for part in ["Let these findings through", "src/a.py: 1 (py-utcnow)"] {
        assert!(shown.contains(part), "{part}: {shown}");
    }
    let secret = approval_secret(&answer);
    let yes = [("CLAUDECODE", "1"), ("ONCEBITTEN_APPROVAL", &*secret)];
    let later = format!("import datetime\nz = {CALL}\n{CALL}\n");
    repo.write("src/a.py", &later);

    let more = repo.run(&["baseline", "update"], &yes);
    assert_eq!(code(&more), 2, "{}", both(&more));
    repo.write("src/a.py", &format!("import datetime\nz = {CALL}\n"));
    let same = repo.run(&["baseline", "update"], &yes);
    assert_eq!(code(&same), 0, "{}", both(&same));
    // Nothing new to allow, so nobody is asked.
    assert_eq!(ask(), "");
}
