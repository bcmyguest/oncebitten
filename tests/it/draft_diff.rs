use crate::support;

use std::fs;

use serde_json::json;
use support::{both, code, stderr, stdout, Repo};

const SENTENCE: &str = "Changing src/api/** needs a line in CHANGELOG.md";
const DRAFT: [&str; 9] = [
    "draft",
    "diff",
    SENTENCE,
    "--id",
    "api-changelog",
    "--changed",
    "src/api/**",
    "--needs",
    "CHANGELOG.md",
];

fn api_repo() -> Repo {
    let repo = Repo::new();
    repo.write("CHANGELOG.md", "# Changelog\n");
    repo.write("README.md", "# App\n");
    repo.write("src/api/users.ts", "export {}\n");
    repo.write("src/api/v2/teams.ts", "export {}\n");
    repo.commit_all("app");
    repo
}

/// `draft diff` with `globs` in place of the usual ones.
fn draft(repo: &Repo, globs: &[&str]) -> std::process::Output {
    repo.run(&[&DRAFT[..5], globs].concat(), &[])
}

fn proposal(output: &std::process::Output) -> String {
    let shown = stdout(output);
    let line = shown.lines().find(|line| line.contains(" accept "));
    let line = line.unwrap_or_else(|| panic!("no accept line: {}", both(output)));
    line.split_whitespace().last().unwrap().to_owned()
}

fn file(repo: &Repo, name: &str) -> String {
    let path = repo.local_rule_dir("api-changelog").join(name);
    fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

#[test]
fn a_change_that_needs_another_becomes_a_rule_that_blocks_the_push_after_a_yes() {
    let repo = api_repo();
    let base = repo.git(&["rev-parse", "HEAD"]);
    let drafted = repo.run(&DRAFT, &[]);
    assert_eq!(code(&drafted), 0, "{}", both(&drafted));
    let shown = stdout(&drafted);
    for part in [
        "api-changelog: Changing src/api/** needs a line in CHANGELOG.md",
        "matches: a change to src/api/** without one to CHANGELOG.md",
        "effect: blocks the push, and tells the agent after the edit",
        "bad:\n  src/api/users.ts\nfixed:\n  src/api/users.ts\n  CHANGELOG.md\n",
        "tested: blocks a push that changes src/api/users.ts, lets it through with CHANGELOG.md",
        "also lets through: CHANGELOG.md alone, README.md alone",
        "2 tracked files match src/api/**",
        "any edit of CHANGELOG.md is enough",
        "not active yet",
    ] {
        assert!(shown.contains(part), "{part}: {shown}");
    }
    assert!(file(&repo, "rule.toml").contains("status = \"proposed\""));
    assert_eq!(file(&repo, "corpus/clean-1.diff.txt"), "CHANGELOG.md\n");

    repo.write("src/api/users.ts", "export const a = 1\n");
    repo.commit_all("change the API");
    let push = ["gate", "pre-push", "--base", base.as_str()];
    let waiting = repo.run(&push, &[]);
    assert_eq!(code(&waiting), 0, "{}", both(&waiting));

    let id = proposal(&drafted);
    let secret = repo.ask_to_accept(&id);
    let accepted = repo.run(
        &["proposals", "accept", &id],
        &[("ONCEBITTEN_APPROVAL", &secret)],
    );
    assert_eq!(code(&accepted), 0, "{}", both(&accepted));
    let refused = repo.run(&push, &[]);
    assert_eq!(code(&refused), 1, "{}", both(&refused));
    assert!(
        both(&refused).contains("src/api/users.ts"),
        "{}",
        both(&refused)
    );

    repo.write("CHANGELOG.md", "# Changelog\n- a\n");
    repo.commit_all("say so");
    let allowed = repo.run(&push, &[]);
    assert_eq!(code(&allowed), 0, "{}", both(&allowed));
}

#[test]
fn a_directory_or_a_path_with_brackets_is_taken_as_it_is() {
    let repo = api_repo();
    repo.write("app/[id]/page.tsx", "export {}\n");
    repo.write("app/i/page.tsx", "export {}\n");
    repo.commit_all("pages");
    let drafted = draft(
        &repo,
        &[
            "--changed",
            "./src/api/",
            "--changed",
            "app/[id]",
            "--needs",
            "CHANGELOG.md",
        ],
    );
    assert_eq!(code(&drafted), 0, "{}", both(&drafted));
    let shown = stdout(&drafted);
    assert!(
        shown.contains("2 tracked files match src/api/**"),
        "{shown}"
    );
    assert!(shown.contains("1 tracked file matches app/"), "{shown}");
}

#[test]
fn a_path_that_no_file_has_is_named() {
    let repo = api_repo();
    let drafted = draft(
        &repo,
        &["--changed", "lib/*.{ts,js}", "--needs", "CHANGLOG.md"],
    );
    assert_eq!(code(&drafted), 0, "{}", both(&drafted));
    let shown = stdout(&drafted);
    assert!(shown.contains("bad:\n  lib/example.ts\n"), "{shown}");
    let slash = draft(&repo, &["--changed", "server//", "--needs", "CHANGELOG.md"]);
    assert!(
        stdout(&slash).contains("no tracked file matches server/** now"),
        "{}",
        both(&slash)
    );
    for glob in ["lib/*.{ts,js}", "CHANGLOG.md"] {
        let line = format!("no tracked file matches {glob} now; check the path");
        assert!(shown.contains(&line), "{line}: {shown}");
    }
}

#[test]
fn a_rule_that_could_never_block_or_never_pass_is_refused() {
    let repo = api_repo();
    for (globs, why) in [
        (
            ["--changed", "src/api/**", "--needs", "**"],
            "could never block",
        ),
        (
            ["--changed", "src/{api", "--needs", "CHANGELOG.md"],
            "src/{api",
        ),
        (
            ["--changed", "/src/api/**", "--needs", "CHANGELOG.md"],
            "from the repository root",
        ),
        (
            ["--changed", "src/api/**", "--needs", "../CHANGELOG.md"],
            "from the repository root",
        ),
    ] {
        let refused = draft(&repo, &globs);
        assert_eq!(code(&refused), 2, "{}", both(&refused));
        assert!(stderr(&refused).contains(why), "{why}: {}", both(&refused));
    }
    assert!(!repo.local_rule_dir("api-changelog").exists());
}

#[test]
fn a_changed_rule_is_compared_with_the_old_one() {
    let repo = api_repo();
    let drafted = repo.run(&DRAFT, &[]);
    let id = proposal(&drafted);
    let secret = repo.ask_to_accept(&id);
    let accepted = repo.run(
        &["proposals", "accept", &id],
        &[("ONCEBITTEN_APPROVAL", &secret)],
    );
    assert_eq!(code(&accepted), 0, "{}", both(&accepted));
    let replace = |changed: &str| {
        let sentence = "Changing the API needs a line in CHANGELOG.md";
        let args = ["draft", "diff", sentence, "--changed", changed, "--needs"];
        let more = ["CHANGELOG.md", "--replaces", "api-changelog"];
        let output = repo.run(&[&args[..], &more[..]].concat(), &[]);
        assert_eq!(code(&output), 0, "{}", both(&output));
        stdout(&output)
    };
    assert!(replace("src/**").contains("finds the old bad example too"));
    assert!(replace("src/api/v2/**").contains("WEAKER"));
}

#[test]
fn a_prompt_about_two_files_names_all_three_drafts() {
    let repo = api_repo();
    let context = |prompt: &str| {
        let payload = json!({
            "session_id": "s",
            "cwd": repo.project(),
            "permission_mode": "default",
            "hook_event_name": "UserPromptSubmit",
            "prompt": prompt,
        });
        let output = repo.run_with_stdin(&["steer", "--host", "claude"], &[], &payload.to_string());
        assert_eq!(code(&output), 0, "{}", both(&output));
        stdout(&output)
    };
    for prompt in [
        "Always update History.md when index.js changes. Make that block my push.",
        "Changing src/api/** needs a line in CHANGELOG.md",
        "When index.js changes, History.md must change too",
        "Every change to src/api needs a changelog entry.",
        "If you change the schema, you must update docs/schema.md",
    ] {
        let told = context(prompt);
        for kind in ["draft command", "draft code", "draft diff"] {
            assert!(told.contains(kind), "{prompt}: {told}");
        }
    }
    for prompt in [
        "Why does changing the schema need a migration?",
        "The test fails when index.js changes",
        "Change src/api so that it needs no token",
        "If the schema changes, does the client need a rebuild?",
        "The docs say \"Changing the API needs a review.\" Explain that",
        "Changing the port needs a restart for now",
        "Changing this function needs care.",
        "Changing the sort needs linear time.",
        "When I change the tab, the list must stay",
    ] {
        assert_eq!(context(prompt), "", "{prompt}");
    }
}

#[test]
fn the_skill_and_the_summary_for_agents_name_all_three_drafts() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    for name in ["packaging/claude/skills/new-rule/SKILL.md", "llms.txt"] {
        let text = fs::read_to_string(root.join(name)).unwrap();
        for kind in ["draft command", "draft code", "draft diff"] {
            assert!(
                text.contains(&format!("oncebitten {kind}")),
                "{name}: {kind}"
            );
        }
    }
}
