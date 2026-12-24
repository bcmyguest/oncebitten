use oncebitten::triage::prompt::{
    build_prompt, build_prompt_failures, classes_block, context_block, failures_block, turns_block,
    Failure, KnownClass, Occurrence, PromptInput, Turn, MAX_SUMMARY_BYTES,
};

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

/// Rows stored before redaction existed still hold what was typed.
#[test]
fn evidence_from_an_old_row_is_sent_without_its_secrets() {
    let secret = crate::support::fake_token();
    let command = format!("deploy {secret} --password hunter2");
    let turns = turns_block(&[Turn {
        ts: 1,
        actions: vec![("Bash".into(), command.clone())],
    }]);
    let failures = failures_block(&[Failure {
        ts: 1,
        error: Some(command.clone()),
        next_success: Some(command.clone()),
    }]);
    let context = context_block(&[], std::slice::from_ref(&command));
    let classes = classes_block(&[KnownClass {
        class: "leak".into(),
        clusters: 1,
        root_cause: command.clone(),
    }]);
    let mut input = input(&command);
    input.pattern = command;

    let prompt = build_prompt_failures(
        &input,
        &format!("{context}{classes}"),
        &turns,
        &failures,
        "",
    );

    assert!(!prompt.contains("Hunter2"), "{prompt}");
    assert!(!prompt.contains("hunter2"), "{prompt}");
    assert_eq!(prompt.matches("deploy [redacted]").count(), 7, "{prompt}");
}
