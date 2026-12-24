use crate::support;

use oncebitten::doctor::{gate_hook_id, parse_version};

#[test]
fn parse_version_reads_the_first_dotted_triple() {
    assert_eq!(parse_version("pre-commit 4.6.0\n"), Some((4, 6, 0)));
    assert_eq!(parse_version("pre-commit 3.2.0"), Some((3, 2, 0)));
    assert_eq!(parse_version("pre-commit 3.1"), None);
    assert_eq!(parse_version("pre-commit"), None);
}

#[test]
fn versions_compare_numerically() {
    assert!(parse_version("x 3.10.0").unwrap() >= oncebitten::doctor::MIN_PRE_COMMIT);
    assert!(parse_version("x 3.1.9").unwrap() < oncebitten::doctor::MIN_PRE_COMMIT);
}

#[test]
fn gate_hook_id_finds_either_hook() {
    let config = "repos:\n  - repo: https://github.com/bcmyguest/oncebitten\n    rev: v1\n    hooks:\n      - id: oncebitten-gate\n";
    assert_eq!(gate_hook_id(config), Some("oncebitten-gate"));
    assert_eq!(
        gate_hook_id("    hooks:\n      - id: \"oncebitten-gate-system\"  # pinned\n"),
        Some("oncebitten-gate-system")
    );
}

#[test]
fn gate_hook_id_ignores_other_hooks_and_comments() {
    assert_eq!(gate_hook_id("      - id: oncebitten-fmt\n"), None);
    assert_eq!(gate_hook_id("      # - id: oncebitten-gate\n"), None);
    assert_eq!(gate_hook_id(""), None);
}

#[test]
fn gate_hook_id_finds_the_python_hook() {
    assert_eq!(
        gate_hook_id("      - id: oncebitten-gate-python\n"),
        Some("oncebitten-gate-python")
    );
}

#[cfg(unix)]
mod cli {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::process::Output;

    use oncebitten::proof::{self, BackendKind};
    use oncebitten::replay::{LocalRunner, Verdict};
    use oncebitten::rule::load_rule;

    use super::support::{both, code, stdout, Repo};

    const CHECKER: &str = env!("CARGO_BIN_EXE_oncebitten-checker");
    const GATE_HOOK: &str =
        "repos:\n  - repo: https://github.com/bcmyguest/oncebitten\n    rev: v1\n    hooks:\n      - id: oncebitten-gate\n";

    fn bin(repo: &Repo) -> PathBuf {
        repo.root.path().join("bin")
    }

    /// Puts an executable shell script named `name` on the doctor's PATH.
    fn fake(repo: &Repo, name: &str, body: &str) {
        let dir = bin(repo);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        super::support::write_script(&path, body);
    }

    fn doctor(repo: &Repo) -> Output {
        fs::create_dir_all(bin(repo)).unwrap();
        let path = bin(repo).display().to_string();
        repo.run(&["doctor"], &[("PATH", &path)])
    }

    /// `doctor` in a project that requires OpenShell.
    fn doctor_with_openshell(repo: &Repo) -> Output {
        let path = bin(repo).display().to_string();
        repo.run(
            &["doctor"],
            &[("PATH", &path), ("ONCEBITTEN_SANDBOX_RUNTIME", "openshell")],
        )
    }

    fn line<'a>(output: &'a str, check: &str) -> &'a str {
        output
            .lines()
            .find(|line| line[6..].starts_with(&format!("{check}:")))
            .unwrap_or_else(|| panic!("no `{check}` line in:\n{output}"))
    }

    /// A repo every check passes on: pre-commit 4.6.0, the gate hook, a lock,
    /// a proven active rule, a reachable gateway and no agent hosts.
    fn healthy() -> Repo {
        let repo = Repo::new();
        fake(&repo, "pre-commit", "echo 'pre-commit 4.6.0'");
        fake(&repo, "openshell", "echo connected");
        with_git(&repo);
        fs::create_dir_all(push_hook(&repo).parent().unwrap()).unwrap();
        super::support::write_script(
            &push_hook(&repo),
            include_str!("../fixtures/git-hooks/pre-commit"),
        );
        repo.write(".pre-commit-config.yaml", GATE_HOOK);
        repo.add_example("py-utcnow", "active");
        let rule = load_rule(&repo.rule_dir("py-utcnow")).unwrap();
        let replayed = proof::replay_rule(
            &rule,
            &PathBuf::from(CHECKER),
            &LocalRunner,
            BackendKind::OpenShell,
        );
        assert_eq!(replayed.verdict, Verdict::Proven);
        let sync = repo.run(&["rules", "sync"], &[]);
        assert_eq!(code(&sync), 0, "{}", both(&sync));
        repo.commit_all("base");
        repo
    }

    /// The person's own config; a repository's cannot name a triage host.
    fn user_config(repo: &Repo, text: &str) {
        let dir = repo.root.path().join("xdg-config/oncebitten");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("config.toml"), text).unwrap();
    }

    /// Puts the real git on the doctor's PATH.
    fn with_git(repo: &Repo) {
        fake(
            repo,
            "git",
            &format!("PATH='{}' exec git \"$@\"", std::env::var("PATH").unwrap()),
        );
    }

    fn push_hook(repo: &Repo) -> PathBuf {
        repo.project().join(".git/hooks/pre-push")
    }

    #[test]
    fn a_gate_config_without_the_git_hook_warns() {
        let repo = healthy();
        fs::remove_file(push_hook(&repo)).unwrap();

        let output = doctor(&repo);

        assert_eq!(code(&output), 0, "{}", both(&output));
        let out = stdout(&output);
        let hook = line(&out, "git pre-push");
        assert!(hook.starts_with("warn"), "{out}");
        assert!(
            hook.contains("pushes from this machine are not checked"),
            "{out}"
        );
        assert!(
            hook.contains("pre-commit install --hook-type pre-push"),
            "{out}"
        );
    }

    #[test]
    fn a_hand_written_hook_that_runs_the_gate_counts() {
        let repo = healthy();
        super::support::write_script(&push_hook(&repo), "exec oncebitten gate pre-push");

        let out = stdout(&doctor(&repo));

        assert!(line(&out, "git pre-push").starts_with("ok"), "{out}");
    }

    #[test]
    fn a_hook_that_runs_the_gate_itself_needs_no_runner() {
        let repo = healthy();
        fs::remove_file(repo.root.path().join("bin/pre-commit")).unwrap();
        super::support::write_script(&push_hook(&repo), "exec oncebitten gate pre-push");

        let out = stdout(&doctor(&repo));

        assert!(line(&out, "pre-commit").contains("not needed"), "{out}");
    }

    #[test]
    fn the_hook_prek_installs_counts() {
        let repo = healthy();
        super::support::write_script(
            &push_hook(&repo),
            include_str!("../fixtures/git-hooks/prek"),
        );

        let out = stdout(&doctor(&repo));

        assert!(line(&out, "git pre-push").starts_with("ok"), "{out}");
    }

    #[test]
    fn a_hook_that_names_a_runner_only_in_comments_warns() {
        let repo = healthy();
        super::support::write_script(
            &push_hook(&repo),
            "# oncebitten gate pre-push (disabled)\n  # was: pre-commit\nexit 0",
        );

        let out = stdout(&doctor(&repo));

        assert!(line(&out, "git pre-push").starts_with("warn"), "{out}");
    }

    #[test]
    fn a_hook_git_ignores_because_it_is_not_executable_warns() {
        let repo = healthy();
        fs::set_permissions(push_hook(&repo), fs::Permissions::from_mode(0o644)).unwrap();

        let out = stdout(&doctor(&repo));

        assert!(line(&out, "git pre-push").starts_with("warn"), "{out}");
    }

    #[test]
    fn the_git_hook_is_looked_up_in_core_hooks_path() {
        let repo = healthy();
        repo.git(&["config", "core.hooksPath", "team-hooks"]);

        let out = stdout(&doctor(&repo));
        assert!(line(&out, "git pre-push").starts_with("warn"), "{out}");

        let hooks = repo.project().join("team-hooks");
        fs::create_dir_all(&hooks).unwrap();
        super::support::write_script(&hooks.join("pre-push"), "exec oncebitten gate pre-push");
        let out = stdout(&doctor(&repo));
        assert!(line(&out, "git pre-push").starts_with("ok"), "{out}");
    }

    #[test]
    fn a_linked_worktree_uses_the_shared_git_hook() {
        let repo = healthy();
        repo.git(&["worktree", "add", "-q", "../linked"]);
        let linked = repo.root.path().join("linked");
        let path = bin(&repo).display().to_string();
        let doctor = || stdout(&repo.spawn(&linked, &["doctor"], &[("PATH", &path)], None));

        let out = doctor();
        assert!(line(&out, "git pre-push").starts_with("ok"), "{out}");

        fs::remove_file(push_hook(&repo)).unwrap();
        let out = doctor();
        assert!(line(&out, "git pre-push").starts_with("warn"), "{out}");
    }

    #[test]
    fn a_pre_push_script_from_another_tool_warns() {
        let repo = healthy();
        fs::write(push_hook(&repo), "#!/bin/sh\nexit 0\n").unwrap();

        let out = stdout(&doctor(&repo));

        assert!(line(&out, "git pre-push").starts_with("warn"), "{out}");
    }

    fn home(repo: &Repo) -> PathBuf {
        repo.root.path().join("home")
    }

    fn files_under(dir: &Path) -> Vec<PathBuf> {
        let mut out = Vec::new();
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    out.extend(files_under(&path));
                } else {
                    out.push(path);
                }
            }
        }
        out
    }

    #[test]
    fn a_healthy_repo_passes_every_check() {
        let repo = healthy();

        let output = doctor_with_openshell(&repo);

        assert_eq!(code(&output), 0, "{}", both(&output));
        let out = stdout(&output);
        assert!(out.lines().all(|l| l.starts_with("ok  ")), "{out}");
        assert_eq!(line(&out, "config"), "ok    config: loads");
        assert_eq!(line(&out, "pre-commit"), "ok    pre-commit: version 4.6.0");
        assert_eq!(
            line(&out, "gate config"),
            "ok    gate config: oncebitten-gate in .pre-commit-config.yaml"
        );
        assert_eq!(
            line(&out, "proof py-utcnow"),
            "ok    proof py-utcnow: valid"
        );
        assert_eq!(
            line(&out, "capture claude"),
            "ok    capture claude: not installed"
        );
        assert_eq!(
            line(&out, "openshell"),
            "ok    openshell: gateway reachable"
        );
    }

    #[test]
    fn doctor_writes_nothing() {
        let repo = healthy();
        let data = repo.root.path().join("data");

        let output = doctor(&repo);

        assert_eq!(code(&output), 0, "{}", both(&output));
        assert_eq!(repo.git(&["status", "--porcelain"]), "");
        assert!(files_under(&data)
            .iter()
            .all(|path| !path.ends_with("events.db")));
        assert!(line(&stdout(&output), "evidence store").contains("empty"));
    }

    #[test]
    fn an_old_pre_commit_fails() {
        let repo = healthy();
        fake(&repo, "pre-commit", "echo 'pre-commit 3.1.0'");

        let output = doctor(&repo);

        assert_eq!(code(&output), 1, "{}", both(&output));
        let out = stdout(&output);
        let pre_commit = line(&out, "pre-commit");
        assert!(
            pre_commit.starts_with("fail  pre-commit: version 3.1.0"),
            "{out}"
        );
        assert!(
            pre_commit.contains("fix: install pre-commit 3.2.0 or later"),
            "{out}"
        );
    }

    #[test]
    fn a_missing_pre_commit_fails() {
        let repo = healthy();
        fs::remove_file(bin(&repo).join("pre-commit")).unwrap();

        let output = doctor(&repo);

        assert_eq!(code(&output), 1, "{}", both(&output));
        assert!(line(&stdout(&output), "pre-commit").starts_with("fail"));
    }

    #[test]
    fn a_config_without_the_gate_hook_fails() {
        let repo = healthy();
        repo.write(".pre-commit-config.yaml", "repos: []\n");

        let output = doctor(&repo);

        assert_eq!(code(&output), 1, "{}", both(&output));
        let out = stdout(&output);
        assert!(line(&out, "gate config").starts_with("fail"), "{out}");
        assert!(
            line(&out, "gate config").contains("pre-commit install --hook-type pre-push"),
            "{out}"
        );
    }

    #[test]
    fn a_lock_pinning_an_unknown_source_fails() {
        let repo = healthy();
        repo.write(
            ".oncebitten/rules.lock",
            &format!(
                "[[source]]\nname = \"team\"\nurl = \"file:///nowhere\"\ncommit = \"{}\"\n",
                "a".repeat(40)
            ),
        );

        let output = doctor(&repo);

        assert_eq!(code(&output), 1, "{}", both(&output));
        let out = stdout(&output);
        assert!(
            line(&out, "rules.lock").contains("pins source `team`, which the config does not name"),
            "{out}"
        );
    }

    #[test]
    fn a_missing_lock_warns() {
        let repo = healthy();
        fs::remove_file(repo.project().join(".oncebitten/rules.lock")).unwrap();

        let output = doctor(&repo);

        assert_eq!(code(&output), 0, "{}", both(&output));
        assert!(line(&stdout(&output), "rules.lock").starts_with("warn"));
    }

    #[test]
    fn a_stale_proof_of_a_block_rule_fails() {
        let repo = healthy();
        let file = repo.rule_dir("py-utcnow").join("rule.toml");
        let text = fs::read_to_string(&file).unwrap();
        fs::write(
            &file,
            text.replace("description = \"", "description = \"Edited. "),
        )
        .unwrap();

        let output = doctor(&repo);

        assert_eq!(code(&output), 1, "{}", both(&output));
        let out = stdout(&output);
        let proof = line(&out, "proof py-utcnow");
        assert!(proof.starts_with("fail"), "{out}");
        assert!(proof.contains("stale"), "{out}");
        assert!(
            proof.contains("fix: run oncebitten replay py-utcnow"),
            "{out}"
        );
    }

    #[test]
    fn a_missing_proof_of_an_active_steer_rule_fails() {
        let repo = healthy();
        repo.add_example("no-sudo", "active");
        repo.commit_all("steer");

        let output = doctor(&repo);

        assert_eq!(code(&output), 1, "{}", both(&output));
        let out = stdout(&output);
        let proof = line(&out, "proof no-sudo");
        assert!(proof.starts_with("fail"), "{out}");
        assert!(proof.contains("no replay proof"), "{out}");
    }

    #[test]
    fn an_invalid_rule_fails() {
        let repo = healthy();
        fs::write(
            repo.rule_dir("py-utcnow").join("rule.toml"),
            "id = \"py-utcnow\"\n",
        )
        .unwrap();

        let output = doctor(&repo);

        assert_eq!(code(&output), 1, "{}", both(&output));
        assert!(line(&stdout(&output), "rules").starts_with("fail"));
    }

    #[test]
    fn an_expired_exception_warns() {
        let repo = healthy();
        repo.write(
            ".oncebitten/exceptions.toml",
            "[[exception]]\nrule = \"py-utcnow\"\npaths = [\"src/**\"]\nreason = \"legacy\"\nexpires = \"2000-01-01\"\n",
        );

        let output = doctor(&repo);

        assert_eq!(code(&output), 0, "{}", both(&output));
        let out = stdout(&output);
        let exceptions = line(&out, "exceptions");
        assert!(
            exceptions
                .starts_with("warn  exceptions: expired: py-utcnow on src/** until 2000-01-01"),
            "{out}"
        );
    }

    #[test]
    fn a_rule_only_baseline_entry_warns() {
        let repo = healthy();
        repo.write(
            ".oncebitten/baseline.json",
            "{\"entries\": [{\"rule\": \"git-fails\"}]}\n",
        );

        let output = doctor(&repo);

        assert_eq!(code(&output), 0, "{}", both(&output));
        let out = stdout(&output);
        assert!(
            line(&out, "baseline").starts_with("warn  baseline: entry for git-fails is ignored"),
            "{out}"
        );
    }

    #[test]
    fn an_invalid_exceptions_file_fails() {
        let repo = healthy();
        repo.write(".oncebitten/exceptions.toml", "[[exception]]\nrule = 1\n");

        let output = doctor(&repo);

        assert_eq!(code(&output), 1, "{}", both(&output));
        assert!(line(&stdout(&output), "exceptions").starts_with("fail"));
    }

    #[test]
    fn a_present_host_without_the_hook_warns_until_installed() {
        let repo = healthy();
        fs::create_dir_all(home(&repo).join(".claude")).unwrap();

        let output = doctor(&repo);

        assert_eq!(code(&output), 0, "{}", both(&output));
        let out = stdout(&output);
        assert!(
            line(&out, "capture claude").starts_with(
                "warn  capture claude: host found, capture hook not installed \
                 (fix: oncebitten hooks install --host claude --scope user)"
            ),
            "{out}"
        );

        let install = repo.run(
            &["hooks", "install", "--host", "claude", "--scope", "user"],
            &[],
        );
        assert_eq!(code(&install), 0, "{}", both(&install));
        let output = doctor(&repo);
        assert!(
            line(&stdout(&output), "capture claude").starts_with("ok    capture claude: hook in"),
            "{}",
            both(&output)
        );
    }

    fn install_claude_hooks(repo: &Repo, scope: &str) {
        let install = repo.run(
            &["hooks", "install", "--host", "claude", "--scope", scope],
            &[],
        );
        assert_eq!(code(&install), 0, "{}", both(&install));
    }

    fn write_claude_plugin(repo: &Repo, version: &str) {
        let dir = home(repo).join(".claude/plugins");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("installed_plugins.json"),
            format!(
                r#"{{"version":2,"plugins":{{"oncebitten@market":[{{"scope":"user","version":"{version}"}}]}}}}"#
            ),
        )
        .unwrap();
    }

    #[test]
    fn a_plugin_beside_a_settings_hook_fails_until_one_is_removed() {
        let repo = healthy();
        write_claude_plugin(&repo, env!("CARGO_PKG_VERSION"));
        install_claude_hooks(&repo, "user");

        let output = doctor(&repo);

        assert_eq!(code(&output), 1, "{}", both(&output));
        let out = stdout(&output);
        let hooks = line(&out, "hooks claude");
        assert!(hooks.starts_with("fail"), "{hooks}");
        assert!(hooks.contains("the plugin and "), "{hooks}");
        assert!(
            hooks.ends_with("(fix: oncebitten hooks uninstall --host claude --scope user)"),
            "{hooks}"
        );

        let removed = repo.run(
            &["hooks", "uninstall", "--host", "claude", "--scope", "user"],
            &[],
        );
        assert_eq!(code(&removed), 0, "{}", both(&removed));
        let output = doctor(&repo);
        assert_eq!(code(&output), 0, "{}", both(&output));
        assert!(!stdout(&output).contains("hooks claude:"));
    }

    #[test]
    fn hooks_at_user_and_project_scope_fail() {
        let repo = healthy();
        install_claude_hooks(&repo, "user");
        install_claude_hooks(&repo, "project");

        let output = doctor(&repo);

        assert_eq!(code(&output), 1, "{}", both(&output));
        assert!(line(&stdout(&output), "hooks claude").starts_with("fail"));
    }

    #[test]
    fn a_duplicate_beside_hooks_only_that_file_runs_names_the_one_to_remove() {
        let repo = healthy();
        let config = home(&repo).join(".copilot/config.json");
        fs::create_dir_all(config.parent().unwrap()).unwrap();
        fs::write(config, r#"{"installedPlugins":[{"name":"oncebitten","marketplace":"oncebitten","enabled":true}]}"#).unwrap();
        let install = repo.run(
            &["hooks", "install", "--host", "copilot", "--scope", "user"],
            &[],
        );
        assert_eq!(code(&install), 0, "{}", both(&install));

        let out = stdout(&doctor(&repo));

        let hooks = line(&out, "hooks copilot");
        assert!(
            hooks.contains("capture runs from the plugin and "),
            "{hooks}"
        );
        assert!(
            hooks.contains("remove the oncebitten capture hook from "),
            "{hooks}"
        );
        assert!(!hooks.contains("uninstall"), "{hooks}");
    }

    #[test]
    fn a_plugin_older_than_the_command_line_warns() {
        let repo = healthy();
        write_claude_plugin(&repo, "0.0.1");

        let output = doctor(&repo);

        assert_eq!(code(&output), 0, "{}", both(&output));
        let out = stdout(&output);
        let version = line(&out, "hook version claude");
        assert!(version.starts_with("warn"), "{version}");
        assert!(version.contains("0.0.1"), "{version}");
        assert!(
            version.contains("claude plugin update oncebitten@market"),
            "{version}"
        );
    }

    #[test]
    fn a_settings_hook_that_runs_an_older_or_missing_binary_warns() {
        let repo = healthy();
        fake(&repo, "old hook", "echo 'oncebitten 0.0.1'");
        let old = bin(&repo).join("old hook");
        let settings = home(&repo).join(".claude/settings.json");
        fs::create_dir_all(settings.parent().unwrap()).unwrap();
        fs::write(
            &settings,
            format!(
                r#"{{"hooks":{{"UserPromptSubmit":[{{"hooks":[{{"type":"command","command":"'{}' capture --host claude"}}]}}]}}}}"#,
                old.display()
            ),
        )
        .unwrap();

        let out = stdout(&doctor(&repo));
        let version = line(&out, "hook version claude");
        assert!(version.starts_with("warn"), "{version}");
        assert!(version.contains("0.0.1"), "{version}");

        fs::remove_file(&old).unwrap();
        let out = stdout(&doctor(&repo));
        assert!(line(&out, "hook version claude").starts_with("warn"));

        // Beside the plugin the file is a duplicate, so advice to reinstall it would be wrong.
        write_claude_plugin(&repo, env!("CARGO_PKG_VERSION"));
        let out = stdout(&doctor(&repo));
        assert!(line(&out, "hooks claude").starts_with("fail"));
        assert!(!out.contains("hook version claude"), "{out}");
    }

    #[test]
    fn an_old_steer_hook_beside_a_current_capture_hook_warns() {
        let repo = healthy();
        install_claude_hooks(&repo, "user");
        fake(&repo, "old hook", "echo 'oncebitten 0.0.1'");
        let old = bin(&repo).join("old hook");
        let settings = home(&repo).join(".claude/settings.json");
        let current = fs::read_to_string(&settings).unwrap();
        let mut json: serde_json::Value = serde_json::from_str(&current).unwrap();
        for groups in json["hooks"].as_object_mut().unwrap().values_mut() {
            for hook in groups.as_array_mut().unwrap() {
                let command = &mut hook["hooks"][0]["command"];
                if command.as_str().unwrap().contains(" steer --host ") {
                    *command = format!("'{}' steer --host claude", old.display()).into();
                }
            }
        }
        fs::write(&settings, json.to_string()).unwrap();

        let out = stdout(&doctor(&repo));

        let version = line(&out, "hook version claude");
        assert!(version.contains("the steer hook in "), "{version}");
        assert!(version.contains("0.0.1"), "{version}");
    }

    #[test]
    fn a_host_on_path_counts_as_present() {
        let repo = healthy();
        fake(&repo, "codex", "exit 0");

        let output = doctor(&repo);

        assert!(line(&stdout(&output), "capture codex").starts_with("warn"));
    }

    #[test]
    fn a_machine_without_openshell_or_docker_is_ready_by_default() {
        let repo = healthy();
        fs::remove_file(bin(&repo).join("openshell")).unwrap();
        fs::remove_file(repo.rule_dir("py-utcnow").join("proof.json")).unwrap();

        let out = stdout(&doctor(&repo));

        assert!(line(&out, "replay").starts_with("ok    replay: runs on this machine"));
        assert!(!out.to_lowercase().contains("openshell"), "{out}");
        assert!(!has_line(&out, "docker"), "{out}");
    }

    #[test]
    fn a_missing_openshell_warns_only() {
        let repo = healthy();
        fs::remove_file(bin(&repo).join("openshell")).unwrap();

        let output = doctor_with_openshell(&repo);

        assert_eq!(code(&output), 0, "{}", both(&output));
        assert!(line(&stdout(&output), "openshell").starts_with("warn  openshell: not on PATH"));
    }

    #[test]
    fn an_unreachable_gateway_warns_only() {
        let repo = healthy();
        fake(&repo, "openshell", "echo 'Connection refused' >&2; exit 1");

        let output = doctor_with_openshell(&repo);

        assert_eq!(code(&output), 0, "{}", both(&output));
        let out = stdout(&output);
        let openshell = line(&out, "openshell");
        assert!(
            openshell.starts_with("warn  openshell: gateway unreachable"),
            "{out}"
        );
        assert!(openshell.contains("Connection refused"), "{out}");
    }

    #[test]
    fn no_configured_gateway_warns_even_when_status_exits_zero() {
        let repo = healthy();
        fake(
            &repo,
            "openshell",
            "echo 'Gateway Status'; echo; echo '  Status: No gateway configured.'",
        );

        let output = doctor_with_openshell(&repo);

        assert_eq!(code(&output), 0, "{}", both(&output));
        let out = stdout(&output);
        let openshell = line(&out, "openshell");
        assert!(
            openshell.starts_with("warn  openshell: no gateway configured"),
            "{out}"
        );
    }

    #[test]
    fn a_corrupt_evidence_store_fails() {
        let repo = healthy();
        repo.write("../data/oncebitten/events.db", "not a database");

        let output = doctor(&repo);

        assert_eq!(code(&output), 1, "{}", both(&output));
        assert!(line(&stdout(&output), "evidence store").starts_with("fail"));
    }

    #[test]
    fn a_store_other_accounts_can_read_warns() {
        use std::os::unix::fs::PermissionsExt;
        let repo = healthy();
        let db = repo.root.path().join("data/oncebitten/events.db");
        drop(oncebitten::store::Store::open(&db).unwrap());
        assert!(line(&stdout(&doctor(&repo)), "evidence store").starts_with("ok"));

        fs::set_permissions(&db, fs::Permissions::from_mode(0o644)).unwrap();

        let out = stdout(&doctor(&repo));
        let store = line(&out, "evidence store");
        assert!(
            store.starts_with("warn") && store.contains("chmod 600"),
            "{store}"
        );
    }

    fn has_line(output: &str, check: &str) -> bool {
        output
            .lines()
            .any(|line| line[6..].starts_with(&format!("{check}:")))
    }

    #[test]
    fn prek_stands_in_for_a_missing_pre_commit() {
        let repo = healthy();
        fs::remove_file(bin(&repo).join("pre-commit")).unwrap();
        fake(&repo, "prek", "echo 'prek 0.5.0'");

        let output = doctor(&repo);

        assert_eq!(code(&output), 0, "{}", both(&output));
        assert_eq!(
            line(&stdout(&output), "pre-commit"),
            "ok    pre-commit: prek version 0.5.0"
        );
    }

    #[test]
    fn prek_stands_in_for_an_old_pre_commit() {
        let repo = healthy();
        fake(&repo, "pre-commit", "echo 'pre-commit 3.1.0'");
        fake(&repo, "prek", "echo 'prek 0.1.5'");

        let output = doctor(&repo);

        assert_eq!(code(&output), 0, "{}", both(&output));
        assert_eq!(
            line(&stdout(&output), "pre-commit"),
            "ok    pre-commit: prek version 0.1.5"
        );
    }

    #[test]
    fn a_prek_without_the_pre_push_hook_type_fails() {
        let repo = healthy();
        fs::remove_file(bin(&repo).join("pre-commit")).unwrap();
        fake(&repo, "prek", "echo 'prek 0.1.4'");

        let output = doctor(&repo);

        assert_eq!(code(&output), 1, "{}", both(&output));
        let out = stdout(&output);
        let pre_commit = line(&out, "pre-commit");
        assert!(pre_commit.starts_with("fail"), "{out}");
        assert!(pre_commit.contains("prek version 0.1.4"), "{out}");
    }

    #[test]
    fn uvx_stands_in_for_pre_commit_and_prek() {
        let repo = healthy();
        fs::remove_file(bin(&repo).join("pre-commit")).unwrap();
        fake(&repo, "uvx", "exit 1");

        let output = doctor(&repo);

        assert_eq!(code(&output), 0, "{}", both(&output));
        let out = stdout(&output);
        let pre_commit = line(&out, "pre-commit");
        assert!(pre_commit.starts_with("ok    pre-commit: uvx"), "{out}");
        assert!(pre_commit.contains("uvx prek"), "{out}");
        assert!(pre_commit.contains("uvx pre-commit"), "{out}");
    }

    #[test]
    fn no_hook_runner_fails_naming_pre_commit_and_prek() {
        let repo = healthy();
        fs::remove_file(bin(&repo).join("pre-commit")).unwrap();

        let output = doctor(&repo);

        assert_eq!(code(&output), 1, "{}", both(&output));
        let out = stdout(&output);
        let pre_commit = line(&out, "pre-commit");
        assert!(pre_commit.starts_with("fail"), "{out}");
        assert!(
            pre_commit.contains("fix: install pre-commit 3.2.0 or later"),
            "{out}"
        );
        assert!(pre_commit.contains("uv tool install prek"), "{out}");
        assert!(
            pre_commit.contains("uvx prek install --hook-type pre-push"),
            "{out}"
        );
    }

    #[test]
    fn the_gate_hook_fix_names_prek_and_every_hook_id() {
        let repo = healthy();
        repo.write(".pre-commit-config.yaml", "repos: []\n");

        let output = doctor(&repo);

        let out = stdout(&output);
        let hook = line(&out, "gate config");
        assert!(hook.contains("oncebitten-gate-python"), "{out}");
        assert!(hook.contains("prek install --hook-type pre-push"), "{out}");
    }

    #[test]
    fn the_python_gate_hook_counts() {
        let repo = healthy();
        repo.write(
            ".pre-commit-config.yaml",
            &GATE_HOOK.replace("oncebitten-gate", "oncebitten-gate-python"),
        );

        let output = doctor(&repo);

        assert_eq!(
            line(&stdout(&output), "gate config"),
            "ok    gate config: oncebitten-gate-python in .pre-commit-config.yaml"
        );
    }

    #[test]
    fn a_missing_openshell_names_its_installer() {
        let repo = healthy();
        fs::remove_file(bin(&repo).join("openshell")).unwrap();

        let output = doctor_with_openshell(&repo);

        let out = stdout(&output);
        assert!(
            line(&out, "openshell").contains(
                "curl -LsSf https://raw.githubusercontent.com/NVIDIA/OpenShell/main/install.sh | sh"
            ),
            "{out}"
        );
    }

    #[test]
    fn a_missing_program_of_a_block_rule_fails_with_its_installer() {
        let repo = healthy();
        repo.add_example("rust-no-unwrap", "active");

        let output = doctor(&repo);

        assert_eq!(code(&output), 1, "{}", both(&output));
        let out = stdout(&output);
        let cargo = line(&out, "cargo");
        assert!(
            cargo.starts_with("fail  cargo: not on PATH, in")
                && cargo.contains("rule rust-no-unwrap runs it, and refuses the push"),
            "{out}"
        );
        assert!(
            cargo.contains("oncebitten rules retire rust-no-unwrap"),
            "{out}"
        );
        assert!(cargo.contains("https://rustup.rs"), "{out}");
    }

    #[test]
    fn a_native_rule_program_on_path_passes() {
        let repo = healthy();
        repo.add_example("rust-no-unwrap", "active");
        fake(&repo, "cargo", "exit 0");

        let output = doctor(&repo);

        assert!(line(&stdout(&output), "cargo").starts_with("ok    cargo: on PATH"));
    }

    #[test]
    fn a_missing_program_of_a_warn_rule_warns() {
        let repo = healthy();
        let file = repo
            .add_example("rust-no-unwrap", "active")
            .join("rule.toml");
        let text = fs::read_to_string(&file).unwrap();
        fs::write(
            &file,
            text.replace("[\"cargo\", \"clippy\"", "[\"mytool\", \"clippy\"")
                .replace("mode = \"block\"", "mode = \"warn\""),
        )
        .unwrap();

        let output = doctor(&repo);

        let out = stdout(&output);
        let tool = line(&out, "mytool");
        assert!(tool.starts_with("warn  mytool: not on PATH"), "{out}");
        assert!(tool.contains("fix: install mytool"), "{out}");
    }

    #[test]
    fn rules_without_native_programs_check_no_tools() {
        let repo = healthy();
        repo.add_example("rust-no-unwrap", "proposed");

        let out = stdout(&doctor(&repo));

        assert!(!has_line(&out, "cargo"), "{out}");
        assert!(!has_line(&out, "docker"), "{out}");
        assert!(!out.contains("triage"), "{out}");
    }

    #[test]
    fn a_configured_triage_host_that_is_missing_warns() {
        let repo = healthy();
        user_config(
            &repo,
            "[triage]\ndefault = \"codex:default\"\nopencode = \"opencode:plan\"\n",
        );

        let output = doctor(&repo);

        assert_eq!(code(&output), 0, "{}", both(&output));
        let out = stdout(&output);
        let codex = line(&out, "triage codex");
        assert!(
            codex.starts_with("warn  triage codex: codex not on PATH"),
            "{out}"
        );
        assert!(codex.contains("npm install -g @openai/codex"), "{out}");
        assert!(
            line(&out, "triage opencode")
                .contains("curl -fsSL https://opencode.ai/v2/install | bash"),
            "{out}"
        );
        assert!(!has_line(&out, "triage claude"), "{out}");
    }

    #[test]
    fn a_configured_triage_host_on_path_passes() {
        let repo = healthy();
        user_config(&repo, "[triage]\ndefault = \"claude:haiku\"\n");
        fake(&repo, "claude", "exit 0");

        let out = stdout(&doctor(&repo));

        assert!(
            line(&out, "triage claude").starts_with("ok    triage claude: claude on PATH"),
            "{out}"
        );
    }

    #[test]
    fn a_proof_to_replay_without_docker_warns() {
        let repo = healthy();
        let file = repo.rule_dir("py-utcnow").join("rule.toml");
        let text = fs::read_to_string(&file).unwrap();
        fs::write(
            &file,
            text.replace("description = \"", "description = \"Edited. "),
        )
        .unwrap();

        let out = stdout(&doctor_with_openshell(&repo));

        let docker = line(&out, "docker");
        assert!(docker.starts_with("warn  docker: not on PATH"), "{out}");
        assert!(
            docker.contains("https://docs.docker.com/get-started/get-docker/"),
            "{out}"
        );
    }
}

#[test]
fn openshell_notice_covers_only_a_sandboxed_draft_without_the_cli() {
    use oncebitten::doctor::{openshell_notice, OPENSHELL_MISSING};
    assert_eq!(openshell_notice(true, false), Some(OPENSHELL_MISSING));
    assert_eq!(openshell_notice(true, true), None);
    assert_eq!(openshell_notice(false, false), None);
    assert!(!OPENSHELL_MISSING.contains('\n'));
}
