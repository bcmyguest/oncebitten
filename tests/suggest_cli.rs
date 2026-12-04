mod common;

use std::env;
use std::fs;
use std::iter;
use std::path::{Path, PathBuf};

use common::{both, code, stdout, Repo};
use serde_json::{json, Value};
use tempfile::TempDir;

const AGENTS: &str =
    "# Agents\n\nRun cargo fmt before a commit.\nWhen src/ changes, update CHANGELOG.md.\n";

struct FakeHost {
    root: TempDir,
}

impl FakeHost {
    fn new() -> Self {
        let host = FakeHost {
            root: TempDir::new().unwrap(),
        };
        fs::create_dir_all(host.bin()).unwrap();
        fs::create_dir_all(host.calls()).unwrap();
        install(&host.bin());
        host
    }

    fn bin(&self) -> PathBuf {
        self.root.path().join("bin")
    }

    fn calls(&self) -> PathBuf {
        self.root.path().join("calls")
    }

    fn reply_with(&self, candidates: Value) {
        let reply = json!({
            "type": "result",
            "is_error": false,
            "structured_output": { "candidates": candidates },
        });
        fs::write(self.calls().join("reply"), reply.to_string()).unwrap();
    }

    fn env(&self) -> Vec<(String, String)> {
        vec![
            ("PATH".into(), path_with(&self.bin())),
            ("FAKE_HOST_DIR".into(), self.calls().display().to_string()),
        ]
    }

    fn call_count(&self) -> usize {
        fs::read_dir(self.calls())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().starts_with("stdin."))
            .count()
    }

    fn args_of(&self, call: usize) -> Vec<String> {
        let text = fs::read_to_string(self.calls().join(format!("args.{call}"))).unwrap();
        serde_json::from_str(&text).unwrap()
    }

    fn stdin_of(&self, call: usize) -> String {
        fs::read_to_string(self.calls().join(format!("stdin.{call}"))).unwrap()
    }
}

#[cfg(windows)]
fn install(bin: &Path) {
    let wrapper = format!(
        "@echo off\r\n\"{}\" %*\r\n",
        Path::new(env!("CARGO_BIN_EXE_fake-host")).display()
    );
    fs::write(bin.join("claude.cmd"), wrapper).unwrap();
}

#[cfg(not(windows))]
fn install(bin: &Path) {
    common::install_binary(
        Path::new(env!("CARGO_BIN_EXE_fake-host")),
        &bin.join("claude"),
    );
}

fn path_with(dir: &Path) -> String {
    let existing = env::var_os("PATH").unwrap_or_default();
    env::join_paths(iter::once(dir.to_path_buf()).chain(env::split_paths(&existing)))
        .unwrap()
        .into_string()
        .expect("PATH is UTF-8")
}

fn run(repo: &Repo, host: &FakeHost, args: &[&str]) -> std::process::Output {
    let env = host.env();
    let pairs: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    repo.run(args, &pairs)
}

fn repo() -> Repo {
    let repo = Repo::new();
    repo.write("AGENTS.md", AGENTS);
    repo.write(
        "package.json",
        r#"{"name": "app", "scripts": {"typecheck": "tsc --noEmit", "lint": "eslint ."}}"#,
    );
    repo.write(
        ".pre-commit-config.yaml",
        "repos:\n  - repo: local\n    hooks:\n      - id: cargo-fmt\n        name: fmt\n",
    );
    repo.write(
        ".ai-collab/memory/push.md",
        "Never push to main directly.\n",
    );
    repo.write("src/lib.rs", "pub fn a() {}\n");
    repo.commit_all("feat: start");
    repo
}

fn file(name: &str, content: &str) -> Value {
    json!({ "name": name, "content": content })
}

fn candidate(source: &str, severity: &str, draft: Value) -> Value {
    json!({ "source": source, "evidence": "stated once in guidance", "severity": severity, "draft": draft })
}

fn diff_draft(id: &str, description: &str) -> Value {
    json!({
        "id": id,
        "description": description,
        "mode": "block",
        "engine": "diff",
        "language": null,
        "check": null,
        "command": null,
        "fired_exit_codes": null,
        "fired_output_contains": null,
        "when_changed": ["src/**"],
        "require_changed": ["CHANGELOG.md"],
        "prompt": null,
        "rubric": null,
        "files": null,
        "bad": file("bad.diff", "src/lib.rs\n"),
        "fixed": file("fixed.diff", "src/lib.rs\nCHANGELOG.md\n"),
        "corpus": [file("only-changelog.diff", "CHANGELOG.md\n")],
        "rationale": "AGENTS.md:4 asks for a changelog entry with every source change.",
    })
}

fn judge_draft(id: &str, description: &str) -> Value {
    json!({
        "id": id,
        "description": description,
        "mode": "block",
        "engine": "judge",
        "language": null,
        "check": null,
        "command": null,
        "fired_exit_codes": null,
        "fired_output_contains": null,
        "when_changed": null,
        "require_changed": null,
        "prompt": null,
        "rubric": "Public functions carry a doc comment.",
        "files": ["**/*.rs"],
        "bad": file("bad.rs", "pub fn a() {}\n"),
        "fixed": file("fixed.rs", "/// Does a.\npub fn a() {}\n"),
        "corpus": null,
        "rationale": "src/lib.rs:1 has an undocumented public function.",
    })
}

fn listed(repo: &Repo, host: &FakeHost) -> String {
    let out = run(repo, host, &["proposals", "list"]);
    assert_eq!(code(&out), 0, "{}", both(&out));
    stdout(&out)
}

#[test]
fn dry_run_prints_the_read_only_argv_and_the_prompt_and_calls_no_host() {
    let repo = repo();
    let host = FakeHost::new();

    let out = run(&repo, &host, &["suggest", "--dry-run"]);

    assert_eq!(code(&out), 0, "{}", both(&out));
    assert_eq!(host.call_count(), 0);
    let text = stdout(&out);
    for expected in [
        "claude",
        "--permission-mode",
        "dontAsk",
        "Read,Grep,Glob",
        "--strict-mcp-config",
        "AGENTS.md",
        "3| Run cargo fmt before a commit.",
        ".ai-collab/memory/push.md",
        "1| Never push to main directly.",
        "typecheck: tsc --noEmit",
        "cargo-fmt",
        "feat: start",
    ] {
        assert!(text.contains(expected), "missing {expected:?}:\n{text}");
    }
}

#[test]
fn suggest_queues_each_valid_candidate_and_skips_invalid_ones() {
    let repo = repo();
    let host = FakeHost::new();
    let mut broken = diff_draft("Not Kebab", "broken");
    broken["id"] = "Not Kebab".into();
    host.reply_with(json!([
        candidate(
            "AGENTS.md:4",
            "high",
            diff_draft("changelog-with-src", "Update CHANGELOG.md when src changes")
        ),
        candidate(
            "src/lib.rs:1",
            "medium",
            judge_draft("doc-public-fns", "Document public functions")
        ),
        candidate("AGENTS.md:3", "low", broken),
    ]));

    let out = run(&repo, &host, &["suggest"]);

    assert_eq!(code(&out), 0, "{}", both(&out));
    assert_eq!(host.call_count(), 1);
    let args = host.args_of(0);
    assert!(
        args.windows(2)
            .any(|w| w == ["--permission-mode", "dontAsk"]),
        "{args:?}"
    );
    assert!(
        args.windows(2).any(|w| w == ["--tools", "Read,Grep,Glob"]),
        "{args:?}"
    );
    assert!(!args.iter().any(|arg| arg.contains("Bash")), "{args:?}");
    assert!(host.stdin_of(0).contains("Run cargo fmt before a commit."));
    let report = both(&out);
    assert!(report.contains("changelog-with-src"), "{report}");
    assert!(report.contains("Not Kebab"), "{report}");
    let list = listed(&repo, &host);
    assert!(list.contains("changelog-with-src"), "{list}");
    assert!(list.contains("doc-public-fns"), "{list}");
    assert!(repo
        .project()
        .join(".oncebitten/rules.local/doc-public-fns/rule.toml")
        .is_file());
}

#[test]
fn a_second_run_and_a_rejected_proposal_queue_nothing_new() {
    let repo = repo();
    let host = FakeHost::new();
    host.reply_with(json!([candidate(
        "AGENTS.md:4",
        "high",
        diff_draft("changelog-with-src", "Update CHANGELOG.md when src changes")
    )]));
    let first = run(&repo, &host, &["suggest"]);
    assert_eq!(code(&first), 0, "{}", both(&first));
    let id = listed(&repo, &host)
        .lines()
        .find(|line| line.contains("changelog-with-src"))
        .and_then(|line| line.split_whitespace().next())
        .expect("the proposal is listed")
        .to_owned();
    let rejected = run(
        &repo,
        &host,
        &[
            "proposals",
            "reject",
            &id,
            "--reason",
            "we keep no changelog",
        ],
    );
    assert_eq!(code(&rejected), 0, "{}", both(&rejected));

    let again = run(&repo, &host, &["suggest"]);

    assert_eq!(code(&again), 0, "{}", both(&again));
    assert!(both(&again).contains("rejected"), "{}", both(&again));
    let list = listed(&repo, &host);
    assert_eq!(list.matches("changelog-with-src").count(), 1, "{list}");
    assert!(!repo
        .project()
        .join(".oncebitten/rules.local/changelog-with-src")
        .exists());
    assert!(host.stdin_of(1).contains("we keep no changelog"));
}

#[test]
fn a_candidate_that_restates_an_active_rule_is_skipped() {
    let repo = repo();
    repo.add_rule(
        "changelog",
        "id = \"changelog\"\ndescription = \"Update CHANGELOG.md when src changes\"\n\
         status = \"active\"\nengine = \"diff\"\nwhen_changed = [\"src/**\"]\n\
         require_changed = [\"CHANGELOG.md\"]\n",
    );
    let host = FakeHost::new();
    host.reply_with(json!([candidate(
        "AGENTS.md:4",
        "high",
        diff_draft("changelog-again", "Update CHANGELOG.md when src changes")
    )]));

    let out = run(&repo, &host, &["suggest"]);

    assert_eq!(code(&out), 0, "{}", both(&out));
    assert!(both(&out).contains("changelog"), "{}", both(&out));
    assert!(!listed(&repo, &host).contains("changelog-again"));
    let prompt = host.stdin_of(0);
    assert!(
        prompt.contains("changelog [diff, block, active]"),
        "{prompt}"
    );
}

#[test]
fn max_candidates_caps_the_queue_in_severity_order() {
    let repo = repo();
    repo.write(".oncebitten/config.toml", "[suggest]\nmax_candidates = 1\n");
    let host = FakeHost::new();
    host.reply_with(json!([
        candidate(
            "src/lib.rs:1",
            "low",
            judge_draft("doc-public-fns", "Document public functions")
        ),
        candidate(
            "AGENTS.md:4",
            "critical",
            diff_draft("changelog-with-src", "Update CHANGELOG.md when src changes")
        ),
    ]));

    let out = run(&repo, &host, &["suggest"]);

    assert_eq!(code(&out), 0, "{}", both(&out));
    let list = listed(&repo, &host);
    assert!(list.contains("changelog-with-src"), "{list}");
    assert!(!list.contains("doc-public-fns"), "{list}");
}

#[test]
fn hosts_without_a_verified_read_only_mode_are_refused() {
    let repo = repo();
    let host = FakeHost::new();

    let out = run(
        &repo,
        &host,
        &["suggest", "--host", "opencode", "--dry-run"],
    );

    assert_eq!(code(&out), 2, "{}", both(&out));
    assert!(both(&out).contains("read-only"), "{}", both(&out));
}
