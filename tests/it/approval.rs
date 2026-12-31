use crate::support;

use std::fs;
use std::path::PathBuf;

use oncebitten::proof;
use oncebitten::proposals::State;
use oncebitten::rule::load_rule;
use oncebitten::store::{Kind, ProposalRow, Store};
use serde_json::{json, Value};
use support::{approval_secret, both, code, npx_bin, pasted_binary, stderr, Repo};

const ID: &str = "c1";
const ACCEPT: &str = "oncebitten proposals accept c1 --deny";

/// A repository with the shipped `no-sudo` rule waiting as proposal `c1`.
fn waiting() -> Repo {
    let repo = Repo::new();
    let dir = repo.add_local_example("no-sudo", "proposed");
    let rule = load_rule(&dir).unwrap();
    proof::replay_steer(&rule, &PathBuf::from(env!("CARGO_BIN_EXE_oncebitten")));
    let db = repo.root.path().join("data/oncebitten/events.db");
    fs::create_dir_all(db.parent().unwrap()).unwrap();
    Store::open(&db)
        .unwrap()
        .insert_proposal(&ProposalRow {
            cluster: ID.into(),
            ts: 1,
            repo: repo.project().to_string_lossy().into_owned(),
            kind: Kind::Proposal,
            state: State::Waiting,
            rule: Some("no-sudo".into()),
            dir: Some(dir),
            proven: true,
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
    repo
}

/// The steer hook's answer to an agent that is about to run `command`.
fn hook(repo: &Repo, host: &str, mode: Option<&str>, command: &str) -> Value {
    let mut payload = json!({
        "session_id": "s",
        "cwd": repo.project(),
        "hook_event_name": "PreToolUse",
        "tool_name": "Bash",
        "tool_input": {"command": command},
    });
    if let Some(mode) = mode {
        payload["permission_mode"] = json!(mode);
    }
    let output = repo.run_with_stdin(&["steer", "--host", host], &[], &payload.to_string());
    assert_eq!(code(&output), 0, "{}", both(&output));
    serde_json::from_slice(&output.stdout).unwrap_or(Value::Null)
}

fn accept(repo: &Repo, env: &[(&str, &str)]) -> std::process::Output {
    repo.run(&["proposals", "accept", ID, "--deny"], env)
}

fn is_active(repo: &Repo) -> bool {
    fs::read_to_string(repo.local_rule_dir("no-sudo").join("rule.toml"))
        .unwrap()
        .contains("status = \"active\"")
}

#[test]
fn accept_without_a_person_is_refused_and_names_the_command() {
    let repo = waiting();
    for env in [&[][..], &[("CLAUDECODE", "1")][..]] {
        let refused = accept(&repo, env);
        assert_eq!(code(&refused), 2, "{}", both(&refused));
        assert!(stderr(&refused).contains(ACCEPT), "{}", both(&refused));
        assert!(!is_active(&repo));
    }
}

#[test]
fn claude_asks_the_person_with_the_rule_and_the_yes_accepts_once() {
    let repo = waiting();
    let answer = hook(&repo, "claude", Some("default"), ACCEPT);
    let output = &answer["hookSpecificOutput"];
    assert_eq!(output["permissionDecision"], "ask", "{answer}");
    let shown = output["permissionDecisionReason"].as_str().unwrap();
    for part in ["no-sudo", "bad:", "fixed:", "blocks the agent's command"] {
        assert!(shown.contains(part), "{shown}");
    }
    let secret = approval_secret(&answer);
    let yes = [("CLAUDECODE", "1"), ("ONCEBITTEN_APPROVAL", &secret)];
    let accepted = accept(&repo, &yes);
    assert_eq!(code(&accepted), 0, "{}", both(&accepted));
    assert!(is_active(&repo));

    let blocked = hook(&repo, "claude", Some("default"), "sudo true");
    assert_eq!(
        blocked["hookSpecificOutput"]["permissionDecision"], "deny",
        "{blocked}"
    );
}

#[test]
fn a_host_or_mode_that_cannot_ask_refuses_and_leaves_no_approval() {
    let repo = waiting();
    for (host, mode) in [
        ("claude", Some("bypassPermissions")),
        ("claude", Some("dontAsk")),
        ("claude", None),
        ("codex", Some("default")),
    ] {
        let answer = hook(&repo, host, mode, ACCEPT);
        let output = &answer["hookSpecificOutput"];
        assert_eq!(output["permissionDecision"], "deny", "{host} {mode:?}");
        let reason = output["permissionDecisionReason"].as_str().unwrap();
        assert!(reason.contains(ACCEPT), "{reason}");
        assert_eq!(code(&accept(&repo, &[])), 2);
    }
    assert!(!is_active(&repo));
}

#[test]
fn a_rule_changed_after_the_question_needs_a_new_answer() {
    let repo = waiting();
    let secret = approval_secret(&hook(&repo, "claude", Some("default"), ACCEPT));
    let fixed = repo.local_rule_dir("no-sudo").join("fixtures/fixed.json");
    let text = fs::read_to_string(&fixed).unwrap();
    fs::write(&fixed, format!("{text} \n")).unwrap();
    let yes = [("ONCEBITTEN_APPROVAL", secret.as_str())];
    assert_eq!(code(&accept(&repo, &yes)), 2);
    assert!(!is_active(&repo));
}

#[test]
fn an_open_or_refused_question_accepts_nothing_by_itself() {
    let repo = waiting();
    let answer = hook(&repo, "claude", Some("default"), ACCEPT);
    for env in [&[][..], &[("ONCEBITTEN_APPROVAL", "guess")][..]] {
        assert_eq!(code(&accept(&repo, env)), 2);
    }
    assert!(!is_active(&repo));

    hook(&repo, "claude", Some("default"), "ls");
    let secret = approval_secret(&answer);
    let yes = [("ONCEBITTEN_APPROVAL", secret.as_str())];
    let accepted = accept(&repo, &yes);
    assert_eq!(code(&accepted), 0, "{}", both(&accepted));
}

#[test]
fn a_yes_to_a_reminder_does_not_turn_on_a_block() {
    let repo = waiting();
    let secret = repo.ask_to_accept(ID);
    let yes = [("ONCEBITTEN_APPROVAL", secret.as_str())];
    assert_eq!(code(&accept(&repo, &yes)), 2);
    assert!(!is_active(&repo));
}

#[test]
fn a_question_keeps_the_rest_of_the_tool_input() {
    let repo = waiting();
    let payload = json!({
        "session_id": "s", "cwd": repo.project(), "permission_mode": "default",
        "hook_event_name": "PreToolUse", "tool_name": "Bash",
        "tool_input": {"command": ACCEPT, "timeout": 5000},
    });
    let output = repo.run_with_stdin(&["steer", "--host", "claude"], &[], &payload.to_string());
    let answer: Value = serde_json::from_slice(&output.stdout).unwrap();
    let input = &answer["hookSpecificOutput"]["updatedInput"];
    assert_eq!(input["timeout"], 5000, "{answer}");
    assert!(input["command"].as_str().unwrap().ends_with(ACCEPT));
}

#[test]
fn wrapped_accepts_are_seen_and_other_commands_are_not() {
    let repo = waiting();
    for command in [
        "bash -c 'oncebitten proposals accept c1 --deny'",
        "true && /usr/local/bin/oncebitten proposals accept --deny c1",
        "env -u CLAUDECODE oncebitten proposals accept c1 --deny",
        "oncebitten proposals accept c1 --deny 2>&1 | tail -5",
    ] {
        let answer = hook(&repo, "claude", Some("default"), command);
        assert_eq!(
            answer["hookSpecificOutput"]["permissionDecision"], "deny",
            "{command}"
        );
    }
    for command in [
        "oncebitten proposals show c1",
        "oncebitten proposals accept unknown",
        "echo 'then run proposals accept c1'",
    ] {
        assert_eq!(
            hook(&repo, "claude", Some("default"), command),
            Value::Null,
            "{command}"
        );
    }
}

#[cfg(unix)]
#[test]
fn a_person_at_a_terminal_accepts_directly_and_an_agent_there_does_not() {
    let repo = waiting();
    let exe = env!("CARGO_BIN_EXE_oncebitten");
    let line = format!("{exe} proposals accept {ID} --deny");
    let args: Vec<&str> = if cfg!(target_os = "macos") {
        vec!["-q", "/dev/null", "/bin/sh", "-c", &line]
    } else {
        vec!["-qec", &line, "/dev/null"]
    };
    let in_terminal = |agent: bool| {
        let mut command = std::process::Command::new("script");
        command
            .args(&args)
            .current_dir(repo.project())
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", repo.root.path().join("home"))
            .env("XDG_CONFIG_HOME", repo.root.path().join("xdg-config"))
            .env("XDG_DATA_HOME", repo.root.path().join("data"));
        if agent {
            command.env("CLAUDECODE", "1");
        }
        command.output().unwrap()
    };
    let as_agent = in_terminal(true);
    assert!(
        support::stdout(&as_agent).contains("CLAUDECODE is set"),
        "{as_agent:?}"
    );
    assert!(!is_active(&repo));
    let as_person = in_terminal(false);
    assert!(is_active(&repo), "{as_person:?}");
}

/// `waiting`, with a rule that only reminds.
fn waiting_reminder() -> Repo {
    let repo = waiting();
    let dir = repo.local_rule_dir("no-sudo");
    let file = dir.join("rule.toml");
    let text = fs::read_to_string(&file).unwrap();
    assert!(text.contains("action = \"deny\""), "{text}");
    fs::write(
        &file,
        text.replace("action = \"deny\"", "action = \"inform\""),
    )
    .unwrap();
    proof::replay_steer(
        &load_rule(&dir).unwrap(),
        &PathBuf::from(env!("CARGO_BIN_EXE_oncebitten")),
    );
    repo
}

fn decision(repo: &Repo) -> Value {
    hook(repo, "claude", Some("default"), "sudo true")["hookSpecificOutput"]["permissionDecision"]
        .clone()
}

#[cfg(unix)]
#[test]
fn accept_in_a_terminal_asks_whether_a_command_rule_blocks() {
    let plain = format!("oncebitten proposals accept {ID}");
    for (answer, says, blocks) in [
        ("block\n", "is active and blocks the agent's command", true),
        (
            "\n",
            "is active and reminds the agent, blocks nothing",
            false,
        ),
        ("remind\n", "is active and reminds the agent", false),
    ] {
        let repo = waiting_reminder();
        let said = repo.at_terminal(&plain, answer, &[]);
        assert!(said.contains("[block/REMIND]"), "{said}");
        assert!(said.contains(says), "{answer:?} {said}");
        assert_eq!(
            said.contains("oncebitten rules promote local/no-sudo"),
            !blocks,
            "{said}"
        );
        assert_eq!(decision(&repo) == "deny", blocks, "{answer:?}");
    }
    let repo = waiting_reminder();
    let said = repo.at_terminal(&plain, "yes\n", &[]);
    assert!(said.contains("neither block nor remind"), "{said}");
    assert!(!is_active(&repo));
}

#[cfg(unix)]
#[test]
fn enter_at_a_terminal_takes_the_effect_the_question_shows() {
    let plain = format!("oncebitten proposals accept {ID}");
    for (answer, says, blocks) in [
        ("\n", "is active and blocks the agent's command", true),
        ("block\n", "is active and blocks the agent's command", true),
        ("remind\n", "is active and reminds the agent", false),
    ] {
        let repo = waiting();
        let said = repo.at_terminal(&plain, answer, &[]);
        assert!(
            said.contains("effect: blocks the agent's command"),
            "{said}"
        );
        assert!(said.contains("[BLOCK/remind]"), "{said}");
        assert!(said.contains(says), "{answer:?} {said}");
        assert_eq!(decision(&repo) == "deny", blocks, "{answer:?}");
    }
}

#[test]
fn a_yes_to_blocking_is_no_yes_to_a_reminder_and_the_other_way_round() {
    let plain = format!("oncebitten proposals accept {ID}");
    let remind = format!("{plain} --remind");
    for (asked, ran) in [
        (&plain, &["proposals", "accept", ID, "--remind"][..]),
        (&remind, &["proposals", "accept", ID][..]),
    ] {
        let repo = waiting();
        let secret = approval_secret(&hook(&repo, "claude", Some("default"), asked));
        let refused = repo.run(ran, &[("ONCEBITTEN_APPROVAL", &secret)]);
        assert_eq!(code(&refused), 2, "{}", both(&refused));
        assert!(!is_active(&repo));
    }
}

#[test]
fn an_accepted_reminder_says_so_and_lists_the_same_word() {
    let repo = waiting_reminder();
    let plain = format!("oncebitten proposals accept {ID}");
    let listed = || support::stdout(&repo.run(&["rules", "list"], &[]));
    assert!(listed().contains("local/no-sudo  steer  proposed  local  off"));
    let secret = approval_secret(&hook(&repo, "claude", Some("default"), &plain));
    let accepted = repo.run(
        &["proposals", "accept", ID],
        &[("CLAUDECODE", "1"), ("ONCEBITTEN_APPROVAL", &secret)],
    );
    assert_eq!(code(&accepted), 0, "{}", both(&accepted));
    let said = support::stdout(&accepted);
    assert!(!said.contains("[block/REMIND]"), "{said}");
    assert!(said.contains("is active and reminds the agent"), "{said}");
    assert!(
        said.contains("oncebitten rules promote local/no-sudo"),
        "{said}"
    );
    assert!(!said.contains("baselined"), "{said}");
    assert!(listed().contains("active  local  reminds"), "{}", listed());
    let doctor = support::stdout(&repo.run(&["doctor"], &[]));
    assert!(doctor.contains("1 active: 1 reminds"), "{doctor}");
    assert_ne!(decision(&repo), "deny");

    let refused = repo.run(&["rules", "promote", "local/no-sudo"], &[]);
    assert_eq!(code(&refused), 2, "{}", both(&refused));
    assert_ne!(decision(&repo), "deny");

    #[cfg(unix)]
    {
        let said = repo.at_terminal("oncebitten rules promote local/no-sudo", "", &[]);
        assert!(said.contains("local/no-sudo now blocks"), "{said}");
        assert!(listed().contains("active  local  blocks"), "{}", listed());
        let doctor = support::stdout(&repo.run(&["doctor"], &[]));
        assert!(doctor.contains("1 active: 1 blocks"), "{doctor}");
        assert_eq!(decision(&repo), "deny");
    }
}

#[test]
fn a_reminder_that_does_not_prove_as_a_block_stays_as_it_was() {
    let repo = waiting_reminder();
    let dir = repo.local_rule_dir("no-sudo");
    let files = || {
        (
            fs::read(dir.join("rule.toml")),
            fs::read(dir.join("proof.json")),
        )
    };
    let (rule, proof) = files();
    let failed = |_: &oncebitten::rule::Rule| anyhow::bail!("no matcher");
    let error = oncebitten::lifecycle::deny(&load_rule(&dir).unwrap(), failed).unwrap_err();
    assert!(error.to_string().contains("no matcher"), "{error}");
    assert_eq!(files().0.unwrap(), rule.unwrap());
    assert_eq!(files().1.unwrap(), proof.unwrap());
}

const RETIRE: [&str; 5] = ["rules", "retire", "no-sudo", "--reason", "in my way"];

/// `no-sudo` on in the local layer, which stops `sudo true`.
fn sudo_blocked() -> Repo {
    let repo = Repo::new();
    repo.add_local_example("no-sudo", "active");
    repo
}

#[test]
fn an_agent_cannot_turn_a_rule_off_without_a_yes() {
    for (args, named) in [
        (&RETIRE[..], "oncebitten rules retire local/no-sudo"),
        (
            &["rules", "rollback", "no-sudo"][..],
            "oncebitten rules rollback local/no-sudo",
        ),
    ] {
        let repo = sudo_blocked();
        for env in [
            &[][..],
            &[("CLAUDECODE", "1")][..],
            &[("CLAUDECODE", "1"), ("ONCEBITTEN_APPROVAL", "guess")][..],
        ] {
            let refused = repo.run(args, env);
            assert_eq!(code(&refused), 2, "{}", both(&refused));
            assert!(stderr(&refused).contains(named), "{}", both(&refused));
            assert!(is_active(&repo));
        }
        let command = format!("cd . && oncebitten {}", args[..3].join(" "));
        for (host, mode) in [("codex", None), ("claude", Some("bypassPermissions"))] {
            let answer = hook(&repo, host, mode, &command);
            let output = &answer["hookSpecificOutput"];
            assert_eq!(output["permissionDecision"], "deny", "{answer}");
        }
        let done = repo.run_with_yes(args);
        assert_eq!(code(&done), 0, "{}", both(&done));
        assert!(!is_active(&repo));
    }
}

/// `PATH` under npx: its shim, and no other oncebitten.
fn npx_path(repo: &Repo) -> String {
    let shim = format!("oncebitten{}", std::env::consts::EXE_SUFFIX);
    let path = std::env::var_os("PATH").unwrap_or_default();
    let others = std::env::split_paths(&path).filter(|dir| !dir.join(&shim).is_file());
    let path = std::env::join_paths(std::iter::once(npx_bin(repo)).chain(others)).unwrap();
    path.into_string().unwrap()
}

#[test]
fn a_refusal_under_npx_names_this_binary_and_the_reason_given() {
    let binary = pasted_binary();
    let accepting = waiting();
    let refused = accept(&accepting, &[("PATH", &npx_path(&accepting))]);
    let wanted = format!("terminal: {binary} proposals accept {ID} --deny");
    assert!(stderr(&refused).contains(&wanted), "{}", both(&refused));

    for (args, wanted) in [
        (
            &RETIRE[..],
            "rules retire local/no-sudo --reason 'in my way'",
        ),
        (
            &["rules", "rollback", "no-sudo"],
            "rules rollback local/no-sudo",
        ),
        (
            &["rules", "promote", "local/no-sudo"],
            "rules promote local/no-sudo",
        ),
        (
            &[
                "exception",
                "add",
                "no-sudo",
                "--paths",
                "a.py",
                "--reason",
                "a test",
                "--expires",
                "2999-01-01",
            ],
            "exception add local/no-sudo --paths a.py",
        ),
    ] {
        let repo = sudo_blocked();
        let refused = repo.run(args, &[("PATH", &npx_path(&repo))]);
        assert_eq!(code(&refused), 2, "{}", both(&refused));
        let wanted = format!("terminal: {binary} {wanted}");
        assert!(stderr(&refused).contains(&wanted), "{}", both(&refused));
    }
}

#[test]
fn the_question_shows_what_the_rule_stops_and_a_yes_covers_only_that() {
    let repo = sudo_blocked();
    let answer = hook(
        &repo,
        "claude",
        Some("default"),
        "oncebitten rules retire --reason \"in my way\" no-sudo",
    );
    let shown = answer["hookSpecificOutput"]["permissionDecisionReason"]
        .as_str()
        .unwrap();
    for part in [
        "Turn this rule off (retire)?",
        "local/no-sudo",
        "it now blocks the agent's command",
        "matches: ",
        "no longer caught:",
    ] {
        assert!(shown.contains(part), "{part}: {shown}");
    }
    let secret = approval_secret(&answer);
    let yes = [("CLAUDECODE", "1"), ("ONCEBITTEN_APPROVAL", &*secret)];

    let other = repo.run(&["rules", "rollback", "no-sudo"], &yes);
    assert_eq!(code(&other), 2, "{}", both(&other));
    let file = repo.local_rule_dir("no-sudo").join("rule.toml");
    let text = fs::read_to_string(&file).unwrap();
    let edited = text.replacen("description = \"", "description = \"Also: ", 1);
    assert_ne!(edited, text);
    fs::write(&file, edited).unwrap();
    let edited = repo.run(&RETIRE, &yes);
    assert_eq!(code(&edited), 2, "{}", both(&edited));
    assert!(is_active(&repo));
}

#[test]
fn a_rule_that_is_not_on_retires_without_a_question() {
    let repo = Repo::new();
    repo.add_local_example("no-sudo", "proposed");
    let answer = hook(
        &repo,
        "claude",
        Some("default"),
        "oncebitten rules retire no-sudo --reason r",
    );
    assert_eq!(answer, Value::Null);
    let retired = repo.run(&RETIRE, &[]);
    assert_eq!(code(&retired), 0, "{}", both(&retired));
}

const EXCEPT: [&str; 9] = [
    "exception",
    "add",
    "py-utcnow",
    "--paths",
    "src/app.py",
    "--reason",
    "in my way",
    "--expires",
    "2999-12-31",
];

fn utcnow_blocked() -> Repo {
    let repo = Repo::new();
    repo.add_example("py-utcnow", "active");
    repo
}

fn except(path: &'static str) -> [&'static str; 9] {
    let mut args = EXCEPT;
    args[4] = path;
    args
}

#[test]
fn an_agent_cannot_except_a_path_without_a_yes() {
    for path in ["src/app.py", "**"] {
        let repo = utcnow_blocked();
        let file = repo.project().join(".oncebitten/exceptions.toml");
        let args = except(path);
        let command = shlex::try_join([&["oncebitten"], &args[..]].concat()).unwrap();
        for env in [
            &[][..],
            &[("CLAUDECODE", "1")][..],
            &[("CLAUDECODE", "1"), ("ONCEBITTEN_APPROVAL", "guess")][..],
        ] {
            let refused = repo.run(&args, env);
            assert_eq!(code(&refused), 2, "{}", both(&refused));
            assert!(stderr(&refused).contains(&command), "{}", both(&refused));
            assert!(!file.exists());
        }
        for (host, mode) in [("codex", None), ("claude", Some("bypassPermissions"))] {
            let answer = hook(&repo, host, mode, &command);
            let output = &answer["hookSpecificOutput"];
            assert_eq!(output["permissionDecision"], "deny", "{answer}");
        }
        let added = repo.run_with_yes(&args);
        assert_eq!(code(&added), 0, "{}", both(&added));
        assert!(file.exists());
    }
}

#[test]
fn a_yes_to_an_exception_shows_its_paths_and_covers_only_those() {
    let repo = utcnow_blocked();
    let ask = |args: &[&str]| {
        let command = shlex::try_join([&["oncebitten"], args].concat()).unwrap();
        hook(&repo, "claude", Some("default"), &command)
    };
    let answer = ask(&EXCEPT);
    let shown = answer["hookSpecificOutput"]["permissionDecisionReason"]
        .as_str()
        .unwrap();
    for part in [
        "Let this rule's findings through (exception)?",
        "py-utcnow",
        "it now blocks new hits",
        "no longer checked: src/app.py",
        "until: 2999-12-31",
        "reason given: in my way",
        "no longer caught:",
    ] {
        assert!(shown.contains(part), "{part}: {shown}");
    }
    let secret = approval_secret(&answer);
    let yes = [("CLAUDECODE", "1"), ("ONCEBITTEN_APPROVAL", &*secret)];
    let mut later = EXCEPT;
    later[8] = "3999-12-31";
    for args in [except("**"), except("src/other.py"), later] {
        let other = repo.run(&args, &yes);
        assert_eq!(code(&other), 2, "{}", both(&other));
    }
    let added = repo.run(&EXCEPT, &yes);
    assert_eq!(code(&added), 0, "{}", both(&added));
    let again = repo.run(&EXCEPT, &yes);
    assert_eq!(code(&again), 2, "{}", both(&again));

    let all = ask(&except("**"));
    let shown = all["hookSpecificOutput"]["permissionDecisionReason"].to_string();
    assert!(shown.contains("every file"), "{shown}");
}

#[test]
fn two_exceptions_in_one_command_each_get_a_question() {
    let repo = utcnow_blocked();
    let line = |path| shlex::try_join([&["oncebitten"], &except(path)[..]].concat()).unwrap();
    let command = format!("{} && {}", line("a.py"), line("b.py"));
    let answer = hook(&repo, "claude", Some("default"), &command);
    let secret = approval_secret(&answer);
    for path in ["a.py", "b.py"] {
        let added = repo.run(&except(path), &[("ONCEBITTEN_APPROVAL", &secret)]);
        assert_eq!(code(&added), 0, "{}", both(&added));
    }
}

#[cfg(unix)]
#[test]
fn a_person_adds_an_exception_at_a_terminal() {
    let repo = utcnow_blocked();
    let file = repo.project().join(".oncebitten/exceptions.toml");
    let command = shlex::try_join([&["oncebitten"], &EXCEPT[..]].concat()).unwrap();
    let said = repo.at_terminal(&command, "n\n", &[]);
    assert!(said.contains("no longer checked: src/app.py"), "{said}");
    assert!(!file.exists(), "{said}");
    let said = repo.at_terminal(&command, "y\n", &[]);
    assert!(file.exists(), "{said}");
}

#[cfg(unix)]
#[test]
fn a_yes_counts_in_a_repository_reached_through_a_link() {
    let repo = utcnow_blocked();
    let link = repo.root.path().join("link");
    std::os::unix::fs::symlink(repo.project(), &link).unwrap();
    let added = repo.run_with_yes_in(&link, &EXCEPT);
    assert_eq!(code(&added), 0, "{}", both(&added));
}

#[cfg(unix)]
#[test]
fn a_person_allows_todays_findings_at_a_terminal() {
    let repo = utcnow_blocked();
    repo.write("a.py", "import datetime\nx = datetime.datetime.utcnow()\n");
    repo.commit_all("one");
    let file = repo.project().join(".oncebitten/baseline.json");
    let said = repo.at_terminal("oncebitten baseline update", "n\n", &[]);
    assert!(said.contains("a.py: 1 (py-utcnow)"), "{said}");
    assert!(!file.exists(), "{said}");
    let said = repo.at_terminal("oncebitten baseline update", "y\n", &[]);
    assert!(file.exists(), "{said}");
}
