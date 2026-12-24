use crate::support;

use std::collections::BTreeMap;
use std::path::PathBuf;

use oncebitten::config::Inputs;
use oncebitten::evidence;
use oncebitten::proof::Replayed;
use oncebitten::proposals::{self, Kind, Recorded, State};
use oncebitten::replay::Verdict;
use oncebitten::rule::Rule;
use oncebitten::signal;
use oncebitten::store::{NewEvent, ProposalRow, Store};
use oncebitten::triage::verdict;
use support::{both, code, stderr, stdout, Repo};

const ANSWER: &str = r#"{"repeatable":true,"user_correction":false,"root_cause":"docs drift","proposed_fix_kind":"lint","generality":"project","draft":{"id":"docs-with-src","description":"a change under src needs a docs change","mode":"block","engine":"diff","when_changed":["src/**"],"require_changed":["docs/**"],"bad":{"name":"bad.diff","content":"src/lib.rs\n"},"fixed":{"name":"fixed.diff","content":"src/lib.rs\ndocs/a.md\n"},"corpus":[{"name":"readme.diff","content":"README.md\n"}],"rationale":"agents forgot docs twice"}}"#;

fn db(repo: &Repo) -> PathBuf {
    repo.root
        .path()
        .join("data")
        .join("oncebitten")
        .join("events.db")
}

fn inputs(repo: &Repo) -> Inputs {
    let vars: BTreeMap<String, String> = [
        ("HOME", repo.root.path().join("home")),
        ("XDG_CONFIG_HOME", repo.root.path().join("xdg-config")),
        ("XDG_DATA_HOME", repo.root.path().join("data")),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v.to_string_lossy().into_owned()))
    .collect();
    Inputs {
        cwd: repo.project(),
        vars,
    }
}

fn no_sandbox(_rule: &Rule) -> Replayed {
    Replayed {
        verdict: Verdict::CouldNotRun("openshell is not installed".into()),
        written: None,
    }
}

fn store(repo: &Repo) -> Store {
    std::fs::create_dir_all(db(repo).parent().unwrap()).unwrap();
    Store::open(&db(repo)).unwrap()
}

/// Queues one unproven proposal for the repo and returns its id.
fn propose(repo: &Repo) -> String {
    let store = store(repo);
    for (session, ts) in [("s1", 1), ("s2", 2)] {
        let event = NewEvent {
            ts,
            host: "pi".into(),
            session_id: session.into(),
            repo: Some(repo.project().to_string_lossy().into_owned()),
            kind: signal::KIND_TOOL_ERROR.into(),
            tool: Some("Bash".into()),
            summary: "cargo doc".into(),
        };
        let history = store.session_history("pi", session, 500).unwrap();
        let signals = signal::derive(&event, &history);
        store.record(&event, &signals).unwrap();
    }
    let cluster = evidence::load(&store).unwrap().remove(0);
    let answer = verdict::parse_answer(ANSWER).unwrap();
    let recorded =
        proposals::record(&store, &inputs(repo), &cluster, &answer, &no_sandbox, 10).unwrap();
    assert_eq!(recorded, Recorded::Proposed { proven: false });
    cluster.id
}

fn committed_repo() -> Repo {
    let repo = Repo::new();
    repo.write("README.md", "hello\n");
    let sync = repo.run(&["rules", "sync"], &[]);
    assert_eq!(code(&sync), 0, "{}", both(&sync));
    repo.commit_all("base");
    repo
}

fn row(cluster: &str, repo: &str, kind: Kind, state: State) -> ProposalRow {
    ProposalRow {
        cluster: cluster.into(),
        ts: 1,
        repo: repo.into(),
        kind,
        state,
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
    }
}

#[test]
fn a_proposal_whose_rule_dir_is_gone_shows_as_missing() {
    let repo = committed_repo();
    let id = propose(&repo);
    let dir = store(&repo).proposal(&id).unwrap().unwrap().dir.unwrap();
    std::fs::remove_dir_all(&dir).unwrap();

    let list = repo.run(&["proposals", "list", "--held"], &[]);
    let line = stdout(&list);
    assert!(
        line.contains("held back: its rule folder is gone"),
        "{line}"
    );
    assert!(line.contains("rule-dir-missing"), "{line}");
    assert!(!line.contains("unproven"), "{line}");

    let show = repo.run(&["proposals", "show", &id], &[]);
    assert!(
        stdout(&show).contains("rule dir missing"),
        "{}",
        both(&show)
    );
}

#[test]
fn show_prints_the_rule_files_and_existing_hits_first() {
    let repo = committed_repo();
    let id = propose(&repo);
    let show = repo.run(&["proposals", "show", &id], &[]);
    assert_eq!(code(&show), 0, "{}", both(&show));
    let text = stdout(&show);
    assert!(text.contains("rule.toml"), "{text}");
    assert!(text.contains("require_changed"), "{text}");
    assert!(text.contains("docs/**"), "{text}");
    let hits = text.find("existing hits: not measured").expect(&text);
    let rationale = text.find("rationale:").expect(&text);
    assert!(hits < rationale, "{text}");
}

#[test]
fn list_shows_this_repo_and_says_what_it_hides() {
    let repo = committed_repo();
    let id = propose(&repo);
    let store = store(&repo);
    store
        .insert_proposal(&row(
            "elsewhere1",
            "/elsewhere",
            Kind::Finding,
            State::Rejected,
        ))
        .unwrap();
    store
        .record_triage_failure(
            "lost-cluster",
            Some("claude"),
            5,
            "claude reported an error",
        )
        .unwrap();

    let list = repo.run(&["proposals", "list"], &[]);
    assert_eq!(code(&list), 0, "{}", both(&list));
    let out = stdout(&list);
    assert!(out.contains(&id), "{out}");
    assert!(!out.contains("elsewhere1"), "{out}");
    assert!(!stderr(&list).contains("lost-cluster"), "{}", both(&list));
    assert!(out.contains("1 rule proposal waiting here"), "{out}");
    assert!(out.contains("--all"), "{out}");

    let all = repo.run(&["proposals", "list", "--all"], &[]);
    assert!(stdout(&all).contains("elsewhere1"), "{}", both(&all));
    assert!(stderr(&all).contains("lost-cluster"), "{}", both(&all));
}

#[test]
fn duplicate_of_needs_a_proposal_not_a_finding() {
    let repo = committed_repo();
    let id = propose(&repo);
    let store = store(&repo);
    let here = proposals::repo_key(&repo.project());
    store
        .insert_proposal(&row("finding1", &here, Kind::Finding, State::Waiting))
        .unwrap();
    let reject = repo.run(
        &["proposals", "reject", &id, "--duplicate-of", "finding1"],
        &[],
    );
    assert_eq!(code(&reject), 2, "{}", both(&reject));
    assert!(stderr(&reject).contains("finding"), "{}", both(&reject));
}
