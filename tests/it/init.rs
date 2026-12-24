use crate::support;

use std::fs;

use oncebitten::init;
use support::{code, stdout, Repo};

const PYPROJECT: &str = "[project]\nname = \"pkg\"\n\n[tool.ruff]\nline-length = 100\n";
const IMPORT_LINTER: &str = "[importlinter]\nroot_package = pkg\n\n\
                             [importlinter:contract:acyclic-siblings]\nname = No cycles\n\
                             type = acyclic_siblings\nancestors = pkg\n";

fn config(repo: &Repo) -> Option<String> {
    fs::read_to_string(repo.project().join(".oncebitten/config.toml")).ok()
}

fn exclude(repo: &Repo) -> String {
    fs::read_to_string(repo.project().join(".git/info/exclude")).unwrap_or_default()
}

fn preset_ids(output: &str) -> Vec<&str> {
    output
        .lines()
        .filter_map(|line| line.strip_prefix("preset: "))
        .map(|line| line.split(' ').next().unwrap())
        .collect()
}

#[test]
fn yes_enables_the_presets_for_the_detected_tools() {
    let repo = Repo::new();
    repo.write("pyproject.toml", PYPROJECT);
    repo.write(".importlinter", IMPORT_LINTER);
    repo.write("Cargo.toml", "[package]\nname = \"pkg\"\n");

    let output = repo.run(&["init", "--yes"], &[]);

    assert_eq!(code(&output), 0, "{}", support::both(&output));
    assert_eq!(
        preset_ids(&stdout(&output)),
        [
            "py-complexity",
            "py-banned-api",
            "py-acyclic-siblings",
            "rust-no-unwrap"
        ]
    );
    assert!(config(&repo)
        .unwrap()
        .starts_with("# oncebitten project config"));
    let listed = stdout(&repo.run(&["rules", "list"], &[]));
    for id in [
        "examples/py-complexity",
        "examples/py-banned-api",
        "examples/py-acyclic-siblings",
        "examples/rust-no-unwrap",
    ] {
        assert!(listed.contains(id), "{listed}");
    }
    assert!(!exclude(&repo).contains(".oncebitten"));
}

#[test]
fn dry_run_prints_the_plan_and_writes_nothing() {
    let repo = Repo::new();
    repo.write("ruff.toml", "line-length = 100\n");

    let output = repo.run(&["init", "--dry-run", "--personal"], &[]);

    assert_eq!(code(&output), 0, "{}", support::both(&output));
    let out = stdout(&output);
    assert!(out.contains("detected: ruff (ruff.toml)"), "{out}");
    assert!(out.contains("would write"), "{out}");
    assert!(out.contains(".oncebitten/"), "{out}");
    assert_eq!(config(&repo), None);
    assert!(!exclude(&repo).contains(".oncebitten"));
}

#[test]
fn personal_mode_excludes_the_project_dir_once() {
    let repo = Repo::new();
    repo.write("ruff.toml", "line-length = 100\n");

    let first = repo.run(&["init", "--yes", "--personal"], &[]);
    let second = repo.run(&["init", "--yes", "--personal"], &[]);

    assert_eq!(code(&first), 0, "{}", support::both(&first));
    assert_eq!(code(&second), 0, "{}", support::both(&second));
    assert!(
        stdout(&second).contains("nothing to write"),
        "{}",
        stdout(&second)
    );
    assert_eq!(exclude(&repo).matches(init::PERSONAL_EXCLUDE).count(), 1);
    assert_eq!(
        repo.git(&["status", "--porcelain", "--untracked-files=all"]),
        "?? ruff.toml"
    );
}

#[test]
fn an_existing_config_keeps_its_keys_and_gains_only_missing_presets() {
    let repo = Repo::new();
    repo.write("Cargo.toml", "[package]\nname = \"pkg\"\n");
    repo.write("ruff.toml", "line-length = 100\n");
    repo.write(
        ".oncebitten/config.toml",
        "forge = \"github\"\n\n[rules]\nuse_examples = [\"rust-no-unwrap\"]\n",
    );

    let output = repo.run(&["init", "--yes"], &[]);

    assert_eq!(code(&output), 0, "{}", support::both(&output));
    assert!(
        stdout(&output).contains("rules.use_examples += py-complexity, py-banned-api\n"),
        "{}",
        stdout(&output)
    );
    let text = config(&repo).unwrap();
    assert!(text.starts_with("forge = \"github\"\n"), "{text}");
    assert_eq!(text.matches("rust-no-unwrap").count(), 1, "{text}");
    assert!(text.contains("py-complexity"), "{text}");
}

#[test]
fn tools_without_a_fitting_preset_get_a_note() {
    let repo = Repo::new();
    repo.write("setup.cfg", "[importlinter]\nroot_package = pkg\n");
    repo.write(
        "package.json",
        "{\"devDependencies\": {\"eslint\": \"9\"}}\n",
    );
    repo.write(
        ".pre-commit-config.yaml",
        "repos:\n  - repo: https://github.com/astral-sh/ruff-pre-commit\n",
    );

    let output = repo.run(&["init", "--dry-run"], &[]);

    let out = stdout(&output);
    assert_eq!(code(&output), 0, "{}", support::both(&output));
    assert!(
        out.contains("detected: ruff (.pre-commit-config.yaml)"),
        "{out}"
    );
    assert!(out.contains("detected: import-linter (setup.cfg)"), "{out}");
    assert!(out.contains("detected: eslint (package.json)"), "{out}");
    assert!(out.contains("note: import-linter: add a contract"), "{out}");
    assert!(out.contains("note: eslint: no shipped preset"), "{out}");
    assert!(
        out.contains("add the `oncebitten-gate` pre-push hook"),
        "{out}"
    );
    assert_eq!(preset_ids(&out), ["py-complexity", "py-banned-api"]);
}

#[test]
fn an_empty_repo_has_nothing_to_write() {
    let repo = Repo::new();

    let output = repo.run(&["init", "--yes"], &[]);

    assert_eq!(code(&output), 0, "{}", support::both(&output));
    assert!(
        stdout(&output).contains("detected: nothing"),
        "{}",
        stdout(&output)
    );
    assert!(
        stdout(&output).contains("nothing to write"),
        "{}",
        stdout(&output)
    );
    assert_eq!(config(&repo), None);
}

#[test]
fn without_yes_init_asks_and_writes_only_on_yes() {
    let repo = Repo::new();
    repo.write("ruff.toml", "line-length = 100\n");

    let declined = repo.run_with_stdin(&["init"], &[], "n\nn\n");
    assert_eq!(code(&declined), 0, "{}", support::both(&declined));
    assert_eq!(config(&repo), None);

    let accepted = repo.run_with_stdin(&["init"], &[], "n\ny\n");
    assert_eq!(code(&accepted), 0, "{}", support::both(&accepted));
    assert!(config(&repo).unwrap().contains("py-complexity"));
    assert!(!exclude(&repo).contains(".oncebitten"));
}

#[test]
fn a_config_whose_use_examples_is_not_an_array_is_an_error() {
    let repo = Repo::new();
    repo.write("ruff.toml", "line-length = 100\n");
    repo.write(".oncebitten/config.toml", "[rules]\nuse_examples = \"x\"\n");

    let output = repo.run(&["init", "--yes"], &[]);

    assert_eq!(code(&output), 2, "{}", support::both(&output));
    assert!(support::stderr(&output).contains("not an array"));
}

#[test]
fn excluded_appends_the_line_after_a_missing_newline() {
    assert_eq!(
        init::excluded("*.log").as_deref(),
        Some("*.log\n.oncebitten/\n")
    );
    assert_eq!(init::excluded("/.oncebitten\n"), None);
}

#[test]
fn preset_enables_only_the_one_named() {
    let repo = Repo::new();
    repo.write("pyproject.toml", PYPROJECT);

    let output = repo.run(&["init", "--yes", "--preset", "py-banned-api"], &[]);

    assert_eq!(code(&output), 0, "{}", support::both(&output));
    assert!(config(&repo)
        .unwrap()
        .contains("use_examples = [\"py-banned-api\"]"));
    let unfit = repo.run(&["init", "--yes", "--preset", "rust-no-unwrap"], &[]);
    assert_eq!(code(&unfit), 2, "{}", support::both(&unfit));
}
