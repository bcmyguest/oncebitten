//! `gate pre-commit` judges the staged files with the base branch's rules.

use crate::support;

#[cfg(unix)]
use std::process::Command;
use std::process::Output;

use support::{both, code, stderr, stdout, Repo};
#[cfg(unix)]
use support::{path_with_oncebitten, write_script};

const RULE: &str = "py-utcnow";
const BAD: &str = "import datetime\nstamp = datetime.datetime.utcnow()\n";
const GOOD: &str = "import datetime\nstamp = datetime.datetime.now(datetime.UTC)\n";
const FILE: &str = "src/app.py";
const FOUND: &str = "py-utcnow: src/app.py:2:";
const GATE: [&str; 4] = ["gate", "pre-commit", "--base", "main"];

/// `main` holds an active rule; `feature` is checked out.
fn ruled_repo() -> Repo {
    let repo = Repo::new();
    repo.add_example(RULE, "active");
    for args in [&["replay", RULE][..], &["rules", "sync"]] {
        let output = repo.run(args, &[]);
        assert_eq!(code(&output), 0, "{args:?}: {}", both(&output));
    }
    repo.write("README.md", "start\n");
    repo.commit_all("base");
    repo.git(&["checkout", "-q", "-b", "feature"]);
    repo
}

fn refused(output: &Output) {
    assert_eq!(code(output), 1, "{}", both(output));
    assert!(stdout(output).contains(FOUND), "{}", both(output));
}

fn passed(output: &Output) {
    assert_eq!(code(output), 0, "{}", both(output));
}

#[test]
fn only_staged_content_is_judged() {
    let repo = ruled_repo();
    repo.write(FILE, BAD);
    passed(&repo.run(&GATE, &[]));

    repo.git(&["add", FILE]);
    repo.write(FILE, GOOD);
    refused(&repo.run(&GATE, &[]));

    repo.git(&["add", FILE]);
    repo.write(FILE, BAD);
    passed(&repo.run(&GATE, &[]));
}

#[test]
fn a_rule_removed_on_the_branch_still_gates() {
    let repo = ruled_repo();
    std::fs::remove_dir_all(repo.rule_dir(RULE)).unwrap();
    repo.commit_all("drop the rule");
    repo.write(FILE, BAD);
    repo.git(&["add", FILE]);

    let output = repo.run(&GATE, &[]);

    refused(&output);
    let note = "this branch removes the rule py-utcnow, which still gates here";
    assert!(stderr(&output).contains(note), "{}", both(&output));
}

#[test]
fn a_merge_does_not_blame_the_branch_for_the_base() {
    let repo = ruled_repo();
    repo.write("other.txt", "feature\n");
    repo.commit_all("feature");
    repo.git(&["checkout", "-q", "main"]);
    repo.write(FILE, BAD);
    repo.commit_all("already on main");
    repo.git(&["checkout", "-q", "feature"]);
    repo.git(&["merge", "-q", "--no-commit", "--no-ff", "main"]);

    passed(&repo.run(&GATE, &[]));
}

#[cfg(unix)]
#[test]
fn a_linter_rule_reads_the_staged_file() {
    let repo = ruled_repo();
    repo.git(&["checkout", "-q", "main"]);
    repo.add_rule(
        "no-todo",
        "id = \"no-todo\"\ndescription = \"no todo\"\nmode = \"block\"\nstatus = \"active\"\n\
engine = \"native\"\ncommand = [\"sh\", \"-c\", '! grep -n TODO \"$@\" || exit 3', \"sh\", \"{files}\"]\n\
files = [\"*.txt\"]\nfired_exit_codes = [3]\n",
    );
    repo.commit_all("linter rule");
    repo.git(&["checkout", "-q", "-B", "feature"]);
    repo.write("note.txt", "TODO\n");
    repo.git(&["add", "note.txt"]);
    repo.write("note.txt", "done\n");

    let output = repo.run(&GATE, &[]);

    assert!(both(&output).contains("no-todo"), "{}", both(&output));
    assert_eq!(code(&output), 1, "{}", both(&output));
}

#[test]
fn a_repository_without_a_commit_says_so() {
    let repo = Repo::new();
    repo.write(FILE, GOOD);
    repo.git(&["add", "-A"]);

    let output = repo.run(&GATE, &[]);

    assert_eq!(code(&output), 2, "{}", both(&output));
    assert!(
        stderr(&output).contains("no commit yet"),
        "{}",
        both(&output)
    );
}

/// `git commit -a` stages into an index of its own, which only the hook's environment names.
#[cfg(unix)]
#[test]
fn the_git_hook_stops_a_commit_and_leaves_the_index_alone() {
    let repo = ruled_repo();
    repo.write(FILE, GOOD);
    repo.commit_all("good");
    write_script(
        &repo.project().join(".git/hooks/pre-commit"),
        "exec oncebitten gate pre-commit --base main",
    );
    let commit = || {
        Command::new("git")
            .args(["commit", "-q", "-a", "-m", "change"])
            .current_dir(repo.project())
            .env_clear()
            .env("PATH", path_with_oncebitten())
            .env("HOME", repo.project().join("../home"))
            .output()
            .unwrap()
    };
    let before = repo.git(&["rev-parse", "HEAD"]);

    repo.write(FILE, BAD);
    let stopped = commit();
    assert!(!stopped.status.success(), "{}", both(&stopped));
    assert!(both(&stopped).contains(FOUND), "{}", both(&stopped));
    assert_eq!(repo.git(&["rev-parse", "HEAD"]), before);
    assert_eq!(repo.git(&["diff", "--cached", "--name-only"]), "");

    repo.write(FILE, &format!("{GOOD}more = 1\n"));
    let made = commit();
    assert!(made.status.success(), "{}", both(&made));
    assert_eq!(repo.git(&["status", "--porcelain", "--", "src"]), "");
}
