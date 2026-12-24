use crate::support;

use std::env;
use std::fs;
use std::iter;
use std::path::{Path, PathBuf};

use oncebitten::engine::judge::MAX_INPUT_BYTES;
use oncebitten::precision::{self, Scores};
use oncebitten::rule::load_rule;
use support::{both, code, stderr, stdout, Repo};
use tempfile::TempDir;

const HOOKS_OFF: &str = r#"{"disableAllHooks": true}"#;
const RULE: &str = "id = \"py-constant-source\"\ndescription = \"Cite constants.\"\n\
status = \"active\"\nengine = \"judge\"\n\
rubric = \"A new numeric constant that sets behaviour cites where its value came from.\"\n\
files = [\"**/*.py\"]\n\n[needs]\nmodel = \"claude-p\"\n";
const BASE: &str = "x = 1\n";
const CHANGED: &str = "x = 1\nTIMEOUT = 30\n";
const FIRED: &str =
    r#"{"path":"src/app.py","line":2,"quote":"TIMEOUT = 30","why":"The 30 has no source note."}"#;
const UNGROUNDED: &str =
    r#"{"path":"src/app.py","line":1,"quote":"TIMEOUT = 30","why":"Cited the wrong line."}"#;

fn reply(findings: &str) -> String {
    format!(
        r#"{{"type":"result","is_error":false,"structured_output":{{"findings":[{findings}]}}}}"#
    )
}

/// A copy of the `fake-host` binary installed as `claude`. It prints the file
/// `reply` and logs each call's stdin and argv under `calls/`.
struct FakeClaude {
    root: TempDir,
}

impl FakeClaude {
    fn new() -> Self {
        let root = TempDir::new().unwrap();
        fs::create_dir_all(root.path().join("bin")).unwrap();
        fs::create_dir_all(root.path().join("calls")).unwrap();
        let fake = FakeClaude { root };
        install(&fake.bin());
        fake
    }

    fn bin(&self) -> PathBuf {
        self.root.path().join("bin")
    }

    fn calls(&self) -> PathBuf {
        self.root.path().join("calls")
    }

    fn set_reply(&self, reply: &str) {
        fs::write(self.calls().join("reply"), reply).unwrap();
    }

    fn pairs(&self) -> Vec<(String, String)> {
        vec![
            ("PATH".to_owned(), path_with(&self.bin())),
            (
                "FAKE_HOST_DIR".to_owned(),
                self.calls().display().to_string(),
            ),
        ]
    }

    fn call_count(&self) -> usize {
        fs::read_dir(self.calls())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().starts_with("stdin."))
            .count()
    }

    fn stdin_of(&self, call: usize) -> String {
        fs::read_to_string(self.calls().join(format!("stdin.{call}"))).unwrap()
    }

    fn args_of(&self, call: usize) -> Vec<String> {
        let text = fs::read_to_string(self.calls().join(format!("args.{call}"))).unwrap();
        serde_json::from_str(&text).unwrap()
    }
}

fn host_exe() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_fake-host"))
}

#[cfg(windows)]
fn install(bin: &Path) {
    let wrapper = format!("@echo off\r\n\"{}\" %*\r\n", host_exe().display());
    fs::write(bin.join("claude.cmd"), wrapper).unwrap();
}

#[cfg(not(windows))]
fn install(bin: &Path) {
    support::install_binary(host_exe(), &bin.join("claude"));
}

fn path_with(dir: &Path) -> String {
    let existing = env::var_os("PATH").unwrap_or_default();
    env::join_paths(iter::once(dir.to_path_buf()).chain(env::split_paths(&existing)))
        .unwrap()
        .into_string()
        .expect("PATH is UTF-8")
}

/// A PATH holding only the directory of `git`, so no `claude` resolves.
fn git_only_path() -> String {
    let existing = env::var_os("PATH").unwrap_or_default();
    let program = format!("git{}", env::consts::EXE_SUFFIX);
    let git_dir = env::split_paths(&existing)
        .find(|dir| dir.join(&program).is_file())
        .expect("git is on PATH");
    git_dir.display().to_string()
}

fn as_refs(pairs: &[(String, String)]) -> Vec<(&str, &str)> {
    pairs
        .iter()
        .map(|(key, value)| (key.as_str(), value.as_str()))
        .collect()
}

/// Adds the judge rule with a passing precision record, as `judge eval` writes one.
fn add_judge_rule(repo: &Repo) {
    repo.add_rule("py-constant-source", RULE);
    let rule = load_rule(&repo.rule_dir("py-constant-source")).unwrap();
    let scores = Scores {
        cases: 2,
        true_positives: 1,
        false_positives: 0,
        false_negatives: 0,
        precision: Some(1.0),
        recall: Some(1.0),
        line_accuracy: None,
    };
    precision::write(&rule, "claude-p", scores).unwrap();
}

/// A repository on `feature` whose one commit adds a bare constant to `src/app.py`.
fn judged_repo() -> Repo {
    let repo = Repo::new();
    add_judge_rule(&repo);
    repo.write("src/app.py", BASE);
    let sync = repo.run(&["rules", "sync"], &[]);
    assert_eq!(code(&sync), 0, "{}", both(&sync));
    repo.commit_all("base");
    repo.git(&["checkout", "-q", "-b", "feature"]);
    repo.write("src/app.py", CHANGED);
    repo.commit_all("add constant");
    repo
}

fn pr(repo: &Repo, env: &[(String, String)]) -> std::process::Output {
    repo.run(&["gate", "pr", "--base", "main"], &as_refs(env))
}

#[test]
fn pr_fires_on_a_grounded_finding_and_pins_it_to_its_line() {
    let repo = judged_repo();
    let fake = FakeClaude::new();
    fake.set_reply(&reply(FIRED));

    let output = pr(&repo, &fake.pairs());

    assert_eq!(code(&output), 1, "{}", both(&output));
    assert!(
        stdout(&output).contains("py-constant-source: src/app.py:2: The 30 has no source note."),
        "{}",
        both(&output)
    );
    assert_eq!(fake.call_count(), 1);
    let prompt = fake.stdin_of(0);
    assert!(prompt.contains("== src/app.py"), "{prompt}");
    assert!(prompt.contains("2: TIMEOUT = 30"), "{prompt}");
    assert!(prompt.contains("1 (context): x = 1"), "{prompt}");
    let args = fake.args_of(0);
    assert!(args.iter().any(|arg| arg == HOOKS_OFF), "{args:?}");
    assert!(args.iter().any(|arg| arg == "--json-schema"), "{args:?}");
}

#[test]
fn pr_drops_a_finding_whose_quote_is_not_on_the_cited_line() {
    let repo = judged_repo();
    let fake = FakeClaude::new();
    fake.set_reply(&reply(UNGROUNDED));

    let output = pr(&repo, &fake.pairs());

    assert_eq!(code(&output), 0, "{}", both(&output));
    assert!(
        stderr(&output)
            .contains("warning: judge py-constant-source: dropped 1 ungrounded finding(s)"),
        "{}",
        both(&output)
    );
    assert!(
        !stdout(&output).contains("py-constant-source:"),
        "{}",
        both(&output)
    );
}

#[test]
fn pr_is_clean_when_the_model_reports_no_findings() {
    let repo = judged_repo();
    let fake = FakeClaude::new();
    fake.set_reply(&reply(""));

    let output = pr(&repo, &fake.pairs());

    assert_eq!(code(&output), 0, "{}", both(&output));
}

#[test]
fn pr_could_not_run_on_malformed_model_output() {
    let repo = judged_repo();
    let fake = FakeClaude::new();
    fake.set_reply("this is not json");

    let output = pr(&repo, &fake.pairs());

    assert_eq!(code(&output), 2, "{}", both(&output));
    assert!(
        stderr(&output).contains("py-constant-source: could not run: malformed judge output"),
        "{}",
        both(&output)
    );
}

#[test]
fn pr_could_not_run_when_claude_is_not_on_path() {
    let repo = judged_repo();

    let output = pr(&repo, &[("PATH".to_owned(), git_only_path())]);

    assert_eq!(code(&output), 2, "{}", both(&output));
    assert!(
        stderr(&output).contains("needs unmet: model claude-p: `claude` is not on PATH"),
        "{}",
        both(&output)
    );
}

#[test]
fn pr_could_not_run_over_the_input_cap_without_calling_the_model() {
    let repo = Repo::new();
    add_judge_rule(&repo);
    repo.write("src/app.py", BASE);
    assert_eq!(code(&repo.run(&["rules", "sync"], &[])), 0);
    repo.commit_all("base");
    repo.git(&["checkout", "-q", "-b", "feature"]);
    let mut big = String::new();
    for n in 0.. {
        if big.len() > MAX_INPUT_BYTES {
            break;
        }
        big.push_str(&format!("VALUE_{n:05} = {n}\n"));
    }
    repo.write("src/app.py", &big);
    repo.commit_all("big");
    let fake = FakeClaude::new();
    fake.set_reply(&reply(""));

    let output = pr(&repo, &fake.pairs());

    assert_eq!(code(&output), 2, "{}", both(&output));
    assert!(
        stderr(&output).contains(&format!("over the {MAX_INPUT_BYTES}-byte cap")),
        "{}",
        both(&output)
    );
    assert_eq!(fake.call_count(), 0);
}

#[test]
fn pre_push_skips_a_judge_rule_with_a_warning_and_calls_no_model() {
    let repo = judged_repo();
    let fake = FakeClaude::new();
    fake.set_reply(&reply(FIRED));

    let output = repo.run(
        &["gate", "pre-push", "--base", "main"],
        &as_refs(&fake.pairs()),
    );

    assert_eq!(code(&output), 0, "{}", both(&output));
    assert!(
        stderr(&output).contains("warning: py-constant-source skipped: needs model claude-p"),
        "{}",
        both(&output)
    );
    assert_eq!(fake.call_count(), 0);
}

#[test]
fn check_skips_a_judge_rule_with_a_warning_and_exits_clean() {
    let repo = judged_repo();
    let fake = FakeClaude::new();
    fake.set_reply(&reply(FIRED));

    let output = repo.run(&["check", "--base", "main"], &as_refs(&fake.pairs()));

    assert_eq!(code(&output), 0, "{}", both(&output));
    assert!(
        stderr(&output).contains("warning: py-constant-source skipped: needs model claude-p"),
        "{}",
        both(&output)
    );
    assert_eq!(fake.call_count(), 0);
}

/// A repository on `feature` whose one commit applies `change` after a base of `files`.
fn repo_with(files: &[(&str, &str)], change: impl FnOnce(&Repo)) -> Repo {
    let repo = Repo::new();
    add_judge_rule(&repo);
    for (path, contents) in files {
        repo.write(path, contents);
    }
    let sync = repo.run(&["rules", "sync"], &[]);
    assert_eq!(code(&sync), 0, "{}", both(&sync));
    repo.commit_all("base");
    repo.git(&["checkout", "-q", "-b", "feature"]);
    change(&repo);
    repo.commit_all("change");
    repo
}

fn added_lines(prompt: &str) -> Vec<&str> {
    prompt
        .lines()
        .skip_while(|line| !line.starts_with("== "))
        .filter(|line| !line.starts_with("== ") && !line.contains(" (context): "))
        .collect()
}

#[test]
fn pr_sends_added_lines_of_a_file_marked_binary_in_gitattributes() {
    let repo = repo_with(&[("src/app.py", BASE)], |repo| {
        repo.write(".gitattributes", "*.py binary\n*.py -diff\n");
        repo.write("src/app.py", CHANGED);
    });
    let fake = FakeClaude::new();
    fake.set_reply(&reply(""));

    let output = pr(&repo, &fake.pairs());

    assert_eq!(code(&output), 0, "{}", both(&output));
    assert_eq!(fake.call_count(), 1, "{}", both(&output));
    assert_eq!(added_lines(&fake.stdin_of(0)), ["2: TIMEOUT = 30"]);
}

#[test]
fn pr_sends_only_the_edited_line_of_a_renamed_file() {
    let base: String = (1..=20).map(|n| format!("value_{n} = {n}\n")).collect();
    let edited = base.replace("value_10 = 10", "TIMEOUT = 30");
    let repo = repo_with(&[("src/app.py", &base)], |repo| {
        repo.git(&["mv", "src/app.py", "src/moved.py"]);
        repo.write("src/moved.py", &edited);
    });
    let fake = FakeClaude::new();
    fake.set_reply(&reply(""));

    let output = pr(&repo, &fake.pairs());

    assert_eq!(code(&output), 0, "{}", both(&output));
    let prompt = fake.stdin_of(0);
    assert!(prompt.contains("== src/moved.py"), "{prompt}");
    assert_eq!(added_lines(&prompt), ["10: TIMEOUT = 30"]);
}

#[test]
fn pr_reads_a_whole_hunk_when_git_suppresses_blank_context_lines() {
    let repo = repo_with(&[("src/app.py", "a = 1\n\nb = 2\n")], |repo| {
        repo.git(&["config", "diff.suppressBlankEmpty", "true"]);
        repo.write("src/app.py", "a = 1\n\nb = 2\nTIMEOUT = 30\n");
    });
    let fake = FakeClaude::new();
    fake.set_reply(&reply(""));

    let output = pr(&repo, &fake.pairs());

    assert_eq!(code(&output), 0, "{}", both(&output));
    assert_eq!(added_lines(&fake.stdin_of(0)), ["4: TIMEOUT = 30"]);
}

#[test]
fn pr_prints_the_model_why_without_escapes_or_a_workflow_command_line() {
    let repo = judged_repo();
    let fake = FakeClaude::new();
    fake.set_reply(&reply(
        r#"{"path":"src/app.py","line":2,"quote":"TIMEOUT = 30","why":"bad\u001b[2J\r\n::error::forged"}"#,
    ));

    let output = pr(&repo, &fake.pairs());

    assert_eq!(code(&output), 1, "{}", both(&output));
    let printed = stdout(&output);
    assert!(
        !printed.contains('\u{1b}') && !printed.contains('\r'),
        "{printed:?}"
    );
    assert!(
        printed
            .lines()
            .all(|line| !line.trim_start().starts_with("::")),
        "{printed:?}"
    );
}

fn except(repo: &Repo, paths: &str) {
    repo.write(
        ".oncebitten/exceptions.toml",
        &format!(
            "[[exception]]\nrule = \"py-constant-source\"\npaths = [{paths}]\nreason = \"judge input too large\"\nexpires = \"2999-01-01\"\n"
        ),
    );
    repo.land_on_main("except");
}

#[test]
fn pr_exception_on_every_path_clears_a_judge_rule_that_could_not_run() {
    let repo = judged_repo();
    except(&repo, "\"**\"");
    let fake = FakeClaude::new();
    fake.set_reply("this is not json");

    let output = pr(&repo, &fake.pairs());

    assert_eq!(code(&output), 0, "{}", both(&output));
    assert!(
        stderr(&output).contains(
            "warning: judge py-constant-source could not run and is excepted on every path: malformed judge output"
        ),
        "{}",
        both(&output)
    );
    assert!(
        stderr(&output).contains("1 violation(s) excepted"),
        "{}",
        both(&output)
    );
}

#[test]
fn pr_exception_on_some_paths_leaves_a_judge_rule_that_could_not_run() {
    let repo = judged_repo();
    except(&repo, "\"src/**\"");
    let fake = FakeClaude::new();
    fake.set_reply("this is not json");

    let output = pr(&repo, &fake.pairs());

    assert_eq!(code(&output), 2, "{}", both(&output));
}

#[test]
fn pre_push_json_lists_a_skipped_judge_rule() {
    let repo = judged_repo();

    let output = repo.run(
        &["gate", "pre-push", "--base", "main", "--format", "json"],
        &[],
    );
    let report: serde_json::Value = serde_json::from_str(&stdout(&output)).unwrap();

    assert_eq!(code(&output), 0, "{}", both(&output));
    assert_eq!(
        report["rules"],
        serde_json::json!([{
            "id": "py-constant-source",
            "outcome": "skipped",
            "reason": "needs model claude-p"
        }])
    );
    assert_eq!(
        report["warnings"],
        serde_json::json!(["py-constant-source skipped: needs model claude-p"])
    );
}

#[test]
fn pre_push_sarif_lists_a_skipped_judge_rule_with_a_notification() {
    let repo = judged_repo();

    let output = repo.run(
        &["gate", "pre-push", "--base", "main", "--format", "sarif"],
        &[],
    );
    let log: serde_json::Value = serde_json::from_str(&stdout(&output)).unwrap();

    assert_eq!(code(&output), 0, "{}", both(&output));
    let run = &log["runs"][0];
    assert_eq!(
        run["tool"]["driver"]["rules"],
        serde_json::json!([{ "id": "py-constant-source" }])
    );
    let invocation = &run["invocations"][0];
    assert_eq!(invocation["executionSuccessful"], true);
    assert_eq!(
        invocation["toolExecutionNotifications"],
        serde_json::json!([{
            "level": "warning",
            "message": { "text": "py-constant-source skipped: needs model claude-p" },
            "associatedRule": { "id": "py-constant-source" }
        }])
    );
}

/// A repository like `judged_repo` whose rule has the precision record `scores` writes, if any.
fn gated_repo(scores: Option<Scores>) -> Repo {
    let repo = Repo::new();
    repo.add_rule("py-constant-source", RULE);
    if let Some(scores) = scores {
        let rule = load_rule(&repo.rule_dir("py-constant-source")).unwrap();
        precision::write(&rule, "claude-p", scores).unwrap();
    }
    repo.write("src/app.py", BASE);
    assert_eq!(code(&repo.run(&["rules", "sync"], &[])), 0);
    repo.commit_all("base");
    repo.git(&["checkout", "-q", "-b", "feature"]);
    repo.write("src/app.py", CHANGED);
    repo.commit_all("add constant");
    repo
}

fn scores_with_precision(precision: f64) -> Scores {
    Scores {
        cases: 4,
        true_positives: 1,
        false_positives: 1,
        false_negatives: 0,
        precision: Some(precision),
        recall: Some(1.0),
        line_accuracy: Some(1.0),
    }
}

#[test]
fn pr_skips_a_judge_rule_without_a_precision_record_and_calls_no_model() {
    let repo = gated_repo(None);
    let fake = FakeClaude::new();
    fake.set_reply(&reply(FIRED));

    let output = pr(&repo, &fake.pairs());

    assert_eq!(code(&output), 0, "{}", both(&output));
    assert!(
        stderr(&output)
            .contains("warning: py-constant-source skipped: precision gate: no precision.json"),
        "{}",
        both(&output)
    );
    assert_eq!(fake.call_count(), 0);
}

#[test]
fn pr_skips_a_judge_rule_whose_precision_is_below_the_threshold() {
    let repo = gated_repo(Some(scores_with_precision(0.5)));
    let fake = FakeClaude::new();
    fake.set_reply(&reply(FIRED));

    let output = pr(&repo, &fake.pairs());

    assert_eq!(code(&output), 0, "{}", both(&output));
    assert!(
        stderr(&output)
            .contains("precision gate: precision 50% is below judge.min_precision_percent 90%"),
        "{}",
        both(&output)
    );
    assert_eq!(fake.call_count(), 0);
}

#[test]
fn pr_runs_a_judge_rule_once_the_configured_threshold_admits_its_precision() {
    let repo = gated_repo(Some(scores_with_precision(0.5)));
    repo.write(
        ".oncebitten/config.toml",
        "[judge]\nmin_precision_percent = 50\n",
    );
    repo.land_on_main("threshold");
    let fake = FakeClaude::new();
    fake.set_reply(&reply(FIRED));

    let output = pr(&repo, &fake.pairs());

    assert_eq!(code(&output), 1, "{}", both(&output));
    assert_eq!(fake.call_count(), 1);
}

#[test]
fn pr_skips_a_judge_rule_edited_after_its_precision_record() {
    let repo = gated_repo(Some(scores_with_precision(1.0)));
    repo.write(
        ".oncebitten/rules/py-constant-source/fixtures/bad.diff",
        "edited\n",
    );
    repo.land_on_main("edit fixture");
    let fake = FakeClaude::new();
    fake.set_reply(&reply(FIRED));

    let output = pr(&repo, &fake.pairs());

    assert_eq!(code(&output), 0, "{}", both(&output));
    assert!(
        stderr(&output).contains("precision gate: the rule changed since precision.json"),
        "{}",
        both(&output)
    );
    assert_eq!(fake.call_count(), 0);
}
