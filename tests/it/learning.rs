//! Background learning: off until the person says yes, and what an upgrade keeps.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Output;

use oncebitten::store::Store;
use serde_json::json;

use crate::support::{both, code, stdout, Repo};

const ON: &str = "[triage]\nbackground = true\n";
const OFF: &str = "[triage]\nbackground = false\n";
const NOT_ASKED: &str =
    "background learning: off; nothing runs on your account until you say yes\n  \
     to have rules drafted from your corrections: oncebitten setup --learn on\n";
const ON_LINE: &str = "background learning: on; ";

fn user_config(repo: &Repo) -> PathBuf {
    repo.root.path().join("xdg-config/oncebitten/config.toml")
}

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn store_path(repo: &Repo) -> PathBuf {
    repo.root.path().join("data/oncebitten/events.db")
}

/// A store as 0.10.0 left it, which learned without asking.
fn old_store(repo: &Repo) {
    let path = store_path(repo);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    drop(Store::open(&path).unwrap());
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch("DROP TABLE asks_to_learn;")
        .unwrap();
}

fn ran(output: Output) -> String {
    assert_eq!(code(&output), 0, "{}", both(&output));
    stdout(&output)
}

/// Whether a correction starts a background run.
fn starts_a_run(repo: &Repo) -> bool {
    for prompt in ["Add a test.", "no, do not rename the module"] {
        let payload = json!({
            "session_id": "s1",
            "cwd": repo.project(),
            "hook_event_name": "UserPromptSubmit",
            "prompt": prompt,
        });
        let args = ["capture", "--host", "claude"];
        // An empty PATH: the run finds no agent to call.
        let empty = repo.root.path().join("empty").display().to_string();
        ran(repo.run_with_stdin(&args, &[("PATH", &empty)], &payload.to_string()));
    }
    let store = Store::open(&store_path(repo)).unwrap();
    !store.triage_outcomes().unwrap().is_empty()
}

#[test]
fn without_a_yes_a_correction_is_recorded_and_starts_no_run() {
    let repo = Repo::new();
    assert!(!starts_a_run(&repo));
    assert!(ran(repo.run(&["evidence", "list", "--all"], &[])).contains("user-correction"));
}

#[test]
fn the_persons_yes_starts_a_run() {
    let repo = Repo::new();
    write(&user_config(&repo), ON);
    assert!(starts_a_run(&repo));
}

#[test]
fn a_repository_cannot_say_yes_for_the_person_and_can_say_no() {
    let project = ".oncebitten/config.toml";
    for (user, theirs, runs) in [
        (None, ON, false),
        (Some(OFF), ON, false),
        (Some(ON), ON, true),
        (Some(ON), OFF, false),
    ] {
        let repo = Repo::new();
        repo.write(project, theirs);
        if let Some(user) = user {
            write(&user_config(&repo), user);
        }
        assert_eq!(starts_a_run(&repo), runs, "{user:?} {theirs}");
    }
}

#[test]
fn an_install_from_before_the_question_keeps_learning() {
    let repo = Repo::new();
    old_store(&repo);
    let out = ran(repo.run(&["setup", "--yes"], &[]));
    assert!(out.contains(ON_LINE), "{out}");
    assert!(!user_config(&repo).exists());
    let shown = ran(repo.run(&["config", "show", "--origin"], &[]));
    assert!(
        shown.contains("background = true  # origin: kept by the upgrade\n"),
        "{shown}"
    );
    assert!(starts_a_run(&repo));
}

#[test]
fn an_old_install_that_had_it_off_keeps_it_off() {
    let repo = Repo::new();
    old_store(&repo);
    write(&user_config(&repo), OFF);
    assert!(!starts_a_run(&repo));
}

#[test]
fn setup_without_a_person_leaves_it_off_and_names_the_command() {
    let repo = Repo::new();
    let refused = repo.run(&["setup"], &[]);
    assert_eq!(code(&refused), 2);
    assert!(stdout(&refused).contains(NOT_ASKED), "{refused:?}");
    for args in [&["setup", "--dry-run"][..], &["setup", "--yes"]] {
        let out = ran(repo.run(args, &[]));
        assert!(out.contains(NOT_ASKED), "{out}");
    }
    assert!(!user_config(&repo).exists());
}

#[test]
fn the_flag_changes_only_that_setting_and_keeps_the_rest_of_the_file() {
    let repo = Repo::new();
    let mine = "# mine\n[triage]\nmax_per_day = 4 # enough\n";
    write(&user_config(&repo), mine);
    let out = ran(repo.run(&["setup", "--learn", "on"], &[]));
    assert!(
        out.starts_with(ON_LINE) && out.contains("at most 4 runs a day"),
        "{out}"
    );
    let config = || fs::read_to_string(user_config(&repo)).unwrap();
    assert_eq!(config(), format!("{mine}background = true\n"));
    assert!(!repo.project().join(".git/hooks/pre-push").exists());

    let out = ran(repo.run(&["setup", "--learn", "off"], &[]));
    assert_eq!(
        out,
        "background learning: off; to turn it on: oncebitten setup --learn on\n"
    );
    assert_eq!(config(), format!("{mine}background = false\n"));
}

#[test]
fn yes_with_the_flag_sets_up_and_turns_it_on() {
    let repo = Repo::new();
    let out = ran(repo.run(&["setup", "--yes", "--learn", "on"], &[]));
    assert!(out.contains(ON_LINE), "{out}");
    assert!(repo.project().join(".git/hooks/pre-push").exists());
}

#[test]
fn an_agent_can_turn_it_off_and_not_on() {
    let repo = Repo::new();
    let agent = [("CLAUDECODE", "1")];
    for args in [
        &["setup", "--learn", "on"][..],
        &["setup", "--yes", "--learn", "on"],
    ] {
        let refused = repo.run(args, &agent);
        assert_eq!(code(&refused), 2, "{refused:?}");
        let said = both(&refused);
        assert!(said.contains("CLAUDECODE is set"), "{said}");
        assert!(
            said.contains("their own terminal: oncebitten setup --learn on"),
            "{said}"
        );
    }
    assert!(!user_config(&repo).exists());
    assert!(!repo.project().join(".git/hooks/pre-push").exists());
    ran(repo.run(&["setup", "--learn", "off"], &agent));
    assert_eq!(fs::read_to_string(user_config(&repo)).unwrap(), OFF);
}

#[test]
fn setup_says_when_the_repository_keeps_it_off() {
    let repo = Repo::new();
    repo.write(".oncebitten/config.toml", OFF);
    let out = ran(repo.run(&["setup", "--learn", "on"], &[]));
    assert!(out.contains("off in this repository"), "{out}");
}

#[test]
fn doctor_shows_the_state() {
    let repo = Repo::new();
    let line = |env: &[(&str, &str)]| {
        let out = stdout(&repo.run(&["doctor"], env));
        out.lines()
            .find(|line| line.contains("background learning: "))
            .unwrap_or_else(|| panic!("{out}"))
            .to_owned()
    };
    let off = line(&[]);
    assert!(
        off.starts_with("ok ") && off.ends_with("oncebitten setup --learn on"),
        "{off}"
    );
    write(&user_config(&repo), ON);
    let empty = repo.root.path().join("empty").display().to_string();
    let on = line(&[("PATH", &empty)]);
    assert!(
        on.starts_with("warn") && on.contains("claude is not on PATH, so nothing runs"),
        "{on}"
    );
    write(
        &user_config(&repo),
        "[triage]\nbackground = true\nmax_per_day = 0\n",
    );
    assert!(line(&[]).contains("off; triage.max_per_day is 0"));
}

#[test]
fn doctor_and_config_show_name_what_a_repository_may_not_set() {
    let repo = Repo::new();
    write(&user_config(&repo), ON);
    repo.write(
        ".oncebitten/config.toml",
        "[triage]\ndefault = \"claude:opus\"\nmax_per_day = 500\n",
    );
    let doctor = stdout(&repo.run(&["doctor"], &[]));
    assert!(
        doctor.contains("runs your own claude (haiku) on your account"),
        "{doctor}"
    );
    assert!(doctor.contains("at most 10 runs a day"), "{doctor}");
    let shown = repo.run(&["config", "show"], &[]);
    let warned = String::from_utf8_lossy(&shown.stderr).into_owned();
    for part in [
        "triage.default: \"claude:opus\" is ignored",
        "triage.max_per_day: 500 is ignored",
    ] {
        assert!(doctor.contains(part), "{part}: {doctor}");
        assert!(warned.contains(part), "{part}: {warned}");
    }
}

#[cfg(unix)]
mod asked {
    use super::*;
    use crate::support::write_script;

    const QUESTION: &str = "Draft rules in the background? [y/N]";

    fn person(repo: &Repo, args: &str, answers: &str) -> String {
        let bin = repo.root.path().join("bin");
        fs::create_dir_all(&bin).unwrap();
        write_script(&bin.join("claude"), "exit 0");
        let built = Path::new(env!("CARGO_BIN_EXE_oncebitten"))
            .parent()
            .unwrap();
        let path = format!("{}:{}:/usr/bin:/bin", bin.display(), built.display());
        repo.at_terminal(&format!("oncebitten {args}"), answers, &[("PATH", &path)])
    }

    #[test]
    fn setup_asks_once_apart_from_the_plan_and_keeps_the_answer() {
        for (answer, saved, state) in [("y", ON, ON_LINE), ("", OFF, "background learning: off;")] {
            let repo = Repo::new();
            let said = person(&repo, "setup", &format!("y\n{answer}\n"));
            let plan = said.find("Apply this plan?").expect("a plan question");
            assert!(said.find(QUESTION).expect("a learning question") > plan);
            for part in [
                "your rules here and why you rejected earlier drafts",
                "it runs your own claude (haiku) on your account",
                "at most 10 runs a day",
                "To stop: oncebitten setup --learn off",
                "still records corrections in a file on this machine",
            ] {
                assert!(said.contains(part), "{part}: {said}");
            }
            assert!(said.contains(state), "{said}");
            assert_eq!(fs::read_to_string(user_config(&repo)).unwrap(), saved);

            let again = person(&repo, "setup", "y\ny\n");
            assert!(!again.contains(QUESTION), "{again}");
            assert_eq!(fs::read_to_string(user_config(&repo)).unwrap(), saved);
        }
    }

    #[test]
    fn a_yes_to_the_plan_alone_is_no_yes_to_learning() {
        let repo = Repo::new();
        let said = person(&repo, "setup --yes", "y\n");
        assert!(!said.contains(QUESTION), "{said}");
        assert!(!user_config(&repo).exists());

        let said = person(&repo, "setup", "y\n");
        assert!(said.contains("nothing to change"), "{said}");
        assert!(said.contains(QUESTION), "{said}");
        assert_eq!(fs::read_to_string(user_config(&repo)).unwrap(), ON);
    }

    #[test]
    fn declining_the_plan_asks_and_writes_nothing() {
        let repo = Repo::new();
        let said = person(&repo, "setup", "n\ny\n");
        assert!(said.contains("nothing written"), "{said}");
        assert!(!said.contains(QUESTION), "{said}");
        assert!(!user_config(&repo).exists());
    }

    #[test]
    fn an_upgrade_asks_nothing_new() {
        let repo = Repo::new();
        old_store(&repo);
        let said = person(&repo, "setup", "y\ny\n");
        assert!(!said.contains(QUESTION), "{said}");
        assert!(said.contains(ON_LINE), "{said}");
        assert!(!user_config(&repo).exists());
    }
}
