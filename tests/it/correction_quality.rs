//! Labelled prompts, each captured after the session that came before it.

use std::path::Path;

use oncebitten::capture;
use oncebitten::signal::{DEFAULT_CORRECTION_LEXICON, USER_CORRECTION};
use serde::Deserialize;
use serde_json::{json, Value};
use tempfile::TempDir;

/// Written together with the rule.
const DESIGN: &str = include_str!("../fixtures/corrections/design.json");
/// Written by a model that never saw the rule; its misses then shaped the rule.
const SEEN: &str = include_str!("../fixtures/corrections/seen.json");
/// Written by the same model last. The rule was never changed after it.
const HELD_OUT: &str = include_str!("../fixtures/corrections/heldout.json");

#[derive(Deserialize)]
struct Example {
    correction: bool,
    session: Vec<Step>,
    prompt: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Step {
    Prompt(String),
    Ran(String),
    Failed(String),
    Edited(String),
}

#[derive(Default)]
struct Score {
    found: usize,
    false_alarms: usize,
    missed: usize,
}

impl Score {
    fn precision(&self) -> f64 {
        self.found as f64 / (self.found + self.false_alarms) as f64
    }

    fn recall(&self) -> f64 {
        self.found as f64 / (self.found + self.missed) as f64
    }
}

fn payload(step: &Step) -> Value {
    let tool = |event: &str, name: &str, input: Value| json!({"session_id": "s", "hook_event_name": event, "tool_name": name, "tool_input": input});
    match step {
        Step::Prompt(text) => {
            json!({"session_id": "s", "hook_event_name": "UserPromptSubmit", "prompt": text})
        }
        Step::Ran(command) => tool("PostToolUse", "Bash", json!({"command": command})),
        Step::Failed(command) => tool("PostToolUseFailure", "Bash", json!({"command": command})),
        Step::Edited(path) => tool("PostToolUse", "Edit", json!({"file_path": path})),
    }
}

fn send(db: &Path, at: i64, step: &Step) {
    let text = payload(step).to_string();
    capture::run_with("claude", &text, db, at, DEFAULT_CORRECTION_LEXICON).unwrap();
}

fn is_recorded(example: &Example) -> bool {
    let home = TempDir::new().unwrap();
    let db = home.path().join("events.db");
    let mut at = 0;
    for step in &example.session {
        at += 10_000;
        send(&db, at, step);
    }
    send(&db, at + 10_000, &Step::Prompt(example.prompt.clone()));
    rusqlite::Connection::open(&db)
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM signals WHERE kind = ?1 AND event_id = (SELECT MAX(id) FROM events)",
            [USER_CORRECTION],
            |row| row.get::<_, i64>(0),
        )
        .unwrap()
        > 0
}

fn score(name: &str, examples: &str) -> Score {
    let examples: Vec<Example> = serde_json::from_str(examples).unwrap();
    let mut score = Score::default();
    for example in &examples {
        match (example.correction, is_recorded(example)) {
            (true, true) => score.found += 1,
            (true, false) => {
                score.missed += 1;
                println!("{name}: missed: {}", example.prompt);
            }
            (false, true) => {
                score.false_alarms += 1;
                println!("{name}: false alarm: {}", example.prompt);
            }
            (false, false) => {}
        }
    }
    println!(
        "{name}: {} prompts, {} found, {} false alarms, {} missed, precision {:.2}, recall {:.2}",
        examples.len(),
        score.found,
        score.false_alarms,
        score.missed,
        score.precision(),
        score.recall()
    );
    score
}

#[test]
fn the_prompts_the_rule_was_written_with_are_told_apart() {
    for (name, examples) in [("design", DESIGN), ("seen", SEEN)] {
        let score = score(name, examples);
        assert!(score.precision() >= 0.9, "{:.2}", score.precision());
        assert!(score.recall() >= 0.9, "{:.2}", score.recall());
    }
}

#[test]
fn prompts_the_rule_never_saw_are_told_apart() {
    let score = score("held out", HELD_OUT);
    assert!(score.precision() >= 0.8, "{:.2}", score.precision());
    assert!(score.recall() >= 0.8, "{:.2}", score.recall());
}
