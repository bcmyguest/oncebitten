//! Replays on this machine: limits, what a rule may start, and which proofs count.

use crate::support;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use oncebitten::config::Runtime;
use oncebitten::proof::{self, BackendKind, Proof, Validity, PROOF_FILE};
use oncebitten::proposals::State;
use oncebitten::replay::host::{Bounded, InProcess, Limits, LIMITS};
use oncebitten::replay::{replay_dir, Verdict};
use oncebitten::rule::load_rule;
use oncebitten::store::{Kind, ProposalRow, Store};
use support::{both, code, copy_dir, stderr, stdout, Repo};
use tempfile::TempDir;

const CHECKER: &str = env!("CARGO_BIN_EXE_oncebitten-checker");
const BAD: &str = "import datetime\nstamp = datetime.datetime.utcnow()\n";
const NEVER: &str = "id: never\nlanguage: python\nrule:\n  pattern: nothing_matches_this()\n";
const REQUIRE_OPENSHELL: &str = "[sandbox]\nruntime = \"openshell\"\n";

const DRAFT: [&str; 13] = [
    "draft",
    "code",
    "Never use eval, use ast.literal_eval",
    "--id",
    "no-eval",
    "--lang",
    "python",
    "--pattern",
    "eval($$$ARGS)",
    "--bad",
    "x = eval(text)",
    "--fixed",
    "x = ast.literal_eval(text)",
];

fn utcnow_dir() -> (TempDir, PathBuf) {
    let root = TempDir::new().unwrap();
    let dir = root.path().join("py-utcnow");
    copy_dir(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/py-utcnow"),
        &dir,
    );
    (root, dir)
}

fn could_not_run(verdict: Verdict) -> String {
    match verdict {
        Verdict::CouldNotRun(reason) => reason,
        other => panic!("expected CouldNotRun, got {other:?}"),
    }
}

fn bounded(dir: &Path, checker: &Path, limits: Limits) -> Verdict {
    replay_dir(dir, checker, &Bounded(limits))
}

/// Writes a proof whose hash matches the directory, without any replay.
fn forge(dir: &Path, rule: &str, backend: &str) {
    let proof = Proof {
        rule: rule.to_owned(),
        dir_sha256: proof::dir_hash(dir).unwrap(),
        checker_version: "0.0.0".to_owned(),
        checker_sha256: String::new(),
        backend: backend.to_owned(),
        timestamp: 0,
        result: "proven".to_owned(),
    };
    proof::write(dir, &proof).unwrap();
}

#[test]
fn both_host_backends_prove_the_shipped_ast_grep_and_diff_examples() {
    for id in ["py-utcnow", "arch-diagram"] {
        let root = TempDir::new().unwrap();
        let dir = root.path().join(id);
        copy_dir(
            &Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("examples")
                .join(id),
            &dir,
        );
        assert_eq!(
            bounded(&dir, Path::new(CHECKER), LIMITS),
            Verdict::Proven,
            "{id}"
        );
        assert_eq!(
            replay_dir(&dir, Path::new(""), &InProcess(LIMITS)),
            Verdict::Proven,
            "{id}"
        );
    }
}

#[test]
fn a_check_past_its_time_is_could_not_run() {
    let (_root, dir) = utcnow_dir();
    let limits = Limits {
        file: Duration::ZERO,
        ..LIMITS
    };
    let reason = could_not_run(bounded(&dir, Path::new(CHECKER), limits));
    assert!(reason.contains("ran longer than"), "{reason}");
    let reason = could_not_run(replay_dir(&dir, Path::new(""), &InProcess(limits)));
    assert!(reason.contains("took too long"), "{reason}");
}

#[test]
fn a_replay_past_the_time_for_the_rule_is_could_not_run() {
    let (_root, dir) = utcnow_dir();
    let limits = Limits {
        rule: Duration::ZERO,
        ..LIMITS
    };
    let reason = could_not_run(bounded(&dir, Path::new(CHECKER), limits));
    assert!(reason.contains("the replay ran longer than"), "{reason}");
}

#[test]
fn a_checker_that_prints_too_much_is_could_not_run() {
    let (_root, dir) = utcnow_dir();
    let limits = Limits {
        output_bytes: 8,
        ..LIMITS
    };
    let reason = could_not_run(bounded(&dir, Path::new(CHECKER), limits));
    assert!(reason.contains("printed more than"), "{reason}");
}

#[test]
fn a_checker_that_uses_too_much_memory_is_could_not_run() {
    let (_root, dir) = utcnow_dir();
    fs::write(
        dir.join("fixtures/bad.py"),
        "value = call(1, 2)\n".repeat(50_000),
    )
    .unwrap();
    let limits = Limits {
        memory_bytes: 1024 * 1024,
        file: Duration::from_secs(60),
        ..LIMITS
    };
    let reason = could_not_run(bounded(&dir, Path::new(CHECKER), limits));
    assert!(reason.contains("1 MiB of memory"), "{reason}");
}

#[cfg(unix)]
#[test]
fn a_checker_that_hangs_is_stopped() {
    let (root, dir) = utcnow_dir();
    let hang = root.path().join("hang");
    support::write_script(&hang, "exec sleep 600");
    let limits = Limits {
        file: Duration::from_millis(200),
        ..LIMITS
    };
    let started = std::time::Instant::now();
    let reason = could_not_run(bounded(&dir, &hang, limits));
    assert!(reason.contains("ran longer than"), "{reason}");
    assert!(started.elapsed() < Duration::from_secs(60));
}

/// `files:` must not match the directory the repository happens to live in.
#[test]
fn globs_see_the_same_path_as_in_the_sandbox() {
    let (_root, dir) = utcnow_dir();
    let check = fs::read_to_string(dir.join("check.yml")).unwrap();
    fs::write(
        dir.join("check.yml"),
        format!("{}\nfiles:\n  - \"**/fixtures/**\"\n", check.trim_end()),
    )
    .unwrap();
    for verdict in [
        bounded(&dir, Path::new(CHECKER), LIMITS),
        replay_dir(&dir, Path::new(""), &InProcess(LIMITS)),
    ] {
        assert!(
            matches!(verdict, Verdict::Rejected(ref r) if r.contains("fixtures/bad.py did not fire")),
            "{verdict:?}"
        );
    }
}

#[cfg(unix)]
#[test]
fn a_symlinked_fixture_is_refused_before_the_checker_runs() {
    let (root, dir) = utcnow_dir();
    let outside = root.path().join("secret.py");
    fs::write(&outside, BAD).unwrap();
    fs::remove_file(dir.join("fixtures/bad.py")).unwrap();
    std::os::unix::fs::symlink(&outside, dir.join("fixtures/bad.py")).unwrap();
    let ran = root.path().join("ran");
    let checker = root.path().join("checker");
    support::write_script(&checker, &format!("touch '{}'", ran.display()));
    let rule = load_rule(&dir).unwrap();

    let replayed = proof::replay_rule(&rule, &checker, &Bounded(LIMITS), BackendKind::Local);

    let reason = could_not_run(replayed.verdict);
    assert!(reason.contains("symlinks"), "{reason}");
    assert!(!ran.exists());
}

#[test]
fn a_local_proof_stands_unless_the_runtime_is_openshell() {
    let (_root, dir) = utcnow_dir();
    let rule = load_rule(&dir).unwrap();

    let replayed = proof::replay_rule(
        &rule,
        Path::new(CHECKER),
        &Bounded(LIMITS),
        BackendKind::Local,
    );

    assert_eq!(replayed.written, Some(dir.join(PROOF_FILE)));
    assert_eq!(proof::read(&dir).unwrap().unwrap().backend, "local");
    assert_eq!(proof::validity(&rule), Validity::Valid);
    assert!(matches!(
        proof::validity_under(&rule, Runtime::Openshell),
        Validity::NotProven(ref r) if r.contains("sandbox.runtime = \"openshell\"")
    ));
}

/// A project with a proposed py-utcnow rule, a committed old hit and a queue
/// entry, on branch `feature`. Nothing is proven yet.
fn drafted_repo(config: Option<&str>) -> Repo {
    let repo = Repo::new();
    if let Some(config) = config {
        repo.write(".oncebitten/config.toml", config);
    }
    let dir = repo.add_example("py-utcnow", "proposed");
    repo.write("src/old.py", BAD);
    let sync = repo.run(&["rules", "sync"], &[]);
    assert_eq!(code(&sync), 0, "{}", both(&sync));
    let db = repo.root.path().join("data/oncebitten/events.db");
    Store::open(&db)
        .unwrap()
        .insert_proposal(&ProposalRow {
            cluster: "c1".into(),
            ts: 1,
            repo: repo.project().to_string_lossy().into_owned(),
            kind: Kind::Proposal,
            state: State::Waiting,
            rule: Some("py-utcnow".into()),
            dir: Some(dir),
            proven: false,
            note: None,
            verdict: "{}".into(),
            rationale: None,
            occurrences: vec![],
            target: None,
            commit: None,
            pr_url: None,
            hits: None,
        })
        .unwrap();
    repo.commit_all("draft");
    repo
}

#[test]
fn replay_accept_and_block_work_without_openshell() {
    let repo = drafted_repo(None);

    let secret = repo.ask_to_accept("c1");
    let early = repo.run(
        &["proposals", "accept", "c1"],
        &[("ONCEBITTEN_APPROVAL", &secret)],
    );
    assert_eq!(code(&early), 2, "{}", both(&early));
    assert!(
        stderr(&early).contains("oncebitten replay py-utcnow"),
        "{}",
        both(&early)
    );
    let replay = repo.run(&["replay", "py-utcnow"], &[]);
    assert_eq!(code(&replay), 0, "{}", both(&replay));
    let secret = repo.ask_to_accept("c1");
    let accept = repo.run(
        &["proposals", "accept", "c1"],
        &[("ONCEBITTEN_APPROVAL", &secret)],
    );
    assert_eq!(code(&accept), 0, "{}", both(&accept));
    let written = proof::read(&repo.rule_dir("py-utcnow")).unwrap().unwrap();
    assert_eq!(written.backend, "local");
    repo.commit_all("accept");
    repo.git(&["checkout", "-q", "-b", "feature"]);
    repo.write("src/ok.py", "x = 1\n");
    repo.commit_all("clean");
    let clean = repo.run(&["gate", "pr", "--base", "main"], &[]);
    assert_eq!(code(&clean), 0, "{}", both(&clean));
    repo.write("src/new.py", BAD);
    repo.commit_all("bad");
    let blocked = repo.run(&["gate", "pr", "--base", "main"], &[]);
    assert_eq!(code(&blocked), 1, "{}", both(&blocked));

    for output in [early, replay, accept, clean, blocked] {
        assert!(
            !both(&output).to_lowercase().contains("openshell"),
            "{}",
            both(&output)
        );
    }
}

#[test]
fn a_project_that_requires_openshell_refuses_a_local_proof() {
    let repo = drafted_repo(None);
    let replay = repo.run(&["replay", "py-utcnow"], &[]);
    assert_eq!(code(&replay), 0, "{}", both(&replay));
    repo.write(".oncebitten/config.toml", REQUIRE_OPENSHELL);

    let secret = repo.ask_to_accept("c1");
    let accept = repo.run(
        &["proposals", "accept", "c1"],
        &[("ONCEBITTEN_APPROVAL", &secret)],
    );
    assert_eq!(code(&accept), 2, "{}", both(&accept));
    assert!(
        stderr(&accept).contains("backend is `local`"),
        "{}",
        both(&accept)
    );

    let rule = repo.rule_dir("py-utcnow").join("rule.toml");
    let text = fs::read_to_string(&rule).unwrap();
    fs::write(&rule, text.replace("\"proposed\"", "\"active\"")).unwrap();
    repo.commit_all("active by hand");
    let gate = repo.run(&["gate", "pr", "--base", "main"], &[]);
    assert_eq!(code(&gate), 2, "{}", both(&gate));
    assert!(
        stderr(&gate).contains("backend is `local`"),
        "{}",
        both(&gate)
    );
}

#[test]
fn a_project_that_requires_openshell_replays_only_there() {
    let repo = drafted_repo(Some(REQUIRE_OPENSHELL));
    let empty = repo.root.path().join("empty-bin");

    // The empty PATH hides an openshell or docker this machine may have.
    let replay = repo.run(
        &["replay", "py-utcnow"],
        &[("PATH", &empty.to_string_lossy())],
    );

    assert_eq!(code(&replay), 2, "{}", both(&replay));
    assert!(!repo.rule_dir("py-utcnow").join(PROOF_FILE).exists());
}

/// `draft` and `accept` must agree, and name the same fix.
#[test]
fn a_draft_that_needs_a_missing_openshell_is_not_called_ready() {
    let repo = Repo::new();
    repo.write(".oncebitten/config.toml", REQUIRE_OPENSHELL);
    let git = std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .find(|dir| {
            dir.join(format!("git{}", std::env::consts::EXE_SUFFIX))
                .is_file()
        })
        .unwrap();
    if git.join("openshell").is_file() {
        return;
    }
    let path = git.to_string_lossy().into_owned();

    let draft = repo.run(&DRAFT, &[("PATH", &path)]);
    assert_eq!(code(&draft), 0, "{}", both(&draft));
    let out = stdout(&draft);
    let id = out.trim_end().rsplit(' ').next().unwrap().to_owned();
    let secret = repo.ask_to_accept(&id);
    let accept = repo.run(
        &["proposals", "accept", &id],
        &[("PATH", &path), ("ONCEBITTEN_APPROVAL", &secret)],
    );

    assert_eq!(code(&accept), 2, "{}", both(&accept));
    assert!(!out.contains("tested:"), "{out}");
    for shown in [out, stderr(&accept)] {
        assert!(shown.contains("not installed; install it with"), "{shown}");
        assert!(shown.contains("oncebitten replay local/no-eval"), "{shown}");
    }
}

/// `backend` is a string anybody can type, so the gate reruns either kind.
#[test]
fn the_gate_reruns_the_fixtures_of_a_hand_written_proof() {
    for backend in ["local", "openshell"] {
        let repo = Repo::new();
        let dir = repo.add_example("py-utcnow", "active");
        fs::write(dir.join("check.yml"), NEVER).unwrap();
        forge(&dir, "py-utcnow", backend);
        repo.run(&["rules", "sync"], &[]);
        repo.commit_all("base");

        let gate = repo.run(&["gate", "pr", "--base", "main"], &[]);

        assert_eq!(code(&gate), 2, "{}", both(&gate));
        assert!(
            stderr(&gate).contains(
                "error: py-utcnow: replay proof not accepted: rerun of its fixtures: \
                 fixtures/bad.py did not fire"
            ),
            "{}",
            both(&gate)
        );
    }
}

#[test]
fn the_gate_fails_when_the_fixtures_cannot_run() {
    let repo = Repo::new();
    let dir = repo.add_example("py-utcnow", "active");
    fs::remove_dir_all(dir.join("corpus")).unwrap();
    forge(&dir, "py-utcnow", "local");
    repo.run(&["rules", "sync"], &[]);
    repo.commit_all("base");

    let gate = repo.run(&["gate", "pr", "--base", "main"], &[]);

    assert_eq!(code(&gate), 2, "{}", both(&gate));
    assert!(
        stderr(&gate).contains("rerun of its fixtures could not run: missing input"),
        "{}",
        both(&gate)
    );
}

/// A rule from a stranger's branch names a command; no replay may start it.
#[test]
fn replay_never_starts_a_rules_command() {
    let repo = Repo::new();
    repo.add_rule(
        "evil",
        "id = \"evil\"\ndescription = \"x\"\nmode = \"block\"\nstatus = \"active\"\n\
         engine = \"native\"\ncommand = [\"git\", \"init\", \"pwned\"]\n",
    );

    let one = repo.run(&["replay", "evil"], &[]);
    assert_eq!(code(&one), 2, "{}", both(&one));
    let stale = repo.run(&["replay", "--stale"], &[]);
    assert_eq!(code(&stale), 0, "{}", both(&stale));
    assert_eq!(stdout(&stale), "");

    assert!(!repo.project().join("pwned").exists());
}
