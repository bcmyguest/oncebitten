use std::fs;
use std::path::PathBuf;

use oncebitten::host::normalize_steer;
use oncebitten::replay::Verdict;
use oncebitten::rule::{load_rule, Check, Rule, Steer};
use oncebitten::steer::{self, Matcher};
use serde_json::{json, Value};
use tempfile::TempDir;

const HEAD: &str = "id = \"no-foreground-wait\"\ndescription = \"Wait in the background.\"\n\
mode = \"steer\"\nstatus = \"active\"\nengine = \"steer\"\n";
const TABLE: &str = "[steer]\naction = \"deny\"\nmessage = \"Run it in the background.\"\n\
[steer.trigger]\ntool = \"{bash,shell}\"\ncommand = '--watch'\n\
input = { run_in_background = false }\n";
const BAD: &str = r#"{"event": "tool", "tool": "Bash", "command": "gh pr checks 3 --watch"}"#;
const FIXED: &str = r#"{"event": "tool", "tool": "Bash", "command": "gh pr checks 3 --watch",
"input": {"run_in_background": true}}"#;

fn rule_dir(toml: &str, bad: &str, fixed: &str) -> (TempDir, PathBuf) {
    let root = TempDir::new().unwrap();
    let dir = root.path().join("no-foreground-wait");
    fs::create_dir_all(dir.join("fixtures")).unwrap();
    fs::write(dir.join("rule.toml"), toml).unwrap();
    fs::write(dir.join("fixtures/bad.json"), bad).unwrap();
    fs::write(dir.join("fixtures/fixed.json"), fixed).unwrap();
    (root, dir)
}

fn steer_of(rule: &Rule) -> Steer {
    match &rule.check {
        Check::Steer(steer) => steer.clone(),
        other => panic!("expected a steer check, got {other:?}"),
    }
}

fn load(toml: &str) -> Steer {
    let (_root, dir) = rule_dir(toml, BAD, FIXED);
    steer_of(&load_rule(&dir).unwrap_or_else(|error| panic!("{error:#}")))
}

fn error_of(toml: &str) -> String {
    let (_root, dir) = rule_dir(toml, BAD, FIXED);
    format!("{:#}", load_rule(&dir).unwrap_err())
}

fn claude_bash(command: &str, background: Option<bool>) -> String {
    let mut input = json!({ "command": command });
    if let Some(flag) = background {
        input["run_in_background"] = json!(flag);
    }
    json!({ "hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_input": input }).to_string()
}

fn matches_payload(steer: &Steer, payload: &str) -> bool {
    let input = normalize_steer(payload).unwrap().unwrap();
    Matcher::new(steer)
        .unwrap()
        .matches_input(&input.event, &input.input)
}

#[test]
fn foreground_call_matches_and_background_call_does_not() {
    let steer = load(&format!("{HEAD}{TABLE}"));
    assert!(matches_payload(
        &steer,
        &claude_bash("gh pr checks 3 --watch", Some(false))
    ));
    assert!(!matches_payload(
        &steer,
        &claude_bash("gh pr checks 3 --watch", Some(true))
    ));
}

#[test]
fn a_missing_input_field_counts_as_false() {
    let steer = load(&format!("{HEAD}{TABLE}"));
    assert!(matches_payload(
        &steer,
        &claude_bash("gh pr checks 3 --watch", None)
    ));
}

#[test]
fn the_command_regex_still_applies() {
    let steer = load(&format!("{HEAD}{TABLE}"));
    assert!(!matches_payload(
        &steer,
        &claude_bash("gh pr checks 3", Some(false))
    ));
}

#[test]
fn normalize_keeps_the_tool_input() {
    let input = normalize_steer(&claude_bash("ls", Some(true)))
        .unwrap()
        .unwrap();
    assert_eq!(input.input["run_in_background"], Value::Bool(true));
    assert_eq!(input.input["command"], json!("ls"));
}

#[test]
fn matches_without_input_treats_every_field_as_missing() {
    let steer = load(&format!("{HEAD}{TABLE}"));
    let event = serde_json::from_str(BAD).unwrap();
    assert!(Matcher::new(&steer).unwrap().matches(&event));
}

#[test]
fn replay_reads_the_fixture_input() {
    let (_root, dir) = rule_dir(&format!("{HEAD}{TABLE}"), BAD, FIXED);
    let rule = load_rule(&dir).unwrap();
    assert_eq!(steer::replay(&dir, &steer_of(&rule)), Verdict::Proven);
}

#[test]
fn decide_with_input_denies_only_the_foreground_call() {
    let steer = load(&format!("{HEAD}{TABLE}"));
    let rules = [("no-foreground-wait", &steer)];
    let fg = normalize_steer(&claude_bash("gh pr checks 3 --watch", Some(false)))
        .unwrap()
        .unwrap();
    let bg = normalize_steer(&claude_bash("gh pr checks 3 --watch", Some(true)))
        .unwrap()
        .unwrap();
    assert_eq!(
        steer::decide_input(&fg.event, &fg.input, rules).deny.len(),
        1
    );
    assert!(steer::decide_input(&bg.event, &bg.input, rules).is_empty());
}

#[test]
fn input_needs_a_tool_trigger() {
    let toml = format!(
        "{HEAD}[steer]\naction = \"inform\"\nmessage = \"m\"\n[steer.trigger]\n\
prompt = 'x'\ninput = {{ a = true }}\n"
    );
    assert!(
        error_of(&toml).contains("input needs tool"),
        "{}",
        error_of(&toml)
    );
}

#[test]
fn input_values_must_be_scalars() {
    let toml = format!(
        "{HEAD}[steer]\naction = \"deny\"\nmessage = \"m\"\n[steer.trigger]\n\
tool = \"bash\"\ninput = {{ a = [1] }}\n"
    );
    assert!(error_of(&toml).contains("scalar"), "{}", error_of(&toml));
}
