//! `oncebitten-ignore <rule>: <reason>` in a comment.

use std::process::Output;

use crate::support;

use oncebitten::ignores::{read, Comment};
use serde_json::{json, Value};
use support::{both, code, stderr, stdout, Repo};

/// The first and last covered line, and the rule and reason or the refusal.
type Row = (usize, usize, Result<(String, String), String>);

const BAD: &str = "import datetime\nstamp = datetime.datetime.utcnow()\n";
const IGNORED: &str =
    "import datetime\n# oncebitten-ignore py-utcnow: the old API wants naive times\nstamp = datetime.datetime.utcnow()\n";
const WARNING: &str =
    "warning: py-utcnow is ignored in code at 1 place, so what it finds there does not count:";
const PLACE: &str = "src/app.py:2: the old API wants naive times";
const EXCEPTION: &str = "[[exception]]\nrule = \"py-utcnow\"\npaths = [\"src/**\"]\nreason = \"legacy\"\nexpires = \"2999-01-01\"\n";
const RUST_RULE: &str = "id = \"rs-no-unwrap\"\ndescription = \"d\"\nmode = \"block\"\nstatus = \"active\"\nengine = \"ast-grep\"\nlanguage = \"rust\"\n";
const RUST_CHECK: &str = "id: rs-no-unwrap\nlanguage: rust\nseverity: error\nmessage: no unwrap\nrule:\n  pattern: $E.unwrap()\n";

fn ok(repo: &Repo, args: &[&str]) {
    let output = repo.run(args, &[]);
    assert_eq!(code(&output), 0, "{args:?}: {}", both(&output));
}

/// `main` holds proven, active rules; `feature` is checked out.
fn ruled(ids: &[&str]) -> Repo {
    let repo = Repo::new();
    for id in ids {
        repo.add_example(id, "active");
        ok(&repo, &["replay", id]);
    }
    ok(&repo, &["rules", "sync"]);
    repo.write("src/app.py", "x = 1\n");
    repo.commit_all("base");
    repo.git(&["checkout", "-q", "-b", "feature"]);
    repo
}

fn check(repo: &Repo) -> Output {
    repo.run(&["check", "--base", "main"], &[])
}

fn check_of(file: &str, text: &str, ids: &[&str]) -> Output {
    let repo = ruled(ids);
    repo.write(file, text);
    check(&repo)
}

#[track_caller]
fn passes(output: &Output, wanted: &[&str]) {
    assert_eq!(code(output), 0, "{}", both(output));
    says(output, wanted);
}

#[track_caller]
fn fails(output: &Output, wanted: &[&str]) {
    assert_eq!(code(output), 1, "{}", both(output));
    says(output, wanted);
}

#[track_caller]
fn says(output: &Output, wanted: &[&str]) {
    for wanted in wanted {
        assert!(both(output).contains(wanted), "{wanted}\n{}", both(output));
    }
}

#[track_caller]
fn silent(output: &Output, unwanted: &str) {
    assert!(!both(output).contains(unwanted), "{}", both(output));
}

fn comments(rel: &str, source: &str) -> Vec<Row> {
    let row = |Comment {
                   covers, written, ..
               }: Comment| (*covers.start(), *covers.end(), written);
    read(rel, source).into_iter().map(row).collect()
}

fn named(rule: &str, reason: &str) -> Result<(String, String), String> {
    Ok((rule.to_owned(), reason.to_owned()))
}

#[test]
fn every_comment_style_of_the_checked_languages_counts() {
    let above = |rel: &str, text: &str| {
        assert_eq!(comments(rel, text), [(2, 2, named("a-b", "why"))], "{text}");
    };
    above("a.py", "# oncebitten-ignore a-b: why\nx()\n");
    above("a.py", "#oncebitten-ignore a-b: why\r\nx()\r\n");
    for rel in ["a.rs", "a.js", "a.jsx", "a.ts", "a.tsx"] {
        above(rel, "// oncebitten-ignore a-b: why\nx();\n");
        above(rel, "/* oncebitten-ignore a-b: why */\nx();\n");
    }
    for rel in ["a.jsx", "a.tsx"] {
        let jsx = "const a = <p>\n  {/* oncebitten-ignore a-b: why */}\n  {x()}\n</p>;\n";
        assert_eq!(comments(rel, jsx), [(3, 3, named("a-b", "why"))]);
    }
    let long = "/*\n * oncebitten-ignore a-b: first\n * second\n */\nx();\n";
    assert_eq!(comments("a.ts", long), []);
    let long = "/* oncebitten-ignore a-b: first\n * second\n */\nx();\n";
    assert_eq!(
        comments("a.ts", long),
        [(4, 4, named("a-b", "first second"))]
    );
}

#[test]
fn it_covers_its_own_line_or_the_next_line_of_code() {
    let covers = |rel: &str, text: &str| -> Vec<(usize, usize)> {
        let rows = comments(rel, text).into_iter();
        rows.map(|(start, end, _)| (start, end)).collect()
    };
    assert_eq!(
        covers("a.py", "x()  # oncebitten-ignore a: why\ny()\n"),
        [(1, 1)]
    );
    let stacked = "# oncebitten-ignore a: why\n# oncebitten-ignore b: why\n# prose\nx()\ny()\n";
    assert_eq!(covers("a.py", stacked), [(2, 4), (3, 4)]);
    assert_eq!(
        covers("a.py", "# oncebitten-ignore a: why\n\nx()\n"),
        [(2, 2)]
    );
    assert_eq!(
        covers("a.js", "/* oncebitten-ignore a: why\n */ x();\n"),
        [(2, 2)]
    );
    assert_eq!(covers("a.py", "# oncebitten-ignore a: why"), [(2, 2)]);
}

#[test]
fn text_that_only_mentions_the_comment_is_not_one() {
    for (rel, text) in [
        ("a.py", "x = '# oncebitten-ignore a: why'\n"),
        ("a.py", "\"\"\"Doc.\n\n# oncebitten-ignore a: why\n\"\"\"\n"),
        ("a.py", "# write `oncebitten-ignore a: why` above it\n"),
        ("a.py", "# # oncebitten-ignore a: why\n"),
        ("a.py", "# oncebitten-ignored a: why\n"),
        ("a.rs", "/// oncebitten-ignore a: why\nfn f() {}\n"),
        ("a.rs", "//! oncebitten-ignore a: why\n"),
        (
            "a.rs",
            "const X: &str = r#\"\n// oncebitten-ignore a: why\n\"#;\n",
        ),
        ("a.ts", "/** oncebitten-ignore a: why */\nf();\n"),
        ("a.ts", "const x = `\n// oncebitten-ignore a: why\n`;\n"),
        ("a.tsx", "const a = <p>// oncebitten-ignore a: why</p>;\n"),
        ("a.md", "# oncebitten-ignore a: why\n"),
    ] {
        assert_eq!(comments(rel, text), [], "{text}");
    }
}

#[test]
fn a_comment_must_name_one_rule_and_give_a_reason() {
    for (text, wanted) in [
        ("# oncebitten-ignore a", "gives no reason"),
        ("# oncebitten-ignore a:", "gives no reason"),
        ("# oncebitten-ignore a: ...", "gives no reason"),
        ("# oncebitten-ignore", "does not name one rule"),
        ("# oncebitten-ignore: why", "does not name one rule"),
        ("# oncebitten-ignore a, b: why", "does not name one rule"),
        ("# oncebitten-ignore a b: why", "does not name one rule"),
        ("# oncebitten-ignore *: why", "does not name one rule"),
        (
            "# oncebitten-ignore a because why",
            "does not name one rule",
        ),
    ] {
        let found = comments("a.py", text);
        let why = found[0].2.as_ref().unwrap_err();
        assert!(why.contains(wanted), "{text}: {why}");
        assert!(why.contains("write `oncebitten-ignore <rule>: <reason>`"));
    }
    let sourced = comments("a.py", "# oncebitten-ignore team/a: see: b");
    assert_eq!(sourced[0].2, named("team/a", "see: b"));
}

#[test]
fn check_passes_and_warns_with_the_rule_place_and_reason() {
    let output = check_of("src/app.py", IGNORED, &["py-utcnow"]);
    passes(&output, &[WARNING, PLACE]);
    assert!(stderr(&output).contains(PLACE), "{}", both(&output));
}

#[test]
fn it_hides_the_named_rule_at_that_place_only() {
    let text = format!("{IGNORED}later = datetime.datetime.utcnow()\n");
    let output = check_of("src/app.py", &text, &["py-utcnow"]);
    fails(&output, &["py-utcnow: src/app.py:4:", PLACE]);
    silent(&output, "src/app.py:3:");

    let text = "import datetime\nprint(datetime.datetime.utcnow())  # oncebitten-ignore py-utcnow: old API\n";
    let output = check_of("src/app.py", text, &["py-utcnow", "py-no-print"]);
    fails(
        &output,
        &["py-no-print: src/app.py:2:", "src/app.py:2: old API"],
    );
}

#[test]
fn typescript_and_rust_rules_can_be_ignored() {
    let text = "// oncebitten-ignore ts-no-as-any: untyped library\nconst a = b as any;\n";
    passes(
        &check_of("src/a.ts", text, &["ts-no-as-any"]),
        &["src/a.ts:1: untyped library"],
    );
    let repo = Repo::new();
    let dir = ".oncebitten/rules/rs-no-unwrap";
    repo.write(&format!("{dir}/rule.toml"), RUST_RULE);
    repo.write(&format!("{dir}/check.yml"), RUST_CHECK);
    repo.write(&format!("{dir}/fixtures/bad.rs.txt"), "x\n");
    repo.write(&format!("{dir}/fixtures/fixed.rs.txt"), "x\n");
    repo.commit_all("base");
    repo.git(&["checkout", "-q", "-b", "feature"]);
    let text = "fn main() {\n    a().unwrap(); // oncebitten-ignore rs-no-unwrap: a demo\n}\n";
    repo.write("src/a.rs", text);
    passes(&check(&repo), &["src/a.rs:2: a demo"]);
}

#[test]
fn a_comment_that_does_not_count_says_why_and_hides_nothing() {
    for (comment, wanted) in [
        ("oncebitten-ignore py-utcnow", "it gives no reason"),
        (
            "oncebitten-ignore py-utcnw: old API",
            "no rule here is named py-utcnw",
        ),
        (
            "oncebitten-ignore everywhere/x: old API",
            "everywhere/x judges what the agent does",
        ),
    ] {
        let text = BAD.replace("stamp", &format!("# {comment}\nstamp"));
        let output = check_of("src/app.py", &text, &["py-utcnow"]);
        let warning =
            format!("warning: src/app.py:2: this oncebitten-ignore does not count: {wanted}");
        fails(&output, &["py-utcnow: src/app.py:3:", &warning]);
        silent(&output, "is ignored in code");
    }
}

#[test]
fn rules_without_a_line_cannot_be_ignored_in_code() {
    let repo = Repo::new();
    repo.add_example("py-utcnow", "proposed");
    repo.add_example("no-sudo", "active");
    repo.add_rule(
        "lint",
        "id = \"lint\"\ndescription = \"d\"\nmode = \"block\"\nstatus = \"active\"\nengine = \"native\"\ncommand = [\"git\", \"--version\"]\nfired_exit_codes = [1]\n",
    );
    repo.add_rule(
        "docs",
        "id = \"docs\"\ndescription = \"d\"\nmode = \"block\"\nstatus = \"active\"\nengine = \"diff\"\nwhen_changed = [\"api/**\"]\nrequire_changed = [\"docs/**\"]\n",
    );
    repo.write("README.md", "x\n");
    repo.commit_all("base");
    let names = ["no-sudo", "lint", "docs", "py-utcnow"];
    let lines = names.map(|name| format!("# oncebitten-ignore {name}: why\n"));
    repo.write("a.py", &lines.concat());

    passes(
        &check(&repo),
        &[
            "a.py:1: this oncebitten-ignore does not count: no-sudo judges what the agent does, not code",
            "a.py:2: this oncebitten-ignore does not count: lint runs another tool and names no line",
            "a.py:3: this oncebitten-ignore does not count: docs judges which files change together",
            "a.py:4: this oncebitten-ignore does not count: py-utcnow is only proposed",
        ],
    );
}

#[test]
fn a_comment_that_hides_nothing_is_reported() {
    let text = "# oncebitten-ignore py-utcnow: old API\nx = 1\n";
    let output = check_of("src/app.py", text, &["py-utcnow"]);
    passes(
        &output,
        &["warning: py-utcnow finds nothing at 1 place where a comment ignores it; remove the comment:", "src/app.py:1"],
    );
    silent(&output, "is ignored in code");
}

#[test]
fn warnings_are_grouped_per_rule_with_a_count() {
    let repo = ruled(&["py-utcnow", "py-no-print"]);
    repo.write("src/app.py", IGNORED);
    repo.write(
        "src/b.py",
        "import datetime\n# oncebitten-ignore py-utcnow: both\na = [datetime.datetime.utcnow(), datetime.datetime.utcnow()]\nprint(a)  # oncebitten-ignore py-no-print: a tool\n",
    );
    let output = check(&repo);
    passes(
        &output,
        &[
            "py-utcnow is ignored in code at 2 places",
            "py-no-print is ignored in code at 1 place,",
            "src/b.py:2: both (2 findings)",
        ],
    );
    assert_eq!(stderr(&output).matches("py-utcnow is ignored").count(), 1);
}

#[test]
fn a_reason_cannot_drive_the_terminal() {
    let text = IGNORED.replace("the old API", "\u{1b}[2J old API");
    let output = check_of("src/app.py", &text, &["py-utcnow"]);
    passes(&output, &["old API"]);
    silent(&output, "\u{1b}");
}

#[test]
fn every_gate_stage_passes_and_warns() {
    let repo = ruled(&["py-utcnow"]);
    repo.write("src/app.py", IGNORED);
    repo.git(&["add", "-A"]);
    passes(
        &repo.run(&["gate", "pre-commit", "--base", "main"], &[]),
        &[WARNING, PLACE],
    );
    repo.commit_all("ignore in the same pull request");
    for stage in ["pre-push", "pr"] {
        passes(
            &repo.run(&["gate", stage, "--base", "main"], &[]),
            &[WARNING, PLACE],
        );
    }
}

#[test]
fn pre_push_reads_the_comments_of_the_pushed_commit() {
    let repo = ruled(&["py-utcnow"]);
    repo.write("src/app.py", BAD);
    repo.commit_all("bad");
    repo.write("src/app.py", IGNORED);
    let output = repo.run(&["gate", "pre-push", "--base", "main"], &[]);
    fails(
        &output,
        &[
            "py-utcnow: src/app.py:2:",
            "a comment `oncebitten-ignore py-utcnow: <why>` on that line or the line above",
            "oncebitten exception add py-utcnow",
        ],
    );
    silent(&output, "is ignored in code");
}

#[test]
fn an_ignored_match_does_not_make_the_folder_look_fixed() {
    let repo = ruled(&["py-utcnow"]);
    let text = format!("{IGNORED}later = datetime.datetime.utcnow()\n");
    repo.write("src/app.py", &text);
    repo.commit_all("one ignored, one not");
    let output = repo.run(&["gate", "pre-push", "--base", "main"], &[]);
    fails(&output, &["py-utcnow: src/app.py:4:"]);
    silent(&output, "is fixed in");
}

#[test]
fn a_rule_the_pull_request_adds_is_a_known_name() {
    let repo = ruled(&["py-utcnow"]);
    repo.add_example("py-no-print", "active");
    ok(&repo, &["replay", "py-no-print"]);
    ok(&repo, &["rules", "sync"]);
    repo.write(
        "src/app.py",
        "print(1)  # oncebitten-ignore py-no-print: a tool\n",
    );
    repo.git(&["add", "-A"]);
    let staged = repo.run(&["gate", "pre-commit", "--base", "main"], &[]);
    passes(&staged, &[]);
    silent(&staged, "does not count");
    repo.commit_all("rule and code");
    let output = repo.run(&["gate", "pr", "--base", "main"], &[]);
    passes(&output, &[]);
    silent(&output, "does not count");
}

#[test]
fn an_ignored_old_match_makes_no_room_for_a_new_one() {
    let repo = ruled(&["py-utcnow"]);
    repo.git(&["checkout", "-q", "main"]);
    repo.write("src/app.py", BAD);
    let accepted = repo.run_with_yes(&["baseline", "update"]);
    assert_eq!(code(&accepted), 0, "{}", both(&accepted));
    repo.commit_all("old violation");
    repo.git(&["checkout", "-q", "feature"]);
    repo.git(&["merge", "-q", "main"]);
    let new = "import datetime\nnew = datetime.datetime.utcnow()\n# oncebitten-ignore py-utcnow: old API\nstamp = datetime.datetime.utcnow()\n";
    repo.write("src/app.py", new);
    repo.commit_all("new violation");
    for stage in ["pre-push", "pr"] {
        fails(
            &repo.run(&["gate", stage, "--base", "main"], &[]),
            &["py-utcnow: src/app.py:2:"],
        );
    }
}

#[test]
fn baseline_update_leaves_ignored_findings_out() {
    let repo = Repo::new();
    repo.add_example("py-utcnow", "active");
    repo.write("src/app.py", IGNORED);
    repo.commit_all("base");
    ok(&repo, &["baseline", "update"]);
    let file = repo.project().join(".oncebitten/baseline.json");
    let written = std::fs::read_to_string(file).unwrap_or_default();
    assert!(!written.contains("py-utcnow"), "{written}");
}

#[test]
fn an_exception_and_a_comment_both_report() {
    let repo = ruled(&["py-utcnow"]);
    repo.write(".oncebitten/exceptions.toml", EXCEPTION);
    repo.write("src/app.py", IGNORED);
    passes(&check(&repo), &[WARNING, PLACE]);
}

#[test]
fn json_and_sarif_carry_the_warning_and_the_count() {
    let repo = ruled(&["py-utcnow"]);
    repo.write("src/app.py", IGNORED);
    repo.commit_all("ignored");
    let report = |format: &str| -> Value {
        let args = ["gate", "pr", "--base", "main", "--format", format];
        let output = repo.run(&args, &[]);
        assert_eq!(code(&output), 0, "{}", both(&output));
        serde_json::from_str(&stdout(&output)).unwrap()
    };
    let json = report("json");
    assert_eq!(json["ignored"], 1);
    assert_eq!(json["rules"][0]["outcome"], "clean");
    let warnings = json["warnings"].to_string();
    assert!(warnings.contains(PLACE), "{warnings}");
    let run = &report("sarif")["runs"][0];
    assert_eq!(run["properties"]["ignored"], 1);
    let notes = run["invocations"][0]["toolExecutionNotifications"].to_string();
    assert!(notes.contains(PLACE), "{notes}");
}

fn edited(repo: &Repo, host: &str) -> String {
    let file = repo.project().join("src/app.py");
    let payload = json!({
        "session_id": "s1",
        "hook_event_name": "PostToolUse",
        "cwd": repo.project(),
        "tool_name": "Write",
        "tool_input": {"file_path": file, "content": ""},
        "tool_response": {"success": true},
    });
    let output = repo.run_with_stdin(&["post-edit", "--host", host], &[], &payload.to_string());
    assert_eq!(code(&output), 0, "{}", both(&output));
    stdout(&output)
}

#[test]
fn the_edit_feedback_warns_without_blocking() {
    let repo = ruled(&["py-utcnow"]);
    repo.write("src/app.py", IGNORED);
    let answer: Value = serde_json::from_str(&edited(&repo, "claude")).unwrap();
    assert!(answer.get("decision").is_none(), "{answer}");
    let context = answer["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap();
    assert!(context.contains(PLACE), "{context}");
}

#[test]
fn the_edit_feedback_on_a_finding_names_the_comment() {
    let repo = ruled(&["py-utcnow"]);
    repo.write("src/app.py", BAD);
    let answer: Value = serde_json::from_str(&edited(&repo, "claude")).unwrap();
    assert_eq!(answer["decision"], "block");
    let reason = answer["reason"].as_str().unwrap();
    assert!(
        reason.contains("`oncebitten-ignore <rule>: <reason>`"),
        "{reason}"
    );
}

#[test]
fn the_editor_shows_the_warning_on_the_comment() {
    let repo = ruled(&["py-utcnow"]);
    let vars = [
        ("HOME", repo.root.path().join("home")),
        ("XDG_CONFIG_HOME", repo.root.path().join("xdg-config")),
        ("XDG_DATA_HOME", repo.root.path().join("data")),
    ]
    .map(|(name, path)| (name.to_owned(), path.to_string_lossy().into_owned()));
    let root = dunce::canonicalize(repo.project()).unwrap();
    let shown =
        oncebitten::lsp::diagnostics(&vars.into(), &root.join("src/app.py"), IGNORED).unwrap();
    assert_eq!(shown.len(), 1, "{shown:?}");
    assert_eq!(shown[0].range.start.line, 1);
    assert!(shown[0].message.contains(PLACE), "{shown:?}");
}
