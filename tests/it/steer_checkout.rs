//! `checkout = "main"` on a steer rule judges the directory each command acts on.

use std::fs;
use std::path::{Path, PathBuf};

use oncebitten::config::Inputs;
use oncebitten::host::Host;
use oncebitten::replay::Verdict;
use oncebitten::rule::{load_rule, Check, Checkout};
use oncebitten::steer;
use serde_json::json;

use crate::support::Repo;

const HEAD: &str = "id = \"no-merge\"\ndescription = \"Merge in a worktree.\"\nmode = \"steer\"\n\
status = \"active\"\nengine = \"steer\"\ncheckout = \"main\"\n[steer]\naction = \"deny\"\n\
message = \"Merge in a worktree.\"\n[steer.trigger]\ntool = \"Bash\"\n";
const PATTERN: &str = "command = '^git\\s+(merge|rebase|stash)\\b'\n";

struct Checkouts {
    repo: Repo,
    main: PathBuf,
    tree: PathBuf,
}

impl Checkouts {
    fn new(trigger: &str) -> Checkouts {
        let repo = Repo::new();
        let rule = repo.local_rule_dir("no-merge");
        write_rule(&rule, trigger, "git merge x", "git status");
        repo.write("sub/README.md", "test\n");
        repo.commit_all("init");
        let tree = repo.root.path().join("tree");
        repo.git(&["worktree", "add", "-q", tree.to_str().unwrap()]);
        // A repository of its own inside the main checkout.
        repo.git(&["init", "-q", "nested"]);
        fs::create_dir_all(repo.root.path().join("plain")).unwrap();
        Checkouts {
            main: repo.project(),
            tree,
            repo,
        }
    }

    /// The commands `cwd`'s session is refused; `@main` and `@tree` stand for the checkouts.
    fn refused<'a>(&self, cwd: &Path, commands: &[&'a str]) -> Vec<&'a str> {
        let vars = [
            ("HOME", self.repo.root.path().to_path_buf()),
            ("XDG_DATA_HOME", self.repo.root.path().join("data")),
            ("XDG_CONFIG_HOME", self.repo.root.path().join("config")),
        ];
        let inputs = Inputs {
            cwd: cwd.to_path_buf(),
            vars: vars
                .map(|(name, path)| (name.to_owned(), path.to_str().unwrap().to_owned()))
                .into(),
        };
        let filled = |command: &str| {
            command
                .replace("@main", &format!("'{}'", self.main.display()))
                .replace("@tree", &format!("'{}'", self.tree.display()))
        };
        commands
            .iter()
            .copied()
            .filter(|command| {
                let payload = json!({
                    "hook_event_name": "PreToolUse", "tool_name": "Bash",
                    "cwd": cwd, "tool_input": { "command": filled(command) },
                });
                let output = steer::run(Host::Claude, &payload.to_string(), &inputs).unwrap();
                output.is_some_and(|text| text.contains("\"deny\""))
            })
            .collect()
    }

    fn assert_refused(&self, cwd: &Path, commands: &[&str]) {
        assert_eq!(self.refused(cwd, commands), commands);
    }

    fn assert_allowed(&self, cwd: &Path, commands: &[&str]) {
        assert_eq!(self.refused(cwd, commands), Vec::<&str>::new());
    }
}

fn event(command: &str) -> String {
    json!({ "event": "tool", "tool": "Bash", "command": command }).to_string()
}

fn write_rule(dir: &Path, trigger: &str, bad: &str, fixed: &str) {
    fs::create_dir_all(dir.join("fixtures")).unwrap();
    fs::write(dir.join("rule.toml"), format!("{HEAD}{trigger}")).unwrap();
    fs::write(dir.join("fixtures/bad.json"), event(bad)).unwrap();
    fs::write(dir.join("fixtures/fixed.json"), event(fixed)).unwrap();
}

fn replay(dir: &Path) -> Verdict {
    let rule = load_rule(dir).unwrap();
    let Check::Steer(steer) = &rule.check else {
        panic!("expected a steer rule");
    };
    steer::replay_for(dir, steer, Some(Checkout::Main))
}

#[test]
fn a_session_in_the_main_checkout_is_refused_only_what_acts_on_it() {
    let c = Checkouts::new(PATTERN);
    c.assert_refused(
        &c.main,
        &[
            "git merge x",
            "git -C @main merge x",
            "git -C . merge x",
            "git -C sub merge x",
            "cd @main && git merge x",
            "cd sub && git merge x",
            "cd @tree && cd @main && git merge x",
            "cd @tree && git -C @main merge x",
            "env CI=1 git merge x",
            "bash -c 'git merge x'",
        ],
    );
    c.assert_allowed(
        &c.main,
        &[
            "git -C @tree merge x",
            "git -C @tree rebase origin/main",
            "git -C ../tree merge x",
            "git -C ~/tree merge x",
            "git -C \"$HOME/tree\" merge x",
            "git -C nested merge x",
            "cd @tree && git merge x",
            "cd @tree; git merge x",
            "cd @tree || exit 1\ngit merge x",
            "cd -- @tree &&\ngit fetch &&\ngit rebase origin/main",
            "cd .. && cd tree && git merge x",
            "cd .. && git -C tree merge x",
            "pushd @tree && git merge x",
            "cd @tree && eval 'git merge x'",
            "eval \"cd @tree\" && git merge x",
            "bash -c 'cd ../tree && git merge x'",
            "env -C @tree git merge x",
            "sudo --chdir=@tree git merge x",
            "(cd @tree && git merge x)",
            "if cd @tree; then git merge x; fi",
            "git -C @tree status && git log",
        ],
    );
}

#[test]
fn a_session_in_a_worktree_is_refused_only_what_acts_on_the_main_checkout() {
    let c = Checkouts::new(PATTERN);
    c.assert_refused(
        &c.tree,
        &[
            "git -C @main merge x",
            "git -C @main/sub merge x",
            "git -C ../project merge x",
            "cd @main && git merge x",
            "(cd @main; git merge x)",
            "echo $(cd @main && git stash)",
            "env --chdir=@main git merge x",
            "command cd @main && git merge x",
        ],
    );
    c.assert_allowed(
        &c.tree,
        &[
            "git merge x",
            "git rebase origin/main",
            "git -C @tree merge x",
            "cd @tree && git merge x",
            "cd sub && git merge x",
            "cd @main && git log",
            "(cd @main && git fetch); git merge x",
            "cd @main | cat; git merge x",
            "cd @main & git merge x",
        ],
    );
}

#[test]
fn repeated_directories_add_up() {
    let c = Checkouts::new(PATTERN);
    c.assert_allowed(&c.main, &["git -C .. -C tree merge x"]);
    c.assert_refused(&c.main, &["git -C @tree -C @main merge x"]);
    c.assert_refused(&c.tree, &["git -C .. -c a.b=c -C project merge x"]);
}

#[test]
fn a_git_directory_or_work_tree_of_the_main_checkout_counts() {
    let c = Checkouts::new(PATTERN);
    c.assert_refused(
        &c.tree,
        &[
            "git --git-dir=@main/.git merge x",
            "git --git-dir @main/.git merge x",
            "git --git-dir @main/.git --work-tree @tree merge x",
            "git --work-tree=@main merge x",
            "git -C @main --git-dir=.git --work-tree=. merge x",
            "GIT_DIR=@main/.git git merge x",
            "env GIT_WORK_TREE=@main git merge x",
            "export GIT_DIR=@main/.git; git merge x",
        ],
    );
    c.assert_refused(
        &c.main,
        &[
            "git --git-dir=@tree/.git merge x",
            "git --work-tree=@tree merge x",
        ],
    );
    let both = [
        "git --git-dir=@tree/.git --work-tree=@tree merge x",
        "git --git-dir=@main/.git/worktrees/tree --work-tree=@tree merge x",
        "GIT_DIR=@tree/.git GIT_WORK_TREE=@tree git merge x",
    ];
    c.assert_allowed(&c.main, &both);
    c.assert_allowed(&c.tree, &both);
}

#[test]
fn a_directory_the_text_does_not_tell_is_the_main_checkout() {
    let c = Checkouts::new(PATTERN);
    let commands = [
        "git -C \"$WT\" merge x",
        "git -C $(git rev-parse --show-toplevel) merge x",
        "git -C ~someone/tree merge x",
        "git -C gone merge x",
        "cd \"$WT\" && git merge x",
        "cd gone; git merge x",
        "cd - && git merge x",
        "popd && git merge x",
        "function f { cd @tree; }; git merge x",
        "find . -execdir git merge x \\;",
        "git --git-dir=$D --work-tree=@tree merge x",
    ];
    c.assert_refused(&c.main, &commands);
    c.assert_refused(&c.tree, &commands);
    c.assert_allowed(&c.main, &["cd \"$X\"; cd @tree && git merge x"]);
}

#[test]
fn a_cd_that_may_not_run_leaves_the_main_checkout_possible() {
    let c = Checkouts::new(PATTERN);
    c.assert_refused(
        &c.main,
        &[
            "git fetch && cd @tree; git merge x",
            "git fetch && cd @tree || git merge x",
            "git fetch || cd @tree && git merge x",
            "if test -d x; then cd @tree; fi; git merge x",
            "case $1 in a) cd @tree;; esac; git merge x",
            "git fetch && { cd @tree; }; git merge x",
            "(cd @tree && git fetch); git merge x",
            "cd @tree | cat; git merge x",
            "f() { cd @tree; }; git merge x",
            "cd @tree && git fetch & git merge x",
        ],
    );
    c.assert_allowed(
        &c.main,
        &[
            "git fetch && cd @tree && git merge x",
            "git fetch && { cd @tree && git merge x; }",
            "if test -d x; then cd @tree; git merge x; fi",
        ],
    );
}

#[test]
fn one_command_on_the_main_checkout_refuses_the_line() {
    let c = Checkouts::new(PATTERN);
    let both = [
        "git -C @tree merge x && git -C @main merge x",
        "git -C @main merge x; git -C @tree merge x",
        "cd @tree && git merge x; cd @main && git merge x",
    ];
    c.assert_refused(&c.main, &both);
    c.assert_refused(&c.tree, &both);
}

#[test]
fn a_worktree_the_line_creates_is_not_the_main_checkout() {
    let c = Checkouts::new(PATTERN);
    c.assert_allowed(
        &c.main,
        &[
            "git worktree add -b m ../new origin/main && git -C ../new merge x",
            "git worktree add ../new && cd ../new && git merge x",
            "git worktree add ~/new x\ngit -C ~/new rebase origin/main",
        ],
    );
    c.assert_refused(
        &c.main,
        &[
            // A failed `add` leaves the shell in the main checkout.
            "git worktree add ../new; cd ../new; git merge x",
            "git worktree add ../new && git -C ../other merge x",
            "git worktree add ../new && git merge x",
        ],
    );
}

#[test]
fn a_pattern_that_names_the_checkout_matches_after_a_cd() {
    let c = Checkouts::new("command = '^git\\s+-C\\s+\\S*project\\S*\\s+merge\\b'\n");
    let commands = ["cd @main && git merge x", "git -C .. -C project merge x"];
    c.assert_refused(&c.main, &commands[..1]);
    c.assert_refused(&c.tree, &commands);
}

#[test]
fn a_command_outside_git_acts_where_the_shell_is() {
    let c = Checkouts::new("command = '^make\\b'\n");
    c.assert_refused(&c.main, &["make", "cd sub && make"]);
    c.assert_allowed(&c.main, &["cd @tree && make", "cd ../plain && make"]);
    c.assert_refused(&c.tree, &["cd @main && make"]);
    c.assert_allowed(&c.tree, &["make"]);
}

#[test]
fn a_rule_without_a_command_judges_the_session() {
    let c = Checkouts::new("input = { description = \"merge\" }\n");
    let listed = |cwd: &Path| {
        let output = c.repo.run_in(cwd, &["rules", "list"]);
        String::from_utf8(output.stdout).unwrap()
    };
    assert!(listed(&c.main).contains("no-merge"));
    assert!(!listed(&c.tree).contains("no-merge"));
}

#[test]
fn replay_judges_fixtures_from_the_main_checkout_that_holds_the_rule() {
    let c = Checkouts::new(PATTERN);
    let dir = c.repo.local_rule_dir("no-merge");
    let proven = |bad: &str, fixed: &str| {
        write_rule(&dir, PATTERN, bad, fixed);
        replay(&dir) == Verdict::Proven
    };
    let main = c.main.display();
    let tree = c.tree.display();
    assert!(proven("git merge x", "git -C /gone/tree merge x"));
    assert!(proven(&format!("cd '{main}' && git stash"), "git status"));
    assert!(proven("git -C /gone/checkout merge x", "git status"));
    assert!(proven("git merge x", &format!("git -C '{tree}' merge x")));
    assert!(!proven(&format!("git -C '{tree}' merge x"), "git status"));
    assert!(!proven("git merge x", &format!("git -C '{main}' merge x")));
    assert!(!proven("git merge x", "git fetch; git merge x"));
}
