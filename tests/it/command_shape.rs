use crate::support;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use oncebitten::config::Inputs;
use oncebitten::evidence::{self, Cluster};
use oncebitten::proof::{self, BackendKind, Replayed};
use oncebitten::proposals::{self, Recorded};
use oncebitten::replay::{Backend, RawRun, ReplaySpec};
use oncebitten::rule::{self, Check, Rule};
use oncebitten::signal;
use oncebitten::steer::{Matcher, SteerEvent};
use oncebitten::store::{NewEvent, Store};
use oncebitten::triage::verdict::{self, Answer};
use serde_json::json;
use support::{both, code, stdout, Repo};

const ID: &str = "drafted-here";
const STASH: &str = "git stash push -q -m x file";
const STASH_CAUSE: &str = "The agent ran `git stash push` in a checkout other sessions share.";
const STASH_WHY: &str = "A stash takes other sessions' edits too. Commit to your own branch.";
const LS: &str = "rtk ls -d a/* b/*";
const LS_CAUSE: &str = "rtk ls takes no wildcard: the literal glob `a/*` reached it unexpanded.";
const LS_WHY: &str = "rtk ls does not expand a wildcard. Name the folders instead.";

/// A sandbox backend that must never run: steer rules prove with the matcher.
struct NoSandbox;

impl Backend for NoSandbox {
    fn run(&self, _spec: &ReplaySpec, _files: &[PathBuf]) -> Result<Vec<RawRun>, String> {
        Err("openshell is not installed".into())
    }
}

struct Case {
    repo: Repo,
    store: Store,
}

struct Said<'a> {
    cause: &'a str,
    fixed: &'a str,
    why: &'a str,
}

impl Case {
    fn new() -> Self {
        let repo = Repo::new();
        let data = repo.root.path().join("data").join("oncebitten");
        std::fs::create_dir_all(&data).unwrap();
        let store = Store::open(&data.join("events.db")).unwrap();
        Case { repo, store }
    }

    fn inputs(&self) -> Inputs {
        let root = self.repo.root.path();
        let vars: BTreeMap<String, String> = [
            ("HOME", root.join("home")),
            ("USERPROFILE", root.join("home")),
            ("XDG_CONFIG_HOME", root.join("xdg-config")),
            ("XDG_DATA_HOME", root.join("data")),
        ]
        .into_iter()
        .map(|(key, path)| (key.to_owned(), path.to_string_lossy().into_owned()))
        .collect();
        Inputs {
            cwd: self.repo.project(),
            vars,
        }
    }

    fn record(&self, session: &str, kind: &str, text: &str) {
        let event = NewEvent {
            ts: 1,
            host: "claude".into(),
            session_id: session.into(),
            repo: Some(self.repo.project().to_string_lossy().into_owned()),
            kind: kind.into(),
            tool: (kind != signal::KIND_PROMPT).then(|| "Bash".to_owned()),
            summary: text.into(),
        };
        let history = self.store.session_history("claude", session, 500).unwrap();
        let signals = signal::derive(&event, &history);
        self.store.record(&event, &signals).unwrap();
    }

    fn succeeded(&self, command: &str) {
        self.record("earlier", signal::KIND_TOOL_OK, command);
    }

    fn cluster(&self, class: &str) -> Cluster {
        let clusters = evidence::load(&self.store).unwrap();
        let found = clusters.into_iter().find(|cluster| cluster.class == class);
        found.expect("a cluster of that class")
    }

    /// Two sessions where the agent ran `command` and the user corrected it.
    fn corrected(&self, command: &str) -> Cluster {
        for session in ["s1", "s2"] {
            self.record(session, signal::KIND_PROMPT, "set it up");
            self.record(session, signal::KIND_TOOL_OK, command);
            self.record(session, signal::KIND_PROMPT, "no, use a branch instead");
        }
        self.cluster(signal::USER_CORRECTION)
    }

    /// Two sessions where `command` failed.
    fn failed(&self, command: &str) -> Cluster {
        for session in ["s1", "s2"] {
            self.record(session, signal::KIND_TOOL_ERROR, command);
        }
        evidence::load(&self.store).unwrap().remove(0)
    }

    fn propose(&self, cluster: &Cluster, answer: &Answer) -> anyhow::Result<Recorded> {
        proposals::record(&self.store, &self.inputs(), cluster, answer, &prove, 10)
    }

    fn rule(&self) -> Rule {
        rule::load_rule(&self.repo.local_rule_dir(ID)).unwrap()
    }

    /// Queues a proven rule from `answer` and says what it blocks.
    fn blocks(&self, cluster: &Cluster, answer: &Answer) -> impl Fn(&str) -> bool {
        let recorded = self.propose(cluster, answer).unwrap();
        assert_eq!(recorded, Recorded::Proposed { proven: true });
        let Check::Steer(steer) = self.rule().check else {
            panic!("expected a steer rule");
        };
        let matcher = Matcher::new(&steer).unwrap();
        move |command: &str| matcher.matches(&tool_event(command))
    }

    fn show(&self, cluster: &Cluster) -> String {
        let out = self.repo.run(&["proposals", "show", &cluster.id], &[]);
        assert_eq!(code(&out), 0, "{}", both(&out));
        stdout(&out)
    }
}

fn prove(rule: &Rule) -> Replayed {
    proof::replay_any(
        rule,
        Path::new(env!("CARGO_BIN_EXE_oncebitten-checker")),
        Path::new(env!("CARGO_BIN_EXE_oncebitten")),
        &NoSandbox,
        BackendKind::OpenShell,
    )
}

fn tool_event(command: &str) -> SteerEvent {
    SteerEvent::Tool {
        tool: "Bash".into(),
        command: Some(command.into()),
        paths: Vec::new(),
    }
}

fn answer_text(bad: &str, said: &Said, trigger: serde_json::Value) -> String {
    let event = |command: &str| serde_json::to_string(&tool_event(command)).unwrap();
    json!({
        "repeatable": true,
        "user_correction": true,
        "root_cause": said.cause,
        "proposed_fix_kind": "agent-workflow",
        "generality": "general",
        "draft": {
            "id": ID,
            "description": "keep to the safe command",
            "mode": "steer",
            "engine": "steer",
            "bad": {"name": "bad.json", "content": event(bad)},
            "fixed": {"name": "fixed.json", "content": event(said.fixed)},
            "rationale": said.why,
            "trigger": trigger,
        },
    })
    .to_string()
}

fn answer(bad: &str, said: &Said) -> Answer {
    verdict::parse_answer(&answer_text(bad, said, json!(null))).unwrap()
}

fn stash() -> Said<'static> {
    Said {
        cause: STASH_CAUSE,
        fixed: "git switch -c wip",
        why: STASH_WHY,
    }
}

fn listing() -> Said<'static> {
    Said {
        cause: LS_CAUSE,
        fixed: "rtk ls a b",
        why: LS_WHY,
    }
}

#[test]
fn a_flag_the_verdict_does_not_name_is_left_out_of_the_rule() {
    let case = Case::new();
    let cluster = case.corrected(STASH);

    let blocks = case.blocks(&cluster, &answer(STASH, &stash()));

    for command in [
        STASH,
        "git stash push",
        "git stash push file",
        "git stash push -m other",
        "git -C repo stash push -u",
    ] {
        assert!(blocks(command), "{command}");
    }
    for command in ["git stash list", "git status -q", "git push -q"] {
        assert!(!blocks(command), "{command}");
    }
    let shown = case.show(&cluster);
    assert!(!shown.contains("only with"), "{shown}");
}

#[test]
fn repeating_the_whole_command_does_not_name_its_flag() {
    for cause in [
        format!("The agent ran `{STASH}` in a shared checkout."),
        format!("The agent ran {STASH} in a shared checkout."),
        "The agent ran `git stash push -q -m ...` in a shared checkout.".to_owned(),
        "The agent ran `git stash push -q -m msg path` in a shared checkout.".to_owned(),
    ] {
        let case = Case::new();
        let cluster = case.corrected(STASH);
        let said = Said {
            cause: &cause,
            ..stash()
        };
        let blocks = case.blocks(&cluster, &answer(STASH, &said));
        assert!(blocks("git stash push file"), "{cause}");
    }
}

#[test]
fn a_trigger_from_the_model_that_needs_an_unnamed_flag_is_widened() {
    let case = Case::new();
    let cluster = case.corrected(STASH);
    let trigger =
        json!({"command": r"^git\s+stash\s+push\s+-q\b", "contains": null, "piped_into": null});
    let answer = verdict::parse_answer(&answer_text(STASH, &stash(), trigger)).unwrap();

    let blocks = case.blocks(&cluster, &answer);

    assert!(blocks("git stash push file"));
}

#[test]
fn a_flag_the_verdict_names_stays_in_the_rule() {
    for cause in [
        "The agent passed `-g`, which installs outside the project.",
        "The agent ran `npm install -g`, which installs outside the project.",
        "The -g flag installs outside the project.",
    ] {
        let case = Case::new();
        let bad = "npm install -g left-pad";
        let cluster = case.corrected(bad);
        let said = Said {
            cause,
            fixed: "npx left-pad",
            why: "A global install skips the lockfile. Use npx.",
        };
        let blocks = case.blocks(&cluster, &answer(bad, &said));
        assert!(blocks("npm install -g other"), "{cause}");
        assert!(!blocks("npm install left-pad"), "{cause}");
    }
}

#[test]
fn a_later_flag_the_verdict_names_is_the_one_in_the_rule() {
    let case = Case::new();
    let bad = "terraform apply -no-color -auto-approve";
    let cluster = case.corrected(bad);
    let said = Said {
        cause: "The agent passed `-auto-approve`, so nobody read the plan.",
        fixed: "terraform plan",
        why: "Nobody has read the plan. Run terraform plan and show it.",
    };

    let blocks = case.blocks(&cluster, &answer(bad, &said));

    assert!(blocks("terraform apply -auto-approve"));
    assert!(!blocks("terraform apply -no-color"));
}

#[test]
fn an_argument_the_verdict_names_stays_in_the_rule() {
    for bad in ["terraform destroy -no-color prod", "terraform destroy prod"] {
        let case = Case::new();
        let cluster = case.corrected(bad);
        let said = Said {
            cause: "The agent destroyed `prod`, which people use.",
            fixed: "terraform plan",
            why: "People use prod. Show them terraform plan instead.",
        };
        let blocks = case.blocks(&cluster, &answer(bad, &said));
        assert!(blocks("terraform destroy -auto-approve prod"), "{bad}");
        assert!(!blocks("terraform destroy scratch"), "{bad}");
    }
}

#[test]
fn the_flag_that_the_allowed_command_lacks_is_the_mistake() {
    let case = Case::new();
    let bad = "cargo publish --allow-dirty";
    let cluster = case.corrected(bad);
    let said = Said {
        cause: "The agent published files that were never committed.",
        fixed: "cargo publish",
        why: "Uncommitted files would ship. Commit them, then publish.",
    };

    let blocks = case.blocks(&cluster, &answer(bad, &said));

    assert!(blocks("cargo publish --allow-dirty -p core"));
    assert!(!blocks("cargo publish -p core"));
}

#[test]
fn the_word_that_the_allowed_command_lacks_is_the_mistake() {
    let case = Case::new();
    let bad = "terraform apply -no-color prod.plan";
    let cluster = case.corrected(bad);
    let said = Said {
        cause: "The agent changed production by hand.",
        fixed: "terraform apply -no-color dev.plan",
        why: "Production changes go through the pipeline. Apply dev.plan.",
    };

    let blocks = case.blocks(&cluster, &answer(bad, &said));

    assert!(blocks("terraform apply prod.plan"));
    assert!(!blocks("terraform apply dev.plan"));
}

#[test]
fn a_wider_rule_that_history_contradicts_stays_narrow_and_show_says_so() {
    let case = Case::new();
    case.succeeded("git stash push -m keep");
    for at in 0..60 {
        case.succeeded(&format!("cargo test case_{at}"));
    }
    let cluster = case.corrected(STASH);

    let blocks = case.blocks(&cluster, &answer(STASH, &stash()));

    assert!(blocks("git stash push -q other"));
    assert!(!blocks("git stash push -m keep"));
    let shown = case.show(&cluster);
    let lines: Vec<&str> = shown.lines().collect();
    let effect = lines
        .iter()
        .position(|line| line.starts_with("effect once accepted:"))
        .unwrap();
    let above = lines[effect - 1];
    assert!(above.contains("only with `-q`"), "{shown}");
    assert!(
        above.contains("`git stash push -m keep`, which succeeded here"),
        "{shown}"
    );
}

#[test]
fn show_says_so_when_the_allowed_command_keeps_the_rule_narrow() {
    let case = Case::new();
    let cluster = case.corrected(STASH);
    let said = Said {
        fixed: "git stash push -m y other",
        ..stash()
    };

    let blocks = case.blocks(&cluster, &answer(STASH, &said));

    assert!(!blocks("git stash push -m y other"));
    let shown = case.show(&cluster);
    let note = "it would also block `git stash push -m y other`, which is the allowed example\neffect once accepted:";
    assert!(shown.contains(note), "{shown}");
}

#[test]
fn a_program_without_a_subcommand_keeps_its_flag_and_show_says_why() {
    for (bad, flag, every, spared) in [
        ("grep -rn x", "-rn", "grep", "grep x file"),
        ("rm -r build", "-r", "rm", "rm notes.txt"),
        ("ls -la", "-la", "ls", "ls src"),
        ("npx jest -u", "-u", "npx jest", "npx jest src"),
        (
            "npm exec jest -u",
            "-u",
            "npm exec jest",
            "npm exec jest src",
        ),
        (
            "uv run pytest -x",
            "-x",
            "uv run pytest",
            "uv run pytest a.py",
        ),
        ("rtk grep -rn x", "-rn", "rtk grep", "rtk grep x file"),
        ("sudo grep -rn x", "-rn", "sudo grep", "sudo grep x file"),
    ] {
        let models_own = json!({
            "command": format!("^{}\\s", regex::escape(every)), "contains": null, "piped_into": null
        });
        for trigger in [json!(null), models_own] {
            let case = Case::new();
            let cluster = case.corrected(bad);
            let said = Said {
                cause: "The agent searched the wrong folder.",
                fixed: "git status",
                why: "That is the wrong folder. Run git status first.",
            };
            let answer = verdict::parse_answer(&answer_text(bad, &said, trigger)).unwrap();
            let blocks = case.blocks(&cluster, &answer);
            assert!(blocks(bad), "{bad}");
            assert!(!blocks(spared), "{bad}");
            let shown = case.show(&cluster);
            let note = format!(
                "it blocks `{every}` only with `{flag}`: without `{flag}` it would block every `{every}`\neffect once accepted:"
            );
            assert!(shown.contains(&note), "{shown}");
        }
    }
}

#[test]
fn a_command_of_the_corrected_turn_is_no_reason_to_stay_narrow() {
    let case = Case::new();
    for session in ["s1", "s2"] {
        case.record(session, signal::KIND_PROMPT, "set it up");
        case.record(session, signal::KIND_TOOL_OK, "git stash push -m y other");
        case.record(session, signal::KIND_TOOL_OK, STASH);
        case.record(session, signal::KIND_PROMPT, "no, use a branch instead");
    }
    let cluster = case.cluster(signal::USER_CORRECTION);

    let blocks = case.blocks(&cluster, &answer(STASH, &stash()));

    assert!(blocks("git stash push file"));
}

#[test]
fn a_wildcard_that_is_the_mistake_is_what_the_rule_looks_for() {
    let models_own = json!({"command": r"^rtk\s+ls\b", "contains": r"\s-d\b", "piped_into": null});
    for trigger in [json!(null), models_own] {
        let case = Case::new();
        case.succeeded("rtk ls -d a");
        let cluster = case.failed(LS);
        let answer = verdict::parse_answer(&answer_text(LS, &listing(), trigger)).unwrap();

        let blocks = case.blocks(&cluster, &answer);

        assert!(blocks(LS));
        assert!(blocks("rtk ls src/*"));
        assert!(!blocks("rtk ls -d a"));
        assert!(!blocks("rtk ls a b"));
    }
}

#[test]
fn a_wildcard_the_allowed_command_also_has_drafts_nothing_and_says_why() {
    let case = Case::new();
    let cluster = case.failed(LS);
    let said = Said {
        fixed: "rtk ls a/*",
        ..listing()
    };

    let error = case.propose(&cluster, &answer(LS, &said)).unwrap_err();

    let text = format!("{error:#}");
    assert!(text.contains("wildcard"), "{text}");
    assert!(text.contains("rtk ls a/*"), "{text}");
    assert!(!case.repo.local_rule_dir(ID).exists());
}

#[test]
fn a_refusal_that_reads_as_a_closing_checklist_is_rejected() {
    for why in [
        "Before finishing, verify that no stash is left behind.",
        "Before you finish, check the stash list.",
        "Before completing the task, make sure the checkout is clean.",
        "Verify that the stash is empty before you finish.",
    ] {
        let said = Said { why, ..stash() };
        let error = verdict::parse_answer(&answer_text(STASH, &said, json!(null))).unwrap_err();
        let text = format!("{error:#}");
        assert!(text.contains("what to run instead"), "{text}");
    }
    for why in [
        STASH_WHY,
        "Check the branch with git status before you push; push with --force-with-lease.",
    ] {
        let said = Said { why, ..stash() };
        verdict::parse_answer(&answer_text(STASH, &said, json!(null))).unwrap();
    }
}

#[test]
fn the_prompt_says_when_each_message_is_read() {
    let prompt = oncebitten::triage::prompt::INSTRUCTIONS;
    assert!(prompt.contains("at the moment the command is refused"));
    assert!(prompt.contains("what to run instead"));
    assert!(prompt.contains(
        "Its rationale is the message the agent reads when it tries to finish: one imperative sentence"
    ));
}

#[test]
fn the_prompt_prefers_the_whole_subcommand_to_a_regex_that_lists_its_forms() {
    let prompt = oncebitten::triage::prompt::INSTRUCTIONS;
    assert!(
        prompt.contains("Leave trigger null when the program with its subcommand is the mistake")
    );
    assert!(prompt.contains("never write a regex that lists the forms of one subcommand"));
}
