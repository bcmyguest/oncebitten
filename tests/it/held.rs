use crate::support;

use std::path::PathBuf;

use oncebitten::corrections::learn;
use oncebitten::drafting;
use oncebitten::held;
use oncebitten::proposals::{self, Kind, ProposalRow, State};
use oncebitten::rule;
use oncebitten::store::{Capture, HitsRow, NewEvent, Store};
use support::{both, code, stdout, Repo};

const SESSION: &str = "claude";
const AST_GREP: &str = "engine = \"ast-grep\"\nlanguage = \"python\"\n";
const JUDGE: &str = "engine = \"judge\"\nrubric = \"Say why.\"\nfiles = [\"**/*.py\"]\n[needs]\nmodel = \"claude-p\"\n";

struct Drafts {
    repo: Repo,
    store: Store,
}

impl Drafts {
    fn new() -> Self {
        let repo = Repo::new();
        repo.write("README.md", "hello\n");
        let sync = repo.run(&["rules", "sync"], &[]);
        assert_eq!(code(&sync), 0, "{}", both(&sync));
        repo.commit_all("base");
        let db = repo.root.path().join("data/oncebitten/events.db");
        std::fs::create_dir_all(db.parent().unwrap()).unwrap();
        let store = Store::open(&db).unwrap();
        Drafts { repo, store }
    }

    /// A draft folder with one clean example.
    fn folder(&self, id: &str, engine: &str) -> PathBuf {
        let dir = self.repo.root.path().join("drafts").join(id);
        std::fs::create_dir_all(dir.join("corpus")).unwrap();
        std::fs::create_dir_all(dir.join("fixtures")).unwrap();
        std::fs::write(dir.join("corpus/clean.py"), "ok()\n").unwrap();
        std::fs::write(dir.join("fixtures/bad.py"), "old()\n").unwrap();
        std::fs::write(dir.join("fixtures/fixed.py"), "new()\n").unwrap();
        std::fs::write(
            dir.join("check.yml"),
            format!("id: {id}\nlanguage: python\nrule:\n  pattern: old()\nmessage: no\n"),
        )
        .unwrap();
        std::fs::write(
            dir.join("rule.toml"),
            format!(
                "id = \"{id}\"\ndescription = \"no old\"\nstatus = \"proposed\"\nmode = \"block\"\n{engine}"
            ),
        )
        .unwrap();
        rule::load_rule(&dir).unwrap();
        dir
    }

    /// Queues a draft whose evidence came from `host` at `commits`.
    fn queue(
        &self,
        id: &str,
        dir: PathBuf,
        host: &str,
        commits: &[&str],
        places: i64,
    ) -> ProposalRow {
        let repo = proposals::repo_key(&self.repo.project());
        let mut occurrences = Vec::new();
        for (index, commit) in commits.iter().enumerate() {
            let event = NewEvent {
                ts: index as i64 + 1,
                host: host.into(),
                session_id: format!("{id}-{index}"),
                repo: Some(repo.clone()),
                kind: "note".into(),
                tool: None,
                summary: "old".into(),
            };
            let capture = Capture {
                git_head: Some((*commit).into()),
                tool_use_id: None,
            };
            let recorded = self.store.record_captured(&event, &[], &capture).unwrap();
            occurrences.push(recorded.unwrap());
        }
        let row = ProposalRow {
            cluster: format!("cluster-{id}"),
            ts: 1,
            repo,
            kind: Kind::Proposal,
            state: State::Waiting,
            rule: Some(id.into()),
            dir: Some(dir),
            proven: true,
            note: None,
            verdict: "{}".into(),
            rationale: None,
            occurrences,
            target: None,
            commit: None,
            pr_url: None,
            hits: Some(HitsRow {
                count: places,
                files: 1,
                samples: vec![],
            }),
        };
        assert!(self.store.insert_proposal(&row).unwrap());
        row
    }

    fn reason(&self, row: &ProposalRow) -> Option<String> {
        held::reason(&self.store, row).unwrap()
    }
}

#[test]
fn a_draft_is_held_above_twenty_places() {
    let drafts = Drafts::new();
    let at = drafts.queue("at", drafts.folder("at", AST_GREP), SESSION, &["a"], 20);
    let over = drafts.queue("over", drafts.folder("over", AST_GREP), SESSION, &["a"], 21);

    assert_eq!(drafts.reason(&at), None);
    let reason = drafts.reason(&over).unwrap();
    assert_eq!(reason, "it matches 21 places, more than 20");
}

#[test]
fn only_a_commit_mined_draft_is_held_for_matching_nothing() {
    let drafts = Drafts::new();
    let mined = drafts.folder("mined", AST_GREP);
    let mined = drafts.queue("mined", mined, learn::HOST, &["a", "b"], 0);
    let session = drafts.folder("session", AST_GREP);
    let session = drafts.queue("session", session, SESSION, &["a", "b"], 0);

    let reason = drafts.reason(&mined).unwrap();
    assert_eq!(reason, "the code it names is gone: it matches nothing");
    assert_eq!(drafts.reason(&session), None);
}

#[test]
fn a_mined_diff_draft_is_held_when_a_path_it_names_is_missing() {
    let drafts = Drafts::new();
    let diff = "engine = \"diff\"\nwhen_changed = [\"src/**\"]\nrequire_changed = [\"NOTES.md\"]\n";
    let draft = drafts.queue(
        "notes",
        drafts.folder("notes", diff),
        learn::HOST,
        &["a", "b"],
        1,
    );

    let reason = drafts.reason(&draft).unwrap();
    assert_eq!(reason, "the code it names is gone: no `NOTES.md`");
    drafts.repo.write("NOTES.md", "back\n");
    assert_eq!(drafts.reason(&draft), None);
}

#[test]
fn a_draft_mined_from_one_commit_is_held() {
    let drafts = Drafts::new();
    let one = drafts.folder("one", AST_GREP);
    let one = drafts.queue("one", one, learn::HOST, &["a", "a", "a"], 3);
    let two = drafts.folder("two", AST_GREP);
    let two = drafts.queue("two", two, learn::HOST, &["a", "b"], 3);
    let session = drafts.folder("session", AST_GREP);
    let session = drafts.queue("session", session, SESSION, &["a", "a"], 3);

    let reason = drafts.reason(&one).unwrap();
    assert_eq!(
        reason,
        "it describes one change: all its evidence is one commit"
    );
    assert_eq!(drafts.reason(&two), None);
    assert_eq!(drafts.reason(&session), None);
}

#[test]
fn a_replayed_draft_without_an_extra_clean_example_is_held() {
    let drafts = Drafts::new();
    let bare = drafts.folder("bare", AST_GREP);
    std::fs::remove_file(bare.join("corpus/clean.py")).unwrap();
    let bare = drafts.queue("bare", bare, SESSION, &["a"], 1);
    let judge = drafts.folder("judge", JUDGE);
    std::fs::remove_dir_all(judge.join("corpus")).unwrap();
    let judge = drafts.queue("judge", judge, SESSION, &["a"], 1);

    let reason = drafts.reason(&bare).unwrap();
    assert_eq!(reason, "it has no extra example that must not fire");
    assert_eq!(drafts.reason(&judge), None);
}

#[test]
fn a_draft_a_person_asked_for_is_held_only_when_its_folder_is_gone() {
    let drafts = Drafts::new();
    let dir = drafts.folder("asked", AST_GREP);
    let asked = drafts.queue("asked", dir.clone(), drafting::HOST, &["a"], 500);

    assert_eq!(drafts.reason(&asked), None);
    std::fs::remove_dir_all(dir).unwrap();
    assert_eq!(drafts.reason(&asked).unwrap(), "its rule folder is gone");
}

#[test]
fn held_drafts_leave_the_list_and_the_notice_and_stay_readable() {
    let drafts = Drafts::new();
    drafts.queue("good", drafts.folder("good", AST_GREP), SESSION, &["a"], 1);
    let broad = drafts.folder("broad", AST_GREP);
    drafts.queue("broad", broad, learn::HOST, &["a"], 400);
    let project = drafts.repo.project();

    let waiting = proposals::waiting(&drafts.store, &project).unwrap();
    assert_eq!(waiting.len(), 1);
    assert_eq!(waiting[0].cluster, "cluster-good");

    let list = stdout(&drafts.repo.run(&["proposals", "list"], &[]));
    assert!(list.contains("cluster-good"), "{list}");
    assert!(!list.contains("cluster-broad"), "{list}");
    assert!(
        list.contains("1 draft held back: oncebitten proposals list --held\n"),
        "{list}"
    );
    assert!(list.contains("1 rule proposal waiting here"), "{list}");

    let held = stdout(&drafts.repo.run(&["proposals", "list", "--held"], &[]));
    assert!(!held.contains("cluster-good"), "{held}");
    assert!(held.contains("cluster-broad"), "{held}");
    let reasons = "held back: it matches 400 places, more than 20; \
                   it describes one change: all its evidence is one commit";
    assert!(held.contains(reasons), "{held}");

    let show = drafts
        .repo
        .run(&["proposals", "show", "cluster-broad"], &[]);
    assert_eq!(code(&show), 0, "{}", both(&show));
    assert!(stdout(&show).contains(reasons), "{}", both(&show));
}
