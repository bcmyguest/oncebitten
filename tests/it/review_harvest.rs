use crate::support;

use std::path::PathBuf;

use oncebitten::forge::{self, ClosedPr, Kind};
use oncebitten::store::Store;
use support::{code, stdout, FakeForge, Repo};
use tempfile::TempDir;

const DOCS_COMMENT: &str = "Please also update `docs/gate.md` when you change this file.";
const CLOSED: &str = r#"[{"number":12,"closedAt":"2026-11-20T10:00:00Z"},{"number":11,"closedAt":"2026-11-10T10:00:00Z"}]"#;
const PR11_CLOSED: &str = "2026-11-10T10:00:00Z";

fn inline_reply(id: &str) -> String {
    let reply = serde_json::json!({
        "id": id, "body": DOCS_COMMENT, "path": "src/gate.rs", "line": 1,
        "hunk": "@@ -0,0 +1 @@\n+fn main() {}", "author": "amy", "bot": false
    });
    format!("{reply}\n")
}

fn path_with(fake: &FakeForge) -> String {
    let bin = fake.program().parent().unwrap().to_path_buf();
    std::env::join_paths(
        std::iter::once(bin).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap()
    .into_string()
    .unwrap()
}

fn search_of(argv: &[String]) -> &str {
    let at = argv.iter().position(|a| a == "--search").unwrap();
    &argv[at + 1]
}

#[test]
fn gh_lists_closed_prs_with_their_close_time() {
    let fake = FakeForge::new("gh");
    let dir = TempDir::new().unwrap();
    fake.set("reply", CLOSED);
    let backend = forge::backend_with(Kind::Github, fake.program().to_path_buf(), dir.path());
    let prs = backend.closed_prs("2026-11-01T00:00:00Z").unwrap();
    assert_eq!(
        prs,
        [
            ClosedPr {
                number: 12,
                closed_ms: 1_795_168_800_000
            },
            ClosedPr {
                number: 11,
                closed_ms: 1_794_304_800_000
            },
        ]
    );
    assert_eq!(
        fake.calls(),
        [[
            "pr",
            "list",
            "--state",
            "closed",
            "--search",
            "closed:>=2026-11-01T00:00:00Z",
            "--json",
            "number,closedAt",
            "--limit",
            "1000"
        ]]
    );
}

#[test]
fn other_forges_refuse_to_list_closed_prs() {
    let dir = TempDir::new().unwrap();
    let backend = forge::backend_with(Kind::Gitlab, PathBuf::from("glab"), dir.path());
    let error = backend.closed_prs("2026-11-01T00:00:00Z").unwrap_err();
    assert!(error.to_string().contains("GitHub (`gh`) only"), "{error}");
}

#[test]
fn the_cursor_only_moves_forward() {
    let store = Store::open_in_memory().unwrap();
    assert_eq!(store.review_cursor("r").unwrap(), None);
    store.advance_review_cursor("r", 5_000, 4).unwrap();
    store.advance_review_cursor("r", 5_000, 3).unwrap();
    store.advance_review_cursor("r", 4_000, 9).unwrap();
    assert_eq!(store.review_cursor("r").unwrap(), Some((5_000, 4)));
    store.advance_review_cursor("r", 6_000, 1).unwrap();
    assert_eq!(store.review_cursor("r").unwrap(), Some((6_000, 1)));
    assert_eq!(store.review_cursor("other").unwrap(), None);
}

#[test]
fn a_harvest_reads_closed_prs_oldest_first_and_resumes_from_its_cursor() {
    let repo = Repo::new();
    repo.write("src/gate.rs", "fn main() {}\n");
    repo.write("docs/gate.md", "# Gate\n");
    repo.commit_all("init");
    repo.git(&["remote", "add", "origin", "https://github.com/o/r.git"]);
    let fake = FakeForge::new("gh");
    // Each run lists once, then reads each PR through three `gh api` calls.
    for call in [0, 7, 11, 15] {
        fake.set(&format!("reply.{call}"), CLOSED);
    }
    for (call, id) in [(1, "a"), (4, "b"), (8, "a"), (12, "b")] {
        fake.set(&format!("reply.{call}"), &inline_reply(id));
    }
    let path = path_with(&fake);
    let env = [("PATH", path.as_str())];

    let output = repo.run(
        &[
            "review-comments",
            "--since",
            "2020-01-01",
            "--dry-run",
            "--no-corrections",
        ],
        &env,
    );
    assert_eq!(code(&output), 0, "{output:?}");
    let text = stdout(&output);
    assert!(
        text.contains("2 pull requests closed since 2020-01-01T00:00:00Z, reading 2"),
        "{text}"
    );
    let order: Vec<&str> = text.lines().filter(|l| l.starts_with("PR #")).collect();
    assert_eq!(order.len(), 2, "{text}");
    assert!(order[0].starts_with("PR #11:") && order[1].starts_with("PR #12:"));
    assert!(
        !repo.root.path().join("data").exists(),
        "dry run opened the store"
    );

    let output = repo.run(
        &[
            "review-comments",
            "--since",
            "2020-01-01",
            "--limit",
            "1",
            "--no-corrections",
        ],
        &env,
    );
    assert_eq!(code(&output), 0, "{output:?}");
    let text = stdout(&output);
    assert!(
        text.contains("2 pull requests closed since 2020-01-01T00:00:00Z, reading 1"),
        "{text}"
    );
    assert!(
        text.contains("PR #11:") && !text.contains("PR #12:"),
        "{text}"
    );

    let output = repo.run(&["review-comments", "--no-corrections"], &env);
    assert_eq!(code(&output), 0, "{output:?}");
    let text = stdout(&output);
    assert!(
        text.contains("1 pull requests closed after #11 (2026-11-10T10:00:00Z), reading 1"),
        "{text}"
    );
    assert!(
        text.contains("PR #12:") && !text.contains("PR #11:"),
        "{text}"
    );
    assert!(text.contains("queued"), "second PR did not queue: {text}");

    let output = repo.run(&["review-comments", "--no-corrections"], &env);
    assert_eq!(code(&output), 0, "{output:?}");
    let text = stdout(&output);
    assert!(
        text.contains("0 pull requests closed after #12 (2026-11-20T10:00:00Z), reading 0"),
        "{text}"
    );

    let calls = fake.calls();
    assert_eq!(calls.len(), 16, "{calls:?}");
    assert_eq!(search_of(&calls[11]), format!("closed:>={PR11_CLOSED}"));
    assert_eq!(search_of(&calls[15]), "closed:>=2026-11-20T10:00:00Z");
}

#[test]
fn a_pr_number_and_since_conflict() {
    let repo = Repo::new();
    let output = repo.run(&["review-comments", "5", "--since", "7d"], &[]);
    assert_eq!(code(&output), 2, "{output:?}");
}

const LOAD: &str =
    "pub fn load(path: &str) -> String {\n    std::fs::read_to_string(path).unwrap()\n}\n";
const LOAD_FIXED: &str =
    "pub fn load(path: &str) -> String {\n    std::fs::read_to_string(path).expect(\"config file\")\n}\n";
const CLOSED_7: &str = r#"[{"number":7,"closedAt":"2026-11-20T10:00:00Z"}]"#;

#[test]
fn a_harvest_mines_each_prs_commit_corrections_once() {
    let repo = Repo::new();
    repo.write("README.md", "project\n");
    repo.commit_all("chore: init");
    repo.git(&["remote", "add", "origin", "https://github.com/o/r.git"]);
    repo.git(&["checkout", "-q", "-b", "work"]);
    repo.write("src/load.rs", LOAD);
    let added = repo.commit_all("feat: add load");
    repo.write("src/load.rs", LOAD_FIXED);
    let fixed = repo.commit_all("fixup! feat: add load");
    let fake = FakeForge::new("gh");
    // A run lists once, reads comments through three `gh api` calls, then the PR's commits.
    for call in [0, 5, 10, 11, 16] {
        fake.set(&format!("reply.{call}"), CLOSED_7);
    }
    for call in [4, 9, 15] {
        fake.set(&format!("reply.{call}"), &format!("{added}\n{fixed}\n"));
    }
    let path = path_with(&fake);
    let appdata = repo.root.path().join("appdata");
    let appdata = appdata.to_str().unwrap();
    let env = [
        ("PATH", path.as_str()),
        ("APPDATA", appdata),
        ("LOCALAPPDATA", appdata),
    ];
    let since = ["review-comments", "--since", "2020-01-01"];
    let pr_line = "PR #7: 0 comments, 0 from reviewers, 0 themes; 2 commits, 1 correction themes";

    let dry = repo.run(&[&since[..], &["--dry-run"]].concat(), &env);
    assert_eq!(code(&dry), 0, "{dry:?}");
    let text = stdout(&dry);
    assert!(text.contains(pr_line), "{text}");
    assert!(text.contains("Avoid `.unwrap()`"), "{text}");
    assert!(
        !repo.root.path().join("data").exists(),
        "dry run opened the store"
    );

    let stored = repo.run(&since, &env);
    assert_eq!(code(&stored), 0, "{stored:?}");
    let text = stdout(&stored);
    assert!(text.contains(pr_line), "{text}");
    assert!(text.contains("commit-correction"), "{text}");
    let evidence = stdout(&repo.run(&["evidence", "list", "--all"], &env));
    assert!(evidence.contains("Avoid `.unwrap()`"), "{evidence}");

    let resumed = repo.run(&["review-comments"], &env);
    assert_eq!(code(&resumed), 0, "{resumed:?}");
    assert!(stdout(&resumed).contains("reading 0"), "{resumed:?}");

    let reread = repo.run(&since, &env);
    assert_eq!(code(&reread), 0, "{reread:?}");
    assert!(stdout(&reread).contains(pr_line), "{reread:?}");
    assert_eq!(
        stdout(&repo.run(&["evidence", "list", "--all"], &env)),
        evidence,
        "a second read of the same PR stored something new"
    );

    let comments_only = repo.run(
        &[&since[..], &["--no-corrections", "--dry-run"]].concat(),
        &env,
    );
    assert_eq!(code(&comments_only), 0, "{comments_only:?}");
    let text = stdout(&comments_only);
    assert!(
        text.contains("PR #7: 0 comments, 0 from reviewers, 0 themes\n"),
        "{text}"
    );

    let calls = fake.calls();
    let commit_reads: Vec<usize> = calls
        .iter()
        .enumerate()
        .filter(|(_, argv)| argv.iter().any(|a| a.contains("pulls/7/commits")))
        .map(|(i, _)| i)
        .collect();
    assert_eq!(commit_reads, [4, 9, 15], "{calls:?}");
    assert_eq!(calls.len(), 20, "{calls:?}");
}
