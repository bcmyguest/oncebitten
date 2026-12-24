use std::fs;
use std::path::{Path, PathBuf};

use oncebitten::registry::{resolve_with, Layers};

use crate::support::{both, code, stdout, Repo};

const BAD: &str = "import datetime\n\nx = datetime.datetime.utcnow()\n";
const GUARD: &str = "id = \"guard\"\ndescription = \"update the diagram with the API\"\n\
mode = \"block\"\nstatus = \"active\"\nengine = \"diff\"\nwhen_changed = [\"src/**\"]\n\
require_changed = [\"docs/diagram.md\"]\n";

fn worktree(repo: &Repo) -> PathBuf {
    repo.write("README.md", "test\n");
    repo.commit_all("init");
    let tree = repo.root.path().join("tree");
    repo.git(&["worktree", "add", "-q", tree.to_str().unwrap()]);
    tree
}

fn list(repo: &Repo, cwd: &Path, args: &[&str]) -> String {
    let output = repo.run_in(cwd, &[&["rules", "list"], args].concat());
    assert_eq!(code(&output), 0, "{}", both(&output));
    stdout(&output)
}

#[test]
fn a_worktree_uses_the_main_checkouts_local_rules() {
    let repo = Repo::new();
    repo.add_local_rule("guard", GUARD);
    let tree = worktree(&repo);

    assert!(list(&repo, &tree, &[]).contains("local/guard"));

    fs::create_dir_all(tree.join("src")).unwrap();
    fs::write(tree.join("src/api.py"), "x = 1\n").unwrap();
    let check = repo.run_in(&tree, &["check", "--base", "HEAD"]);
    assert_eq!(code(&check), 1, "{}", both(&check));
    assert!(both(&check).contains("local/guard"), "{}", both(&check));
}

#[test]
fn a_rule_for_the_main_checkout_stays_out_of_a_worktree() {
    let repo = Repo::new();
    repo.add_local_rule("guard", &format!("{GUARD}checkout = \"main\"\n"));
    let tree = worktree(&repo);

    assert!(list(&repo, &repo.project(), &[]).contains("local/guard"));
    assert!(!list(&repo, &tree, &[]).contains("guard"));
}

#[test]
fn a_shared_rule_for_the_main_checkout_still_runs_in_ci_mode() {
    let repo = Repo::new();
    repo.add_rule("guard", &format!("{GUARD}checkout = \"main\"\n"));
    repo.write(".oncebitten/rules.lock", "");
    let tree = worktree(&repo);

    assert!(!list(&repo, &tree, &[]).contains("guard"));
    assert!(list(&repo, &tree, &["--ci"]).contains("guard"));
}

#[test]
fn a_worktrees_own_local_rule_wins_a_shared_id() {
    let repo = Repo::new();
    repo.add_local_rule("guard", GUARD);
    let tree = worktree(&repo);
    let own = tree.join(".oncebitten/rules.local/guard");
    fs::create_dir_all(own.join("fixtures")).unwrap();
    fs::write(
        own.join("rule.toml"),
        GUARD.replace("status = \"active\"", "status = \"proposed\""),
    )
    .unwrap();
    fs::write(own.join("fixtures/bad.diff"), "bad\n").unwrap();
    fs::write(own.join("fixtures/fixed.diff"), "fixed\n").unwrap();

    let listed = list(&repo, &tree, &[]);

    let rows: Vec<&str> = listed.lines().filter(|l| l.contains("guard")).collect();
    assert_eq!(rows.len(), 1, "{listed}");
    assert!(rows[0].contains("proposed"), "{listed}");
}

#[test]
fn a_worktree_honours_the_main_checkouts_local_baseline() {
    let repo = Repo::new();
    repo.add_local_example("py-utcnow", "active");
    repo.write("src/app.py", BAD);
    let tree = worktree(&repo);
    let update = repo.run(&["baseline", "update", "--yes"], &[]);
    assert_eq!(code(&update), 0, "{}", both(&update));
    fs::write(tree.join("src/app.py"), format!("{BAD}y = 1\n")).unwrap();
    repo.git(&["-C", tree.to_str().unwrap(), "commit", "-qam", "touch"]);

    let push = repo.run_in(&tree, &["gate", "pre-push", "--base", "main"]);

    assert_eq!(code(&push), 0, "{}", both(&push));
}

#[test]
fn rollback_in_a_worktree_changes_the_main_checkouts_rule() {
    let repo = Repo::new();
    repo.add_local_rule("guard", GUARD);
    let tree = worktree(&repo);

    let output = repo.run_with_yes_in(&tree, &["rules", "rollback", "local/guard"]);

    assert_eq!(code(&output), 0, "{}", both(&output));
    let rule = fs::read_to_string(repo.local_rule_dir("guard").join("rule.toml")).unwrap();
    assert!(rule.contains("status = \"proposed\""), "{rule}");
}

#[test]
fn a_worktree_of_a_bare_repository_named_dot_git_is_its_own_main_checkout() {
    let repo = Repo::new();
    repo.add_rule("guard", &format!("{GUARD}checkout = \"main\"\n"));
    repo.commit_all("init");
    let bare = repo.root.path().join("clone/.git");
    let tree = repo.root.path().join("clone/main");
    let (bare, tree_arg) = (bare.to_str().unwrap(), tree.to_str().unwrap());
    repo.git(&["clone", "-q", "--bare", ".", bare]);
    repo.git(&["-C", bare, "worktree", "add", "-q", tree_arg]);

    assert!(list(&repo, &tree, &[]).contains("guard"));
}

#[test]
fn a_rule_for_the_main_checkout_keeps_the_example_it_replaces_out_of_a_worktree() {
    let repo = Repo::new();
    repo.write(
        ".oncebitten/config.toml",
        "[rules]\nuse_examples = [\"py-utcnow\"]\n",
    );
    let rule = GUARD.replace("\"guard\"", "\"py-utcnow\"");
    repo.add_rule("py-utcnow", &format!("{rule}checkout = \"main\"\n"));
    let tree = worktree(&repo);

    assert_eq!(list(&repo, &tree, &[]), "");
}

#[test]
fn a_broken_worktree_copy_leaves_the_main_checkouts_rule_running_in_hooks() {
    let repo = Repo::new();
    repo.add_local_rule("guard", GUARD);
    let tree = worktree(&repo);
    let own = tree.join(".oncebitten/rules.local");
    fs::create_dir_all(own.join("guard")).unwrap();
    fs::write(own.join("guard/rule.toml"), "id = \"guard\"\n").unwrap();
    let layers = Layers {
        local: Some(own),
        project: None,
        sources: Vec::new(),
        examples: None,
    };
    let main = repo.project().join(".oncebitten/rules.local");

    let (rules, skipped) = resolve_with(&layers, Some(&main), true).unwrap();

    assert_eq!(rules.len(), 1);
    assert!(rules[0].rule.file.starts_with(&main));
    assert_eq!(skipped.len(), 1);
}
