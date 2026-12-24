use std::path::Path;

use oncebitten::config::main_repo;
use oncebitten::store::{
    Kind, ProposalRow, State, Store, TriageOutcome, LIMIT_PROBE_MS, USAGE_LIMIT_PHRASES,
};
use tempfile::TempDir;

const HOUR: i64 = LIMIT_PROBE_MS;
const DAY: i64 = 24 * HOUR;
const REFUSED: &str = "could not run: claude reported an error: You've hit your weekly limit";
const UNEXPLAINED: &str = "could not run: host output is not a verdict: claude reported an error";

fn start(store: &Store, cluster: &str, ts: i64) -> bool {
    store
        .claim_triage_run(cluster, Some("claude"), ts, 0, 100)
        .unwrap()
        .is_some()
}

fn fail(store: &Store, cluster: &str, ts: i64, error: &str) {
    assert!(start(store, cluster, ts));
    store
        .record_triage_failure(cluster, Some("claude"), ts, error)
        .unwrap();
}

fn waiting(store: &Store) -> Vec<String> {
    let runs = store.budget_skipped().unwrap();
    runs.into_iter().map(|run| run.cluster).collect()
}

fn answer(store: &Store, cluster: &str, ts: i64) {
    store
        .insert_proposal(&ProposalRow {
            cluster: cluster.into(),
            ts,
            repo: "/repo".into(),
            kind: Kind::Finding,
            state: State::Waiting,
            rule: None,
            dir: None,
            proven: false,
            note: None,
            verdict: "{}".into(),
            rationale: None,
            occurrences: vec![],
            target: None,
            commit: None,
            pr_url: None,
            hits: None,
        })
        .unwrap();
}

#[test]
fn a_run_refused_for_usage_costs_nothing_and_waits_for_another_try() {
    for phrase in USAGE_LIMIT_PHRASES {
        let store = Store::open_in_memory().unwrap();
        for n in 0..5 {
            let error = format!("could not run: claude reported an error: You've {phrase}.");
            fail(&store, &format!("c{n}"), 100 + n, &error);
        }
        assert_eq!(store.triage_runs_since(0).unwrap(), 0, "{phrase}");
        assert_eq!(waiting(&store).len(), 5, "{phrase}");
        let limits = store.usage_limits().unwrap();
        assert!(limits[0].error.contains(phrase), "{}", limits[0].error);
    }
}

#[test]
fn an_ordinary_failure_is_still_charged_and_not_retried() {
    let store = Store::open_in_memory().unwrap();
    let errors = [
        "could not run: claude reported an error: the request was too large",
        "could not run: claude reported an error without text",
        "could not run: codex said: you've hit your weekly limit",
        "timed out",
    ];
    for (n, error) in errors.iter().enumerate() {
        fail(&store, &format!("c{n}"), 100, error);
    }
    assert_eq!(store.triage_runs_since(0).unwrap(), 1);
    assert!(waiting(&store).is_empty());
    assert!(!store.usage_paused("claude", 100).unwrap());
}

#[test]
fn a_usage_limit_leaves_one_run_an_hour_until_an_answer_returns() {
    let store = Store::open_in_memory().unwrap();
    fail(&store, "c1", 100, REFUSED);
    assert!(store.usage_paused("claude", 101).unwrap());
    assert!(!store.usage_paused("codex", 101).unwrap());
    assert!(!store.usage_paused("claude", 100 + HOUR).unwrap());

    let probe = 100 + HOUR;
    assert!(start(&store, "c2", probe));
    assert!(store.usage_paused("claude", probe + 1).unwrap());
    answer(&store, "c2", probe + 2);
    assert!(!store.usage_paused("claude", probe + 3).unwrap());
    assert!(store.usage_limits().unwrap().is_empty());
}

#[test]
fn the_first_run_after_a_limit_lifts_it_when_the_host_replied() {
    let replied = [
        "could not run: claude reported an error: the request was too large",
        "could not run: host output is not a verdict: verdict root_cause is empty",
        "the answer was not queued: disk full",
    ];
    let silent = [
        "could not run: host call timed out",
        "could not run: host program `claude` was not found",
        "could not run: codex said: you've hit your weekly limit",
        "database is locked",
    ];
    for (error, paused) in replied
        .map(|error| (error, false))
        .into_iter()
        .chain(silent.map(|error| (error, true)))
    {
        let store = Store::open_in_memory().unwrap();
        fail(&store, "c1", 100, REFUSED);
        let probe = 100 + HOUR;
        fail(&store, "c2", probe, error);
        let now = probe + 1;
        assert_eq!(
            store.usage_paused("claude", now).unwrap(),
            paused,
            "{error}"
        );
        assert_eq!(store.usage_limits().unwrap().is_empty(), !paused, "{error}");
        fail(&store, "c3", now, REFUSED);
        assert!(store.usage_paused("claude", now + 1).unwrap(), "{error}");
    }
}

#[test]
fn a_cluster_refused_for_more_than_eight_days_counts_as_failed() {
    let store = Store::open_in_memory().unwrap();
    fail(&store, "c1", 0, REFUSED);
    fail(&store, "c1", 8 * DAY, REFUSED);
    assert_eq!(waiting(&store), ["c1"]);
    fail(&store, "c1", 8 * DAY + 1, REFUSED);
    assert!(waiting(&store).is_empty());
    assert_eq!(store.triage_failures().unwrap().len(), 1);
}

#[test]
fn a_failure_stored_without_its_reason_is_tried_once_more() {
    let store = Store::open_in_memory().unwrap();
    fail(&store, "c1", 100, UNEXPLAINED);
    assert_eq!(waiting(&store), ["c1"]);
    fail(&store, "c1", 200, &format!("{UNEXPLAINED} without text"));
    assert!(waiting(&store).is_empty());
}

#[test]
fn two_captures_cannot_start_the_same_cluster() {
    let dir = TempDir::new().unwrap();
    let db = dir.path().join("events.db");
    let (one, two) = (Store::open(&db).unwrap(), Store::open(&db).unwrap());
    one.record_triage("c1", Some("claude"), 1, TriageOutcome::SkippedBudget)
        .unwrap();
    assert!(start(&one, "c1", 2));
    assert!(!start(&two, "c1", 2));
    assert_eq!(two.triage_runs_since(0).unwrap(), 1);
}

fn git_file(root: &Path, gitdir: &Path) {
    std::fs::create_dir_all(root).unwrap();
    std::fs::write(root.join(".git"), format!("gitdir: {}\n", gitdir.display())).unwrap();
}

#[test]
fn only_a_linked_worktree_with_a_main_checkout_belongs_to_another_repository() {
    let dir = TempDir::new().unwrap();
    let main = dir.path().join("main");
    std::fs::create_dir_all(main.join(".git")).unwrap();
    let tree = dir.path().join("tree");
    git_file(&tree, &main.join(".git/worktrees/tree"));
    assert_eq!(main_repo(&tree), main);
    assert_eq!(main_repo(&main), main);

    let submodule = main.join("vendor/lib");
    git_file(&submodule, Path::new("../../.git/modules/vendor/lib"));
    assert_eq!(main_repo(&submodule), submodule);

    let of_bare = dir.path().join("of-bare");
    std::fs::create_dir_all(dir.path().join("bare.git/worktrees/x")).unwrap();
    git_file(&of_bare, &dir.path().join("bare.git/worktrees/x"));
    assert_eq!(main_repo(&of_bare), of_bare);

    let orphan = dir.path().join("orphan");
    git_file(&orphan, &dir.path().join("gone/.git/worktrees/orphan"));
    assert_eq!(main_repo(&orphan), orphan);
}
