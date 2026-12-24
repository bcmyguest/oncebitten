//! `gate pre-push` judges the commits a push sends, whatever the working tree holds.

use crate::support;

use std::fs;
use std::path::PathBuf;
use std::process::Output;

use support::{both, code, stderr, stdout, Repo};

const RULE: &str = "py-utcnow";
const BAD: &str = "import datetime\nstamp = datetime.datetime.utcnow()\n";
const GOOD: &str = "import datetime\nstamp = datetime.datetime.now(datetime.UTC)\n";
const FILE: &str = "src/app.py";
const FOUND: &str = "py-utcnow: src/app.py:2:";
const ZERO: &str = "0000000000000000000000000000000000000000";
const DIAGRAM: &str = "id = \"diagram\"\ndescription = \"update the diagram with the API\"\n\
mode = \"block\"\nstatus = \"active\"\nengine = \"diff\"\nwhen_changed = [\"api/**\"]\n\
require_changed = [\"docs/diagram.md\"]\n";

fn ok(repo: &Repo, args: &[&str]) {
    let output = repo.run(args, &[]);
    assert_eq!(code(&output), 0, "{args:?}: {}", both(&output));
}

/// `main` holds an active rule and is pushed to `origin`; `feature` is checked out.
fn pushed_repo() -> Repo {
    let repo = Repo::new();
    repo.add_example(RULE, "active");
    ok(&repo, &["replay", RULE]);
    ok(&repo, &["rules", "sync"]);
    repo.write("README.md", "start\n");
    share(&repo);
    repo
}

fn share(repo: &Repo) {
    repo.commit_all("base");
    repo.git(&["init", "-q", "--bare", "../remote.git"]);
    repo.git(&["remote", "add", "origin", "../remote.git"]);
    repo.git(&["push", "-q", "-u", "origin", "main"]);
    repo.git(&["checkout", "-q", "-b", "feature"]);
}

/// The line git's pre-push hook reads for a ref the remote does not have.
fn new_ref(repo: &Repo, name: &str) -> String {
    let id = repo.git(&["rev-parse", name]);
    format!("{name} {id} {name} {ZERO}\n")
}

fn push(repo: &Repo, lines: &str) -> Output {
    repo.run_with_stdin(&["gate", "pre-push", "--git-hook", "origin"], &[], lines)
}

fn push_feature(repo: &Repo) -> Output {
    push(repo, &new_ref(repo, "refs/heads/feature"))
}

fn refused(output: &Output, finding: &str) {
    assert_eq!(code(output), 1, "{}", both(output));
    assert!(stdout(output).contains(finding), "{}", both(output));
}

fn passed(output: &Output) {
    assert_eq!(code(output), 0, "{}", both(output));
}

fn said(output: &Output, text: &str) {
    assert!(stderr(output).contains(text), "{text}\n{}", both(output));
}

#[test]
fn a_fix_only_in_the_folder_does_not_hide_the_committed_violation() {
    let repo = pushed_repo();
    repo.write(FILE, BAD);
    repo.commit_all("bad");
    let hint =
        "src/app.py is fixed in your folder but not in the commit you are pushing; commit the fix";

    repo.write(FILE, GOOD);
    let edited = push_feature(&repo);
    refused(&edited, FOUND);
    said(&edited, hint);

    repo.git(&["add", "-A"]);
    let staged = push_feature(&repo);
    refused(&staged, FOUND);
    said(&staged, hint);

    repo.git(&["rm", "-q", "-f", FILE]);
    let deleted = push_feature(&repo);
    refused(&deleted, FOUND);
    said(&deleted, hint);
}

#[test]
fn a_violation_still_in_the_folder_gets_no_hint() {
    let repo = pushed_repo();
    repo.write(FILE, BAD);
    repo.commit_all("bad");

    let output = push_feature(&repo);

    refused(&output, FOUND);
    assert!(
        !stderr(&output).contains("is fixed in"),
        "{}",
        both(&output)
    );
}

#[test]
fn a_fix_in_a_later_commit_is_named_when_an_older_one_is_pushed() {
    let repo = pushed_repo();
    repo.write(FILE, BAD);
    let bad = repo.commit_all("bad");
    repo.write(FILE, GOOD);
    repo.commit_all("fix");

    let output = push(&repo, &format!("HEAD~1 {bad} refs/heads/feature {ZERO}\n"));

    refused(&output, FOUND);
    said(&output, "src/app.py is fixed in the commit checked out but not in the commit you are pushing; push the commit with the fix");
}

#[test]
fn uncommitted_changes_cause_no_finding() {
    let repo = pushed_repo();
    repo.write(FILE, GOOD);
    repo.write("src/more.py", GOOD);
    repo.commit_all("good");
    repo.write(FILE, BAD);
    repo.write("src/more.py", BAD);
    repo.git(&["add", "src/more.py"]);
    repo.write("src/untracked.py", BAD);

    passed(&push_feature(&repo));
}

#[test]
fn a_branch_that_is_not_checked_out_is_judged() {
    let repo = pushed_repo();
    repo.write(FILE, BAD);
    repo.commit_all("bad");
    repo.git(&["checkout", "-q", "main"]);

    let output = push_feature(&repo);

    refused(&output, FOUND);
    assert!(
        !stderr(&output).contains("is fixed in"),
        "{}",
        both(&output)
    );
}

#[test]
fn every_ref_of_a_push_is_judged_at_its_own_commit() {
    let repo = pushed_repo();
    repo.write(FILE, BAD);
    let bad = repo.commit_all("bad");
    repo.git(&["checkout", "-q", "-b", "clean", "main"]);
    repo.write(FILE, GOOD);
    repo.commit_all("good");
    let clean = new_ref(&repo, "refs/heads/clean");
    let feature = new_ref(&repo, "refs/heads/feature");
    let deleted = format!("(delete) {ZERO} refs/heads/old {bad}\n");

    let both_refs = push(&repo, &format!("{clean}{deleted}{feature}"));
    refused(&both_refs, FOUND);
    said(
        &both_refs,
        &format!("checking refs/heads/feature at {}", &bad[..9]),
    );

    passed(&push(&repo, &format!("{clean}{deleted}")));
    passed(&push(&repo, &deleted));
}

#[test]
fn an_update_counts_from_what_the_remote_has() {
    let repo = pushed_repo();
    repo.write(FILE, BAD);
    let bad = repo.commit_all("bad");
    repo.write("src/other.py", GOOD);
    let head = repo.commit_all("other");
    let main = repo.git(&["rev-parse", "main"]);
    let update = |from: &str| format!("refs/heads/feature {head} refs/heads/feature {from}\n");

    refused(&push(&repo, &update(&main)), FOUND);
    passed(&push(&repo, &update(&bad)));
}

#[test]
fn an_annotated_tag_is_judged_and_a_tag_on_a_file_is_named() {
    let repo = pushed_repo();
    repo.write(FILE, BAD);
    repo.commit_all("bad");
    repo.git(&["tag", "-a", "v1", "-m", "v1"]);
    repo.git(&["tag", "file", "HEAD:README.md"]);
    repo.git(&["checkout", "-q", "main"]);

    refused(&push(&repo, &new_ref(&repo, "refs/tags/v1")), FOUND);
    let file = push(&repo, &new_ref(&repo, "refs/tags/file"));
    passed(&file);
    said(
        &file,
        "refs/tags/file is not a commit, so the gate did not judge it",
    );
}

#[test]
fn a_detached_head_is_judged() {
    let repo = pushed_repo();
    repo.git(&["checkout", "-q", "--detach"]);
    repo.write(FILE, BAD);
    let bad = repo.commit_all("bad");
    repo.git(&["checkout", "-q", "--detach", "main"]);

    let output = push(&repo, &format!("{bad} {bad} refs/heads/new {ZERO}\n"));

    refused(&output, FOUND);
}

#[test]
fn a_push_from_a_linked_worktree_is_judged() {
    let repo = pushed_repo();
    repo.write(FILE, BAD);
    repo.commit_all("bad");
    let tree = repo.root.path().join("tree");
    repo.git(&[
        "worktree",
        "add",
        "-q",
        "--detach",
        tree.to_str().unwrap(),
        "main",
    ]);
    let git_dir = repo.project().join(".git/worktrees/tree");

    let output = repo.spawn(
        &tree,
        &["gate", "pre-push", "--git-hook", "origin"],
        &[("GIT_DIR", git_dir.to_str().unwrap())],
        Some(&new_ref(&repo, "refs/heads/feature")),
    );

    refused(&output, FOUND);
}

#[test]
fn a_push_from_a_shallow_clone_is_judged() {
    let repo = pushed_repo();
    let url = format!("file://{}", repo.root.path().join("remote.git").display());
    repo.git(&[
        "clone",
        "-q",
        "--depth",
        "1",
        "-b",
        "main",
        &url,
        "../shallow",
    ]);
    let shallow = repo.root.path().join("shallow");
    let git = |args: &[&str]| {
        let at = [
            "-C",
            "../shallow",
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@example.invalid",
        ];
        repo.git(&[&at, args].concat())
    };
    fs::create_dir_all(shallow.join("src")).unwrap();
    fs::write(shallow.join(FILE), BAD).unwrap();
    git(&["add", "-A"]);
    git(&["commit", "-q", "-m", "bad"]);
    let bad = git(&["rev-parse", "HEAD"]);
    fs::write(shallow.join(FILE), GOOD).unwrap();

    let line = format!("refs/heads/main {bad} refs/heads/new {ZERO}\n");
    let args = ["gate", "pre-push", "--git-hook", "origin"];
    let output = repo.spawn(&shallow, &args, &[], Some(&line));

    refused(&output, FOUND);
}

#[test]
fn a_first_push_judges_every_file_of_the_pushed_commit() {
    let repo = Repo::new();
    repo.add_example(RULE, "active");
    ok(&repo, &["replay", RULE]);
    repo.write(FILE, BAD);
    repo.commit_all("bad");
    repo.git(&["checkout", "-q", "-b", "later"]);
    repo.write(FILE, GOOD);
    repo.commit_all("fix");

    refused(&push(&repo, &new_ref(&repo, "refs/heads/main")), FOUND);
    passed(&push(&repo, &new_ref(&repo, "refs/heads/later")));
    // What pre-commit sets for such a push.
    let hooked = repo.run(
        &["gate", "pre-push"],
        &[("PRE_COMMIT_LOCAL_BRANCH", "refs/heads/main")],
    );
    refused(&hooked, FOUND);
}

#[test]
fn a_diff_rule_reads_the_pushed_commits() {
    let repo = Repo::new();
    repo.add_rule("diagram", DIAGRAM);
    repo.write("docs/diagram.md", "one\n");
    share(&repo);
    repo.write("api/users.py", "x = 1\n");
    repo.commit_all("api without the diagram");
    repo.write("docs/diagram.md", "two\n");

    let output = push_feature(&repo);
    assert_eq!(code(&output), 1, "{}", both(&output));
    said(
        &output,
        "the change diagram asks for is in your folder but not in the commit you are pushing",
    );

    repo.commit_all("diagram");
    repo.write("api/other.py", "x = 1\n");
    passed(&push_feature(&repo));
}

#[test]
fn a_known_match_is_known_by_the_pushed_commit() {
    let repo = pushed_repo();
    repo.git(&["checkout", "-q", "main"]);
    repo.write(FILE, BAD);
    repo.commit_all("old");
    ok(&repo, &["baseline", "update", "--yes"]);
    repo.commit_all("known");
    repo.git(&["push", "-q", "origin", "main"]);
    repo.git(&["checkout", "-q", "-B", "feature"]);
    repo.write(FILE, &format!("{BAD}\n"));
    repo.commit_all("touch");
    let twice = format!("{BAD}\n\nagain = datetime.datetime.utcnow()\n");

    repo.write(FILE, &twice);
    passed(&push_feature(&repo));

    repo.commit_all("second match");
    repo.write(FILE, BAD);
    let output = push_feature(&repo);
    refused(&output, "py-utcnow: src/app.py:5:");
    said(&output, "src/app.py is fixed in your folder");
}

#[test]
fn the_pushed_commits_rules_judge_and_an_uncommitted_edit_is_named() {
    let repo = pushed_repo();
    repo.write(FILE, BAD);
    repo.commit_all("bad");
    let toml = repo.rule_dir(RULE).join("rule.toml");
    let text = fs::read_to_string(&toml).unwrap();
    fs::write(&toml, text.replace("\"active\"", "\"disabled\"")).unwrap();

    let output = push_feature(&repo);

    refused(&output, FOUND);
    said(&output, "your uncommitted change to .oncebitten/rules/py-utcnow/rule.toml does not count; the push is judged by what the commit holds");
}

#[test]
fn an_exception_counts_once_it_is_committed() {
    let repo = pushed_repo();
    repo.write(FILE, BAD);
    repo.commit_all("bad");
    let add = [
        "exception",
        "add",
        RULE,
        "--paths",
        FILE,
        "--reason",
        "legacy",
        "--expires",
        "2999-01-01",
    ];
    let added = repo.run_with_yes(&add);
    assert_eq!(code(&added), 0, "{}", both(&added));

    let before = push_feature(&repo);
    refused(&before, FOUND);
    said(
        &before,
        "your uncommitted change to .oncebitten/exceptions.toml does not count",
    );

    repo.commit_all("exception");
    passed(&push_feature(&repo));
}

#[test]
fn the_uncommitted_local_baseline_hides_no_match_of_a_shared_rule() {
    let repo = pushed_repo();
    repo.write(FILE, BAD);
    repo.commit_all("bad");
    let entry = serde_json::json!({ "entries": [{
        "rule": RULE,
        "path": FILE,
        "sha256": oncebitten::proof::text_sha256("datetime.datetime.utcnow()"),
        "count": 1,
    }]});
    let local = ".oncebitten/baseline.local.json";
    repo.write(local, &entry.to_string());

    refused(&push_feature(&repo), FOUND);

    fs::rename(
        repo.project().join(local),
        repo.project().join(".oncebitten/baseline.json"),
    )
    .unwrap();
    repo.commit_all("the same entry, committed");
    passed(&push_feature(&repo));
}

#[test]
fn local_rules_judge_a_commit_that_holds_none() {
    let repo = Repo::new();
    repo.add_local_example(RULE, "active");
    repo.write("README.md", "start\n");
    share(&repo);
    repo.write(FILE, BAD);
    repo.commit_all("bad");
    repo.write(FILE, GOOD);

    refused(&push_feature(&repo), "local/py-utcnow: src/app.py:2:");
}

#[test]
fn a_branch_older_than_the_rules_is_judged_by_the_folders() {
    let repo = Repo::new();
    repo.write("README.md", "start\n");
    share(&repo);
    repo.write(FILE, BAD);
    repo.commit_all("bad");
    repo.git(&["checkout", "-q", "main"]);
    repo.add_example(RULE, "active");

    refused(&push_feature(&repo), FOUND);
}

#[test]
fn json_names_the_commit_whose_rules_judged() {
    let repo = pushed_repo();
    repo.write(FILE, BAD);
    let bad = repo.commit_all("bad");
    repo.write(FILE, GOOD);
    let args = [
        "gate",
        "pre-push",
        "--git-hook",
        "origin",
        "--format",
        "json",
    ];

    let output = repo.run_with_stdin(&args, &[], &new_ref(&repo, "refs/heads/feature"));

    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["rules_from"], bad);
    assert_eq!(report["range"]["to"], bad);
    assert_eq!(report["hints"].as_array().unwrap().len(), 1, "{report}");
}

#[test]
fn crlf_and_large_files_are_judged() {
    let repo = pushed_repo();
    repo.write(".gitattributes", "*.py text eol=crlf\n");
    repo.write(FILE, &BAD.replace('\n', "\r\n"));
    repo.write("src/large.txt", &"x".repeat(3_000_000));
    repo.commit_all("bad");
    repo.write(FILE, GOOD);

    refused(&push_feature(&repo), FOUND);
}

#[test]
fn a_push_of_thousands_of_files_is_judged() {
    let repo = pushed_repo();
    for index in 0..3000 {
        repo.write(&format!("many/f{index}.py"), &format!("x = {index}\n"));
    }
    repo.write("many/f1500.py", BAD);
    repo.commit_all("many");
    repo.write("many/f1500.py", GOOD);

    refused(&push_feature(&repo), "py-utcnow: many/f1500.py:2:");
}

#[test]
fn a_submodule_is_skipped_and_the_rest_is_judged() {
    let repo = pushed_repo();
    let main = repo.git(&["rev-parse", "main"]);
    repo.write(FILE, BAD);
    repo.git(&[
        "update-index",
        "--add",
        "--cacheinfo",
        &format!("160000,{main},vendor.py"),
    ]);
    repo.git(&["add", FILE]);
    repo.git(&["commit", "-q", "-m", "submodule"]);
    repo.write(FILE, GOOD);

    refused(&push_feature(&repo), FOUND);
}

#[test]
fn an_lfs_pointer_is_named_as_not_read() {
    let repo = pushed_repo();
    repo.write(".gitattributes", "src/big.py filter=lfs -text\n");
    repo.write(
        "src/big.py",
        "version https://git-lfs.github.com/spec/v1\noid sha256:aa\nsize 9\n",
    );
    repo.commit_all("pointer");

    let output = push_feature(&repo);

    passed(&output);
    said(
        &output,
        "src/big.py is stored in Git LFS and git lfs is not set up here, so code rules read only its pointer",
    );
}

#[test]
fn a_file_that_only_looks_like_an_lfs_pointer_is_judged() {
    let repo = pushed_repo();
    let text = "version https://git-lfs.github.com/spec/v1\nx = datetime.utcnow()\n";
    repo.write("src/app.py", text);
    repo.commit_all("disguised");

    refused(&push_feature(&repo), FOUND);
}

#[test]
fn a_file_that_is_not_utf8_cannot_be_judged() {
    let repo = pushed_repo();
    fs::create_dir_all(repo.project().join("src")).unwrap();
    fs::write(repo.project().join(FILE), b"x = '\xff'\n").unwrap();
    repo.commit_all("latin");
    repo.write(FILE, GOOD);

    let output = push_feature(&repo);

    assert_eq!(code(&output), 2, "{}", both(&output));
    said(&output, "src/app.py: its content is not UTF-8");
}

#[test]
fn a_repository_without_a_commit_says_so() {
    let repo = Repo::new();

    let output = repo.run(&["gate", "pre-push"], &[]);

    assert_eq!(code(&output), 2, "{}", both(&output));
    said(&output, "names no commit to check");
}

#[cfg(unix)]
mod unix {
    use super::*;

    use std::os::unix::fs::symlink;

    /// Fires on each given file that holds FORBIDDEN, and needs `node_modules/tool`.
    const LINT: &str = "id = \"lint\"\ndescription = \"no FORBIDDEN\"\nmode = \"block\"\n\
status = \"active\"\nengine = \"native\"\nfiles = [\"**/*.txt\"]\nfired_exit_codes = [3]\n\
command = [\"sh\", \"-c\", '''\n\
test -f node_modules/tool || { echo \"no node_modules\" >&2; exit 9; }\n\
for f in \"$@\"; do if grep -q FORBIDDEN \"$f\"; then echo \"$PWD/$f: FORBIDDEN\"; hit=1; fi; done\n\
test -z \"$hit\" || exit 3\n\
''', \"sh\", \"{files}\"]\n";

    fn linted() -> Repo {
        let repo = Repo::new();
        repo.add_rule("lint", LINT);
        repo.write(".gitignore", "node_modules/\n");
        repo.write("node_modules/tool", "tool\n");
        share(&repo);
        repo
    }

    fn worktrees(repo: &Repo) -> usize {
        repo.git(&["worktree", "list"]).lines().count()
    }

    #[test]
    fn a_program_runs_in_the_folder_when_it_holds_the_commit() {
        let repo = linted();
        repo.write("a.txt", "FORBIDDEN\n");
        repo.commit_all("bad");

        let output = push_feature(&repo);

        refused(&output, "FORBIDDEN");
        let folder: PathBuf = fs::canonicalize(repo.project()).unwrap();
        assert!(
            stdout(&output).contains(&*folder.join("a.txt").to_string_lossy()),
            "{}",
            both(&output)
        );
        assert!(
            !stderr(&output).contains("checkout of"),
            "{}",
            both(&output)
        );
    }

    #[test]
    fn a_program_runs_in_a_checkout_of_the_commit_otherwise() {
        let repo = linted();
        repo.write("a.txt", "FORBIDDEN\n");
        repo.commit_all("bad");
        repo.write("a.txt", "fine\n");

        let output = push_feature(&repo);
        refused(&output, "lint: a.txt: FORBIDDEN");
        said(&output, "native rules ran in a checkout of");
        assert_eq!(worktrees(&repo), 1);

        repo.commit_all("fix");
        repo.write("a.txt", "FORBIDDEN\n");
        repo.write("untracked.txt", "FORBIDDEN\n");
        passed(&push_feature(&repo));

        repo.git(&["checkout", "-q", "-f", "main"]);
        passed(&push_feature(&repo));
        assert!(repo.project().join("node_modules/tool").is_file());
    }

    #[test]
    fn the_folders_rule_finds_its_script_for_a_branch_older_than_the_rules() {
        let repo = Repo::new();
        repo.write("README.md", "start\n");
        share(&repo);
        repo.write("a.txt", "FORBIDDEN\n");
        repo.commit_all("bad");
        repo.git(&["checkout", "-q", "main"]);
        let script = ".oncebitten/rules/lint/run.sh";
        let command = format!("command = [\"sh\", \"{script}\", \"{{files}}\"]\n");
        let head = LINT.split_once("command").unwrap().0;
        repo.add_rule("lint", &format!("{head}{command}"));
        repo.write(script, "! grep -H FORBIDDEN \"$@\" || exit 3\n");
        repo.commit_all("rules");

        refused(&push_feature(&repo), "a.txt:FORBIDDEN");
    }

    #[test]
    fn a_hidden_edit_does_not_make_the_folder_the_commit() {
        let repo = linted();
        repo.write("a.txt", "FORBIDDEN\n");
        repo.commit_all("bad");
        repo.git(&["update-index", "--assume-unchanged", "a.txt"]);
        repo.write("a.txt", "fine\n");

        refused(&push_feature(&repo), "lint: a.txt: FORBIDDEN");
    }

    #[test]
    fn a_program_that_cannot_run_in_the_checkout_refuses_the_push() {
        let repo = linted();
        fs::remove_dir_all(repo.project().join("node_modules")).unwrap();
        repo.write("a.txt", "fine\n");
        repo.commit_all("good");
        repo.git(&["checkout", "-q", "main"]);

        let output = push_feature(&repo);

        assert_eq!(code(&output), 2, "{}", both(&output));
        said(&output, "it ran in a checkout of");
    }

    #[test]
    fn a_symlink_is_judged_by_the_file_it_leads_to_in_the_commit() {
        let repo = pushed_repo();
        repo.write("lib/real.txt", BAD);
        fs::create_dir_all(repo.project().join("src")).unwrap();
        symlink("../lib/real.txt", repo.project().join(FILE)).unwrap();
        symlink("/etc/hostname", repo.project().join("src/out.py")).unwrap();
        symlink("missing", repo.project().join("src/dangling.py")).unwrap();
        repo.commit_all("links");
        repo.write("lib/real.txt", GOOD);

        refused(&push_feature(&repo), FOUND);
    }

    #[test]
    fn a_filter_is_applied_and_its_failure_refuses_the_push() {
        let repo = pushed_repo();
        repo.git(&["config", "filter.swap.clean", "sed s/utcnow/HIDDEN/"]);
        repo.git(&["config", "filter.swap.smudge", "sed s/HIDDEN/utcnow/"]);
        repo.write(".gitattributes", "src/*.py filter=swap\n");
        repo.write(FILE, BAD);
        repo.commit_all("bad");
        repo.write(FILE, GOOD);
        refused(&push_feature(&repo), FOUND);

        repo.git(&["config", "filter.swap.smudge", "false"]);
        repo.git(&["config", "filter.swap.required", "true"]);
        let output = push_feature(&repo);
        assert_eq!(code(&output), 2, "{}", both(&output));
        said(&output, "src/app.py: its git filter failed");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_name_that_is_not_utf8_refuses_the_push() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;

        let repo = pushed_repo();
        fs::write(repo.project().join(OsStr::from_bytes(b"\xff.py")), GOOD).unwrap();
        repo.commit_all("name");

        let output = push_feature(&repo);

        assert_eq!(code(&output), 2, "{}", both(&output));
        said(&output, "is not UTF-8");
    }
}
