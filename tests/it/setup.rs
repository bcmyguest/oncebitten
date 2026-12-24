use crate::support;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use oncebitten::config::Platform;
use oncebitten::hooks::{HookKind, Scope};
use oncebitten::host::Host;
use oncebitten::setup::{self, ConfigStep, HookState, Target};
use tempfile::TempDir;

const CLAUDE_PLUGIN: &str =
    r#"{"version":2,"plugins":{"oncebitten@oncebitten":[{"scope":"user","version":"0.6.0"}]}}"#;
const COPILOT_PLUGIN: &str =
    r#"{"installedPlugins":[{"name":"oncebitten","marketplace":"oncebitten","enabled":true}]}"#;
const EXE: &str = "/opt/oncebitten/bin/oncebitten";

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn files_under(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut out = BTreeMap::new();
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                out.extend(files_under(&path));
            } else {
                out.insert(path.clone(), fs::read(&path).unwrap());
            }
        }
    }
    out
}

fn plan(host: Host, home: &Path, project: &Path) -> setup::HostPlan {
    let vars = BTreeMap::new();
    let target = Target {
        scope: Scope::User,
        home,
        project,
        vars: &vars,
        exe: Some(Path::new(EXE)),
        platform: Platform::Unix,
    };
    setup::plan_host(host, true, &target).unwrap()
}

fn states(plan: &setup::HostPlan) -> Vec<(HookKind, &'static str)> {
    plan.hooks
        .iter()
        .map(|(kind, state)| {
            let name = match state {
                HookState::Install(_) => "install",
                HookState::Present(_) => "present",
                HookState::Plugin => "plugin",
                HookState::Unsupported => "unsupported",
            };
            (*kind, name)
        })
        .collect()
}

#[test]
fn a_claude_plugin_covers_every_hook_and_planning_writes_nothing() {
    let dir = TempDir::new().unwrap();
    let home = dir.path().join("home");
    write(
        &home.join(".claude/plugins/installed_plugins.json"),
        CLAUDE_PLUGIN,
    );
    let before = files_under(dir.path());
    let plan = plan(Host::Claude, &home, &dir.path().join("project"));
    assert!(plan.plugin);
    assert_eq!(
        states(&plan),
        [
            (HookKind::Capture, "plugin"),
            (HookKind::Steer, "plugin"),
            (HookKind::PostEdit, "plugin"),
        ]
    );
    assert_eq!(files_under(dir.path()), before);
}

#[test]
fn without_a_plugin_claude_gets_all_three_hooks() {
    let dir = TempDir::new().unwrap();
    let home = dir.path().join("home");
    let plan = plan(Host::Claude, &home, &dir.path().join("project"));
    assert!(!plan.plugin);
    assert_eq!(
        states(&plan),
        [
            (HookKind::Capture, "install"),
            (HookKind::Steer, "install"),
            (HookKind::PostEdit, "install"),
        ]
    );
    assert!(!home.join(".claude/settings.json").exists());
}

#[test]
fn a_disabled_claude_plugin_covers_nothing() {
    let dir = TempDir::new().unwrap();
    let home = dir.path().join("home");
    write(
        &home.join(".claude/plugins/installed_plugins.json"),
        CLAUDE_PLUGIN,
    );
    write(
        &home.join(".claude/settings.json"),
        r#"{"enabledPlugins":{"oncebitten@oncebitten":false}}"#,
    );
    assert!(!plan(Host::Claude, &home, &dir.path().join("project")).plugin);
}

#[test]
fn a_copilot_plugin_covers_capture_only() {
    let dir = TempDir::new().unwrap();
    let home = dir.path().join("home");
    write(&home.join(".copilot/config.json"), COPILOT_PLUGIN);
    let plan = plan(Host::Copilot, &home, &dir.path().join("project"));
    assert_eq!(
        states(&plan),
        [
            (HookKind::Capture, "plugin"),
            (HookKind::Steer, "install"),
            (HookKind::PostEdit, "install"),
        ]
    );
}

#[test]
fn plugin_records_of_codex_pi_and_cursor_are_read() {
    let dir = TempDir::new().unwrap();
    let home = dir.path().join("home");
    let project = dir.path().join("project");
    let vars = BTreeMap::new();
    for host in [Host::Codex, Host::Pi, Host::Cursor, Host::OpenCode] {
        assert!(
            !setup::plugin_installed(host, &home, &project, &vars),
            "{host:?}"
        );
    }
    write(
        &home.join(".codex/config.toml"),
        "[plugins.\"oncebitten@oncebitten\"]\nenabled = true\n",
    );
    write(
        &home.join(".pi/agent/settings.json"),
        r#"{"packages":["git:github.com/bcmyguest/oncebitten"]}"#,
    );
    fs::create_dir_all(home.join(".cursor/plugins/cache/team/oncebitten")).unwrap();
    for host in [Host::Codex, Host::Pi, Host::Cursor] {
        assert!(
            setup::plugin_installed(host, &home, &project, &vars),
            "{host:?}"
        );
    }
    write(
        &home.join(".codex/config.toml"),
        "[plugins.\"oncebitten@oncebitten\"]\nenabled = false\n",
    );
    assert!(!setup::plugin_installed(
        Host::Codex,
        &home,
        &project,
        &vars
    ));
}

#[test]
fn cursor_and_opencode_have_no_post_edit_hook() {
    let dir = TempDir::new().unwrap();
    let home = dir.path().join("home");
    for host in [Host::Cursor, Host::OpenCode] {
        let plan = plan(host, &home, &dir.path().join("project"));
        assert_eq!(states(&plan)[2], (HookKind::PostEdit, "unsupported"));
    }
}

#[test]
fn a_hook_at_project_scope_counts_as_present() {
    let dir = TempDir::new().unwrap();
    let home = dir.path().join("home");
    let project = dir.path().join("project");
    let settings = project.join(".claude/settings.json");
    oncebitten::hooks::install(Host::Claude, &settings).unwrap();
    let plan = plan(Host::Claude, &home, &project);
    assert_eq!(
        plan.hooks[0],
        (HookKind::Capture, HookState::Present(settings))
    );
}

#[test]
fn a_new_pre_commit_config_holds_only_the_gate() {
    assert_eq!(
        setup::with_gate_hook(None, "oncebitten-gate-python", "v1.2.3"),
        "repos:\n  - repo: https://github.com/bcmyguest/oncebitten\n    rev: v1.2.3\n    hooks:\n      - id: oncebitten-gate-python\n"
    );
}

#[test]
fn the_gate_joins_the_repos_list_before_later_keys() {
    let existing = "# hooks\nrepos:\n  - repo: local\n    hooks:\n      - id: fmt\n        entry: cargo fmt\n\n# stages\ndefault_stages: [pre-commit]\n";
    let merged = setup::with_gate_hook(Some(existing), "oncebitten-gate-system", "v1");
    assert_eq!(
        merged,
        "# hooks\nrepos:\n  - repo: local\n    hooks:\n      - id: fmt\n        entry: cargo fmt\n  - repo: https://github.com/bcmyguest/oncebitten\n    rev: v1\n    hooks:\n      - id: oncebitten-gate-system\n\n# stages\ndefault_stages: [pre-commit]\n"
    );
    assert_eq!(
        oncebitten::doctor::gate_hook(&merged).as_deref(),
        Some("oncebitten-gate-system")
    );
}

#[test]
fn the_gate_follows_an_unindented_list() {
    let existing = "repos:\n- repo: local\n  hooks:\n  - id: fmt\n";
    assert_eq!(
        setup::with_gate_hook(Some(existing), "oncebitten-gate-system", "v1"),
        "repos:\n- repo: local\n  hooks:\n  - id: fmt\n- repo: https://github.com/bcmyguest/oncebitten\n  rev: v1\n  hooks:\n    - id: oncebitten-gate-system\n"
    );
}

#[test]
fn a_config_without_repos_gets_the_key() {
    assert_eq!(
        setup::with_gate_hook(Some("fail_fast: true"), "oncebitten-gate-system", "v1"),
        "fail_fast: true\nrepos:\n  - repo: https://github.com/bcmyguest/oncebitten\n    rev: v1\n    hooks:\n      - id: oncebitten-gate-system\n"
    );
}

#[test]
fn taking_the_gate_out_gives_back_the_text_it_joined() {
    for theirs in [
        "# hooks\nrepos:\n  - repo: local\n    hooks:\n      - id: fmt\n\n# last\nfail_fast: true\n",
        "repos:\n- repo: local\n  hooks:\n  - id: fmt\n",
        "repos:\r\n- repo: local\r\n  hooks:\r\n  - id: fmt\r\n",
    ] {
        let merged = setup::with_gate_hook(Some(theirs), "oncebitten-gate-system", "v1");
        let theirs = theirs.replace("\r\n", "\n");
        assert_eq!(setup::remove::without_gate(&merged), Some(theirs.clone()));
        assert_eq!(setup::remove::without_gate(&theirs), Some(theirs));
    }
    let alone = setup::with_gate_hook(None, "oncebitten-gate-system", "v1");
    assert_eq!(setup::remove::without_gate(&alone), None);
    let keys = setup::with_gate_hook(Some("fail_fast: true"), "oncebitten-gate-system", "v1");
    assert_eq!(
        setup::remove::without_gate(&keys).as_deref(),
        Some("fail_fast: true\nrepos: []\n")
    );
}

#[test]
fn a_config_with_any_gate_hook_is_left_alone() {
    let dir = TempDir::new().unwrap();
    let text = "repos:\n  - repo: local\n    hooks:\n      - id: gate\n        entry: oncebitten gate pre-push\n";
    write(&dir.path().join(".pre-commit-config.yaml"), text);
    assert_eq!(
        setup::plan_config(dir.path(), "oncebitten-gate-system", "v1").unwrap(),
        ConfigStep::Present {
            path: dir.path().join(".pre-commit-config.yaml"),
            id: "gate".into()
        }
    );
}

#[test]
fn a_prek_toml_is_left_for_the_user() {
    let dir = TempDir::new().unwrap();
    write(
        &dir.path().join("prek.toml"),
        "[[repos]]\nrepo = \"local\"\n",
    );
    assert!(matches!(
        setup::plan_config(dir.path(), "oncebitten-gate-system", "v1").unwrap(),
        ConfigStep::Manual { .. }
    ));
}

#[cfg(unix)]
mod cli {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::Output;

    use super::support::{both, code, stdout, Repo};
    use super::{files_under, write, CLAUDE_PLUGIN, COPILOT_PLUGIN};

    const PREK: &str = "PATH=/usr/bin:/bin; mkdir -p .git/hooks && printf '#!/bin/sh\\nexec prek hook-impl\\n' > .git/hooks/pre-push && chmod +x .git/hooks/pre-push && echo prek \"$@\" >> \"$0.calls\"";

    fn bin(root: &Path) -> PathBuf {
        root.join("bin")
    }

    /// Puts an executable shell script named `name` on setup's PATH.
    fn fake(root: &Path, name: &str, body: &str) {
        let path = bin(root).join(name);
        fs::create_dir_all(bin(root)).unwrap();
        super::support::write_script(&path, body);
    }

    /// A repo whose PATH holds only stubs and git.
    fn sandbox() -> Repo {
        let repo = Repo::new();
        let git = std::env::split_paths(&std::env::var_os("PATH").unwrap())
            .map(|dir| dir.join("git"))
            .find(|path| path.is_file())
            .unwrap();
        fake(
            repo.root.path(),
            "git",
            &format!("exec '{}' \"$@\"", git.display()),
        );
        repo
    }

    fn home(repo: &Repo) -> PathBuf {
        repo.root.path().join("home")
    }

    fn setup_in(repo: &Repo, dir: &Path, args: &[&str]) -> Output {
        let path = bin(repo.root.path()).display().to_string();
        let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_oncebitten"));
        command
            .arg("setup")
            .args(args)
            .current_dir(dir)
            .env_clear()
            .env("PATH", path)
            .env("HOME", home(repo))
            .env("XDG_CONFIG_HOME", repo.root.path().join("xdg-config"))
            .env("XDG_DATA_HOME", repo.root.path().join("data"))
            .env(
                "GIT_CONFIG_GLOBAL",
                repo.root.path().join("empty.gitconfig"),
            )
            .stdin(std::process::Stdio::null());
        command.output().unwrap()
    }

    fn setup(repo: &Repo, args: &[&str]) -> Output {
        setup_in(repo, &repo.project(), args)
    }

    fn host_line<'a>(output: &'a str, host: &str) -> &'a str {
        output
            .lines()
            .find(|line| line.trim_start().starts_with(&format!("{host} ")))
            .unwrap_or_else(|| panic!("no `{host}` line in:\n{output}"))
    }

    #[test]
    fn dry_run_prints_the_plan_and_writes_nothing() {
        let repo = sandbox();
        fs::create_dir_all(home(&repo).join(".claude")).unwrap();
        fake(repo.root.path(), "prek", PREK);
        repo.write("Cargo.toml", "[package]\nname = \"x\"\n");
        let before = files_under(repo.root.path());
        let output = setup(&repo, &["--dry-run"]);
        assert_eq!(code(&output), 0, "{}", both(&output));
        let out = stdout(&output);
        assert!(
            host_line(&out, "claude").contains("would install capture, steer, post-edit"),
            "{out}"
        );
        assert!(out.contains("would enable rust-no-unwrap"), "{out}");
        assert!(out.contains("would add oncebitten-gate-python"), "{out}");
        assert!(
            out.contains("would run prek install --hook-type pre-push"),
            "{out}"
        );
        assert!(out.contains("dry run: nothing written"), "{out}");
        assert!(
            out.ends_with(
                "next: tell your agent one rule in one sentence: \"Never use X, use Y\"\n"
            ),
            "{out}"
        );
        assert_eq!(files_under(repo.root.path()), before);
    }

    #[test]
    fn without_yes_and_without_a_terminal_setup_refuses() {
        let repo = sandbox();
        fs::create_dir_all(home(&repo).join(".codex")).unwrap();
        let before = files_under(repo.root.path());
        let output = setup(&repo, &[]);
        assert_eq!(code(&output), 2, "{}", both(&output));
        assert!(
            both(&output).contains("rerun with --yes"),
            "{}",
            both(&output)
        );
        assert_eq!(files_under(repo.root.path()), before);
    }

    #[test]
    fn yes_installs_everything_and_a_second_run_changes_nothing() {
        let repo = sandbox();
        fs::create_dir_all(home(&repo).join(".claude")).unwrap();
        fs::create_dir_all(home(&repo).join(".cursor")).unwrap();
        fake(repo.root.path(), "prek", PREK);
        repo.write(
            ".pre-commit-config.yaml",
            "repos:\n  - repo: local\n    hooks:\n      - id: fmt\n        entry: cargo fmt\n        language: system\n",
        );
        let output = setup(&repo, &["--yes"]);
        assert_eq!(code(&output), 0, "{}", both(&output));
        let out = stdout(&output);
        assert!(
            host_line(&out, "claude").contains("installed capture, steer, post-edit"),
            "{out}"
        );
        assert!(
            host_line(&out, "cursor").contains("installed capture, steer; unsupported post-edit"),
            "{out}"
        );
        assert!(!out.contains("codex"), "{out}");
        let settings = fs::read_to_string(home(&repo).join(".claude/settings.json")).unwrap();
        for command in [
            "capture --host claude",
            "steer --host claude",
            "post-edit --host claude",
        ] {
            assert!(settings.contains(command), "{settings}");
        }
        let config = fs::read_to_string(repo.project().join(".pre-commit-config.yaml")).unwrap();
        assert!(config.contains("      - id: fmt\n"), "{config}");
        assert_eq!(config.matches("oncebitten-gate").count(), 1, "{config}");
        assert!(repo.project().join(".git/hooks/pre-push").is_file());

        let before = files_under(repo.root.path());
        let again = setup(&repo, &[]);
        assert_eq!(code(&again), 0, "{}", both(&again));
        let out = stdout(&again);
        assert!(out.contains("nothing to change: already set up"), "{out}");
        assert!(
            host_line(&out, "claude").contains("already present capture, steer, post-edit"),
            "{out}"
        );
        assert!(out.contains("pre-push hook  already installed"), "{out}");
        assert_eq!(files_under(repo.root.path()), before);
        let calls = fs::read_to_string(bin(repo.root.path()).join("prek.calls")).unwrap();
        assert_eq!(calls, "prek install --hook-type pre-push\n");
    }

    #[test]
    fn a_plugin_host_gets_only_what_its_plugin_lacks() {
        let repo = sandbox();
        write(
            &home(&repo).join(".claude/plugins/installed_plugins.json"),
            CLAUDE_PLUGIN,
        );
        write(&home(&repo).join(".copilot/config.json"), COPILOT_PLUGIN);
        let output = setup(&repo, &["--yes"]);
        assert_eq!(code(&output), 0, "{}", both(&output));
        let out = stdout(&output);
        assert!(
            host_line(&out, "claude").contains("plugin covers capture, steer, post-edit"),
            "{out}"
        );
        assert!(!home(&repo).join(".claude/settings.json").exists());
        assert!(
            host_line(&out, "copilot")
                .contains("installed steer, post-edit; plugin covers capture"),
            "{out}"
        );
        let hooks = home(&repo).join(".copilot/hooks");
        assert!(!hooks.join("oncebitten.json").exists());
        assert!(hooks.join("oncebitten-steer.json").is_file());
        assert!(hooks.join("oncebitten-post-edit.json").is_file());
    }

    #[test]
    fn without_a_hook_runner_setup_writes_the_git_hook_once() {
        let repo = sandbox();
        let hook = repo.project().join(".git/hooks/pre-push");
        let out = stdout(&setup(&repo, &["--dry-run"]));
        assert!(out.contains("pre-push hook  would write"), "{out}");
        assert!(!hook.exists());
        let output = setup(&repo, &["--yes"]);
        assert_eq!(code(&output), 0, "{}", both(&output));
        let out = stdout(&output);
        assert!(out.contains("pre-push hook  wrote"), "{out}");
        assert!(out.contains("none found"), "{out}");
        assert!(!out.contains("not checked"), "{out}");
        let again = stdout(&setup(&repo, &["--yes"]));
        assert!(
            again.contains("pre-push hook  already installed"),
            "{again}"
        );
    }

    #[test]
    fn setup_leaves_a_hook_it_did_not_write_and_ends_by_saying_so() {
        let repo = sandbox();
        let hook = repo.project().join(".git/hooks/pre-push");
        fs::create_dir_all(hook.parent().unwrap()).unwrap();
        super::support::write_script(&hook, "exec make lint");
        let before = fs::read_to_string(&hook).unwrap();
        let unchecked = |out: &str| {
            let last = out.lines().last().unwrap().to_owned();
            assert!(
                last.contains("pushes from this machine are not checked; add this line to")
                    && last.contains("oncebitten gate pre-push || exit 1"),
                "{out}"
            );
        };
        unchecked(&stdout(&setup(&repo, &["--yes"])));
        assert_eq!(fs::read_to_string(&hook).unwrap(), before);

        fs::remove_file(&hook).unwrap();
        let shared = repo.root.path().join("shared-hooks");
        repo.git(&["config", "core.hooksPath", shared.to_str().unwrap()]);
        unchecked(&stdout(&setup(&repo, &["--yes"])));
        assert!(!shared.exists() && !hook.exists());
    }

    #[test]
    fn a_failing_hook_runner_ends_with_the_command_to_run() {
        let repo = sandbox();
        fake(repo.root.path(), "prek", "exit 1");
        let failed = setup(&repo, &["--yes"]);
        assert_eq!(code(&failed), 1, "{}", both(&failed));
        let out = stdout(&failed);
        assert!(
            out.lines()
                .last()
                .unwrap()
                .contains("not checked; run: prek install"),
            "{out}"
        );

        fake(repo.root.path(), "prek", PREK);
        let out = stdout(&setup(&repo, &["--yes"]));
        assert!(!out.contains("not checked"), "{out}");
    }

    /// Pushes `branch` to a bare remote through the hook setup wrote.
    fn push(repo: &Repo, args: &[&str]) -> Output {
        let path = format!("{}:/usr/bin:/bin", bin(repo.root.path()).display());
        std::process::Command::new("git")
            .arg("push")
            .args(args)
            .current_dir(repo.project())
            .env_clear()
            .env("PATH", path)
            .env("HOME", home(repo))
            .env("XDG_CONFIG_HOME", repo.root.path().join("xdg-config"))
            .env("XDG_DATA_HOME", repo.root.path().join("data"))
            .output()
            .unwrap()
    }

    #[test]
    fn the_written_hook_blocks_a_push_that_breaks_a_rule() {
        let repo = sandbox();
        let remote = repo.root.path().join("remote.git");
        repo.git(&["init", "-q", "--bare", remote.to_str().unwrap()]);
        repo.git(&["remote", "add", "origin", remote.to_str().unwrap()]);
        repo.write("app.py", "x = 1\n");
        repo.write(
            ".oncebitten/config.toml",
            "[rules]\nuse_examples = [\"py-utcnow\"]\n",
        );
        repo.commit_all("start");
        assert_eq!(code(&setup(&repo, &["--yes"])), 0);
        let first = push(&repo, &["origin", "HEAD:refs/heads/main"]);
        assert!(first.status.success(), "{}", both(&first));

        repo.write("bad.py", "now = datetime.utcnow()\n");
        repo.commit_all("bad");
        for target in ["HEAD:refs/heads/main", "HEAD:refs/heads/new-branch"] {
            let blocked = push(&repo, &["origin", target]);
            assert!(!blocked.status.success(), "{}", both(&blocked));
            assert!(both(&blocked).contains("bad.py:1"), "{}", both(&blocked));
        }
        // A deleted branch sends no code.
        let deleted = push(&repo, &["origin", ":refs/heads/main"]);
        assert!(!both(&deleted).contains("bad.py"), "{}", both(&deleted));

        repo.write("bad.py", "now = datetime.now(UTC)\n");
        repo.commit_all("fixed");
        let fixed = push(&repo, &["origin", "HEAD:refs/heads/new-branch"]);
        assert!(fixed.status.success(), "{}", both(&fixed));
    }

    #[test]
    fn setup_ends_with_what_the_starter_rules_find_and_one_next_step() {
        let repo = sandbox();
        repo.write("app.py", "import x\nnow = datetime.utcnow()\n");
        repo.write("web.js", "import a from \"a\";\n");
        repo.commit_all("start");
        let out = stdout(&setup(&repo, &["--dry-run"]));
        let tail = &out[out.find("starter rules").unwrap()..];
        assert_eq!(
            tail,
            "starter rules, run on 2 tracked file(s):\n  \
             py-utcnow      1 hit in 1 file\n                   \
             app.py:2: datetime.utcnow()\n  \
             js-moment      finds nothing\n  \
             py-no-print    finds nothing\n\
             next: tell your agent one rule in one sentence: \
             \"Never use datetime.utcnow(), use datetime.now(UTC)\"\n"
        );
    }

    #[test]
    fn setup_leaves_the_whole_crate_preset_off_when_it_would_stop_every_push() {
        let repo = sandbox();
        repo.write("Cargo.toml", "[package]\nname = \"x\"\n");
        repo.write("src/main.rs", "fn main() { Some(1).unwrap(); }\n");
        repo.commit_all("start");
        let out = stdout(&setup(&repo, &["--dry-run"]));
        assert!(out.contains("left rust-no-unwrap off"), "{out}");
        assert!(!out.contains("would enable"), "{out}");
        assert!(out.contains("rust-no-unwrap 1 hit in 1 file"), "{out}");

        repo.write(
            ".oncebitten/config.toml",
            "[rules]\nuse_examples = [\"rust-no-unwrap\"]\n",
        );
        let out = stdout(&setup(&repo, &["--dry-run"]));
        assert!(
            out.contains("already enabled: rust-no-unwrap") && !out.contains("left rust"),
            "{out}"
        );
    }

    #[test]
    fn outside_a_repository_setup_skips_the_repository_steps() {
        let repo = sandbox();
        fs::create_dir_all(home(&repo).join(".pi")).unwrap();
        let outside = repo.root.path().join("outside");
        fs::create_dir_all(&outside).unwrap();
        let output = setup_in(&repo, &outside, &["--yes"]);
        assert_eq!(code(&output), 0, "{}", both(&output));
        let out = stdout(&output);
        assert!(
            out.contains("not inside a git repository; skipped presets and the pre-push gate"),
            "{out}"
        );
        assert!(
            host_line(&out, "pi").contains("installed capture, steer, post-edit"),
            "{out}"
        );
    }

    #[test]
    fn a_named_host_is_set_up_even_when_not_found() {
        let repo = sandbox();
        let output = setup(&repo, &["--yes", "--host", "opencode"]);
        assert_eq!(code(&output), 0, "{}", both(&output));
        let out = stdout(&output);
        assert!(
            host_line(&out, "opencode").contains("installed capture, steer; unsupported post-edit"),
            "{out}"
        );
        assert!(home(&repo)
            .join(".config/opencode/plugins/oncebitten.js")
            .is_file());
    }

    #[test]
    fn hooks_install_all_covers_every_found_host() {
        let repo = sandbox();
        fs::create_dir_all(home(&repo).join(".codex")).unwrap();
        fs::create_dir_all(home(&repo).join(".pi")).unwrap();
        let path = bin(repo.root.path()).display().to_string();
        let output = repo.run(
            &["hooks", "install", "--host", "all", "--scope", "user"],
            &[("PATH", &path)],
        );
        assert_eq!(code(&output), 0, "{}", both(&output));
        let out = stdout(&output);
        assert!(
            out.contains("codex:") && out.contains("pi:") && !out.contains("claude:"),
            "{out}"
        );
        assert!(home(&repo).join(".codex/hooks.json").is_file());
        assert!(home(&repo)
            .join(".pi/agent/extensions/oncebitten-post-edit.js")
            .is_file());
    }

    #[test]
    fn doctor_reports_the_post_edit_hook_per_host() {
        let repo = sandbox();
        fs::create_dir_all(home(&repo).join(".claude")).unwrap();
        fs::create_dir_all(home(&repo).join(".cursor")).unwrap();
        write(
            &home(&repo).join(".codex/config.toml"),
            "[plugins.\"oncebitten@oncebitten\"]\n",
        );
        let path = bin(repo.root.path()).display().to_string();
        let doctor = || stdout(&repo.run(&["doctor"], &[("PATH", &path)]));
        let out = doctor();
        assert!(
            out.contains("warn  post-edit claude: host found, post-edit hook not installed"),
            "{out}"
        );
        assert!(
            out.contains("ok    post-edit codex: the oncebitten plugin runs it"),
            "{out}"
        );
        assert!(
            out.contains("ok    capture codex: the oncebitten plugin runs it"),
            "{out}"
        );
        assert!(
            out.contains("ok    post-edit cursor: unsupported: no post-edit hook on cursor"),
            "{out}"
        );
        let output = setup(&repo, &["--yes", "--host", "claude"]);
        assert_eq!(code(&output), 0, "{}", both(&output));
        let out = doctor();
        assert!(out.contains("ok    post-edit claude: hook in"), "{out}");
    }

    /// A prek that writes and removes its hook as the real one does (prek 0.6.2).
    const REAL_PREK: &str = "PATH=/usr/bin:/bin; h=.git/hooks/pre-push; mkdir -p .git/hooks; [ -f $h ] && mv $h $h.legacy; printf '#!/bin/sh\\n# File generated by prek: https://github.com/j178/prek\\nexec prek hook-impl\\n' > $h; chmod +x $h";

    fn text(path: PathBuf) -> String {
        fs::read_to_string(path).unwrap()
    }

    #[test]
    fn remove_undoes_setup_and_keeps_rules_config_and_records() {
        let repo = sandbox();
        let settings = home(&repo).join(".claude/settings.json");
        let theirs = r#"{"hooks":{"Stop":[{"hooks":[{"type":"command","command":"say done"}]}]},"model":"opus"}"#;
        super::write(&settings, theirs);
        super::write(&repo.project().join(".oncebitten/rules/r/rule.toml"), "x");
        assert_eq!(code(&setup(&repo, &["--yes"])), 0);
        assert!(text(settings.clone()).contains("oncebitten"));
        let before = super::files_under(repo.root.path());

        let dry = setup(&repo, &["--remove", "--dry-run"]);
        assert_eq!(code(&dry), 0, "{}", both(&dry));
        assert_eq!(super::files_under(repo.root.path()), before);
        assert_eq!(code(&setup(&repo, &["--remove"])), 2);
        assert_eq!(super::files_under(repo.root.path()), before);

        let output = setup(&repo, &["--remove", "--yes"]);
        assert_eq!(code(&output), 0, "{}", both(&output));
        assert!(!repo.project().join(".git/hooks/pre-push").exists());
        assert!(!repo.project().join(".pre-commit-config.yaml").exists());
        let left: serde_json::Value = serde_json::from_str(&text(settings)).unwrap();
        assert_eq!(
            left,
            serde_json::from_str::<serde_json::Value>(theirs).unwrap()
        );
        assert!(repo
            .project()
            .join(".oncebitten/rules/r/rule.toml")
            .exists());
        assert!(
            stdout(&output).contains("still there: "),
            "{}",
            both(&output)
        );

        let after = super::files_under(repo.root.path());
        let again = setup(&repo, &["--remove", "--yes"]);
        assert_eq!(code(&again), 0, "{}", both(&again));
        assert!(
            stdout(&again).contains("nothing to remove"),
            "{}",
            both(&again)
        );
        assert_eq!(super::files_under(repo.root.path()), after);
    }

    #[test]
    fn remove_restores_the_hook_a_runner_set_aside() {
        let repo = sandbox();
        let hook = repo.project().join(".git/hooks/pre-push");
        fs::create_dir_all(hook.parent().unwrap()).unwrap();
        super::support::write_script(&hook, "exec make lint");
        let mine = text(hook.clone());
        let config = repo.project().join(".pre-commit-config.yaml");
        let theirs = "repos:\n  - repo: local\n    hooks:\n      - id: fmt\n";
        super::write(&config, theirs);
        fake(repo.root.path(), "prek", REAL_PREK);
        assert_eq!(code(&setup(&repo, &["--yes"])), 0);
        assert!(text(hook.clone()).contains("generated by prek"));

        let output = setup(&repo, &["--remove", "--yes"]);
        assert_eq!(code(&output), 0, "{}", both(&output));
        assert_eq!(text(hook), mine);
        assert_eq!(text(config), theirs);
    }

    #[test]
    fn remove_keeps_a_runner_hook_that_setup_did_not_install() {
        let repo = sandbox();
        let hook = repo.project().join(".git/hooks/pre-push");
        fs::create_dir_all(hook.parent().unwrap()).unwrap();
        super::support::write_script(&hook, "# File generated by prek\nexec prek hook-impl");
        let config = repo.project().join(".pre-commit-config.yaml");
        let theirs = "repos:\n  - repo: local\n    hooks:\n      - id: fmt\n";
        super::write(&config, theirs);
        assert_eq!(code(&setup(&repo, &["--yes"])), 0);

        let output = setup(&repo, &["--remove", "--yes"]);
        assert_eq!(code(&output), 0, "{}", both(&output));
        assert!(stdout(&output).contains("kept: "), "{}", both(&output));
        assert!(hook.exists());
        assert_eq!(text(config), theirs);
    }

    #[test]
    fn remove_names_what_only_a_person_may_edit() {
        let repo = sandbox();
        let hook = repo.project().join(".git/hooks/pre-push");
        fs::create_dir_all(hook.parent().unwrap()).unwrap();
        super::support::write_script(&hook, "make lint\noncebitten gate pre-push || exit 1");
        let prek = repo.project().join("prek.toml");
        super::write(
            &prek,
            "[[repos]]\nrepo = \"local\"\nhooks = [\n  { id = \"x\" }\n]\n",
        );
        let before = text(hook.clone());

        let output = setup(&repo, &["--remove", "--yes"]);
        assert_eq!(code(&output), 1, "{}", both(&output));
        let out = stdout(&output);
        assert!(
            out.contains("left for you: ") && out.contains("delete the line that runs oncebitten"),
            "{out}"
        );
        assert_eq!(text(hook), before);
    }

    #[test]
    fn remove_leaves_no_runner_hook_without_a_config_it_accepts() {
        for (runner, shared, exit) in [
            ("pre-commit", true, 0),
            ("pre-commit", false, 0),
            ("prek", true, 1),
        ] {
            let repo = sandbox();
            let hooks = match shared {
                true => repo.root.path().join("shared"),
                false => repo.project().join(".git/hooks"),
            };
            if shared {
                repo.git(&["config", "core.hooksPath", hooks.to_str().unwrap()]);
            }
            fs::create_dir_all(&hooks).unwrap();
            let theirs = hooks.join(if shared { "pre-push" } else { "pre-commit" });
            super::support::write_script(&theirs, &format!("# File generated by {runner}: x"));
            let before = text(theirs.clone());
            assert!(setup(&repo, &["--yes"]).status.code().is_some());
            let config = repo.project().join(".pre-commit-config.yaml");
            assert!(config.exists());

            let output = setup(&repo, &["--remove", "--yes"]);
            assert_eq!(code(&output), exit, "{runner} {shared}: {}", both(&output));
            assert_eq!(text(theirs), before);
            match runner {
                "prek" => assert!(
                    stdout(&output).contains("refuses without a hook"),
                    "{}",
                    both(&output)
                ),
                _ => assert_eq!(text(config), "repos: []\n"),
            }
        }
    }

    /// What `prek install` (0.6.2) does with Git 2.54 or later.
    const REGISTERING_PREK: &str = "PATH=/usr/bin:/bin; git config --add prek.managedHook pre-push; git config hook.prek-managed-pre-push.event pre-push; git config hook.prek-managed-pre-push.command 'exec prek hook-impl'";

    #[test]
    fn remove_unregisters_a_hook_that_prek_keeps_in_the_git_config() {
        let repo = sandbox();
        fake(repo.root.path(), "prek", REGISTERING_PREK);
        let config = repo.project().join(".git/config");
        let before = text(config.clone());
        assert_eq!(code(&setup(&repo, &["--yes"])), 0);
        assert!(text(config.clone()).contains("prek-managed-pre-push"));
        let again = setup(&repo, &["--yes"]);
        assert!(stdout(&again).contains("already"), "{}", both(&again));

        let output = setup(&repo, &["--remove", "--yes"]);
        assert_eq!(code(&output), 0, "{}", both(&output));
        assert_eq!(text(config), before);
        assert!(!repo.project().join(".pre-commit-config.yaml").exists());
    }

    #[test]
    fn the_leftover_hook_quotes_a_path_with_an_apostrophe() {
        let repo = sandbox();
        assert_eq!(code(&setup(&repo, &["--yes"])), 0);
        let script = text(repo.project().join(".git/hooks/pre-push"));
        let exe = script
            .lines()
            .find(|line| line.starts_with("exe="))
            .unwrap();
        let dir = repo.root.path().join("bob's hooks");
        fs::create_dir(&dir).unwrap();
        let hook = dir.join("pre-push");
        fs::write(&hook, script.replace(exe, "exe='/gone/oncebitten'")).unwrap();
        let sh = |args: &[&str]| {
            std::process::Command::new("sh")
                .args(args)
                .env("PATH", "/usr/bin:/bin")
                .output()
                .unwrap()
        };
        let said = both(&sh(&[hook.to_str().unwrap()]));
        let remove = &said[said.find("rm '").expect("a command")..];
        let done = sh(&["-c", remove.trim()]);
        assert_eq!(code(&done), 0, "{said}{}", both(&done));
        assert!(!hook.exists());
    }

    #[test]
    fn the_hook_setup_wrote_says_what_to_do_when_the_binary_is_gone() {
        let repo = sandbox();
        assert_eq!(code(&setup(&repo, &["--yes"])), 0);
        let hook = repo.project().join(".git/hooks/pre-push");
        let script = text(hook.clone());
        let exe = script
            .lines()
            .find(|line| line.starts_with("exe="))
            .unwrap();
        fs::write(&hook, script.replace(exe, "exe='/gone/oncebitten'")).unwrap();
        repo.write("a.txt", "a\n");
        repo.commit_all("a");
        let remote = repo.root.path().join("remote.git");
        repo.git(&["init", "-q", "--bare", remote.to_str().unwrap()]);
        repo.git(&["remote", "add", "origin", remote.to_str().unwrap()]);

        let refused = push(&repo, &["-u", "origin", "HEAD"]);
        assert_ne!(code(&refused), 0, "{}", both(&refused));
        let said = both(&refused);
        assert!(said.contains("oncebitten is no longer installed"), "{said}");
        let line = said.lines().find(|line| line.contains(": rm '")).unwrap();
        let remove = &line[line.find("rm '").unwrap()..];
        let status = std::process::Command::new("sh")
            .args(["-c", remove])
            .status();
        assert!(status.unwrap().success());
        let output = push(&repo, &["-u", "origin", "HEAD"]);
        assert_eq!(code(&output), 0, "{}", both(&output));
    }

    #[test]
    fn the_hook_setup_wrote_names_an_older_binary_found_first_and_replaces_it() {
        let repo = sandbox();
        assert_eq!(code(&setup(&repo, &["--yes"])), 0);
        let hook = repo.project().join(".git/hooks/pre-push");
        let old = repo.root.path().join("bob's old");
        fs::create_dir(&old).unwrap();
        // What 0.8.3 does: it has the gate, but no --git-hook.
        super::support::write_script(
            &old.join("oncebitten"),
            "case \"$*\" in --version) echo oncebitten 0.8.3 ;; *--git-hook*) exit 2 ;; esac",
        );
        let sh = |path: &Path, args: &[&str]| {
            std::process::Command::new("sh")
                .args(args)
                .env("PATH", format!("{}:/usr/bin:/bin", path.display()))
                .current_dir(repo.project())
                .stdin(std::process::Stdio::null())
                .output()
                .unwrap()
        };
        let refused = sh(&old, &[hook.to_str().unwrap(), "origin"]);
        assert_eq!(code(&refused), 1, "{}", both(&refused));
        let said = both(&refused);
        let named = format!(
            "{} is oncebitten 0.8.3, and this hook needs {} or later",
            old.join("oncebitten").display(),
            env!("CARGO_PKG_VERSION")
        );
        assert!(said.contains(&named), "{said}");
        assert!(!said.contains("no longer installed"), "{said}");

        // The printed command, with a stand-in for the download.
        fake(
            repo.root.path(),
            "curl",
            "echo 'printf %s \"$ONCEBITTEN_INSTALL_DIR\"'",
        );
        let fix = &said[said.find("run: ").expect("a command") + 5..];
        let ran = sh(&bin(repo.root.path()), &["-c", fix.trim()]);
        assert_eq!(stdout(&ran), old.to_str().unwrap(), "{said}{}", both(&ran));

        super::support::write_script(&old.join("oncebitten"), "node old.js; exit 2");
        let npm = both(&sh(&old, &[hook.to_str().unwrap(), "origin"]));
        assert!(
            npm.contains("run: npm install -g oncebitten@latest"),
            "{npm}"
        );
    }

    #[test]
    fn the_pre_commit_hook_names_the_file_to_edit_when_the_binary_is_gone() {
        let repo = sandbox();
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("packaging/git/pre-push.sh");
        let run = |stage: Option<&str>| {
            let output = std::process::Command::new("sh")
                .arg(&script)
                .envs(stage.map(|stage| ("PREK_HOOK_STAGE", stage)))
                .current_dir(repo.project())
                .env(
                    "PATH",
                    format!("{}:/usr/bin:/bin", bin(repo.root.path()).display()),
                )
                .output()
                .unwrap();
            assert_eq!(code(&output), 1, "{}", both(&output));
            both(&output)
        };
        let config = repo.project().join(".pre-commit-config.yaml");
        super::write(
            &config,
            &oncebitten::setup::with_gate_hook(None, "oncebitten-gate-system", "v1"),
        );
        let said = run(None);
        assert!(said.contains("oncebitten is no longer installed"), "{said}");
        assert!(
            said.contains(".pre-commit-config.yaml'; pre-commit uninstall --hook-type pre-push"),
            "{said}"
        );

        let commit = repo.project().join(".git/hooks/pre-commit");
        super::write(&commit, "# File generated by pre-commit: x\n");
        let said = run(None);
        assert!(
            said.contains("with: repos: []") && !said.contains("rm '"),
            "{said}"
        );
        super::write(&commit, "# File generated by prek: x\n");
        let said = run(Some("pre-push"));
        assert!(
            said.contains("run prek uninstall") && !said.contains("rm '"),
            "{said}"
        );

        let theirs = "repos:\n  - repo: local\n    hooks:\n      - id: fmt\n";
        super::write(
            &config,
            &oncebitten::setup::with_gate_hook(Some(theirs), "oncebitten-gate-system", "v1"),
        );
        let said = run(None);
        assert!(
            said.contains("delete the https://github.com/bcmyguest/oncebitten entry"),
            "{said}"
        );

        fake(repo.root.path(), "oncebitten", "echo ran \"$@\"; exit 1");
        assert!(run(None).contains("ran gate pre-push"));
    }
}
