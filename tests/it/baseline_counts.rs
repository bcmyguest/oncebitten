use crate::support;

use std::fs;
use std::process::Output;

use oncebitten::{baseline, proof};
use serde_json::json;
use support::{both, code, stderr, stdout, Repo};

const RULE: &str = "py-utcnow";
const CALL: &str = "datetime.datetime.utcnow()";
const HEAD: &str = "import datetime\n";
const FILE: &str = "src/app.py";
const REFUSED_TWO: &str = "(2 identical matches in this file; the baseline allows 1)";

fn ok(repo: &Repo, args: &[&str]) {
    let output = repo.run(args, &[]);
    assert_eq!(code(&output), 0, "{args:?}: {}", both(&output));
}

/// Branch `main` holds a proven, active rule and `FILE` with `source`.
fn repo_with(source: &str) -> Repo {
    let repo = Repo::new();
    repo.add_example(RULE, "active");
    ok(&repo, &["replay", RULE]);
    ok(&repo, &["rules", "sync"]);
    repo.write(FILE, source);
    repo.commit_all("base");
    repo
}

/// Baselines what `main` holds and pushes it to a new bare remote, then checks out `feature`.
fn pushed(repo: &Repo, baseline: impl Fn(&Repo)) {
    baseline(repo);
    repo.commit_all("baseline");
    push_main(repo);
    repo.git(&["checkout", "-q", "-b", "feature", "--track", "origin/main"]);
}

fn push_main(repo: &Repo) {
    repo.git(&["init", "-q", "--bare", "../remote.git"]);
    repo.git(&["remote", "add", "origin", "../remote.git"]);
    repo.git(&["push", "-q", "-u", "origin", "main"]);
}

fn counted(repo: &Repo) {
    ok(repo, &["baseline", "update", "--yes"]);
}

/// The file oncebitten 0.9.0 writes: one entry per distinct match, no count.
fn uncounted(repo: &Repo) {
    let text = json!({ "entries": [{
        "rule": RULE,
        "path": FILE,
        "sha256": proof::text_sha256(CALL),
    }]});
    repo.write(".oncebitten/baseline.json", &format!("{text:#}\n"));
}

fn pre_push(repo: &Repo) -> Output {
    repo.run(&["gate", "pre-push"], &[])
}

fn pr(repo: &Repo) -> Output {
    repo.run(&["gate", "pr", "--base", "main"], &[])
}

fn hook(repo: &Repo) -> String {
    let payload = json!({
        "session_id": "s1",
        "hook_event_name": "PostToolUse",
        "cwd": repo.project(),
        "tool_name": "Write",
        "tool_input": {"file_path": repo.project().join(FILE), "content": ""},
        "tool_response": {"success": true},
    });
    let args = ["post-edit", "--host", "claude"];
    let output = repo.run_with_stdin(&args, &[], &payload.to_string());
    assert_eq!(code(&output), 0, "{}", both(&output));
    stdout(&output)
}

/// Writes `source`, expects the hook silent, commits it and expects both gates to pass.
fn allowed(repo: &Repo, source: &str) {
    repo.write(FILE, source);
    assert_eq!(hook(repo), "", "{source}");
    repo.commit_all("change");
    for output in [pre_push(repo), pr(repo)] {
        assert_eq!(code(&output), 0, "{source}\n{}", both(&output));
    }
}

/// Writes `source`, expects the hook and both gates to report exactly `lines` with `note`.
fn refused(repo: &Repo, source: &str, lines: &[usize], note: &str) {
    repo.write(FILE, source);
    let told = hook(repo);
    repo.commit_all("change");
    let mut reports = vec![told];
    for output in [pre_push(repo), pr(repo)] {
        assert_eq!(code(&output), 1, "{source}\n{}", both(&output));
        reports.push(stdout(&output));
    }
    for report in reports {
        assert_eq!(report.matches(note).count(), lines.len(), "{report}");
        for line in lines {
            assert!(report.contains(&format!("{FILE}:{line}:")), "{report}");
        }
    }
}

#[test]
fn a_second_identical_match_is_refused_at_its_line() {
    for baseline in [counted, uncounted] {
        let repo = repo_with(&format!("{HEAD}a = {CALL}\n"));
        pushed(&repo, baseline);

        refused(
            &repo,
            &format!("{HEAD}a = {CALL}\nb = {CALL}\n"),
            &[3],
            REFUSED_TWO,
        );
        // Above the old one, which moves down.
        repo.git(&["reset", "-q", "--hard", "main"]);
        refused(
            &repo,
            &format!("{HEAD}b = {CALL}\na = {CALL}\n"),
            &[2],
            REFUSED_TWO,
        );
    }
}

#[test]
fn every_match_is_listed_when_the_new_one_shares_a_line() {
    let repo = repo_with(&format!("{HEAD}a = {CALL}\n"));
    pushed(&repo, counted);

    refused(
        &repo,
        &format!("{HEAD}a = [{CALL}, {CALL}]\n"),
        &[2, 2],
        REFUSED_TWO,
    );
}

#[test]
fn moving_reindenting_reordering_and_removing_old_matches_pass() {
    for baseline in [counted, uncounted] {
        let repo = repo_with(&format!("{HEAD}a = {CALL}\nb = {CALL}\n"));
        pushed(&repo, baseline);

        for source in [
            format!("{HEAD}x = 1\ny = 2\na = {CALL}\nb = {CALL}\n"),
            format!("{HEAD}if True:\n    a = {CALL}\nb = {CALL}\n"),
            format!("{HEAD}b = {CALL}\nx = 1\na = {CALL}\n"),
            format!("{HEAD}b = {CALL}\n"),
            // One removed, one added back elsewhere.
            format!("{HEAD}b = {CALL}\nx = 1\n\n\ndef f():\n    return {CALL}\n"),
        ] {
            allowed(&repo, &source);
        }
        refused(
            &repo,
            &format!("{HEAD}a = {CALL}\nb = {CALL}\nc = {CALL}\n"),
            &[4],
            "(3 identical matches in this file; the baseline allows 2)",
        );
    }
}

#[test]
fn reindenting_a_match_of_several_lines_passes_and_a_copy_does_not() {
    let repo = Repo::new();
    repo.add_example("py-no-print", "active");
    let call = |pad: &str| format!("{pad}print(\n{pad}    1,\n{pad})\n");
    repo.write(FILE, &call(""));
    repo.commit_all("base");
    pushed(&repo, counted);

    repo.write(FILE, &format!("if True:\n{}", call("    ")));
    assert_eq!(hook(&repo), "");
    repo.commit_all("reindent");
    let moved = pre_push(&repo);
    repo.git(&["push", "-q", "origin", "feature:main"]);
    repo.write(FILE, &format!("if True:\n{}x = 1\n", call("    ")));
    assert_eq!(hook(&repo), "");
    repo.commit_all("unrelated");
    let later = pre_push(&repo);
    repo.write(FILE, &format!("if True:\n{}{}", call("    "), call("")));
    repo.commit_all("copy");
    let copied = pre_push(&repo);

    assert_eq!(code(&moved), 0, "{}", both(&moved));
    assert_eq!(code(&later), 0, "{}", both(&later));
    assert_eq!(code(&copied), 1, "{}", both(&copied));
    assert!(
        stdout(&copied).contains(&format!("{FILE}:5:")),
        "{}",
        both(&copied)
    );
}

/// An entry of 0.9.0 holds the hash of the old indentation, which `main` no longer has.
#[test]
fn an_old_entry_covers_a_reindented_match_after_the_merge() {
    let call = |pad: &str| format!("{pad}print(\n{pad}    1,\n{pad})\n");
    let repo = Repo::new();
    repo.add_example("py-no-print", "active");
    ok(&repo, &["replay", "py-no-print"]);
    ok(&repo, &["rules", "sync"]);
    repo.write(FILE, &call(""));
    pushed(&repo, |repo| {
        let text = json!({ "entries": [{
            "rule": "py-no-print",
            "path": FILE,
            "sha256": proof::text_sha256(call("").trim_end()),
        }]});
        repo.write(".oncebitten/baseline.json", &text.to_string());
    });
    allowed(&repo, &format!("if True:\n{}", call("    ")));
    repo.git(&["checkout", "-q", "main"]);
    repo.git(&["merge", "-q", "--ff-only", "feature"]);
    repo.git(&["push", "-q", "origin", "main"]);
    repo.git(&["checkout", "-q", "feature"]);

    allowed(&repo, &format!("if True:\n{}x = 1\n", call("    ")));
    refused(
        &repo,
        &format!("if True:\n{}{}", call("    "), call("")),
        &[5],
        REFUSED_TWO,
    );
}

#[test]
fn a_renamed_file_keeps_its_count_in_a_pull_request() {
    let filler = "# a long file\n".repeat(20);
    for baseline in [counted, uncounted] {
        let repo = repo_with(&format!("{HEAD}a = {CALL}\nb = {CALL}\n{filler}"));
        pushed(&repo, baseline);
        repo.git(&["mv", FILE, "src/new.py"]);
        repo.commit_all("rename");
        let renamed = pr(&repo);
        repo.write(
            "src/new.py",
            &format!("{HEAD}a = {CALL}\nb = {CALL}\n{filler}c = {CALL}\n"),
        );
        repo.commit_all("add");
        let added = pr(&repo);

        assert_eq!(code(&renamed), 0, "{}", both(&renamed));
        assert_eq!(code(&added), 1, "{}", both(&added));
        assert_eq!(
            stdout(&added).matches("src/new.py:").count(),
            1,
            "{}",
            both(&added)
        );
        assert!(
            stdout(&added).contains("src/new.py:24:"),
            "{}",
            both(&added)
        );
    }
}

/// No remote holds a commit yet, so nothing but the baseline's own commit says what is old.
#[test]
fn an_old_baseline_passes_its_own_matches_on_a_first_push() {
    let repo = repo_with(&format!("{HEAD}a = {CALL}\nb = {CALL}\n"));
    uncounted(&repo);
    repo.commit_all("baseline");

    let old = pre_push(&repo);
    repo.write(FILE, &format!("{HEAD}a = {CALL}\nb = {CALL}\nc = {CALL}\n"));
    repo.commit_all("third");
    let third = pre_push(&repo);

    assert_eq!(code(&old), 0, "{}", both(&old));
    assert_eq!(code(&third), 1, "{}", both(&third));
}

/// 0.9.0 accepted the rule on a branch whose file the remote has never seen.
#[test]
fn an_old_local_baseline_passes_unpushed_matches_once() {
    let repo = Repo::new();
    repo.add_local_example(RULE, "active");
    repo.write("README.md", "x\n");
    repo.commit_all("base");
    push_main(&repo);
    let entry = json!({ "entries": [{
        "rule": format!("local/{RULE}"),
        "path": FILE,
        "sha256": proof::text_sha256(CALL),
    }]});
    repo.write(".oncebitten/baseline.local.json", &entry.to_string());
    repo.write(
        ".oncebitten/.gitignore",
        "rules.local/\nbaseline.local.json\n",
    );
    let written = fs::File::options()
        .write(true)
        .open(repo.project().join(".oncebitten/baseline.local.json"))
        .unwrap();
    let long_ago = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
    written.set_modified(long_ago).unwrap();
    repo.write(FILE, &format!("{HEAD}a = {CALL}\nb = {CALL}\n"));
    repo.commit_all("old hits");

    let first = pre_push(&repo);
    repo.git(&["push", "-q", "origin", "main"]);
    repo.write(FILE, &format!("{HEAD}a = {CALL}\nb = {CALL}\nc = {CALL}\n"));
    repo.commit_all("third");
    let third = pre_push(&repo);

    assert_eq!(code(&first), 0, "{}", both(&first));
    assert!(
        stderr(&first).contains("has no count, so 2 identical matches passed"),
        "{}",
        both(&first)
    );
    assert_eq!(code(&third), 1, "{}", both(&third));
    assert!(stdout(&third).contains(":4:"), "{}", both(&third));
}

/// The remote has the file with one match; the second came before 0.9.0 wrote the entry.
#[test]
fn an_old_local_baseline_covers_what_was_committed_before_it() {
    let repo = Repo::new();
    repo.add_local_example(RULE, "active");
    repo.write(FILE, &format!("{HEAD}a = {CALL}\n"));
    repo.write(
        ".oncebitten/.gitignore",
        "rules.local/\nbaseline.local.json\n",
    );
    repo.commit_all("base");
    push_main(&repo);
    repo.write(FILE, &format!("{HEAD}a = {CALL}\nb = {CALL}\n"));
    repo.commit_all("second");
    let entry = json!({ "entries": [{
        "rule": format!("local/{RULE}"),
        "path": FILE,
        "sha256": proof::text_sha256(CALL),
    }]});
    repo.write(".oncebitten/baseline.local.json", &entry.to_string());

    let output = pre_push(&repo);

    assert_eq!(code(&output), 0, "{}", both(&output));
}

/// Accepting another rule rewrites the file and leaves the old entry in it.
#[test]
fn a_later_baseline_write_does_not_vouch_for_a_match_added_before_it() {
    for (prefix, file) in [("", "baseline.json"), ("local/", "baseline.local.json")] {
        let repo = Repo::new();
        repo.write(
            ".oncebitten/.gitignore",
            "rules.local/\nbaseline.local.json\n",
        );
        if prefix.is_empty() {
            repo.add_example(RULE, "active");
            ok(&repo, &["replay", RULE]);
            ok(&repo, &["rules", "sync"]);
        } else {
            repo.add_local_example(RULE, "active");
        }
        repo.write(FILE, &format!("{HEAD}a = {CALL}\n"));
        let old = json!({ "entries": [{
            "rule": format!("{prefix}{RULE}"),
            "path": FILE,
            "sha256": proof::text_sha256(CALL),
        }]});
        repo.write(&format!(".oncebitten/{file}"), &old.to_string());
        let written = fs::File::options()
            .write(true)
            .open(repo.project().join(".oncebitten").join(file))
            .unwrap();
        let long_ago = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
        written.set_modified(long_ago).unwrap();
        drop(written);
        repo.commit_all("base");
        push_main(&repo);
        repo.git(&["checkout", "-q", "-b", "feature", "--track", "origin/main"]);
        repo.write(FILE, &format!("{HEAD}a = {CALL}\nb = {CALL}\n"));
        repo.commit_all("second");
        let other = baseline::Entry {
            rule: format!("{prefix}other"),
            path: Some("src/other.py".to_owned()),
            sha256: Some(proof::text_sha256("x")),
            count: Some(1),
        };
        baseline::replace_rule(&repo.project(), &format!("{prefix}other"), vec![other]).unwrap();
        repo.git(&["add", "-A"]);
        repo.git(&["commit", "-q", "--allow-empty", "-m", "accept another rule"]);

        let told = hook(&repo);
        let push = pre_push(&repo);

        assert_eq!(code(&push), 1, "{file}: {}", both(&push));
        for report in [told, stdout(&push)] {
            assert!(report.contains(&format!("{FILE}:3:")), "{file}: {report}");
            assert!(report.contains(REFUSED_TWO), "{file}: {report}");
        }
    }
}

/// Git merges two equal edits of one count into one, so the file says 2 for 3 matches.
#[test]
fn branches_that_both_raise_the_count_merge_and_pass() {
    let repo = repo_with(&format!(
        "{HEAD}a = {CALL}\n{}z = 1\n",
        "# far apart\n".repeat(20)
    ));
    pushed(&repo, counted);
    let filler = "# far apart\n".repeat(20);
    repo.write(
        FILE,
        &format!("{HEAD}b = {CALL}\na = {CALL}\n{filler}z = 1\n"),
    );
    counted(&repo);
    repo.commit_all("ours");
    repo.git(&["push", "-q", "-u", "origin", "feature"]);
    repo.git(&["checkout", "-q", "main"]);
    repo.write(
        FILE,
        &format!("{HEAD}a = {CALL}\n{filler}z = 1\nc = {CALL}\n"),
    );
    counted(&repo);
    repo.commit_all("theirs");
    repo.git(&["push", "-q", "origin", "main"]);
    repo.git(&["checkout", "-q", "feature"]);
    repo.git(&["merge", "-q", "--no-edit", "main"]);

    let merged = pre_push(&repo);
    let silent = hook(&repo);
    let text = fs::read_to_string(repo.project().join(FILE)).unwrap();
    repo.write(FILE, &format!("{text}d = {CALL}\n"));
    repo.commit_all("fourth");
    let fourth = pre_push(&repo);

    assert_eq!(code(&merged), 0, "{}", both(&merged));
    assert_eq!(silent, "");
    assert_eq!(code(&fourth), 1, "{}", both(&fourth));
    assert!(
        stdout(&fourth).contains(&format!("{FILE}:26:")),
        "{}",
        both(&fourth)
    );
}

/// The higher of two counts stands, as when both sides of a conflict are kept.
#[test]
fn two_entries_for_one_match_allow_the_higher_count() {
    let repo = repo_with(HEAD);
    let entry = |count: usize| json!({ "rule": RULE, "path": FILE, "sha256": proof::text_sha256(CALL), "count": count });
    pushed(&repo, |repo| {
        let text = json!({ "entries": [entry(1), entry(2)] });
        repo.write(".oncebitten/baseline.json", &text.to_string());
    });

    allowed(&repo, &format!("{HEAD}a = {CALL}\nb = {CALL}\n"));
}

#[test]
fn the_hook_counts_without_any_remote() {
    let repo = repo_with(&format!("{HEAD}a = {CALL}\n"));
    counted(&repo);

    repo.write(FILE, &format!("{HEAD}a = {CALL}\nb = {CALL}\n"));
    let told = hook(&repo);

    assert!(told.contains(&format!("{FILE}:3:")), "{told}");
    assert!(!told.contains(&format!("{FILE}:2:")), "{told}");
}

/// `main` holds `source`, baselined and pushed, and a rule whose matches can differ in text.
fn repo_with_eval(source: &str) -> Repo {
    let repo = Repo::new();
    let dir = ".oncebitten/rules/py-eval";
    repo.write(
        &format!("{dir}/rule.toml"),
        "id = \"py-eval\"\ndescription = \"no eval\"\nmode = \"block\"\nstatus = \"active\"\nengine = \"ast-grep\"\nlanguage = \"python\"\n",
    );
    repo.write(
        &format!("{dir}/check.yml"),
        "id: py-eval\nlanguage: python\nseverity: error\nmessage: no eval\nrule:\n  any:\n    - pattern: eval($$$ARGS)\n    - pattern: each($$$ARGS)\n",
    );
    repo.write(&format!("{dir}/fixtures/bad.py.txt"), "eval(a)\n");
    repo.write(&format!("{dir}/fixtures/fixed.py.txt"), "parse(a)\n");
    repo.write(&format!("{dir}/corpus/clean.py.txt"), "x = 1\n");
    ok(&repo, &["replay", "py-eval"]);
    ok(&repo, &["rules", "sync"]);
    repo.write(FILE, source);
    repo.commit_all("base");
    pushed(&repo, counted);
    repo
}

const EACH: &str = "each(items, [\n    first,\n    'x',\n    last,\n])\n";
const GONE: &str = "not clearly an edit of it";

#[test]
fn an_edit_inside_an_old_match_passes() {
    let source = format!("{HEAD}{EACH}y = 1\nv = eval(text)\n");
    let repo = repo_with_eval(&source);
    for edited in [
        source.replace("'x'", "' '"),
        source.replace("eval(text)", "eval(text.strip())"),
        // Above it, new code; inside it, more code than before.
        format!(
            "a = 1\n{}",
            source.replace("'x'", "'x',\n    b,\n    c,\n    d,\n    e,\n    f,\n    g")
        ),
        // The first line changes too.
        source.replace("each(items", "each(rows"),
        source
            .replace("'x'", "' '")
            .replace("eval(text)", "eval(text, scope)"),
        format!("{HEAD}if True:\n    v = eval(text, scope)\n"),
    ] {
        allowed(&repo, &edited);
        repo.git(&["reset", "-q", "--hard", "main"]);
    }
}

#[test]
fn an_edited_match_stays_known_in_the_next_change() {
    let source = format!("{HEAD}v = eval(text)\n");
    let repo = repo_with_eval(&source);
    let edited = source.replace("text", "text.strip()");
    allowed(&repo, &edited);
    repo.git(&["push", "-q", "origin", "feature", "feature:main"]);
    repo.git(&["checkout", "-q", "main"]);
    repo.git(&["merge", "-q", "--ff-only", "feature"]);
    repo.git(&["checkout", "-q", "feature"]);

    allowed(&repo, &format!("{edited}w = 1\n"));
    refused(
        &repo,
        &format!("{edited}w = 1\nx = eval(text.strip())\n"),
        &[4],
        REFUSED_TWO,
    );
}

#[test]
fn an_edit_and_a_second_match_refuse_the_second() {
    let source = format!("{HEAD}v = eval(text)\ny = 1\n");
    let repo = repo_with_eval(&source);
    for (added, line) in [
        // The old one is edited, another stands in new code.
        (
            format!("{HEAD}v = eval(text, scope)\ny = 1\n\n\ndef f():\n    return eval(other)\n"),
            7,
        ),
        // Both in one block: the closer one is the edit.
        (
            format!("{HEAD}v = eval(text, scope)\nw = eval(raw.body, 1)\ny = 1\n"),
            3,
        ),
        // The old one is unchanged.
        (
            format!("{HEAD}v = eval(text)\ny = 1\nz = eval(text, scope)\n"),
            4,
        ),
    ] {
        refused(&repo, &added, &[line], "src/app.py:");
        repo.git(&["reset", "-q", "--hard", "main"]);
    }
}

#[test]
fn a_match_inside_an_old_one_is_counted_on_its_own() {
    let nested = "each(items, [\n    first,\n    each(rows, [\n        'x',\n        z,\n    ]),\n    last,\n])\n";
    let repo = repo_with_eval(&format!("{HEAD}{nested}"));
    allowed(&repo, &format!("{HEAD}{}", nested.replace("'x'", "' '")));
    repo.git(&["reset", "-q", "--hard", "main"]);
    // An edit of both that also adds a third.
    refused(
        &repo,
        &format!("{HEAD}{}", nested.replace("'x'", "eval(a)")),
        &[5],
        "src/app.py:",
    );
}

#[test]
fn an_old_match_that_goes_does_not_pay_for_one_in_new_code() {
    let source = format!("{HEAD}v = eval(text)\ny = 1\n");
    let repo = repo_with_eval(&source);
    for (moved, line) in [
        (format!("{HEAD}y = 1\n\n\ndef f():\n    return eval(other)\n"), 6),
        (format!("{HEAD}def f(first, second):\n    return [first, eval(second.body or 'none')]\ny = 1\n"), 3),
    ] {
        refused(&repo, &moved, &[line], GONE);
        repo.git(&["reset", "-q", "--hard", "main"]);
    }
    // Into another file, which has no entry.
    repo.write("src/other.py", "v = eval(text, scope)\n");
    repo.write(FILE, &format!("{HEAD}y = 1\n"));
    repo.commit_all("other file");
    assert_eq!(code(&pre_push(&repo)), 1);
    assert_eq!(code(&pr(&repo)), 1);
}

#[test]
fn an_edit_of_a_match_the_baseline_never_held_is_refused() {
    let repo = repo_with_eval(&format!("{HEAD}v = eval(text)\n"));
    // In the base, yet in no entry: somebody pushed past the gate.
    repo.git(&["checkout", "-q", "main"]);
    repo.write(
        FILE,
        &format!("{HEAD}v = eval(text)\ny = 1\nw = eval(raw)\n"),
    );
    repo.commit_all("past the gate");
    repo.git(&["push", "-q", "--no-verify", "origin", "main"]);
    repo.git(&["checkout", "-q", "feature"]);
    repo.git(&["merge", "-q", "--ff-only", "main"]);

    refused(
        &repo,
        &format!("{HEAD}v = eval(text)\ny = 1\nw = eval(raw, 1)\n"),
        &[4],
        "src/app.py:",
    );
}

#[test]
fn an_edit_is_looked_up_in_the_pushed_commit_and_not_on_disk() {
    let source = format!("{HEAD}{EACH}y = 1\n");
    let repo = repo_with_eval(&source);
    repo.write(FILE, &source.replace("'x'", "' '"));
    repo.commit_all("change");
    repo.write(FILE, "nothing = 1\n");
    let output = pre_push(&repo);
    assert_eq!(code(&output), 0, "{}", both(&output));
}
