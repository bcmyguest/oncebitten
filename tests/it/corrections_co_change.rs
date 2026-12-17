use crate::support;

use std::collections::BTreeMap;

use oncebitten::config::Inputs;
use oncebitten::corrections::cli::{self, Report};
use oncebitten::corrections::Scope;
use oncebitten::proof::Replayed;
use oncebitten::replay::Verdict;
use oncebitten::reviews::Shape;
use oncebitten::rule::Rule;
use support::Repo;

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

fn co_changes(report: &Report) -> Vec<(String, String)> {
    report
        .themes
        .iter()
        .filter_map(|t| match &t.shape {
            Shape::CoChange { when, require } => Some((when.clone(), require.clone())),
            _ => None,
        })
        .collect()
}

/// `main` with `extra` commits that change `src/load.rs` alone, then a
/// branch that adds an `.unwrap()` and a fixup that also updates the docs.
fn corrected_with_history(extra: usize) -> (Repo, String) {
    let repo = Repo::new();
    repo.write("README.md", "project\n");
    repo.write("docs/load.md", "load docs\n");
    repo.write("src/load.rs", "// v0\n");
    repo.commit_all("chore: init");
    for n in 1..=extra {
        repo.write("src/load.rs", &format!("// v{n}\n"));
        repo.commit_all(&format!("chore: touch load {n}"));
    }
    let base = repo.git(&["rev-parse", "HEAD"]).trim().to_owned();
    repo.git(&["checkout", "-q", "-b", "work"]);
    repo.write("src/load.rs", LOAD);
    repo.commit_all("feat: add load");
    repo.write("src/load.rs", LOAD_FIXED);
    repo.write("docs/load.md", "load docs, expect\n");
    repo.commit_all("fixup! feat: add load");
    (repo, base)
}

fn run(repo: &Repo, base: &str) -> Report {
    let scope = Scope::Range(format!("{base}..HEAD"));
    cli::run(&inputs(repo), &scope, None, &not_run, NOW).unwrap()
}

#[test]
fn a_pair_that_usually_changes_together_drafts_a_co_change() {
    let (repo, base) = corrected_with_history(0);
    let found = co_changes(&run(&repo, &base));
    assert!(
        found.contains(&("src/load.rs".into(), "docs/load.md".into())),
        "{found:?}"
    );
}

#[test]
fn a_pair_seen_together_in_few_of_its_commits_drafts_nothing() {
    let (repo, base) = corrected_with_history(8);
    let found = co_changes(&run(&repo, &base));
    assert!(found.is_empty(), "{found:?}");
}

#[test]
fn the_ratio_threshold_comes_from_config() {
    let (repo, base) = corrected_with_history(8);
    let config = repo
        .root
        .path()
        .join("home")
        .join("config")
        .join("oncebitten");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("config.toml"),
        "[corrections]\nmin_co_change_percent = 10\n",
    )
    .unwrap();
    let found = co_changes(&run(&repo, &base));
    assert!(
        found.contains(&("src/load.rs".into(), "docs/load.md".into())),
        "{found:?}"
    );
}

#[test]
fn a_path_deleted_at_head_drafts_no_co_change() {
    let (repo, base) = corrected_with_history(0);
    repo.git(&["rm", "-q", "src/load.rs"]);
    repo.commit_all("chore: drop load");
    let found = co_changes(&run(&repo, &base));
    assert!(found.is_empty(), "{found:?}");
}
