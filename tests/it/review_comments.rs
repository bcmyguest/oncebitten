use crate::support;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;

use oncebitten::config::Inputs;
use oncebitten::evidence;
use oncebitten::forge::{self, Kind, ReviewComment};
use oncebitten::proof::Replayed;
use oncebitten::proposals::{self, Recorded};
use oncebitten::replay::Verdict;
use oncebitten::reviews::{self, Shape};
use oncebitten::rule::{self, Check, Rule};
use oncebitten::store::Store;
use support::{code, stdout, FakeForge, Repo};
use tempfile::TempDir;

const DOCS_COMMENT: &str = "Thanks. Please also update `docs/gate.md` when you change this file. Unrelated aside about the weather.";
const UNWRAP_HUNK: &str = "@@ -1,3 +1,3 @@\n fn load(path: &str) -> String {\n-    read(path).unwrap_or_default()\n+    read(path).unwrap()\n }";

struct Sandbox {
    root: TempDir,
}

impl Sandbox {
    fn new() -> Self {
        let root = TempDir::new().unwrap();
        fs::create_dir_all(root.path().join("repo").join(".git")).unwrap();
        Sandbox { root }
    }

    fn repo(&self) -> PathBuf {
        self.root.path().join("repo")
    }

    fn inputs(&self) -> Inputs {
        let home = self.root.path().join("home");
        let vars: BTreeMap<String, String> = [
            ("HOME", home.clone()),
            ("USERPROFILE", home.clone()),
            ("XDG_CONFIG_HOME", home.join("config")),
            ("XDG_DATA_HOME", home.join("data")),
            ("APPDATA", home.join("appdata")),
            ("LOCALAPPDATA", home.join("localappdata")),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v.to_string_lossy().into_owned()))
        .collect();
        Inputs {
            cwd: self.repo(),
            vars,
        }
    }
}

fn not_run(_: &Rule) -> Replayed {
    Replayed {
        verdict: Verdict::CouldNotRun("no sandbox in tests".into()),
        written: None,
    }
}

fn comment(id: &str, body: &str) -> ReviewComment {
    ReviewComment {
        id: id.into(),
        body: body.into(),
        author: "reviewer".into(),
        ..ReviewComment::default()
    }
}

fn inline(id: &str, body: &str, path: &str, hunk: &str) -> ReviewComment {
    ReviewComment {
        path: Some(path.into()),
        line: Some(3),
        hunk: Some(hunk.into()),
        ..comment(id, body)
    }
}

fn tracked() -> BTreeSet<String> {
    ["src/gate.rs", "docs/gate.md", "src/lib.rs"]
        .into_iter()
        .map(str::to_owned)
        .collect()
}

fn learn(
    sandbox: &Sandbox,
    store: &Store,
    pr: u64,
    comments: &[ReviewComment],
) -> Vec<reviews::Learned> {
    let themes = reviews::themes(comments, &tracked());
    reviews::learn(
        store,
        &sandbox.inputs(),
        &sandbox.repo(),
        pr,
        comments,
        &themes,
        &not_run,
        1_000 + pr as i64,
    )
    .unwrap()
}

#[test]
fn gh_reads_inline_top_level_and_review_comments() {
    let fake = FakeForge::new("gh");
    let dir = TempDir::new().unwrap();
    fake.set(
        "reply.0",
        "{\"id\":\"1\",\"body\":\"Never call `unwrap` here.\",\"path\":\"src/lib.rs\",\"line\":4,\"hunk\":\"@@ -1 +1 @@\\n+x\",\"author\":\"amy\",\"bot\":false}\n",
    );
    fake.set(
        "reply.1",
        "{\"id\":\"2\",\"body\":\"LGTM\",\"path\":null,\"line\":null,\"hunk\":null,\"author\":\"ci[bot]\",\"bot\":true}\n",
    );
    fake.set("reply.2", "");
    let backend = forge::backend_with(Kind::Github, fake.program().to_path_buf(), dir.path());
    let comments = backend.review_comments(7).unwrap();
    assert_eq!(comments.len(), 2);
    assert_eq!(comments[0].path.as_deref(), Some("src/lib.rs"));
    assert!(comments[1].bot);
    let endpoints: Vec<String> = fake
        .calls()
        .into_iter()
        .map(|argv| argv[2].clone())
        .collect();
    assert_eq!(
        endpoints,
        [
            "repos/{owner}/{repo}/pulls/7/comments",
            "repos/{owner}/{repo}/issues/7/comments",
            "repos/{owner}/{repo}/pulls/7/reviews",
        ]
    );
    assert!(fake
        .calls()
        .iter()
        .all(|argv| argv[..2] == ["api", "--paginate"]));
}

#[test]
fn other_forges_refuse_review_comments() {
    let dir = TempDir::new().unwrap();
    let backend = forge::backend_with(Kind::Gitlab, PathBuf::from("glab"), dir.path());
    let error = backend.review_comments(1).unwrap_err().to_string();
    assert!(error.contains("GitHub"), "{error}");
}

#[test]
fn themes_skip_bots_agent_replies_and_prose_without_a_rule() {
    let comments = [
        ReviewComment {
            bot: true,
            ..comment("1", "You should never merge on red.")
        },
        comment(
            "2",
            "Renamed in abc1234. You should check it.\n\n<sub>Claude · Disagree? Thumbs-down this reply or answer `human` to escalate.</sub>",
        ),
        comment("3", "Looks good to me, nice work on this one."),
        comment("4", "Open, should-fix: the range is too wide here."),
    ];
    assert!(reviews::themes(&comments, &tracked()).is_empty());
}

#[test]
fn themes_take_their_shape_from_the_sentence() {
    let comments = [
        inline("1", DOCS_COMMENT, "src/gate.rs", "@@ -1 +1 @@\n+x"),
        inline(
            "2",
            "Never call `.unwrap()` in library code.",
            "src/lib.rs",
            UNWRAP_HUNK,
        ),
        comment("3", "Always explain why a constant has its value."),
    ];
    let themes = reviews::themes(&comments, &tracked());
    let shapes: Vec<(&Shape, &str)> = themes.iter().map(|t| (&t.shape, t.text.as_str())).collect();
    assert_eq!(
        shapes,
        [
            (
                &Shape::CoChange {
                    when: "src/gate.rs".into(),
                    require: "docs/gate.md".into()
                },
                "Please also update `docs/gate.md` when you change this file."
            ),
            (
                &Shape::Banned {
                    language: "rust".parse().unwrap(),
                    code: ".unwrap()".into()
                },
                "Never call `.unwrap()` in library code."
            ),
            (
                &Shape::Judge,
                "Always explain why a constant has its value."
            ),
        ]
    );
}

#[test]
fn a_theme_on_two_prs_queues_a_diff_proposal_and_stores_only_the_sentence() {
    let sandbox = Sandbox::new();
    let store = Store::open_in_memory().unwrap();
    let first = learn(
        &sandbox,
        &store,
        1,
        &[inline("10", DOCS_COMMENT, "src/gate.rs", "@@ -1 +1 @@\n+x")],
    );
    assert_eq!(first.len(), 1);
    assert_eq!((first[0].prs, first[0].status), (1, "below-threshold"));
    assert!(first[0].queued.is_none());

    let again = learn(
        &sandbox,
        &store,
        1,
        &[inline("10", DOCS_COMMENT, "src/gate.rs", "@@ -1 +1 @@\n+x")],
    );
    assert_eq!(again[0].prs, 1, "a comment seen before stores nothing new");

    let reworded = "When you change this, also update `docs/gate.md`.";
    let second = learn(
        &sandbox,
        &store,
        2,
        &[inline("20", reworded, "src/gate.rs", "@@ -1 +1 @@\n+y")],
    );
    assert_eq!((second[0].prs, second[0].status), (2, "candidate"));
    assert_eq!(
        second[0].queued,
        Some(Ok(Recorded::Proposed { proven: false }))
    );

    let row = proposals::find(&store, &second[0].cluster).unwrap();
    let dir = row.dir.unwrap();
    let rule = rule::load_rule(&dir).unwrap();
    match &rule.check {
        Check::Diff {
            when_changed,
            require_changed,
        } => {
            assert_eq!(when_changed, &["src/gate.rs"]);
            assert_eq!(require_changed, &["docs/gate.md"]);
        }
        other => panic!("expected a diff rule, got {other:?}"),
    }
    let summaries: Vec<String> = store
        .signals()
        .unwrap()
        .into_iter()
        .map(|row| row.event.summary)
        .collect();
    assert!(
        summaries.iter().all(|s| !s.contains("weather")),
        "{summaries:?}"
    );
}

#[test]
fn a_banned_call_on_two_prs_queues_an_ast_grep_proposal_from_the_hunk() {
    let sandbox = Sandbox::new();
    let store = Store::open_in_memory().unwrap();
    let body = "Never call `.unwrap()` in library code.";
    learn(
        &sandbox,
        &store,
        1,
        &[inline("1", body, "src/lib.rs", UNWRAP_HUNK)],
    );
    let second = learn(
        &sandbox,
        &store,
        2,
        &[inline("2", body, "src/lib.rs", UNWRAP_HUNK)],
    );
    assert_eq!(
        second[0].queued,
        Some(Ok(Recorded::Proposed { proven: false }))
    );
    let dir = proposals::find(&store, &second[0].cluster)
        .unwrap()
        .dir
        .unwrap();
    let check = fs::read_to_string(dir.join("check.yml")).unwrap();
    assert!(check.contains("$RECV.unwrap($$$ARGS)"), "{check}");
    let bad = fs::read_to_string(dir.join("fixtures").join("bad.rs.txt")).unwrap();
    assert!(bad.contains("read(path).unwrap()"), "{bad}");
    let fixed = fs::read_to_string(dir.join("fixtures").join("fixed.rs.txt")).unwrap();
    assert!(!fixed.contains("unwrap"), "{fixed}");
    assert!(matches!(
        rule::load_rule(&dir).unwrap().check,
        Check::AstGrep { .. }
    ));
}

#[test]
fn reworded_judge_themes_join_one_cluster_and_cannot_be_accepted() {
    let sandbox = Sandbox::new();
    let store = Store::open_in_memory().unwrap();
    let hunk = "@@ -1 +1 @@\n-const LIMIT: usize = 10;\n+const LIMIT: usize = 64;";
    learn(
        &sandbox,
        &store,
        1,
        &[inline(
            "1",
            "Always explain why a constant has its value.",
            "src/lib.rs",
            hunk,
        )],
    );
    let second = learn(
        &sandbox,
        &store,
        2,
        &[inline(
            "2",
            "Please always explain why this constant has its value.",
            "src/lib.rs",
            hunk,
        )],
    );
    assert_eq!(second[0].prs, 2);
    let row = proposals::find(&store, &second[0].cluster).unwrap();
    assert!(row.note.unwrap().contains(reviews::JUDGE_WAITS));
    let dir = row.dir.unwrap();
    let rule = rule::load_rule(&dir).unwrap();
    assert!(matches!(rule.check, Check::Judge { .. }));
    let error = proposals::accept(&store, &second[0].cluster)
        .unwrap_err()
        .to_string();
    assert!(error.contains("precision gate"), "{error}");
}

#[test]
fn a_recurring_top_level_comment_queues_a_finding() {
    let sandbox = Sandbox::new();
    let store = Store::open_in_memory().unwrap();
    let body = "Always link the issue in the PR description.";
    learn(&sandbox, &store, 1, &[comment("1", body)]);
    let second = learn(&sandbox, &store, 2, &[comment("2", body)]);
    assert_eq!(second[0].queued, Some(Ok(Recorded::Finding)));
    let clusters = evidence::load(&store).unwrap();
    let cluster = evidence::find(&clusters, &second[0].cluster).unwrap();
    assert_eq!(cluster.class, "review-comment");
    assert_eq!(cluster.source.as_str(), "review");
}

#[test]
fn the_cli_reads_the_pr_through_gh_and_dry_run_writes_nothing() {
    let repo = Repo::new();
    repo.write("src/gate.rs", "fn main() {}\n");
    repo.write("docs/gate.md", "# Gate\n");
    repo.commit_all("init");
    repo.git(&["remote", "add", "origin", "https://github.com/o/r.git"]);
    let fake = FakeForge::new("gh");
    let reply = serde_json::json!({
        "id": "9", "body": DOCS_COMMENT, "path": "src/gate.rs", "line": 1,
        "hunk": "@@ -0,0 +1 @@\n+fn main() {}", "author": "amy", "bot": false
    });
    // Calls 0-2 serve the dry run and calls 3-5 the real run.
    fake.set("reply.0", &format!("{reply}\n"));
    fake.set("reply.3", &format!("{reply}\n"));
    let bin = fake.program().parent().unwrap().to_path_buf();
    let path = std::env::join_paths(
        std::iter::once(bin).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let path = path.to_str().unwrap();
    let output = repo.run(&["review-comments", "5", "--dry-run"], &[("PATH", path)]);
    assert_eq!(code(&output), 0, "{output:?}");
    let text = stdout(&output);
    assert!(
        text.contains("PR #5: 1 comments, 1 from reviewers, 1 themes"),
        "{text}"
    );
    assert!(text.contains("co-change"), "{text}");
    assert!(
        !repo.root.path().join("data").exists(),
        "dry run opened the store"
    );

    let output = repo.run(&["review-comments", "5"], &[("PATH", path)]);
    assert_eq!(code(&output), 0, "{output:?}");
    let text = stdout(&output);
    assert!(text.contains("below-threshold"), "{text}");
}

#[test]
fn two_checkouts_of_one_remote_count_a_pr_once() {
    let store = Store::open_in_memory().unwrap();
    let body = "Always link the issue in the PR description.";
    let mut prs = Vec::new();
    for id in ["1", "2"] {
        let checkout = Repo::new();
        checkout.git(&["remote", "add", "origin", "https://github.com/o/r.git"]);
        let sandbox_inputs = Inputs {
            cwd: checkout.project(),
            vars: Sandbox::new().inputs().vars,
        };
        let comments = [comment(id, body)];
        let themes = reviews::themes(&comments, &tracked());
        let learned = reviews::learn(
            &store,
            &sandbox_inputs,
            &checkout.project(),
            7,
            &comments,
            &themes,
            &not_run,
            1_000,
        )
        .unwrap();
        prs.push(learned[0].prs);
    }
    assert_eq!(prs, [1, 1]);
}
