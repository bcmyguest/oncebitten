use crate::support;

use std::collections::BTreeMap;

use oncebitten::config::Inputs;
use oncebitten::duplicates::{first_match, Candidate};
use oncebitten::evidence;
use oncebitten::proof::Replayed;
use oncebitten::proposals::{self, Recorded};
use oncebitten::replay::Verdict;
use oncebitten::rule::Rule;
use oncebitten::signal;
use oncebitten::store::{NewEvent, Store};
use oncebitten::triage::verdict;
use support::Repo;

const OOM: &str =
    "stop spawning more than two openshell sandboxes at once; the host ran out of memory again";

fn candidate<'a>(id: &'a str, text: &'a str) -> Candidate<'a> {
    Candidate {
        id,
        class: None,
        text: Some(text),
    }
}

fn no_sandbox(_rule: &Rule) -> Replayed {
    Replayed {
        verdict: Verdict::CouldNotRun("no sandbox".into()),
        written: None,
    }
}

fn finding(class: &str) -> String {
    format!(
        r#"{{"repeatable":true,"user_correction":true,"root_cause":"cause {class}","proposed_fix_kind":"agent-workflow","generality":"project","mistake_class":"{class}","draft":null}}"#
    )
}

#[test]
fn texts_from_one_template_with_different_code_do_not_match() {
    let new = candidate("b", "Avoid `.deepEqual()`: a later commit replaced it.");
    let old = candidate("a", "Avoid `.some()`: a later commit replaced it.");
    assert!(first_match(&new, &[old]).is_none());
}

#[test]
fn texts_naming_the_same_code_still_match() {
    let new = candidate("b", "Avoid `.rmdirSync()`: a later commit replaced it.");
    let old = candidate("a", "Do not call `.rmdirSync()` on a lock directory.");
    assert!(first_match(&new, &[old]).is_some());
}

#[test]
fn one_prompt_sent_to_several_sessions_is_marked_a_duplicate() {
    let repo = Repo::new();
    repo.write("README.md", "hello\n");
    repo.commit_all("base");
    let store = Store::open_in_memory().unwrap();
    let here = repo.project().to_string_lossy().into_owned();
    for (n, session) in ["s1", "s2"].iter().enumerate() {
        let event = NewEvent {
            ts: n as i64 + 1,
            host: "claude".into(),
            session_id: (*session).into(),
            repo: Some(here.clone()),
            kind: signal::KIND_PROMPT.into(),
            tool: None,
            summary: format!("id=4zH16m{n} at=2026-11-2{n}T15:41:19Z {OOM}"),
        };
        let signals = signal::derive(&event, &[]);
        store.record(&event, &signals).unwrap();
    }
    let clusters = evidence::load(&store).unwrap();
    assert_eq!(clusters.len(), 2);
    let inputs = Inputs {
        cwd: repo.project(),
        vars: BTreeMap::new(),
    };
    for (cluster, class) in clusters
        .iter()
        .zip(["unbounded-sandbox-spawn", "excessive-vm-instances"])
    {
        let answer = verdict::parse_answer(&finding(class)).unwrap();
        let recorded =
            proposals::record(&store, &inputs, cluster, &answer, &no_sandbox, 10).unwrap();
        assert_eq!(recorded, Recorded::Finding);
    }
    let second = store
        .proposal_marks(&clusters[1].id)
        .unwrap()
        .unwrap()
        .possible_duplicate
        .unwrap_or_default();
    assert!(second.contains(&clusters[0].id), "{second}");
    assert!(second.contains("same evidence"), "{second}");
}
