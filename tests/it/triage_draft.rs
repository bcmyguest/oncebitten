use oncebitten::rule::{self, Check, Status};
use oncebitten::triage::draft::Draft;
use oncebitten::triage::verdict::{self, SCHEMA};
use tempfile::TempDir;

const VERDICT: &str = r#""repeatable":true,"user_correction":false,"root_cause":"used datetime.utcnow","proposed_fix_kind":"lint","generality":"general""#;

fn answer(draft: &str) -> String {
    format!("{{{VERDICT},\"draft\":{draft}}}")
}

fn diff_draft() -> serde_json::Value {
    serde_json::json!({
        "id": "docs-with-src",
        "description": "a change under src needs a docs change",
        "mode": "block",
        "engine": "diff",
        "language": null,
        "check": null,
        "command": null,
        "fired_exit_codes": null,
        "fired_output_contains": null,
        "when_changed": ["src/**"],
        "require_changed": ["docs/**"],
        "bad": {"name": "bad.diff", "content": "src/lib.rs\n"},
        "fixed": {"name": "fixed.diff", "content": "src/lib.rs\ndocs/a.md\n"},
        "corpus": [{"name": "only-docs.diff", "content": "docs/a.md\n"}],
        "rationale": "agents forgot docs twice"
    })
}

fn astgrep_draft() -> serde_json::Value {
    serde_json::json!({
        "id": "py-no-utcnow",
        "description": "use datetime.now(timezone.utc)",
        "mode": "block",
        "engine": "ast-grep",
        "language": "python",
        "check": "id: py-no-utcnow\nlanguage: python\nrule:\n  pattern: datetime.utcnow()\nmessage: use datetime.now(timezone.utc)\nseverity: error\n",
        "command": null,
        "fired_exit_codes": null,
        "fired_output_contains": null,
        "when_changed": null,
        "require_changed": null,
        "bad": {"name": "bad.py", "content": "datetime.utcnow()\n"},
        "fixed": {"name": "fixed.py", "content": "datetime.now(timezone.utc)\n"},
        "corpus": [],
        "rationale": "utcnow is deprecated"
    })
}

fn with(mut draft: serde_json::Value, key: &str, value: serde_json::Value) -> serde_json::Value {
    draft[key] = value;
    draft
}

#[test]
fn a_verdict_without_a_draft_still_parses() {
    let answer = verdict::parse_answer(&format!("{{{VERDICT}}}")).unwrap();
    assert!(answer.draft.is_none());
    let answer = verdict::parse_answer(&answer_null()).unwrap();
    assert!(answer.draft.is_none());
}

fn answer_null() -> String {
    format!("{{{VERDICT},\"draft\":null}}")
}

#[test]
fn a_valid_diff_draft_parses_and_writes_a_proposed_rule() {
    let answer = verdict::parse_answer(&answer(&diff_draft().to_string())).unwrap();
    let draft = answer.draft.expect("draft");
    let dir = TempDir::new().unwrap();
    let written = draft.write(dir.path()).unwrap();
    assert_eq!(written, dir.path().join("docs-with-src"));
    let rule = rule::load_rule(&written).unwrap();
    assert_eq!(rule.status, Status::Proposed);
    assert_eq!(
        rule.check,
        Check::Diff {
            when_changed: vec!["src/**".into()],
            require_changed: vec!["docs/**".into()],
        }
    );
    assert!(written.join("fixtures").join("bad.diff.txt").is_file());
    assert!(written.join("corpus").join("only-docs.diff.txt").is_file());
    let text = std::fs::read_to_string(written.join("rule.toml")).unwrap();
    assert!(text.contains("status = \"proposed\""), "{text}");
}

#[test]
fn a_valid_astgrep_draft_writes_its_check_file() {
    let answer = verdict::parse_answer(&answer(&astgrep_draft().to_string())).unwrap();
    let dir = TempDir::new().unwrap();
    let written = answer.draft.unwrap().write(dir.path()).unwrap();
    let rule = rule::load_rule(&written).unwrap();
    assert!(matches!(rule.check, Check::AstGrep { .. }));
    assert_eq!(rule.language.as_deref(), Some("python"));
}

#[test]
fn writing_never_replaces_an_existing_directory() {
    let draft: Draft = serde_json::from_value(diff_draft()).unwrap();
    let dir = TempDir::new().unwrap();
    std::fs::create_dir(dir.path().join("docs-with-src")).unwrap();
    assert!(draft.write(dir.path()).is_err());
}

#[test]
fn invalid_drafts_reject_the_whole_answer() {
    let cases = [
        with(diff_draft(), "engine", "regex".into()),
        with(diff_draft(), "id", "Not Kebab".into()),
        with(diff_draft(), "id", "../escape".into()),
        with(diff_draft(), "description", " ".into()),
        with(diff_draft(), "rationale", "".into()),
        with(
            diff_draft(),
            "when_changed",
            serde_json::json!(["src/[oops"]),
        ),
        with(diff_draft(), "when_changed", serde_json::Value::Null),
        with(diff_draft(), "command", serde_json::json!(["true"])),
        with(
            diff_draft(),
            "bad",
            serde_json::json!({"name": "../bad.diff", "content": "x"}),
        ),
        with(
            diff_draft(),
            "bad",
            serde_json::json!({"name": "worse.diff", "content": "x"}),
        ),
        with(
            diff_draft(),
            "fixed",
            serde_json::json!({"name": "fixed.diff", "content": "x".repeat(70_000)}),
        ),
        with(
            diff_draft(),
            "corpus",
            serde_json::json!([{"name": "sub/a.diff", "content": "x"}]),
        ),
        with(diff_draft(), "unknown", 1.into()),
        with(astgrep_draft(), "check", "rule: [unclosed".into()),
        with(astgrep_draft(), "check", serde_json::Value::Null),
        with(astgrep_draft(), "check", "".into()),
        with(
            with(astgrep_draft(), "engine", "native".into()),
            "check",
            serde_json::Value::Null,
        ),
    ];
    for draft in cases {
        let text = answer(&draft.to_string());
        assert!(verdict::parse_answer(&text).is_err(), "accepted: {draft:#}");
        assert!(verdict::parse(&text).is_err(), "parse accepted: {draft:#}");
    }
    let missing_bad = {
        let mut draft = diff_draft();
        draft.as_object_mut().unwrap().remove("bad");
        draft
    };
    assert!(verdict::parse_answer(&answer(&missing_bad.to_string())).is_err());
}

#[test]
fn a_native_draft_needs_a_command_and_fired_exit_codes() {
    let native = serde_json::json!({
        "id": "no-todo",
        "description": "no TODO markers",
        "mode": "steer",
        "engine": "native",
        "language": null,
        "check": null,
        "command": ["grep", "-rq", "TODO", "src"],
        "fired_exit_codes": [1],
        "fired_output_contains": null,
        "when_changed": null,
        "require_changed": null,
        "bad": {"name": "bad.txt", "content": "TODO\n"},
        "fixed": {"name": "fixed.txt", "content": "done\n"},
        "corpus": null,
        "rationale": "agents left TODOs"
    });
    assert!(verdict::parse_answer(&answer(&native.to_string()))
        .unwrap()
        .draft
        .is_some());
    for (key, value) in [
        ("command", serde_json::json!([])),
        ("fired_exit_codes", serde_json::Value::Null),
        ("fired_exit_codes", serde_json::json!([0])),
    ] {
        let bad = with(native.clone(), key, value);
        assert!(
            verdict::parse_answer(&answer(&bad.to_string())).is_err(),
            "{key}"
        );
    }
}

#[test]
fn a_one_off_or_no_fix_verdict_drafts_nothing() {
    for (from, to) in [
        ("\"generality\":\"general\"", "\"generality\":\"one-off\""),
        (
            "\"proposed_fix_kind\":\"lint\"",
            "\"proposed_fix_kind\":\"none\"",
        ),
        ("\"repeatable\":true", "\"repeatable\":false"),
    ] {
        let text = answer(&diff_draft().to_string()).replace(from, to);
        let parsed = verdict::parse_answer(&text).unwrap();
        assert!(parsed.draft.is_none(), "{to}");
    }
}

#[test]
fn crlf_draft_content_is_accepted() {
    let draft = with(
        diff_draft(),
        "bad",
        serde_json::json!({"name": "bad.diff", "content": "src/lib.rs\r\n"}),
    );
    let text = answer(&draft.to_string()).replace('\n', "\r\n");
    assert!(verdict::parse_answer(&text).unwrap().draft.is_some());
}

#[test]
fn schema_describes_an_optional_draft_with_every_draft_key() {
    let schema: serde_json::Value = serde_json::from_str(SCHEMA).unwrap();
    let draft = &schema["properties"]["draft"];
    assert!(draft.is_object(), "{schema:#}");
    let props = draft["anyOf"][0]["properties"].as_object().unwrap();
    for key in diff_draft().as_object().unwrap().keys() {
        assert!(props.contains_key(key), "schema lacks draft.{key}");
    }
    assert_eq!(draft["anyOf"][0]["additionalProperties"], false);
    assert_eq!(
        draft["anyOf"][0]["properties"]["engine"]["enum"],
        serde_json::json!(["ast-grep", "diff", "native", "steer"])
    );
}

#[test]
fn the_prompt_asks_for_a_draft() {
    use oncebitten::triage::prompt::{build_prompt, PromptInput};
    let prompt = build_prompt(&PromptInput {
        class: "failure",
        tool: None,
        pattern: "p".into(),
        sessions: 2,
        occurrences: vec![],
    });
    assert!(prompt.contains("draft"), "{prompt}");
    assert!(prompt.contains("null"), "{prompt}");
}

#[test]
fn empty_values_for_unused_keys_count_as_absent() {
    let draft = astgrep_draft();
    let draft = with(draft, "command", serde_json::json!([]));
    let draft = with(draft, "fired_exit_codes", serde_json::json!([]));
    let draft = with(draft, "fired_output_contains", serde_json::json!(""));
    let draft = with(draft, "when_changed", serde_json::json!([]));
    let draft = with(draft, "require_changed", serde_json::json!([]));
    let answer = verdict::parse_answer(&answer(&draft.to_string())).unwrap();
    let draft = answer.draft.expect("draft kept");
    assert!(draft.command.is_none());
    assert!(draft.when_changed.is_none());
    assert!(draft.fired_output_contains.is_none());
}

#[test]
fn names_a_windows_host_cannot_write_are_rejected() {
    for name in [
        "a?.rs",
        "x*.rs",
        "nul.json",
        "con.rs",
        "CON.txt",
        "com1.diff",
        "lpt9",
        "a.diff.",
        "a.diff ",
        "a<b.diff",
        "a>b.diff",
        "a|b.diff",
        "a\"b.diff",
        "a\u{1}b.diff",
    ] {
        let draft = with(
            diff_draft(),
            "corpus",
            serde_json::json!([{"name": name, "content": "x"}]),
        );
        let text = answer(&draft.to_string());
        assert!(verdict::parse_answer(&text).is_err(), "accepted {name:?}");
    }
    let ok = with(
        diff_draft(),
        "corpus",
        serde_json::json!([{"name": "console.diff", "content": "x"}]),
    );
    assert!(verdict::parse_answer(&answer(&ok.to_string())).is_ok());
}

#[cfg(target_os = "linux")]
#[test]
fn a_write_failing_midway_leaves_no_rule_directory() {
    let long = format!("{}.diff", "a".repeat(200));
    let draft = with(
        diff_draft(),
        "corpus",
        serde_json::json!([{"name": long, "content": "x"}]),
    );
    let answer = verdict::parse_answer(&answer(&draft.to_string())).unwrap();
    let root = TempDir::new().unwrap();
    let mut parent = root.path().to_path_buf();
    while parent.as_os_str().len() < 4020 {
        parent.push("d".repeat(200));
        std::fs::create_dir(&parent).unwrap();
    }
    assert!(answer.draft.unwrap().write(&parent).is_err());
    assert!(!parent.join("docs-with-src").exists());
}

fn steer_event(tool: &str, command: &str) -> String {
    serde_json::json!({"event": "tool", "tool": tool, "command": command}).to_string()
}

fn steer_draft(mode: &str, engine: &str, bad: &str) -> serde_json::Value {
    serde_json::json!({
        "id": "no-force-push",
        "description": "no force pushes",
        "mode": mode,
        "engine": engine,
        "bad": {"name": "bad.json", "content": bad},
        "fixed": {"name": "fixed.json", "content": steer_event("Bash", "git push")},
        "rationale": "force pushes rewrite shared history"
    })
}

#[test]
fn a_steer_engine_draft_needs_mode_steer() {
    let draft = steer_draft("block", "steer", &steer_event("Bash", "git push --force"));
    let parsed: Draft = serde_json::from_value(draft).unwrap();
    assert!(parsed.validate().is_err());
}

#[test]
fn a_steer_draft_writes_a_blocking_rule_with_the_recorded_command_as_bad() {
    let draft = steer_draft(
        "steer",
        "steer",
        &steer_event("Bash", "git push --force origin main"),
    );
    let parsed: Draft = serde_json::from_value(draft).unwrap();
    parsed.validate().unwrap();
    let parent = TempDir::new().unwrap();
    let dir = parsed.write(parent.path()).unwrap();
    let text = std::fs::read_to_string(dir.join("rule.toml")).unwrap();
    assert!(text.contains("engine = \"steer\""), "{text}");
    assert!(text.contains("[steer]"), "{text}");
    assert!(text.contains("action = \"deny\""), "{text}");
    assert!(text.contains("status = \"proposed\""), "{text}");
    let rule = rule::load_rule(&dir).unwrap();
    let Check::Steer(steer) = &rule.check else {
        panic!("expected a steer rule, got {:?}", rule.check);
    };
    assert_eq!(steer.action, rule::Action::Deny);
    assert_eq!(
        oncebitten::steer::replay(&dir, steer),
        oncebitten::replay::Verdict::Proven
    );
}

#[test]
fn a_steer_fixture_must_be_a_recorded_tool_event() {
    let draft = steer_draft("steer", "steer", "git push --force");
    let parsed: Draft = serde_json::from_value(draft).unwrap();
    assert!(parsed.validate().is_err());
}

fn written_steer(bad_command: &str) -> (TempDir, oncebitten::rule::Steer) {
    let draft = steer_draft("steer", "steer", &steer_event("Bash", bad_command));
    let parsed: Draft = serde_json::from_value(draft).unwrap();
    let parent = TempDir::new().unwrap();
    let dir = parsed.write(parent.path()).unwrap();
    let rule = rule::load_rule(&dir).unwrap();
    let Check::Steer(steer) = rule.check else {
        panic!("expected a steer rule, got {:?}", rule.check);
    };
    (parent, steer)
}

fn fires(steer: &oncebitten::rule::Steer, command: &str) -> bool {
    let event: oncebitten::steer::SteerEvent =
        serde_json::from_str(&steer_event("Bash", command)).unwrap();
    oncebitten::steer::Matcher::new(steer)
        .unwrap()
        .matches(&event)
}

#[test]
fn a_steer_draft_trigger_matches_near_variants_of_the_recorded_command() {
    let (_parent, steer) = written_steer("git push --force origin main");
    for variant in [
        "git push --force origin main",
        "git push --force origin dev",
        "git push origin main --force",
        "  git -C repo push --force",
    ] {
        assert!(fires(&steer, variant), "`{variant}` should match");
    }
    for unrelated in [
        "git push origin main",
        "git push --force-with-lease origin main",
        "git status",
        "cargo test --force",
        "echo git push --force",
    ] {
        assert!(!fires(&steer, unrelated), "`{unrelated}` should not match");
    }
}

#[test]
fn a_steer_draft_blocks_the_forms_that_do_the_same() {
    let (_parent, steer) = written_steer("cd web && git push --force origin main");
    for form in ["git push -f origin dev", "git push origin +main"] {
        assert!(fires(&steer, form), "`{form}` should match");
    }
    assert!(!fires(&steer, "cd web && git push origin main"));
}

#[test]
fn a_steer_draft_trigger_without_flags_keys_on_the_subcommand() {
    let (_parent, steer) = written_steer("npm install left-pad");
    assert!(fires(&steer, "npm install is-odd"));
    assert!(!fires(&steer, "npm ci"));
    assert!(!fires(&steer, "pnpm install left-pad"));
}

#[test]
fn a_steer_draft_about_a_pipe_leaves_the_plain_command_alone() {
    let mut draft = steer_draft("steer", "steer", &steer_event("Bash", "npm test | tail -5"));
    draft["fixed"]["content"] = steer_event("Bash", "npm test").into();
    let draft: Draft = serde_json::from_value(draft).unwrap();
    let parent = TempDir::new().unwrap();
    let dir = draft.write(parent.path()).unwrap();
    let Check::Steer(steer) = rule::load_rule(&dir).unwrap().check else {
        panic!("expected a steer rule");
    };
    assert!(fires(&steer, "npm test 2>&1 | grep x"));
    assert!(!fires(&steer, "npm test"));
}

#[test]
fn the_prompt_documents_the_steer_engine_and_its_fixture_events() {
    let prompt = oncebitten::triage::prompt::INSTRUCTIONS;
    assert!(prompt.contains("steer"), "{prompt}");
    let bad = r#"{"event": "tool", "tool": "Bash", "command": "git push --force origin main"}"#;
    let fixed = r#"{"event": "tool", "tool": "Bash", "command": "git push origin main"}"#;
    assert!(prompt.contains(bad), "{prompt}");
    assert!(prompt.contains(fixed), "{prompt}");
    let draft = serde_json::json!({
        "id": "no-force-push",
        "description": "no force pushes",
        "mode": "steer",
        "engine": "steer",
        "bad": {"name": "bad.json", "content": bad},
        "fixed": {"name": "fixed.json", "content": fixed},
        "rationale": "force pushes rewrite shared history"
    });
    let parsed: Draft = serde_json::from_value(draft).unwrap();
    parsed.validate().unwrap();
}

fn prompt_event(prompt: &str) -> serde_json::Value {
    serde_json::json!({"event": "prompt", "prompt": prompt})
        .to_string()
        .into()
}

fn prompt_draft() -> serde_json::Value {
    serde_json::json!({
        "id": "address-review-comments",
        "description": "check every review comment before finishing",
        "mode": "steer",
        "engine": "steer",
        "prompt": "(?i)review comments?|feedback",
        "bad": {"name": "bad.json", "content": prompt_event("address the review comments on my PR")},
        "fixed": {"name": "fixed.json", "content": prompt_event("review this function for bugs")},
        "corpus": [
            {"name": "tests.json", "content": prompt_event("run the tests")},
            {"name": "rename.json", "content": prompt_event("rename the config module")}
        ],
        "rationale": "Before you finish, check that every review comment is addressed."
    })
}

#[test]
fn a_prompt_steer_draft_writes_a_stop_rule_with_its_own_fixtures() {
    let answer = verdict::parse_answer(&answer(&prompt_draft().to_string())).unwrap();
    let parent = TempDir::new().unwrap();
    let dir = answer.draft.expect("draft").write(parent.path()).unwrap();
    let text = std::fs::read_to_string(dir.join("rule.toml")).unwrap();
    let toml: toml::Value = toml::from_str(&text).unwrap();
    assert_eq!(
        toml,
        toml::toml! {
            id = "address-review-comments"
            description = "check every review comment before finishing"
            mode = "steer"
            status = "proposed"
            engine = "steer"

            [steer]
            action = "inform"
            at = "stop"
            message = "Before you finish, check that every review comment is addressed."

            [steer.trigger]
            prompt = "(?i)review comments?|feedback"
        }
        .into(),
        "{text}"
    );
    for (file, prompt) in [
        (
            "fixtures/bad.json.txt",
            "address the review comments on my PR",
        ),
        ("fixtures/fixed.json.txt", "review this function for bugs"),
        ("corpus/tests.json.txt", "run the tests"),
        ("corpus/rename.json.txt", "rename the config module"),
    ] {
        let event: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join(file)).unwrap()).unwrap();
        assert_eq!(
            event,
            serde_json::json!({"event": "prompt", "prompt": prompt}),
            "{file}"
        );
    }
    let rule = rule::load_rule(&dir).unwrap();
    let Check::Steer(steer) = &rule.check else {
        panic!("expected a steer rule, got {:?}", rule.check);
    };
    assert_eq!(steer.at, rule::At::Stop);
    assert_eq!(
        oncebitten::steer::replay(&dir, steer),
        oncebitten::replay::Verdict::Proven
    );
}

#[test]
fn a_prompt_regex_that_fails_its_fixtures_rejects_the_answer() {
    let cases = [
        (
            "does not compile",
            with(prompt_draft(), "prompt", "(?i)review(".into()),
        ),
        (
            "matches fixed",
            with(prompt_draft(), "prompt", "(?i)review".into()),
        ),
        (
            "matches a corpus prompt",
            with(
                prompt_draft(),
                "prompt",
                "(?i)review comments?|tests".into(),
            ),
        ),
        (
            "misses bad",
            with(prompt_draft(), "prompt", "(?i)changelog".into()),
        ),
        (
            "matches the empty string",
            with(prompt_draft(), "prompt", "(?i)(review comments?)?".into()),
        ),
    ];
    for (why, draft) in cases {
        let text = answer(&draft.to_string());
        assert!(verdict::parse_answer(&text).is_err(), "accepted: {why}");
    }
}

#[test]
fn the_empty_match_is_rejected_for_itself() {
    let draft = with(prompt_draft(), "prompt", "(?i)(review comments?)?".into());
    let error = verdict::parse_answer(&answer(&draft.to_string())).unwrap_err();
    assert!(format!("{error:#}").contains("empty string"), "{error:#}");
}

#[test]
fn a_draft_with_a_command_and_a_prompt_is_rejected() {
    let draft = with(
        prompt_draft(),
        "bad",
        serde_json::json!({"name": "bad.json", "content": steer_event("Bash", "git push --force")}),
    );
    let error = verdict::parse_answer(&answer(&draft.to_string())).unwrap_err();
    assert!(format!("{error:#}").contains("never both"), "{error:#}");
    let block = with(diff_draft(), "prompt", "(?i)review comments?".into());
    assert!(verdict::parse_answer(&answer(&block.to_string())).is_err());
}

#[test]
fn a_prompt_steer_corpus_file_must_be_a_json_prompt_event() {
    for file in [
        serde_json::json!({"name": "tests.txt", "content": prompt_event("run the tests")}),
        serde_json::json!({"name": "tests.json", "content": "run the tests"}),
    ] {
        let draft = with(prompt_draft(), "corpus", serde_json::json!([file]));
        let text = answer(&draft.to_string());
        assert!(verdict::parse_answer(&text).is_err(), "accepted: {file}");
    }
}

#[test]
fn the_prompt_documents_the_prompt_steer_draft() {
    let prompt = oncebitten::triage::prompt::INSTRUCTIONS;
    let bad = r#"{"event": "prompt", "prompt": "address the review comments on my PR"}"#;
    assert!(prompt.contains(bad), "{prompt}");
    assert!(prompt.contains("prompt steer"), "{prompt}");
    let schema: serde_json::Value = serde_json::from_str(SCHEMA).unwrap();
    let draft = &schema["properties"]["draft"]["anyOf"][0];
    assert!(draft["properties"]["prompt"].is_object(), "{schema:#}");
    assert!(draft["required"]
        .as_array()
        .unwrap()
        .contains(&"prompt".into()));
}

fn judge_draft() -> serde_json::Value {
    let draft = with(diff_draft(), "engine", "judge".into());
    let draft = with(draft, "when_changed", serde_json::Value::Null);
    let draft = with(draft, "require_changed", serde_json::Value::Null);
    let draft = with(
        draft,
        "rubric",
        "Explain why a constant has its value.".into(),
    );
    let draft = with(draft, "files", serde_json::json!(["**/*.rs"]));
    let draft = with(
        draft,
        "bad",
        serde_json::json!({"name": "bad.rs", "content": "const N: u8 = 9;\n"}),
    );
    with(
        draft,
        "fixed",
        serde_json::json!({"name": "fixed.rs", "content": "// One per core.\nconst N: u8 = 9;\n"}),
    )
}

#[test]
fn a_judge_draft_writes_a_rule_that_needs_a_model() {
    let answer = verdict::parse_answer(&answer(&judge_draft().to_string())).unwrap();
    let dir = TempDir::new().unwrap();
    let written = answer.draft.unwrap().write(dir.path()).unwrap();
    let rule = rule::load_rule(&written).unwrap();
    assert_eq!(
        rule.check,
        Check::Judge {
            rubric: "Explain why a constant has its value.".into(),
            files: vec!["**/*.rs".into()],
        }
    );
    let text = std::fs::read_to_string(written.join("rule.toml")).unwrap();
    assert!(
        text.contains("[needs]") && text.contains("model = \"claude-p\""),
        "{text}"
    );
}

#[test]
fn judge_keys_belong_to_judge_drafts_only() {
    let no_rubric = with(judge_draft(), "rubric", serde_json::Value::Null);
    let no_files = with(judge_draft(), "files", serde_json::Value::Null);
    let rubric_on_diff = with(diff_draft(), "rubric", "Explain it.".into());
    for draft in [no_rubric, no_files, rubric_on_diff] {
        assert!(
            verdict::parse_answer(&answer(&draft.to_string())).is_err(),
            "{draft}"
        );
    }
}
