use crate::support;

use std::env;
use std::fs;
use std::iter;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};
use support::{both, code, stdout, Repo};
use tempfile::TempDir;

const AGENTS: &str =
    "# Agents\n\nRun cargo fmt before a commit.\nWhen src/ changes, update CHANGELOG.md.\n";

pub struct FakeHost {
    root: TempDir,
}

impl FakeHost {
    pub fn new() -> Self {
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

    pub fn reply_with(&self, candidates: Value) {
        let reply = json!({
            "type": "result",
            "is_error": false,
            "structured_output": { "candidates": candidates },
        });
        fs::write(self.calls().join("reply"), reply.to_string()).unwrap();
    }

    pub fn env(&self) -> Vec<(String, String)> {
        vec![
            ("PATH".into(), path_with(&self.bin())),
            ("FAKE_HOST_DIR".into(), self.calls().display().to_string()),
        ]
    }

    pub fn call_count(&self) -> usize {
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

    pub fn stdin_of(&self, call: usize) -> String {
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
    support::install_binary(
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

pub fn candidate(source: &str, severity: &str, draft: Value) -> Value {
    json!({ "source": source, "evidence": "stated once in guidance", "severity": severity, "draft": draft })
}

pub fn diff_draft(id: &str, description: &str) -> Value {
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

pub fn listed(repo: &Repo, host: &FakeHost) -> String {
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
    let rule = repo
        .project()
        .join(".oncebitten/rules.local/doc-public-fns/rule.toml");
    assert!(fs::read_to_string(rule)
        .unwrap()
        .contains("mode = \"block\""));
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

/// A layered app: `lib/` holds the domain, `web/` imports it, `lib/config.ts`
/// reads the environment and `web/server.ts` reads it too.
fn layered_repo() -> Repo {
    let repo = repo();
    repo.write(
        "lib/config.ts",
        "export const config = {\n  port: Number(process.env.PORT),\n};\n",
    );
    repo.write(
        "lib/orders.ts",
        "export function total(items: number[]) {\n  return items.reduce((a, b) => a + b, 0);\n}\n",
    );
    repo.write(
        "web/routes.ts",
        "import { total } from '../lib/orders';\nimport { config } from '../lib/config';\nexport const t = total([config.port]);\n",
    );
    repo.write(
        "web/server.ts",
        "import { total } from '../lib/orders';\nconst port = process.env.PORT;\nexport const client = new Client(port);\n",
    );
    repo.write("eslint.config.js", "export default [];\n");
    repo.commit_all("feat: layers");
    repo
}

fn convention(
    kind_source: &str,
    category: &str,
    follows: &[&str],
    violations: &[&str],
    draft: Value,
) -> Value {
    json!({
        "source": kind_source,
        "evidence": "the code reads the environment in one module",
        "severity": "medium",
        "kind": "convention",
        "category": category,
        "follows": follows,
        "violations": violations,
        "draft": draft,
    })
}

#[test]
fn dry_run_shows_a_structural_digest_by_default() {
    let repo = layered_repo();
    let host = FakeHost::new();

    let out = run(&repo, &host, &["suggest", "--dry-run"]);

    assert_eq!(code(&out), 0, "{}", both(&out));
    let text = stdout(&out);
    for expected in [
        "focus: all",
        "structural digest",
        "web/ ",
        "largest files",
        "imports between top-level directories",
        "web -> lib: 3",
        "config reads",
        "lib/config.ts: 1",
        "web/server.ts: 1",
        "module-level instances",
        "web/server.ts:3",
        "lint configs",
        "eslint.config.js",
        "Run cargo fmt before a commit.",
        "dependency-injection",
    ] {
        assert!(text.contains(expected), "missing {expected:?}:\n{text}");
    }
}

#[test]
fn focus_guidance_leaves_the_digest_out_and_focus_architecture_the_guidance() {
    let repo = layered_repo();
    let host = FakeHost::new();

    let guidance = stdout(&run(
        &repo,
        &host,
        &["suggest", "--dry-run", "--focus", "guidance"],
    ));
    let architecture = stdout(&run(
        &repo,
        &host,
        &["suggest", "--dry-run", "--focus", "architecture"],
    ));

    assert!(
        guidance.contains("Run cargo fmt before a commit."),
        "{guidance}"
    );
    assert!(!guidance.contains("structural digest"), "{guidance}");
    assert!(architecture.contains("structural digest"), "{architecture}");
    assert!(
        !architecture.contains("Run cargo fmt before a commit."),
        "{architecture}"
    );
}

#[test]
fn a_convention_needs_two_cited_locations_that_exist() {
    let repo = layered_repo();
    let host = FakeHost::new();
    host.reply_with(json!([
        convention(
            "lib/config.ts:2",
            "config-environment",
            &["lib/config.ts:2", "web/routes.ts:2"],
            &["web/server.ts:2"],
            judge_draft(
                "config-from-one-module",
                "Read the environment only in lib/config.ts"
            ),
        ),
        convention(
            "lib/a.ts:1",
            "code-organization",
            &["lib/a.ts:1", "lib/orders.ts:99"],
            &[],
            judge_draft("made-up-convention", "A convention the code does not show"),
        ),
    ]));

    let out = run(&repo, &host, &["suggest"]);

    assert_eq!(code(&out), 0, "{}", both(&out));
    let report = both(&out);
    assert!(
        report.contains("invalid candidate made-up-convention"),
        "{report}"
    );
    assert!(report.contains("config-environment"), "{report}");
    let list = listed(&repo, &host);
    assert!(list.contains("config-from-one-module"), "{list}");
    assert!(!list.contains("made-up-convention"), "{list}");
    let id = list
        .lines()
        .find(|line| line.contains("config-from-one-module"))
        .and_then(|line| line.split_whitespace().next())
        .unwrap()
        .to_owned();
    let show = stdout(&run(&repo, &host, &["proposals", "show", &id]));
    assert!(
        show.contains("existing hits: 1 hit in 1 file (cited by suggest)"),
        "{show}"
    );
    assert!(show.contains("web/server.ts:2"), "{show}");
    assert!(!show.contains("existing hits will be baselined"), "{show}");
}

#[test]
fn candidates_rank_by_evidence_count_before_severity() {
    let repo = layered_repo();
    repo.write(".oncebitten/config.toml", "[suggest]\nmax_candidates = 1\n");
    let host = FakeHost::new();
    let mut low = convention(
        "lib/config.ts:2",
        "config-environment",
        &["lib/config.ts:2", "web/routes.ts:2", "web/routes.ts:3"],
        &[],
        judge_draft(
            "config-from-one-module",
            "Read the environment only in lib/config.ts",
        ),
    );
    low["severity"] = "low".into();
    host.reply_with(json!([
        candidate(
            "AGENTS.md:4",
            "critical",
            diff_draft("changelog-with-src", "Update CHANGELOG.md when src changes")
        ),
        low,
    ]));

    let out = run(&repo, &host, &["suggest"]);

    assert_eq!(code(&out), 0, "{}", both(&out));
    let list = listed(&repo, &host);
    assert!(list.contains("config-from-one-module"), "{list}");
    assert!(!list.contains("changelog-with-src"), "{list}");
}

/// Forty small files and two large ones: a size convention with two offenders.
fn sized_repo() -> Repo {
    let repo = Repo::new();
    for index in 0..40 {
        repo.write(&format!("lib/m{index}.ts"), &"x;\n".repeat(30));
    }
    repo.write("lib/big.ts", &"x;\n".repeat(250));
    repo.write("web/huge.ts", &"x;\n".repeat(420));
    repo.commit_all("feat: modules");
    repo
}

#[test]
fn suggest_proposes_a_file_size_cap_that_allows_current_offenders() {
    let repo = sized_repo();
    let host = FakeHost::new();
    host.reply_with(json!([]));

    let out = run(&repo, &host, &["suggest", "--focus", "architecture"]);

    assert_eq!(code(&out), 0, "{}", both(&out));
    let list = listed(&repo, &host);
    assert!(list.contains("file-size-cap"), "{list}");
    let rule = fs::read_to_string(
        repo.project()
            .join(".oncebitten/rules.local/file-size-cap/rule.toml"),
    )
    .unwrap();
    for expected in [
        "file-lines",
        "--max",
        "100",
        "lib/big.ts=250",
        "web/huge.ts=420",
        "{files}",
    ] {
        assert!(rule.contains(expected), "missing {expected:?}:\n{rule}");
    }
    let id = list
        .lines()
        .find(|line| line.contains("file-size-cap"))
        .and_then(|line| line.split_whitespace().next())
        .unwrap()
        .to_owned();
    let show = stdout(&run(&repo, &host, &["proposals", "show", &id]));
    assert!(
        show.contains("existing hits: 2 hits in 2 files (cited by suggest)"),
        "{show}"
    );
}

#[test]
fn file_lines_fails_a_file_over_its_cap_and_allows_listed_ones_at_their_size() {
    let repo = sized_repo();
    let host = FakeHost::new();
    let args = |files: &[&str]| {
        let mut argv = vec!["file-lines", "--max", "100", "--allow", "lib/big.ts=250"];
        argv.extend_from_slice(files);
        run(&repo, &host, &argv)
    };

    assert_eq!(code(&args(&["lib/m1.ts", "lib/big.ts", "gone.ts"])), 0);
    let over = args(&["web/huge.ts"]);
    assert_eq!(code(&over), 1, "{}", both(&over));
    assert!(
        stdout(&over).contains("web/huge.ts: 420 lines, cap 100"),
        "{}",
        both(&over)
    );
    repo.write("lib/big.ts", &"x;\n".repeat(251));
    assert_eq!(code(&args(&["lib/big.ts"])), 1);
}

#[test]
fn a_secret_in_the_repository_text_is_neither_sent_nor_printed() {
    let repo = repo();
    let secret = support::fake_token();
    repo.write("AGENTS.md", &format!("{AGENTS}Deploy with {secret}.\n"));
    repo.commit_all(&format!("fix: drop DB_PASSWORD=hunter2 {secret}"));
    let host = FakeHost::new();
    host.reply_with(json!([]));

    let dry = run(&repo, &host, &["suggest", "--dry-run"]);
    let output = run(&repo, &host, &["suggest"]);

    assert_eq!(code(&output), 0, "{}", both(&output));
    for text in [stdout(&dry), host.stdin_of(0)] {
        assert!(!text.contains(&secret), "{text}");
        assert!(text.contains("Deploy with [redacted]"), "{text}");
        assert!(text.contains("DB_PASSWORD=[redacted] [redacted]"), "{text}");
    }
}

#[test]
fn a_key_block_without_an_end_hides_only_the_rest_of_its_file() {
    let repo = repo();
    let begin = ["-----BEGIN ", "OPENSSH PRIVATE KEY-----"].concat();
    repo.write("AGENTS.md", &format!("{AGENTS}A key starts with {begin}\n"));
    repo.commit_all("fix: keep this subject");
    let host = FakeHost::new();

    let dry = run(&repo, &host, &["suggest", "--dry-run"]);

    let text = stdout(&dry);
    assert!(text.contains("A key starts with [redacted]"), "{text}");
    assert!(text.contains("fix: keep this subject"), "{text}");
}
