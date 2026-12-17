use crate::support;

use std::fs;
use std::path::{Path, PathBuf};

use oncebitten::engine::{native, Finding, Outcome};
use oncebitten::rule::load_rule;
use support::{code, stdout, Repo};
use tempfile::TempDir;

const FIRED_EXIT: i32 = 3;

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| (*item).to_owned()).collect()
}

fn changed() -> Vec<String> {
    strings(&["pkg/a.py", "pkg/b.py", "README.md", "lib/c.rs"])
}

/// Prints its arguments on stderr and exits with the fired code.
fn echo_files_command() -> Vec<String> {
    if cfg!(windows) {
        strings(&["cmd", "/C", "echo", "{files}", "1>&2", "&", "exit", "3"])
    } else {
        strings(&["sh", "-c", "echo \"$@\" >&2; exit 3", "sh", "{files}"])
    }
}

fn echo_files_command_toml() -> String {
    if cfg!(windows) {
        r#"["cmd", "/C", "echo", "{files}", "1>&2", "&", "exit", "3"]"#.to_owned()
    } else {
        r#"["sh", "-c", 'echo "$@" >&2; exit 3', "sh", "{files}"]"#.to_owned()
    }
}

fn fixed_command() -> Vec<String> {
    if cfg!(windows) {
        strings(&["cmd", "/C", "echo fixed 1>&2 & exit 3"])
    } else {
        strings(&["sh", "-c", "echo fixed >&2; exit 3"])
    }
}

fn fired_message(outcome: &Outcome) -> String {
    match outcome {
        Outcome::Fired(findings) => findings[0].message.clone(),
        other => panic!("expected Fired, got {other:?}"),
    }
}

fn run_scoped(command: &[String], scope: Option<&[String]>, cwd: &Path) -> Outcome {
    native::run_scoped(command, scope, &[FIRED_EXIT], None, &changed(), cwd)
}

#[test]
fn command_receives_only_the_changed_files_in_scope() {
    let dir = TempDir::new().unwrap();
    let scope = strings(&["**/*.py"]);

    let outcome = run_scoped(&echo_files_command(), Some(&scope), dir.path());

    assert_eq!(
        fired_message(&outcome)
            .split_whitespace()
            .collect::<Vec<_>>(),
        ["pkg/a.py", "pkg/b.py"]
    );
}

#[test]
fn without_a_scope_every_changed_file_is_passed() {
    let dir = TempDir::new().unwrap();

    let outcome = run_scoped(&echo_files_command(), None, dir.path());

    assert_eq!(
        fired_message(&outcome)
            .split_whitespace()
            .collect::<Vec<_>>(),
        ["pkg/a.py", "pkg/b.py", "README.md", "lib/c.rs"]
    );
}

#[test]
fn a_changed_file_named_like_an_option_is_passed_as_a_path() {
    let dir = TempDir::new().unwrap();
    let changed = strings(&["--fix", "pkg/a.py"]);

    let outcome = native::run_scoped(
        &echo_files_command(),
        None,
        &[FIRED_EXIT],
        None,
        &changed,
        dir.path(),
    );

    assert_eq!(
        fired_message(&outcome)
            .split_whitespace()
            .collect::<Vec<_>>(),
        ["./--fix", "pkg/a.py"]
    );
}

#[test]
fn no_matching_changed_file_is_clean_without_running_the_command() {
    let dir = TempDir::new().unwrap();
    let scope = strings(&["**/*.go"]);

    let outcome = run_scoped(&echo_files_command(), Some(&scope), dir.path());

    assert_eq!(outcome, Outcome::Clean);
}

#[test]
fn a_command_without_the_placeholder_ignores_the_scope() {
    let dir = TempDir::new().unwrap();
    let scope = strings(&["**/*.go"]);

    let scoped = run_scoped(&fixed_command(), Some(&scope), dir.path());
    let plain = native::run_matching(&fixed_command(), &[FIRED_EXIT], None, dir.path());

    assert_eq!(scoped, plain);
    assert_eq!(
        scoped,
        Outcome::Fired(vec![Finding {
            path: None,
            line: None,
            message: "fixed".to_owned(),
            text: None,
        }])
    );
}

fn many_files() -> Vec<String> {
    let count = 2 * native::MAX_COMMAND_BYTES / "pkg/module_0000.py".len() + 1;
    (0..count)
        .map(|i| format!("pkg/module_{i:04}.py"))
        .collect()
}

#[test]
fn files_beyond_the_byte_budget_run_in_several_invocations() {
    let dir = TempDir::new().unwrap();
    let files = many_files();

    let outcome = native::run_scoped(
        &echo_files_command(),
        None,
        &[FIRED_EXIT],
        None,
        &files,
        dir.path(),
    );

    let Outcome::Fired(findings) = outcome else {
        panic!("expected Fired, got {outcome:?}");
    };
    assert!(findings.len() > 1, "{} invocations", findings.len());
    for finding in &findings {
        assert!(finding.message.len() <= native::MAX_COMMAND_BYTES);
    }
    let passed: Vec<&str> = findings
        .iter()
        .flat_map(|finding| finding.message.split_whitespace())
        .collect();
    assert_eq!(passed, files);
}

#[test]
fn one_invocation_that_cannot_run_makes_the_rule_could_not_run() {
    let dir = TempDir::new().unwrap();
    let files = many_files();

    let outcome = native::run_scoped(
        &echo_files_command(),
        None,
        &[FIRED_EXIT],
        Some(files[0].as_str()),
        &files,
        dir.path(),
    );

    assert!(
        matches!(outcome, Outcome::CouldNotRun(_)),
        "expected CouldNotRun, got {outcome:?}"
    );
}

fn rule_dir(id: &str, toml: &str) -> (TempDir, PathBuf) {
    let root = TempDir::new().unwrap();
    let dir = root.path().join(id);
    fs::create_dir_all(dir.join("fixtures")).unwrap();
    fs::write(dir.join("rule.toml"), toml).unwrap();
    fs::write(dir.join("fixtures/bad.txt"), "bad\n").unwrap();
    fs::write(dir.join("fixtures/fixed.txt"), "fixed\n").unwrap();
    (root, dir)
}

fn native_toml(command: &str, extra: &str) -> String {
    format!(
        "id = \"lint\"\ndescription = \"Lint.\"\nmode = \"block\"\nstatus = \"active\"\n\
         engine = \"native\"\ncommand = {command}\nfired_exit_codes = [3]\n{extra}"
    )
}

fn error_of(toml: &str) -> String {
    let (_root, dir) = rule_dir("lint", toml);
    format!("{:#}", load_rule(&dir).unwrap_err())
}

#[test]
fn native_rule_loads_its_files_scope() {
    let (_root, dir) = rule_dir(
        "lint",
        &native_toml(
            r#"["ruff", "check", "--select", "C901", "{files}"]"#,
            "files = [\"**/*.py\"]\n",
        ),
    );

    let rule = load_rule(&dir).unwrap();

    assert_eq!(rule.files, Some(strings(&["**/*.py"])));
}

#[test]
fn native_rule_without_files_has_no_scope() {
    let (_root, dir) = rule_dir("lint", &native_toml(r#"["ruff", "check", "{files}"]"#, ""));

    assert_eq!(load_rule(&dir).unwrap().files, None);
}

#[test]
fn placeholder_embedded_in_an_argument_is_a_validation_error() {
    let error = error_of(&native_toml(
        r#"["ruff", "check", "--config={files}"]"#,
        "files = [\"**/*.py\"]\n",
    ));

    assert!(error.contains("must be a whole argument"), "{error}");
    assert!(error.contains("--config={files}"), "{error}");
}

#[test]
fn placeholder_as_the_program_is_a_validation_error() {
    let error = error_of(&native_toml(r#"["{files}"]"#, ""));

    assert!(error.contains("cannot be `{files}`"), "{error}");
}

#[test]
fn files_without_the_placeholder_is_a_validation_error() {
    let error = error_of(&native_toml(
        r#"["ruff", "check"]"#,
        "files = [\"**/*.py\"]\n",
    ));

    assert!(error.contains("only used with {files}"), "{error}");
}

#[test]
fn files_on_a_diff_rule_is_a_validation_error() {
    let toml = "id = \"lint\"\ndescription = \"Lint.\"\nmode = \"block\"\nstatus = \"active\"\n\
                engine = \"diff\"\nwhen_changed = [\"src/**\"]\nrequire_changed = [\"docs/**\"]\n\
                files = [\"**/*.py\"]\n";

    let error = error_of(toml);

    assert!(
        error.contains("files is only for engine = \"native\""),
        "{error}"
    );
}

#[test]
fn empty_files_is_a_validation_error() {
    let error = error_of(&native_toml(
        r#"["ruff", "check", "{files}"]"#,
        "files = []\n",
    ));

    assert!(error.contains("needs a non-empty files"), "{error}");
}

#[test]
fn invalid_files_glob_is_a_validation_error() {
    let error = error_of(&native_toml(
        r#"["ruff", "check", "{files}"]"#,
        "files = [\"src/[\"]\n",
    ));

    assert!(error.contains("glob"), "{error}");
}

#[test]
fn check_passes_only_the_changed_files_in_scope_to_the_native_command() {
    let repo = Repo::new();
    repo.write("pkg/a.py", "a = 1\n");
    repo.write("pkg/b.py", "b = 1\n");
    repo.write("README.md", "docs\n");
    repo.commit_all("baseline");
    repo.add_rule(
        "lint",
        &native_toml(&echo_files_command_toml(), "files = [\"**/*.py\"]\n"),
    );
    repo.commit_all("add rule");
    repo.write("pkg/a.py", "a = 2\n");
    repo.write("README.md", "more docs\n");

    let output = repo.run(&["check"], &[]);

    assert_eq!(code(&output), 1, "{}", support::both(&output));
    assert!(stdout(&output).contains("pkg/a.py"), "{}", stdout(&output));
    assert!(
        !stdout(&output).contains("README.md"),
        "{}",
        stdout(&output)
    );
}

#[test]
fn check_is_clean_when_no_changed_file_is_in_scope() {
    let repo = Repo::new();
    repo.write("pkg/a.py", "a = 1\n");
    repo.write("README.md", "docs\n");
    repo.commit_all("baseline");
    repo.add_rule(
        "lint",
        &native_toml(&echo_files_command_toml(), "files = [\"**/*.go\"]\n"),
    );
    repo.commit_all("add rule");
    repo.write("pkg/a.py", "a = 2\n");

    let output = repo.run(&["check"], &[]);

    assert_eq!(code(&output), 0, "{}", support::both(&output));
    assert!(stdout(&output).is_empty(), "{}", stdout(&output));
}

#[test]
fn check_passes_a_committed_name_with_a_leading_space_to_the_native_command() {
    let repo = Repo::new();
    repo.write("README.md", "docs\n");
    repo.add_rule(
        "lint",
        &native_toml(&echo_files_command_toml(), "files = [\"**/*.py\"]\n"),
    );
    repo.commit_all("baseline");
    repo.write(" bad.py", "x = 1\n");
    repo.commit_all("add bad");

    let output = repo.run(&["check", "--base", "HEAD~1"], &[]);

    assert_eq!(code(&output), 1, "{}", support::both(&output));
    assert!(stdout(&output).contains(" bad.py"), "{}", stdout(&output));
}

#[test]
fn a_finding_prints_without_control_characters_or_a_line_starting_a_workflow_command() {
    let finding = Finding {
        path: None,
        line: None,
        message: "out\u{1b}]8;;x\u{7}\r\n::error::forged\n##ok".to_owned(),
        text: None,
    };

    let printed = oncebitten::check::format_finding("lint", &finding);

    assert!(
        !printed.chars().any(|c| c.is_control() && c != '\n'),
        "{printed:?}"
    );
    assert!(
        printed.lines().skip(1).all(|line| line.starts_with("  | ")),
        "{printed:?}"
    );
}

#[test]
fn a_finding_prints_no_legacy_workflow_command_anywhere_in_a_line() {
    let finding = Finding {
        path: None,
        line: None,
        message: "see ##[error]forged and ###[warning]too".to_owned(),
        text: None,
    };

    let printed = oncebitten::check::format_finding("lint", &finding);

    assert!(!printed.contains("##["), "{printed:?}");
    assert!(
        printed.contains("forged") && printed.contains("too"),
        "{printed:?}"
    );
}
