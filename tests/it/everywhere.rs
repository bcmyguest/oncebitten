use crate::support;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::{json, Value};
use support::{both, code, stderr, stdout, Repo};

const DRAFT: [&str; 8] = [
    "draft",
    "command",
    "Never run npm install, use pnpm add",
    "--bad",
    "npm install left-pad",
    "--fixed",
    "pnpm add left-pad",
    "--everywhere",
];
const ID: &str = "everywhere/never-run-npm-install";
const BAD: &str = "npm install react";

/// Where the rules that apply everywhere live.
fn folder(repo: &Repo) -> PathBuf {
    let config = repo.root.path().join("xdg-config");
    config.join("oncebitten").join("rules")
}

/// A directory beside the repository, outside git.
fn plain(repo: &Repo) -> PathBuf {
    let dir = repo.root.path().join("plain");
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// A repository in which oncebitten never ran.
fn untouched(repo: &Repo) -> PathBuf {
    let dir = repo.root.path().join("untouched");
    let made = Command::new("git").args(["init", "-q"]).arg(&dir).status();
    assert!(made.unwrap().success());
    dir
}

fn hook(repo: &Repo, cwd: &Path, event: &str, extra: &Value) -> (Value, Output) {
    let mut payload = json!({
        "session_id": "s",
        "cwd": cwd,
        "permission_mode": "default",
        "hook_event_name": event,
    });
    for (key, value) in extra.as_object().unwrap() {
        payload[key] = value.clone();
    }
    let args = ["steer", "--host", "claude"];
    let output = repo.spawn(cwd, &args, &[], Some(&payload.to_string()));
    assert_eq!(code(&output), 0, "{}", both(&output));
    let answer = serde_json::from_slice(&output.stdout).unwrap_or(Value::Null);
    (answer, output)
}

/// Why the agent's `command` is refused in `cwd`; `None` when it is not.
fn refused(repo: &Repo, cwd: &Path, command: &str) -> Option<String> {
    let input = json!({"tool_name": "Bash", "tool_input": {"command": command}});
    let answer = &hook(repo, cwd, "PreToolUse", &input).0["hookSpecificOutput"];
    (answer["permissionDecision"] == "deny")
        .then(|| answer["permissionDecisionReason"].as_str().unwrap().into())
}

fn draft(repo: &Repo, cwd: &Path) -> String {
    let drafted = repo.run_in(cwd, &DRAFT);
    assert_eq!(code(&drafted), 0, "{}", both(&drafted));
    proposal(&drafted)
}

fn proposal(output: &Output) -> String {
    let said = stdout(output);
    let mut words = said.split_whitespace().skip_while(|word| *word != "accept");
    words.nth(1).unwrap_or_else(|| panic!("{said}")).to_owned()
}

/// Drafts the rule in `cwd` and says yes to it there.
fn accept(repo: &Repo, cwd: &Path) -> Output {
    let id = draft(repo, cwd);
    let accepted = repo.run_with_yes_in(cwd, &["proposals", "accept", &id, "--deny"]);
    assert_eq!(code(&accepted), 0, "{}", both(&accepted));
    accepted
}

#[test]
fn one_yes_blocks_the_command_in_every_directory() {
    let repo = Repo::new();
    let (plain, untouched) = (plain(&repo), untouched(&repo));
    let id = draft(&repo, &repo.project());
    assert_eq!(refused(&repo, &plain, BAD), None);
    let answer = hook(
        &repo,
        &untouched,
        "PreToolUse",
        &json!({"tool_name": "Bash", "tool_input": {
            "command": format!("oncebitten proposals accept {id} --deny")}}),
    )
    .0;
    let question = answer["hookSpecificOutput"]["permissionDecisionReason"]
        .as_str()
        .unwrap();
    assert!(question.contains("applies: everywhere"), "{question}");
    let accept = ["proposals", "accept", &id, "--deny"];
    let accepted = repo.run_with_yes_in(&untouched, &accept);
    assert_eq!(code(&accepted), 0, "{}", both(&accepted));

    let below = repo.project().join("deep/er");
    fs::create_dir_all(&below).unwrap();
    for cwd in [&repo.project(), &below, &untouched, &plain] {
        let reason = refused(&repo, cwd, BAD).unwrap_or_else(|| panic!("{cwd:?}"));
        assert!(reason.contains(ID), "{reason}");
        assert_eq!(refused(&repo, cwd, "pnpm add react"), None);
    }
    assert!(folder(&repo)
        .join("never-run-npm-install/rule.toml")
        .is_file());
    for dir in [repo.project(), untouched] {
        assert!(!dir.join(".oncebitten").exists(), "{dir:?}");
    }
}

#[test]
fn a_draft_and_its_yes_work_outside_git() {
    let repo = Repo::new();
    let plain = plain(&repo);
    accept(&repo, &plain);
    assert!(refused(&repo, &repo.project(), BAD).is_some());
}

/// The complete draft command that `output` offers.
fn offered(output: &Output) -> String {
    let said = stdout(output);
    let mut lines = said.lines();
    let line = lines.find(|line| line.starts_with("  oncebitten draft command"));
    line.unwrap_or_else(|| panic!("{said}")).to_owned()
}

/// Drafts the rule of `args` and returns the command that `proposals show` offers for it.
fn offered_when_shown(repo: &Repo, args: &[&str]) -> (String, String) {
    let drafted = repo.run(args, &[]);
    assert_eq!(code(&drafted), 0, "{}", both(&drafted));
    let id = proposal(&drafted);
    let line = offered(&repo.run(&["proposals", "show", &id], &[]));
    (id, line)
}

#[test]
fn a_shown_draft_offers_the_wider_one_everywhere_too() {
    let repo = Repo::new();
    let (_, line) = offered_when_shown(&repo, &[&DRAFT[..], &["--exact"]].concat());
    assert!(line.ends_with(" --everywhere"), "{line}");
}

#[test]
fn a_shown_draft_offers_the_wider_one_for_the_rule_it_replaces() {
    let repo = Repo::new();
    let here = [&DRAFT[..DRAFT.len() - 1], &["--exact"]].concat();
    let (id, line) = offered_when_shown(&repo, &here);
    assert!(!line.contains("--everywhere"), "{line}");
    let accept = ["proposals", "accept", &id, "--deny"];
    let accepted = repo.run_with_yes_in(&repo.project(), &accept);
    assert_eq!(code(&accepted), 0, "{}", both(&accepted));

    let old = "local/never-run-npm-install";
    let again = [&here[..], &["--id", "npm-two", "--replaces", old]].concat();
    let (_, line) = offered_when_shown(&repo, &again);
    assert!(line.contains(&format!("--replaces {old}")), "{line}");
}

#[cfg(unix)]
#[test]
fn a_draft_made_through_a_linked_config_folder_is_accepted_everywhere() {
    let repo = Repo::new();
    let (real, link) = (
        repo.root.path().join("xdg-config"),
        repo.root.path().join("link"),
    );
    fs::create_dir_all(&real).unwrap();
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let linked = [("XDG_CONFIG_HOME", link.to_str().unwrap())];
    let id = proposal(&repo.spawn(&repo.project(), &DRAFT, &linked, None));
    let accepted = repo.run_with_yes_in(&repo.project(), &["proposals", "accept", &id, "--deny"]);
    assert_eq!(code(&accepted), 0, "{}", both(&accepted));
    assert!(
        stdout(&accepted).contains("active everywhere"),
        "{}",
        both(&accepted)
    );
    assert!(refused(&repo, &plain(&repo), BAD).is_some());
}

#[test]
fn an_agent_cannot_turn_it_on_alone() {
    let repo = Repo::new();
    let id = draft(&repo, &repo.project());
    let alone = repo.run(&["proposals", "accept", &id, "--deny"], &[]);
    assert_eq!(code(&alone), 2, "{}", both(&alone));
    assert!(stderr(&alone).contains("Only a person"), "{}", both(&alone));
    assert_eq!(refused(&repo, &repo.project(), BAD), None);
}

#[test]
fn a_code_rule_is_refused_in_one_sentence() {
    let repo = Repo::new();
    let args = [
        "draft",
        "code",
        "Never use eval, use ast.literal_eval",
        "--lang",
        "python",
        "--pattern",
        "eval($$$ARGS)",
        "--bad",
        "x = eval(text)",
        "--fixed",
        "x = ast.literal_eval(text)",
        "--everywhere",
    ];
    let output = repo.run(&args, &[]);
    assert_eq!(code(&output), 2, "{}", both(&output));
    let said = stderr(&output);
    assert!(
        said.contains("--everywhere takes command rules only"),
        "{said}"
    );
    assert!(!folder(&repo).exists());
}

#[test]
fn a_repository_cannot_replace_it_or_switch_it_off() {
    let repo = Repo::new();
    accept(&repo, &repo.project());
    let weaker = fs::read_to_string(folder(&repo).join("never-run-npm-install/rule.toml"))
        .unwrap()
        .replace("status = \"active\"", "status = \"retired\"");

    // The same id in the repository changes nothing.
    for layer in ["rules", "rules.local"] {
        let dir = format!(".oncebitten/{layer}/never-run-npm-install/rule.toml");
        support::copy_dir(
            &folder(&repo).join("never-run-npm-install"),
            repo.project().join(&dir).parent().unwrap(),
        );
        repo.write(&dir, &weaker);
        assert!(refused(&repo, &repo.project(), BAD).is_some(), "{layer}");
        // Neither does an override, and it says so.
        repo.write(
            &dir,
            &format!("overrides = \"{ID}\"\nreason = \"no\"\n{weaker}"),
        );
        assert!(refused(&repo, &repo.project(), BAD).is_some(), "{layer}");
        let listed = repo.run(&["rules", "list"], &[]);
        assert_eq!(code(&listed), 1, "{}", both(&listed));
        assert!(
            stderr(&listed).contains("a repository cannot change it"),
            "{}",
            both(&listed)
        );
        assert!(stdout(&listed).contains(ID), "{}", both(&listed));
        fs::remove_dir_all(repo.project().join(".oncebitten")).unwrap();
    }

    // Nor does a repository whose own rules cannot load.
    repo.write(".oncebitten/config.toml", "[broken\n");
    let (answer, output) = hook(
        &repo,
        &repo.project(),
        "PreToolUse",
        &json!({"tool_name": "Bash", "tool_input": {"command": BAD}}),
    );
    assert_eq!(answer["hookSpecificOutput"]["permissionDecision"], "deny");
    assert!(stderr(&output).contains("config.toml"), "{}", both(&output));
}

#[test]
fn a_source_cannot_take_its_name() {
    let repo = Repo::new();
    repo.write(
        ".oncebitten/config.toml",
        "[[rules.sources]]\nname = \"everywhere\"\nurl = \"https://example.com/r.git\"\n",
    );
    let listed = repo.run(&["rules", "list"], &[]);
    assert_eq!(code(&listed), 2);
    assert!(
        stderr(&listed).contains("`everywhere` is reserved"),
        "{}",
        both(&listed)
    );
}

#[test]
fn list_and_retire_work_wherever_you_are() {
    let repo = Repo::new();
    let plain = plain(&repo);
    let nothing = repo.run_in(&plain, &["rules", "list"]);
    assert_eq!(code(&nothing), 2, "{}", both(&nothing));
    accept(&repo, &repo.project());
    let line = format!("{ID}  steer  active  everywhere  blocks");
    for cwd in [&repo.project(), &plain] {
        let listed = repo.run_in(cwd, &["rules", "list"]);
        assert_eq!(code(&listed), 0, "{}", both(&listed));
        assert!(stdout(&listed).contains(&line), "{}", both(&listed));
        assert!(!stderr(&listed).contains("warning"), "{}", both(&listed));
    }
    let ci = repo.run_in(&plain, &["rules", "list", "--ci"]);
    assert_eq!(code(&ci), 2, "{}", both(&ci));

    let retire = ["rules", "retire", ID, "--reason", "done"];
    let alone = repo.run_in(&plain, &retire);
    assert_eq!(code(&alone), 2, "{}", both(&alone));
    assert!(refused(&repo, &plain, BAD).is_some());
    // A repository that does not load is no obstacle.
    repo.write(".oncebitten/config.toml", "[broken\n");
    let retired = repo.run_with_yes(&retire);
    assert_eq!(code(&retired), 0, "{}", both(&retired));
    assert_eq!(refused(&repo, &plain, BAD), None);
}

#[test]
fn a_reminder_promotes_and_rolls_back() {
    let repo = Repo::new();
    let plain = plain(&repo);
    let id = draft(&repo, &plain);
    let accepted = repo.run_with_yes_in(&plain, &["proposals", "accept", &id, "--remind"]);
    let promote = format!("rules promote {ID}");
    assert!(stdout(&accepted).contains(&promote), "{}", both(&accepted));
    assert_eq!(refused(&repo, &plain, BAD), None);
    let replayed = repo.run_in(&plain, &["replay", ID]);
    assert_eq!(code(&replayed), 0, "{}", both(&replayed));
    let rolled = repo.run_with_yes_in(&plain, &["rules", "rollback", ID]);
    assert_eq!(code(&rolled), 0, "{}", both(&rolled));
    assert!(
        stdout(&rolled).contains("proposed again"),
        "{}",
        both(&rolled)
    );
}

#[test]
fn a_waiting_one_shows_in_every_repository() {
    let repo = Repo::new();
    let id = draft(&repo, &repo.project());
    // A session hears of a waiting rule once.
    for (session, cwd) in [("one", untouched(&repo)), ("two", plain(&repo))] {
        let listed = repo.run_in(&cwd, &["proposals", "list"]);
        let line = stdout(&listed);
        assert!(line.contains(&id) && line.contains("everywhere"), "{line}");
        let start = json!({"source": "startup", "session_id": session});
        let (answer, _) = hook(&repo, &cwd, "SessionStart", &start);
        let said = answer["hookSpecificOutput"]["additionalContext"].as_str();
        assert!(said.is_some_and(|said| said.contains(&id)), "{answer}");
    }
    let shown = repo.run_in(&plain(&repo), &["proposals", "show", &id]);
    assert!(
        stdout(&shown).contains("applies: everywhere"),
        "{}",
        both(&shown)
    );
    let delivered = repo.run(&["proposals", "deliver", &id, "--to", "pr"], &[]);
    assert_eq!(code(&delivered), 2, "{}", both(&delivered));
    assert!(
        stderr(&delivered).contains("without --everywhere"),
        "{}",
        both(&delivered)
    );
    let rejected = repo.run_in(
        &plain(&repo),
        &["proposals", "reject", &id, "--reason", "no"],
    );
    assert_eq!(code(&rejected), 0, "{}", both(&rejected));
    assert!(!folder(&repo).join("never-run-npm-install").exists());
}

#[test]
fn a_changed_rule_takes_the_place_of_the_old_one() {
    let repo = Repo::new();
    accept(&repo, &repo.project());
    let plain = plain(&repo);
    let change = [
        &DRAFT[..],
        &["--replaces", "never-run-npm-install", "--exact"],
    ]
    .concat();
    let drafted = repo.run_in(&plain, &change);
    assert_eq!(code(&drafted), 0, "{}", both(&drafted));
    assert!(
        stdout(&drafted).contains(&format!("replaces: {ID}")),
        "{}",
        both(&drafted)
    );
    let id = proposal(&drafted);
    let accepted = repo.run_with_yes_in(&plain, &["proposals", "accept", &id, "--deny"]);
    assert_eq!(code(&accepted), 0, "{}", both(&accepted));
    assert!(
        stdout(&accepted).contains(&format!("retired {ID}")),
        "{}",
        both(&accepted)
    );
    assert!(refused(&repo, &plain, BAD)
        .unwrap()
        .contains("npm-install-2"));
    assert_eq!(refused(&repo, &plain, "npm i react"), None);

    // One repository's draft cannot retire it.
    let local = [
        &DRAFT[..7],
        &["--replaces", "everywhere/never-run-npm-install-2"],
    ]
    .concat();
    let output = repo.run(&local, &[]);
    assert_eq!(code(&output), 2, "{}", both(&output));
    assert!(
        stderr(&output).contains("--everywhere"),
        "{}",
        both(&output)
    );
}

#[test]
fn a_sentence_about_all_projects_gets_the_flag_offered() {
    let repo = Repo::new();
    let mut args = DRAFT[..7].to_vec();
    let said = stdout(&repo.run(&args, &[]));
    assert!(
        said.contains("only; to have it everywhere, draft it again with --everywhere"),
        "{said}"
    );
    assert!(!said.contains("sounds like"), "{said}");
    args[2] = "In all my projects, never run npm install, use pnpm add";
    let drafted = repo.run(&args, &[]);
    assert_eq!(code(&drafted), 0, "{}", both(&drafted));
    let said = stdout(&drafted);
    let offered = said
        .lines()
        .find(|line| {
            line.trim_start().starts_with("oncebitten draft") && line.contains("--everywhere")
        })
        .unwrap_or_else(|| panic!("{said}"));
    let words = shlex::split(offered.trim()).unwrap();
    let words: Vec<&str> = words[1..].iter().map(String::as_str).collect();
    // It takes the place of the draft for this repository.
    let again = repo.run(&words, &[]);
    assert_eq!(code(&again), 0, "{}", both(&again));
    assert!(
        !stdout(&again).contains("this repository only"),
        "{}",
        both(&again)
    );
    let listed = stdout(&repo.run(&["proposals", "list"], &[]));
    assert!(!listed.contains(&proposal(&drafted)), "{listed}");
    assert!(listed.contains(&proposal(&again)), "{listed}");
}

#[test]
fn a_pipe_rule_can_apply_everywhere() {
    let repo = Repo::new();
    let mut draft = vec![
        "draft",
        "command",
        "Never pipe npm test in any of my projects",
        "--bad",
        "npm test | tail -5",
        "--fixed",
        "npm test",
    ];
    let here = repo.run(&draft, &[]);
    assert_eq!(code(&here), 0, "{}", both(&here));
    let said = stdout(&here);
    let mut offered = said
        .lines()
        .skip_while(|line| !line.contains("all your projects"));
    let command = offered.nth(1).unwrap_or_else(|| panic!("{said}"));
    assert!(command.ends_with("--everywhere"), "{said}");

    draft.push("--everywhere");
    let plain = plain(&repo);
    let drafted = repo.run_in(&plain, &draft);
    assert_eq!(code(&drafted), 0, "{}", both(&drafted));
    let id = proposal(&drafted);
    let accepted = repo.run_with_yes_in(&plain, &["proposals", "accept", &id, "--deny"]);
    assert_eq!(code(&accepted), 0, "{}", both(&accepted));
    for cwd in [&repo.project(), &plain] {
        assert!(refused(&repo, cwd, "npm test 2>&1 | head").is_some());
        assert_eq!(refused(&repo, cwd, "npm test"), None);
    }
}

#[test]
fn a_prompt_about_all_projects_gets_a_hint_outside_git() {
    let repo = Repo::new();
    let prompt = json!({"prompt": "Never use git add -A in any of my projects"});
    let (answer, _) = hook(&repo, &plain(&repo), "UserPromptSubmit", &prompt);
    let said = answer["hookSpecificOutput"]["additionalContext"].as_str();
    assert!(
        said.is_some_and(|said| said.contains("--everywhere")),
        "{answer}"
    );
}

#[test]
fn doctor_names_them_and_what_is_broken() {
    let repo = Repo::new();
    accept(&repo, &repo.project());
    let plain = plain(&repo);
    let said = stdout(&repo.run_in(&plain, &["doctor"]));
    assert!(
        said.contains("rules everywhere: 1 active: 1 blocks"),
        "{said}"
    );
    fs::create_dir_all(folder(&repo).join("broken")).unwrap();
    fs::write(folder(&repo).join("broken/rule.toml"), "id = 3\n").unwrap();
    let said = stdout(&repo.run_in(&plain, &["doctor"]));
    assert!(said.contains("fail  rules everywhere"), "{said}");
    // A broken neighbour stops nothing else, and the session says so.
    assert!(refused(&repo, &plain, BAD).is_some());
    let (answer, _) = hook(&repo, &plain, "SessionStart", &json!({"source": "startup"}));
    let said = answer["systemMessage"].as_str();
    assert!(
        said.is_some_and(|said| said.contains("skipped 1 rule")),
        "{answer}"
    );
}

#[test]
fn a_code_rule_put_there_by_hand_is_named_and_not_run() {
    let repo = Repo::new();
    let example = repo.add_local_example("py-no-print", "active");
    support::copy_dir(&example, &folder(&repo).join("py-no-print"));
    fs::remove_dir_all(repo.project().join(".oncebitten")).unwrap();
    let said = stdout(&repo.run(&["doctor"], &[]));
    assert!(said.contains("only a rule about commands"), "{said}");
}

/// A source that `rules sync` never cloned, and a rule in the repository beside it.
fn with_a_missing_source(repo: &Repo) {
    let config = repo.root.path().join("xdg-config/oncebitten/config.toml");
    fs::create_dir_all(config.parent().unwrap()).unwrap();
    fs::write(
        config,
        "[[rules.sources]]\nname = \"mine\"\nurl = \"https://example.com/r.git\"\n",
    )
    .unwrap();
}

#[test]
fn a_missing_source_leaves_the_other_rules_on() {
    let repo = Repo::new();
    let id = proposal(&repo.run(&DRAFT[..7], &[]));
    let accepted = repo.run_with_yes(&["proposals", "accept", &id, "--deny"]);
    assert_eq!(code(&accepted), 0, "{}", both(&accepted));
    with_a_missing_source(&repo);
    // One that changes a rule of the missing source still holds.
    let file = repo
        .local_rule_dir("never-run-npm-install")
        .join("rule.toml");
    let rule = fs::read_to_string(&file).unwrap();
    fs::write(
        &file,
        format!("overrides = \"mine/x\"\nreason = \"r\"\n{rule}"),
    )
    .unwrap();

    let input = json!({"tool_name": "Bash", "tool_input": {"command": BAD}});
    let (answer, output) = hook(&repo, &repo.project(), "PreToolUse", &input);
    assert_eq!(
        answer["hookSpecificOutput"]["permissionDecision"],
        "deny",
        "{}",
        both(&output)
    );
    assert!(
        stderr(&output).contains("source `mine` is not cloned"),
        "{}",
        both(&output)
    );
    let (answer, _) = hook(
        &repo,
        &repo.project(),
        "SessionStart",
        &json!({"source": "startup"}),
    );
    let said = answer["systemMessage"].as_str().unwrap();
    assert!(said.contains("source `mine` is not cloned"), "{said}");
    let doctor = stdout(&repo.run(&["doctor"], &[]));
    assert!(doctor.contains("source `mine` is not cloned"), "{doctor}");
    // What judges a push still refuses to guess.
    assert_eq!(code(&repo.run(&["rules", "list"], &[])), 2);
}

#[test]
fn a_missing_source_leaves_the_check_after_an_edit_on() {
    let repo = Repo::new();
    repo.add_local_example("py-no-print", "active");
    with_a_missing_source(&repo);
    repo.write("a.py", "print(1)\n");
    let input = json!({
        "hook_event_name": "PostToolUse",
        "tool_name": "Write",
        "cwd": repo.project(),
        "tool_input": {"file_path": repo.project().join("a.py")},
    });
    let output = repo.spawn(
        &repo.project(),
        &["post-edit", "--host", "claude"],
        &[],
        Some(&input.to_string()),
    );
    assert!(
        both(&output).contains("local/py-no-print"),
        "{}",
        both(&output)
    );
    assert!(
        stderr(&output).contains("source `mine` is not cloned"),
        "{}",
        both(&output)
    );
}

#[test]
fn a_missing_source_leaves_the_check_after_a_shell_command_on() {
    let repo = Repo::new();
    repo.add_local_example("py-no-print", "active");
    with_a_missing_source(&repo);
    let call = |recorded: &str, hook: &str| {
        let mut payload: Value = serde_json::from_str(recorded).unwrap();
        payload["session_id"] = json!("s");
        payload["cwd"] = json!(repo.project());
        payload["tool_use_id"] = json!("call");
        let args = [hook, "--host", "claude"];
        repo.run_with_stdin(&args, &[], &payload.to_string())
    };
    call(include_str!("../fixtures/claude/PreToolUse.json"), "steer");
    repo.write("a.py", "print(1)\n");
    let output = call(
        include_str!("../fixtures/claude/PostToolUse.json"),
        "post-edit",
    );
    assert!(
        stdout(&output).contains("a.py:1: local/py-no-print"),
        "{}",
        both(&output)
    );
}

#[test]
fn the_gate_and_check_do_not_read_them() {
    let repo = Repo::new();
    accept(&repo, &repo.project());
    let proof = folder(&repo).join("never-run-npm-install/proof.json");
    fs::write(proof, "{}").unwrap();
    repo.write("a.txt", "a\n");
    repo.commit_all("a");
    let checked = repo.run(&["check"], &[]);
    assert_eq!(code(&checked), 0, "{}", both(&checked));
    assert!(!both(&checked).contains(ID), "{}", both(&checked));
}

#[test]
fn remove_leaves_them_and_names_them() {
    let repo = Repo::new();
    accept(&repo, &repo.project());
    let output = repo.run(&["setup", "--remove", "--yes"], &[]);
    let said = stdout(&output);
    assert!(
        said.contains(&folder(&repo).display().to_string()),
        "{said}"
    );
    assert!(said.contains(ID), "{said}");
    let delete = match cfg!(windows) {
        true => "Remove-Item -Recurse -LiteralPath",
        false => "rm -r",
    };
    let command = format!("{delete} '{}'", folder(&repo).parent().unwrap().display());
    assert!(said.contains(&command), "{said}");
    assert!(folder(&repo)
        .join("never-run-npm-install/rule.toml")
        .is_file());
}
