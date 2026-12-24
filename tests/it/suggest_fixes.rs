use crate::suggest_cli::{candidate, diff_draft, listed, FakeHost};
use crate::support;

use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Output;

use anyhow::{bail, Result};
use oncebitten::config;
use oncebitten::forge::{Forge, MergedPr, NewPr, Pr, PrText, CLOSED_FETCH_CAP};
use oncebitten::store::{FixRun, Store};
use oncebitten::suggest::fixes::{self, MAX_INPUT_BYTES, WEEK_MS};
use serde_json::json;
use support::{both, code, stderr, stdout, FakeForge, Repo};

const ON: &str = "[suggest]\nfixes = true\n";
const DIFF: &str = "diff --git a/src/load.rs b/src/load.rs\n-    read(path).unwrap()\n+    read(path)?\ndiff --git a/Cargo.lock b/Cargo.lock\n+lockfile noise\n";

/// A repository whose fix #3 had to be fixed again, a `gh` that lists it with
/// #4, which is no fix, and a `claude`.
struct Bench {
    repo: Repo,
    gh: FakeForge,
    host: FakeHost,
    /// What `gh` answers when asked for the merged pull requests.
    merged: String,
}

impl Bench {
    fn new(settings: &str) -> Self {
        let repo = Repo::new();
        repo.git(&[
            "remote",
            "add",
            "origin",
            "https://github.com/acme/widgets.git",
        ]);
        repo.write(".oncebitten/config.toml", settings);
        repo.write("src/load.rs", "fn load() {\n    read(path).unwrap()\n}\n");
        repo.commit_all("feat: load");
        repo.write("src/load.rs", "fn load() {\n    read(path)?\n}\n");
        let merged = repo.commit_all("fix: stop the crash (#3)");
        repo.write(
            "src/load.rs",
            "fn load() {\n    read(path).context(path)?\n}\n",
        );
        repo.commit_all("fix: name the file");
        let gh = FakeForge::new("gh");
        let prs = json!([
            {"number": 4, "title": "feat: export", "body": "", "mergedAt": "2026-03-04T00:00:00Z", "mergeCommit": null},
            {"number": 3, "title": "fix: stop the crash", "body": "A missing file \u{1b}[2Jcrashed it.", "mergedAt": "2026-03-03T00:00:00Z", "mergeCommit": {"oid": merged}},
        ]);
        gh.set("reply", DIFF);
        let merged = prs.to_string();
        gh.set("reply.0", &merged);
        Bench {
            merged,
            repo,
            gh,
            host: FakeHost::new(),
        }
    }

    fn run(&self, args: &[&str]) -> Output {
        let mut env = self.host.env();
        let path = env::join_paths(
            [self.gh.program().parent().unwrap().to_path_buf()]
                .into_iter()
                .chain(env::split_paths(&env[0].1)),
        )
        .unwrap();
        env[0].1 = path.into_string().unwrap();
        let pairs: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        self.repo
            .run(&[&["suggest", "--fixes"], args].concat(), &pairs)
    }

    fn db(&self) -> PathBuf {
        self.repo.root.path().join("data/oncebitten/events.db")
    }
}

/// Pull requests whose diffs are all `size` bytes, except that `refused` has none.
struct Diffs {
    size: usize,
    refused: u64,
}

impl Forge for Diffs {
    fn find_open(&self, _: &str) -> Result<Option<Pr>> {
        unreachable!()
    }
    fn open(&self, _: &NewPr) -> Result<Pr> {
        unreachable!()
    }
    fn read(&self, _: u64) -> Result<PrText> {
        unreachable!()
    }
    fn diff(&self, number: u64) -> Result<String> {
        if number == self.refused {
            bail!("too large");
        }
        Ok("x".repeat(self.size))
    }
}

fn pr(number: u64) -> MergedPr {
    MergedPr {
        number,
        title: "fix: a crash".into(),
        merged_ms: number as i64,
        ..MergedPr::default()
    }
}

#[test]
fn reading_fixes_is_off_until_the_config_turns_it_on_but_a_dry_run_shows_the_cost() {
    let bench = Bench::new("");

    let refused = bench.run(&["--yes"]);
    assert_eq!(code(&refused), 2, "{}", both(&refused));
    assert!(
        stderr(&refused).contains("fixes = true"),
        "{}",
        both(&refused)
    );
    assert!(bench.gh.calls().is_empty());

    let dry = bench.run(&["--dry-run"]);
    assert_eq!(code(&dry), 0, "{}", both(&dry));
    let text = stdout(&dry);
    for expected in [
        "reads 1 fix pull request(s)",
        "cost: 1 run of claude:",
        "0 of 10 runs used today",
        "== #3 fix: stop the crash ==",
        "A missing file [2Jcrashed it.",
        "rewrote src/load.rs",
        "+    read(path)?",
    ] {
        assert!(text.contains(expected), "missing {expected:?}:\n{text}");
    }
    for left_out in ["feat: export", "lockfile noise"] {
        assert!(!text.contains(left_out), "{left_out:?}:\n{text}");
    }
    assert_eq!(bench.host.call_count(), 0);
    assert!(!bench.db().exists(), "a dry run writes no store");
}

#[test]
fn pull_request_text_is_sent_without_its_secrets() {
    let mut bench = Bench::new(ON);
    let secret = support::fake_token();
    bench.merged = bench
        .merged
        .replace(
            "A missing file",
            &format!("Run with DB_PASSWORD=hunter2 {secret}."),
        )
        .replace("stop the crash", &format!("stop {secret}"));
    bench.gh.set("reply.0", &bench.merged);
    let diff = DIFF.replace("read(path)?", &format!("token = next(\"{secret}\")"));
    bench.gh.set("reply", &diff);
    bench.host.reply_with(json!([]));

    let dry = bench.run(&["--dry-run"]);
    bench.gh.set("reply.2", &bench.merged);
    let output = bench.run(&["--yes"]);

    assert_eq!(code(&output), 0, "{}", both(&output));
    for text in [stdout(&dry), bench.host.stdin_of(0)] {
        assert!(!text.contains(&secret), "{text}");
        for expected in [
            "== #3 fix: stop [redacted] ==",
            "DB_PASSWORD=[redacted] [redacted]",
            "+    token = next(\"[redacted]\")",
        ] {
            assert!(text.contains(expected), "no {expected:?} in:\n{text}");
        }
    }
}

#[test]
fn a_later_fix_of_a_branch_commit_is_found_through_the_merge_commit() {
    let mut bench = Bench::new("");
    let repo = &bench.repo;
    let main = repo.git(&["rev-parse", "--abbrev-ref", "HEAD"]);
    repo.git(&["checkout", "-q", "-b", "fix/save"]);
    repo.write("src/save.rs", "fn save() {\n    write(path)\n}\n");
    repo.commit_all("fix: save");
    repo.write("src/save.rs", "fn save() {\n    write(path)?\n}\n");
    repo.commit_all("fix: typo in the branch");
    repo.git(&["checkout", "-q", main.trim()]);
    repo.git(&["merge", "-q", "--no-ff", "-m", "Merge #5", "fix/save"]);
    let merge = repo.git(&["rev-parse", "HEAD"]);
    repo.write(
        "src/save.rs",
        "fn save() {\n    write(path).context(path)?\n}\n",
    );
    repo.commit_all("fix: name the saved file");
    bench.merged = json!([
        {"number": 5, "title": "fix: save", "body": "", "mergedAt": "2026-03-05T00:00:00Z", "mergeCommit": {"oid": merge.trim()}},
    ])
    .to_string();
    bench.gh.set("reply.0", &bench.merged);

    let output = bench.run(&["--dry-run"]);

    let text = stdout(&output);
    assert!(
        text.contains("fix: name the saved file rewrote src/save.rs"),
        "{}",
        both(&output)
    );
    assert!(!text.contains("typo in the branch rewrote"), "{text}");
}

#[test]
fn nothing_is_sent_before_somebody_agrees_to_the_cost() {
    let bench = Bench::new(ON);

    let output = bench.run(&[]);

    assert_eq!(code(&output), 2, "{}", both(&output));
    assert!(stdout(&output).contains("cost: 1 run"), "{}", both(&output));
    assert!(stderr(&output).contains("--yes"), "{}", both(&output));
    assert_eq!(bench.host.call_count(), 0);
    assert_eq!(
        Store::open(&bench.db())
            .unwrap()
            .triage_runs_since(0)
            .unwrap(),
        0
    );
}

#[test]
fn a_run_queues_warnings_from_the_pull_requests_it_read_once_a_week() {
    let bench = Bench::new(ON);
    let mut command = diff_draft("runs-a-command", "Run the linter");
    command["engine"] = json!("native");
    command["command"] = json!(["touch", "pwned"]);
    command["fired_exit_codes"] = json!([1]);
    for key in ["when_changed", "require_changed"] {
        command[key] = json!(null);
    }
    bench.host.reply_with(json!([
        candidate("#3", "high", command),
        candidate(
            "#3",
            "high",
            diff_draft("changelog-with-src", "Update the changelog")
        ),
        candidate(
            "#99",
            "high",
            diff_draft("made-up-source", "Name every table")
        ),
    ]));

    let output = bench.run(&["--yes"]);

    assert_eq!(code(&output), 0, "{}", both(&output));
    assert!(
        stderr(&output).contains("invalid candidate made-up-source"),
        "{}",
        both(&output)
    );
    assert!(
        stderr(&output).contains("runs-a-command: a draft from text anyone can write"),
        "{}",
        both(&output)
    );
    assert!(!bench.repo.project().join("pwned").exists());
    let list = listed(&bench.repo, &bench.host);
    assert!(list.contains("changelog-with-src"), "{list}");
    assert!(!list.contains("made-up-source"), "{list}");
    let rule = bench
        .repo
        .project()
        .join(".oncebitten/rules.local/changelog-with-src/rule.toml");
    assert!(fs::read_to_string(rule)
        .unwrap()
        .contains("mode = \"warn\""));
    let store = Store::open(&bench.db()).unwrap();
    assert_eq!(
        store.triage_runs_since(0).unwrap(),
        1,
        "it spends the day's budget"
    );

    let calls = bench.gh.calls().len();
    let again = bench.run(&["--yes"]);
    assert_eq!(code(&again), 0, "{}", both(&again));
    assert!(
        stdout(&again).contains("less than a week ago"),
        "{}",
        both(&again)
    );
    assert_eq!(bench.gh.calls().len(), calls);

    let source = "https://github.com/acme/widgets.git";
    let last = store.fix_run(source).unwrap().unwrap();
    assert_eq!(last.pr, 3);
    store
        .set_fix_run(
            source,
            &FixRun {
                ts: last.ts - WEEK_MS,
                ..last
            },
        )
        .unwrap();
    bench.gh.set(
        &format!("reply.{calls}"),
        &fs::read_to_string(bench.gh.program().with_file_name("reply.0")).unwrap(),
    );
    let next = bench.run(&["--yes"]);
    assert!(stdout(&next).contains("nothing to read"), "{}", both(&next));
    assert!(bench.gh.calls()[calls]
        .iter()
        .any(|arg| arg.starts_with("merged:2026-03-03T00:00:00Z..")));
    assert_eq!(bench.host.call_count(), 1);
}

#[test]
fn a_spent_day_stops_the_run() {
    let bench = Bench::new(&format!("{ON}[triage]\nmax_per_day = 1\n"));
    let now = jiff::Timestamp::now().as_millisecond();
    Store::open(&bench.db())
        .unwrap()
        .claim_triage_run("other", None, now, now, 1)
        .unwrap()
        .unwrap();

    let output = bench.run(&["--yes"]);

    assert_eq!(code(&output), 2, "{}", both(&output));
    assert!(stderr(&output).contains("max_per_day"), "{}", both(&output));
    assert_eq!(bench.host.call_count(), 0);
}

#[test]
fn a_second_run_at_the_same_time_sends_nothing() {
    let bench = Bench::new(ON);
    let store = Store::open(&bench.db()).unwrap();
    let now = jiff::Timestamp::now().as_millisecond();
    let lock = "suggest-fixes:https://github.com/acme/widgets.git";
    assert!(store.try_lock_triage(lock, now, WEEK_MS).unwrap());

    let output = bench.run(&["--yes"]);

    assert_eq!(code(&output), 2, "{}", both(&output));
    assert!(stderr(&output).contains("another run"), "{}", both(&output));
    assert_eq!(bench.host.call_count(), 0);
    assert_eq!(store.triage_runs_since(0).unwrap(), 0);

    store.unlock_triage(lock).unwrap();
    bench.gh.set("reply.2", &bench.merged);
    bench.host.reply_with(json!([]));
    let output = bench.run(&["--yes"]);
    assert_eq!(code(&output), 0, "{}", both(&output));
    assert!(
        store.try_lock_triage(lock, now, WEEK_MS).unwrap(),
        "a finished run gives the lock back"
    );
}

#[test]
fn more_merges_than_one_search_returns_are_read_in_halves() {
    let bench = Bench::new("");
    let many: Vec<_> = (0..CLOSED_FETCH_CAP)
        .map(|n| json!({"number": n + 10, "title": "feat: x", "body": "", "mergedAt": "2026-03-04T00:00:00Z", "mergeCommit": null}))
        .collect();
    bench.gh.set("reply.0", &json!(many).to_string());
    bench.gh.set("reply.1", &bench.merged);
    bench.gh.set("reply.2", "[]");

    let output = bench.run(&["--dry-run"]);

    assert_eq!(code(&output), 0, "{}", both(&output));
    assert!(
        stdout(&output).contains("reads 1 fix pull request(s)"),
        "{}",
        both(&output)
    );
    let calls = bench.gh.calls();
    let ranges: Vec<(&str, &str)> = calls[..3]
        .iter()
        .map(|call| {
            let search = call.iter().find_map(|arg| arg.strip_prefix("merged:"));
            search.unwrap().split_once("..").unwrap()
        })
        .collect();
    assert_eq!(ranges[1].0, ranges[0].0);
    assert_eq!(ranges[2].1, ranges[0].1);
    let second = |text: &str| text.parse::<jiff::Timestamp>().unwrap().as_second();
    assert_eq!(second(ranges[1].1) + 1, second(ranges[2].0), "{ranges:?}");
}

#[test]
fn a_run_stops_at_the_input_limit_and_passes_a_diff_the_forge_refuses() {
    let repo = Repo::new();
    repo.write("README.md", "widgets\n");
    repo.commit_all("init");
    let settings = config::Corrections::default();
    let forge = Diffs {
        size: 100_000,
        refused: 1,
    };

    let batch = fixes::gather(
        &repo.project(),
        &forge,
        (1..=40).map(pr).collect(),
        &settings,
    )
    .unwrap();

    assert!(batch.text.len() <= MAX_INPUT_BYTES);
    assert_eq!(batch.read.len() + batch.left, 40);
    assert!(
        batch.left > 0 && batch.read.len() > 10,
        "{}",
        batch.read.len()
    );
    assert_eq!(batch.read[0].number, 1);
    assert!(batch
        .notes
        .iter()
        .any(|note| note == "no diff of #1: too large"));
}
