use crate::support;

use std::collections::BTreeMap;

use oncebitten::config::Inputs;
use oncebitten::corrections::cli::{self, Report};
use oncebitten::corrections::shape::Edit;
use oncebitten::corrections::{Kind, Scope};
use oncebitten::evidence;
use oncebitten::proof::Replayed;
use oncebitten::proposals::Recorded;
use oncebitten::replay::Verdict;
use oncebitten::rule::Rule;
use oncebitten::store::Store;
use support::{code, stdout, FakeForge, Repo};

const NOW: i64 = 1_800_000_000_000;
const LOAD: &str =
    "pub fn load(path: &str) -> String {\n    std::fs::read_to_string(path).unwrap()\n}\n";
const LOAD_FIXED: &str =
    "pub fn load(path: &str) -> String {\n    std::fs::read_to_string(path).expect(\"config file\")\n}\n";

fn not_run(_: &Rule) -> Replayed {
    Replayed {
        verdict: Verdict::CouldNotRun("no sandbox in tests".into()),
        written: None,
    }
}

fn inputs(repo: &Repo) -> Inputs {
    let home = repo.root.path().join("home");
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
        cwd: repo.project(),
        vars,
    }
}

fn run(repo: &Repo, scope: Scope, store: Option<&Store>) -> Report {
    cli::run(&inputs(repo), &scope, store, &not_run, NOW).unwrap()
}

fn range(base: &str) -> Scope {
    Scope::Range(format!("{base}..HEAD"))
}

fn history() -> Scope {
    Scope::History("HEAD".into())
}

fn events(store: &Store) -> usize {
    evidence::load(store)
        .unwrap()
        .iter()
        .map(|c| c.occurrences.len())
        .sum()
}

/// A repo whose `main` holds one root commit, checked out on `branch`.
fn branched(branch: &str) -> (Repo, String) {
    let repo = Repo::new();
    repo.write("README.md", "project\n");
    let base = repo.commit_all("chore: init");
    repo.git(&["checkout", "-q", "-b", branch]);
    (repo, base)
}

#[test]
fn a_fixup_pairs_with_the_branch_commit_whose_line_it_rewrites() {
    let (repo, base) = branched("work");
    repo.write("src/load.rs", LOAD);
    let added = repo.commit_all("feat: add load");
    repo.write("src/load.rs", LOAD_FIXED);
    let fixed = repo.commit_all("fixup! feat: add load");

    let report = run(&repo, range(&base), None);

    assert_eq!(report.scan.found.len(), 1, "{:?}", report.scan);
    let found = &report.scan.found[0];
    assert_eq!(found.kind, Kind::Correction);
    assert_eq!(found.edit, Edit::Rewrite);
    assert_eq!(
        (found.introduced.as_str(), found.commit.sha.as_str()),
        (added.as_str(), fixed.as_str())
    );
    assert!(found.why.contains(&"fixup".to_owned()), "{:?}", found.why);
    assert_eq!(
        found.before,
        vec!["    std::fs::read_to_string(path).unwrap()"]
    );
    assert_eq!(found.replaced, vec![".unwrap()"]);
    assert!(report
        .themes
        .iter()
        .any(|t| t.text == "Avoid `.unwrap()`: a later commit replaced it."));
}

#[test]
fn a_revert_inside_the_branch_is_a_correction() {
    let (repo, base) = branched("work");
    repo.write("src/load.rs", LOAD);
    let added = repo.commit_all("feat: add load");
    repo.git(&["revert", "--no-edit", &added]);

    let report = run(&repo, range(&base), None);

    let found = &report.scan.found;
    assert!(!found.is_empty());
    assert!(found.iter().all(|f| f.kind == Kind::Correction
        && f.introduced == added
        && f.why.contains(&"revert".to_owned())));
}

#[test]
fn moves_lockfiles_and_new_lines_are_not_corrections() {
    let (repo, base) = branched("work");
    repo.write(
        "src/a.rs",
        "pub fn helper_function() -> u32 {\n    40 + 2\n}\n",
    );
    repo.write("Cargo.lock", "version = 3\nname = \"dep\"\n");
    repo.commit_all("feat: add helper");
    repo.write("src/a.rs", "");
    repo.write(
        "src/b.rs",
        "pub fn helper_function() -> u32 {\n    40 + 2\n}\n",
    );
    repo.write("Cargo.lock", "version = 4\nname = \"dep\"\n");
    repo.write("src/c.rs", "pub fn other() {}\n");
    repo.commit_all("chore: move helper");

    let report = run(&repo, range(&base), None);

    assert!(report.scan.found.is_empty(), "{:?}", report.scan.found);
    assert_eq!(report.scan.dropped.get("ignored"), Some(&1));
    assert!(
        report.scan.dropped.contains_key("move"),
        "{:?}",
        report.scan.dropped
    );
}

#[test]
fn history_pairs_a_fix_with_the_commit_that_introduced_its_lines() {
    let repo = Repo::new();
    repo.write("README.md", "project\n");
    repo.commit_all("chore: init");
    repo.write("src/load.rs", LOAD);
    let added = repo.commit_all("feat: add load");
    repo.write("src/load.rs", LOAD_FIXED);
    let fixed = repo.commit_all("fix(load): name the missing file");
    let store = Store::open_in_memory().unwrap();

    let report = run(&repo, history(), Some(&store));

    let correction: Vec<_> = report
        .scan
        .found
        .iter()
        .filter(|f| f.kind == Kind::Correction)
        .collect();
    assert_eq!(correction.len(), 1, "{:?}", report.scan.found);
    assert_eq!(correction[0].introduced, added);
    assert_eq!(correction[0].commit.sha, fixed);
    assert_eq!(correction[0].why, vec!["fix"]);
    let recorded = events(&store);
    assert!(recorded > 0);

    let again = run(&repo, history(), Some(&store));
    assert_eq!(
        again.scan.commits, 0,
        "the cursor skips commits already read"
    );
    assert_eq!(events(&store), recorded);

    repo.write("src/load.rs", LOAD);
    repo.commit_all("fix: revert the message");
    let next = run(&repo, history(), Some(&store));
    assert_eq!(next.scan.commits, 1);
}

#[test]
fn rerunning_a_range_records_nothing_new() {
    let (repo, base) = branched("work");
    repo.write("src/load.rs", LOAD);
    repo.commit_all("feat: add load");
    repo.write("src/load.rs", LOAD_FIXED);
    repo.commit_all("address review");
    let store = Store::open_in_memory().unwrap();

    let first = run(&repo, range(&base), Some(&store));
    assert!(first.scan.found[0]
        .why
        .contains(&"lexicon:address review".to_owned()));
    let recorded = events(&store);
    assert!(recorded > 0);
    run(&repo, range(&base), Some(&store));

    assert_eq!(events(&store), recorded);
}

#[test]
fn a_fix_inside_a_feature_commit_is_an_embedded_fix() {
    let repo = Repo::new();
    repo.write("README.md", "project\n");
    repo.commit_all("chore: init");
    repo.write(
        "src/parse.rs",
        "pub fn count(text: &str) -> u32 {\n    text.parse::<u32>().unwrap()\n}\n",
    );
    let added = repo.commit_all("feat: parse counts");
    repo.write(
        "src/parse.rs",
        "pub fn count(text: &str) -> u32 {\n    text.trim().parse::<u32>().unwrap_or(0)\n}\n",
    );
    repo.write(
        "tests/parse.rs",
        "#[test]\nfn blank_is_zero() {\n    assert_eq!(count(\" \"), 0);\n}\n",
    );
    repo.git(&["add", "-A"]);
    repo.git(&[
        "commit",
        "-q",
        "-m",
        "feat: count flags",
        "-m",
        "Counting broke on blank input.",
    ]);

    let report = run(&repo, history(), None);

    let found: Vec<_> = report
        .scan
        .found
        .iter()
        .filter(|f| f.kind == Kind::EmbeddedFix)
        .collect();
    assert_eq!(found.len(), 1, "{:?}", report.scan.found);
    assert_eq!(found[0].introduced, added);
    assert!(
        found[0].why.contains(&"churn".to_owned()),
        "{:?}",
        found[0].why
    );
    assert!(
        found[0].why.contains(&"body:broke".to_owned()),
        "{:?}",
        found[0].why
    );
    assert!(found[0].tested);

    repo.write(
        ".oncebitten/config.toml",
        "[corrections]\nembedded = false\n",
    );
    let off = run(&repo, history(), None);
    assert_eq!(off.scan.count(Kind::EmbeddedFix), 0);
    assert_eq!(off.scan.dropped.get("embedded-off"), Some(&1));
}

#[test]
fn a_consistent_rename_is_a_refactor_pattern_with_a_naming_theme() {
    let repo = Repo::new();
    repo.write("README.md", "project\n");
    repo.commit_all("chore: init");
    repo.write("src/total.rs", "pub fn total(items: &[u32]) -> u32 {\n    let sum_all: u32 = items.iter().sum();\n    sum_all\n}\n");
    repo.commit_all("feat: totals");
    repo.write("src/total.rs", "pub fn total(items: &[u32]) -> u32 {\n    let sum: u32 = items.iter().sum();\n    sum\n}\n");
    repo.commit_all("refactor: shorter name");

    let report = run(&repo, history(), None);

    assert_eq!(report.scan.found.len(), 1, "{:?}", report.scan.found);
    assert_eq!(report.scan.found[0].kind, Kind::RefactorPattern);
    assert_eq!(report.scan.found[0].edit, Edit::Rename);
    assert!(report
        .themes
        .iter()
        .any(|t| t.text == "Name `sum_all` `sum`: commits renamed it."));
}

#[test]
fn the_same_replaced_call_on_two_branches_queues_a_proposal() {
    let (repo, base) = branched("one");
    repo.write("src/load.rs", LOAD);
    repo.commit_all("feat: add load");
    repo.write("src/load.rs", LOAD_FIXED);
    repo.commit_all("fix lint");
    let store = Store::open_in_memory().unwrap();
    let first = run(&repo, range(&base), Some(&store));
    assert!(first.learned.iter().all(|l| l.queued.is_none()));

    repo.git(&["checkout", "-q", "-b", "two", &base]);
    repo.write(
        "src/port.rs",
        "pub fn port(text: &str) -> u16 {\n    text.parse().unwrap()\n}\n",
    );
    repo.commit_all("feat: parse port");
    repo.write(
        "src/port.rs",
        "pub fn port(text: &str) -> u16 {\n    text.parse().expect(\"a port number\")\n}\n",
    );
    repo.commit_all("fix lint");
    let second = run(&repo, range(&base), Some(&store));

    let banned = second
        .learned
        .iter()
        .find(|l| l.theme.text == "Avoid `.unwrap()`: a later commit replaced it.")
        .expect("the banned-call theme");
    assert_eq!(banned.sessions, 2);
    assert!(
        matches!(banned.queued, Some(Ok(Recorded::Proposed { .. }))),
        "{:?}",
        banned.queued
    );
    assert!(store.proposal(&banned.cluster).unwrap().is_some());
}

#[test]
fn the_cli_reads_a_pull_request_through_gh_and_a_dry_run_records_nothing() {
    let (repo, _) = branched("work");
    repo.write("src/load.rs", LOAD);
    let added = repo.commit_all("feat: add load");
    repo.write("src/load.rs", LOAD_FIXED);
    let fixed = repo.commit_all("fixup! feat: add load");
    let gh = FakeForge::new("gh");
    gh.set("reply", &format!("{added}\n{fixed}\n"));
    let path = std::env::join_paths(
        std::iter::once(gh.program().parent().unwrap().to_path_buf()).chain(std::env::split_paths(
            &std::env::var_os("PATH").unwrap_or_default(),
        )),
    )
    .unwrap();
    let appdata = repo.root.path().join("appdata");
    let env = [
        ("PATH", path.to_str().unwrap()),
        ("APPDATA", appdata.to_str().unwrap()),
        ("LOCALAPPDATA", appdata.to_str().unwrap()),
    ];

    let output = repo.run(&["corrections", "7", "--dry-run"], &env);

    assert_eq!(code(&output), 0, "{output:?}");
    let text = stdout(&output);
    assert!(text.contains("1 commit-correction"), "{text}");
    assert!(text.contains("Avoid `.unwrap()`"), "{text}");
    assert!(gh.calls()[0]
        .iter()
        .any(|arg| arg.contains("pulls/7/commits")));
    let listed = repo.run(&["evidence", "list", "--all"], &env);
    assert_eq!(stdout(&listed).trim(), "", "a dry run stores no evidence");
}

#[test]
fn a_squash_merge_on_main_joins_its_pull_requests_session() {
    for history_first in [false, true] {
        let repo = Repo::new();
        repo.write("src/load.rs", LOAD);
        repo.commit_all("feat: add load");
        repo.git(&["checkout", "-q", "-b", "work"]);
        repo.write("src/load.rs", &LOAD.replace("(path)", "(&path)"));
        let borrowed = repo.commit_all("refactor: borrow the path");
        repo.write("src/load.rs", LOAD_FIXED);
        let fixed = repo.commit_all("fix: name the missing file");
        repo.git(&["checkout", "-q", "main"]);
        repo.git(&["merge", "-q", "--squash", "work"]);
        repo.commit_all("fix: name the missing file (#7)");
        let gh = FakeForge::new("gh");
        gh.set("reply", &format!("{borrowed}\n{fixed}\n"));
        let path = std::env::join_paths(
            std::iter::once(gh.program().parent().unwrap().to_path_buf()).chain(
                std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()),
            ),
        )
        .unwrap();
        let appdata = repo.root.path().join("appdata");
        let env = [
            ("PATH", path.to_str().unwrap()),
            ("APPDATA", appdata.to_str().unwrap()),
            ("LOCALAPPDATA", appdata.to_str().unwrap()),
        ];
        let mut runs = [vec!["corrections", "7"], vec!["corrections", "--history"]];
        if history_first {
            runs.reverse();
        }
        for args in &runs {
            let output = repo.run(args, &env);
            assert_eq!(code(&output), 0, "{output:?}");
        }

        let listed = stdout(&repo.run(&["evidence", "list", "--all"], &env));
        let unwrap = listed
            .lines()
            .find(|l| l.contains("Avoid `.unwrap()`"))
            .unwrap_or_else(|| panic!("{listed}"));
        assert!(
            unwrap.contains("sessions=1  occurrences=2"),
            "history_first={history_first}: {listed}"
        );
    }
}
