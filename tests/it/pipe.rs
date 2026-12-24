//! A reader that stops early, as in `oncebitten doctor | head`.

use crate::support;

use oncebitten::pipe::CLOSED_PIPE_EXIT;
use support::{both, code, stderr, Repo};

const PRINTING: [&[&str]; 17] = [
    &["doctor"],
    &["setup", "--dry-run"],
    &["init"],
    &["config", "show"],
    &["config", "show", "--origin"],
    &["config", "path"],
    &["check"],
    &["gate", "pre-push"],
    &["gate", "pre-push", "--format", "json"],
    &["gate", "pre-push", "--format", "sarif"],
    &["rules", "list"],
    &["rules", "validate"],
    &["evidence", "list"],
    &["proposals", "list"],
    &["stats"],
    &["stats", "--json"],
    &["replay", "py-utcnow"],
];

fn repo_with_a_finding() -> Repo {
    let repo = Repo::new();
    repo.add_example("py-utcnow", "active");
    repo.commit_all("rule");
    repo.write(
        "app.py",
        "import datetime\nnow = datetime.datetime.utcnow()\n",
    );
    repo.git(&["add", "app.py"]);
    repo
}

#[test]
fn no_printing_command_crashes_when_its_reader_stops() {
    let repo = repo_with_a_finding();
    for args in PRINTING {
        let read = repo.run(args, &[]);
        let unread = repo.run_unread(args, &[]);
        assert!(
            !stderr(&unread).contains("panicked"),
            "{args:?}: {}",
            both(&unread)
        );
        if !read.stdout.is_empty() {
            assert_eq!(
                code(&unread),
                CLOSED_PIPE_EXIT,
                "{args:?}: {}",
                both(&unread)
            );
        }
    }
}
