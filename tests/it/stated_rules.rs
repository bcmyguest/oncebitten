//! A correction that names both commands becomes the rule `draft command` makes, with no model.

use std::path::Path;
use std::process::Command;

use oncebitten::config::Inputs;
use oncebitten::evidence;
use oncebitten::proof;
use oncebitten::proposals::{self, Ran, Recorded};
use oncebitten::rule::{self, Action, Check, Rule, Trigger};
use oncebitten::signal;
use oncebitten::stated::stated;
use oncebitten::store::{NewEvent, Store};
use oncebitten::triage::draft::default_trigger;
use tempfile::TempDir;

const PLAIN: &[(&str, &str, &str)] = &[
    ("Never run npm install, use npm ci", "npm install", "npm ci"),
    (
        "never run `npm install`, use `npm ci`.",
        "npm install",
        "npm ci",
    ),
    (
        "From now on never run npm install, always use npm ci",
        "npm install",
        "npm ci",
    ),
    (
        "No, don't use pip install. Use uv add instead.",
        "pip install",
        "uv add",
    ),
    (
        "Don’t run npm install; run npm ci because it keeps the lock file",
        "npm install",
        "npm ci",
    ),
    ("stop using grep -r, use rg", "grep -r", "rg"),
    (
        "The build broke. Never run npm install, use npm ci. Now fix it.",
        "npm install",
        "npm ci",
    ),
    (
        "do not run npm run test:ci, run make test",
        "npm run test:ci",
        "make test",
    ),
];

const NOT_PLAIN: &[&str] = &[
    "Never run npm install in CI, use npm ci",
    "Never run npm install, use npm ci unless the lock file changed",
    "Never run npm install, use npm ci. Except under docs.",
    "Never run npm install, use npm ci. Actually, ignore that.",
    "Never run npm install, ask me first",
    "Never run the tests by hand, use the script",
    "Stop editing files with sed or cat, use the Edit tool",
    "Never use sed or cat, use rg",
    "Should I never run npm install, use npm ci?",
    "Did you never run npm install, use npm ci",
    "Don't run npm install now, use npm ci",
    "never run npm install",
    "Never use X, use Y",
];

#[test]
fn a_plain_sentence_gives_both_commands() {
    for (prompt, bad, fixed) in PLAIN {
        let found = stated(prompt).unwrap_or_else(|| panic!("nothing in `{prompt}`"));
        assert_eq!(
            (found.bad.as_str(), found.fixed.as_str()),
            (*bad, *fixed),
            "{prompt}"
        );
    }
}

#[test]
fn a_sentence_that_says_more_is_left_to_the_model() {
    for prompt in NOT_PLAIN {
        assert_eq!(stated(prompt), None, "{prompt}");
    }
}

fn repo() -> TempDir {
    let root = TempDir::new().unwrap();
    let init = Command::new("git")
        .args(["init", "-q"])
        .current_dir(root.path())
        .status();
    assert!(init.unwrap().success());
    root
}

fn inputs(root: &Path) -> Inputs {
    let home = root.join("home").display().to_string();
    Inputs {
        cwd: root.to_owned(),
        vars: ["HOME", "XDG_CONFIG_HOME", "XDG_DATA_HOME"]
            .map(|name| (name.to_owned(), home.clone()))
            .into_iter()
            .collect(),
    }
}

/// The id of the correction `prompt`, given after the agent ran `command`.
fn corrected(store: &Store, root: &Path, command: &str, prompt: &str) -> String {
    let steps = [
        (signal::KIND_PROMPT, None, "set it up"),
        (signal::KIND_TOOL_OK, Some("Bash"), command),
        (signal::KIND_PROMPT, None, prompt),
    ];
    for (kind, tool, summary) in steps {
        let event = NewEvent {
            ts: 1,
            host: "claude".into(),
            session_id: prompt.into(),
            repo: Some(root.display().to_string()),
            kind: kind.into(),
            tool: tool.map(str::to_owned),
            summary: summary.into(),
        };
        let history = store.session_history("claude", prompt, 500).unwrap();
        store
            .record(&event, &signal::derive(&event, &history))
            .unwrap()
            .unwrap();
    }
    let clusters = evidence::load(store).unwrap();
    let last = clusters.into_iter().rfind(|cluster| {
        cluster.class == signal::USER_CORRECTION
            && cluster
                .occurrences
                .iter()
                .any(|one| one.event.summary == prompt)
    });
    last.expect("a user-correction cluster").id
}

fn prove(rule: &Rule) -> proof::Replayed {
    proof::replay_steer(rule, Path::new(env!("CARGO_BIN_EXE_oncebitten")))
}

fn triage(store: &Store, root: &Path, id: &str) -> Ran {
    let ask = |_: &evidence::Cluster| -> anyhow::Result<_> { panic!("a model was asked") };
    proposals::triage_queued(store, &inputs(root), id, &ask, &prove, 10).unwrap()
}

#[test]
fn a_plain_correction_becomes_a_tested_rule_that_blocks_the_same_forms_as_draft_command() {
    let root = repo();
    let store = Store::open_in_memory().unwrap();
    let id = corrected(
        &store,
        root.path(),
        "npm install left-pad",
        "Never run npm install, use npm ci",
    );

    let ran = triage(&store, root.path(), &id);

    assert!(
        matches!(ran, Ran::Recorded(Recorded::Proposed { proven: true })),
        "{ran:?}"
    );
    let row = store.proposal(&id).unwrap().unwrap();
    let rule = rule::load_rule(row.dir.as_deref().unwrap()).unwrap();
    assert_eq!(rule.id, "never-run-npm-install");
    let Check::Steer(steer) = &rule.check else {
        panic!("{:?}", rule.check)
    };
    assert_eq!(steer.action, Action::Deny);
    let Trigger::Tool { command, .. } = &steer.trigger else {
        panic!("{:?}", steer.trigger)
    };
    assert_eq!(
        command.as_deref(),
        Some(default_trigger("npm install", &["npm ci"]).as_str())
    );
}

#[test]
fn the_same_correction_again_queues_no_second_rule() {
    let root = repo();
    let store = Store::open_in_memory().unwrap();
    let first = corrected(
        &store,
        root.path(),
        "npm install",
        "Never run npm install, use npm ci",
    );
    triage(&store, root.path(), &first);
    let prompt = "No, never run npm install, always use npm ci";
    let second = corrected(&store, root.path(), "npm install", prompt);
    assert_ne!(first, second);

    let ran = triage(&store, root.path(), &second);

    assert!(
        matches!(ran, Ran::Recorded(Recorded::AlreadyQueued)),
        "{ran:?}"
    );
    assert_eq!(store.proposals().unwrap().len(), 1);
}

#[test]
fn words_that_are_no_command_here_are_left_to_the_model() {
    let root = repo();
    let store = Store::open_in_memory().unwrap();
    let id = corrected(
        &store,
        root.path(),
        "npm install",
        "Never run migrations twice, use alembic",
    );
    let ask = |_: &evidence::Cluster| -> anyhow::Result<_> { anyhow::bail!("asked the model") };

    let error = proposals::triage_queued(&store, &inputs(root.path()), &id, &ask, &prove, 10);

    assert!(format!("{:#}", error.unwrap_err()).contains("asked the model"));
}
