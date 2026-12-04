use oncebitten::triage::prompt::{build_prompt, Occurrence, PromptInput, MAX_SUMMARY_BYTES};

fn input(summary: &str) -> PromptInput {
    PromptInput {
        class: "user-correction",
        tool: None,
        pattern: "do not".into(),
        sessions: 1,
        occurrences: vec![Occurrence {
            host: "claude".into(),
            ts: 1,
            signals: vec!["user-correction".into()],
            summary: summary.into(),
        }],
    }
}

#[test]
fn a_cut_summary_says_the_store_holds_the_full_text() {
    let long = "word ".repeat(300);
    let prompt = build_prompt(&input(&long));
    assert!(
        prompt.contains(&format!("{MAX_SUMMARY_BYTES} of {} bytes", long.len())),
        "{prompt}"
    );
    assert!(prompt.contains("cut for this prompt"), "{prompt}");
}

#[test]
fn a_short_summary_carries_no_cut_note() {
    let prompt = build_prompt(&input("no, stop"));
    assert!(!prompt.contains("cut for this prompt"), "{prompt}");
}
