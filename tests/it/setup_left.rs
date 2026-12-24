use crate::support;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use oncebitten::config::{Inputs, Platform};
use oncebitten::setup::left;
use oncebitten::store::{NewEvent, Store};
use support::{both, code, stderr, stdout, Repo};

const GATE_HOOK: &str = "#!/bin/sh\nexec oncebitten gate pre-push --git-hook \"$1\"\n";

fn data(repo: &Repo) -> PathBuf {
    repo.root.path().join("data/oncebitten")
}

/// A repository beside `project`, with a push hook that runs the gate when `gated`.
fn other(repo: &Repo, name: &str, gated: bool) -> PathBuf {
    let dir = repo.root.path().join(name);
    let made = Command::new("git").args(["init", "-q"]).arg(&dir).status();
    assert!(made.unwrap().success());
    if gated {
        hook(&dir);
    }
    dunce::canonicalize(dir).unwrap()
}

fn hook(dir: &Path) {
    let file = dir.join(".git/hooks/pre-push");
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, GATE_HOOK).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
    }
}

/// A store that names `repos`, and one recorded approval.
fn records(repo: &Repo, repos: &[&Path]) {
    fs::create_dir_all(data(repo).join("approvals")).unwrap();
    fs::write(data(repo).join("approvals/x"), "{}").unwrap();
    let store = Store::open(&data(repo).join("events.db")).unwrap();
    for (index, dir) in repos.iter().enumerate() {
        let event = NewEvent {
            ts: i64::try_from(index).unwrap(),
            host: "claude".into(),
            session_id: "s".into(),
            repo: Some(dir.to_string_lossy().into_owned()),
            kind: "prompt".into(),
            tool: None,
            summary: format!("event {index}"),
        };
        store.record(&event, &[]).unwrap();
    }
}

fn inputs(vars: &[(&str, &Path)]) -> Inputs {
    let vars = vars.iter();
    Inputs {
        cwd: PathBuf::from("."),
        vars: vars
            .map(|(name, value)| ((*name).to_owned(), value.display().to_string()))
            .collect(),
    }
}

fn touch(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

#[test]
fn remove_names_what_is_left_and_deletes_no_record() {
    let repo = Repo::new();
    hook(&repo.project());
    let gated = other(&repo, "gated", true);
    let bare = other(&repo, "bare", false);
    let gone = repo.root.path().join("deleted");
    records(&repo, &[&repo.project(), &gated, &bare, &gone]);

    let output = repo.run(&["setup", "--remove", "--yes"], &[]);
    let said = stdout(&output);
    let line = format!(
        "  in {}, whose pushes still run oncebitten: oncebitten setup --remove",
        gated.display()
    );
    assert!(said.contains(&line), "{}", both(&output));
    assert_eq!(said.matches("still run oncebitten").count(), 1, "{said}");
    for part in [
        "events.db (recorded prompts",
        "approvals (questions",
        "oncebitten setup --remove --purge",
        "  the programs: ",
        "oncebitten-checker",
    ] {
        assert!(said.contains(part), "{part}: {said}");
    }
    assert!(data(&repo).join("events.db").is_file());
    assert!(data(&repo).join("approvals/x").is_file());
}

#[test]
fn only_purge_with_a_yes_deletes_the_records() {
    let repo = Repo::new();
    records(&repo, &[&repo.project()]);
    let theirs = data(&repo).join("bin/oncebitten");
    touch(&theirs, "a program installed beside the records");

    let alone = repo.run(&["setup", "--purge"], &[]);
    assert_eq!(code(&alone), 2, "{}", both(&alone));
    let dry = repo.run(&["setup", "--remove", "--purge", "--dry-run"], &[]);
    assert!(stdout(&dry).contains("events.db: delete"), "{}", both(&dry));
    let unasked = repo.run_with_stdin(&["setup", "--remove", "--purge"], &[], "y\n");
    assert_eq!(code(&unasked), 2, "{}", both(&unasked));
    assert!(data(&repo).join("events.db").is_file());

    let purged = repo.run(&["setup", "--remove", "--purge", "--yes"], &[]);
    assert_eq!(code(&purged), 0, "{}", both(&purged));
    let left: Vec<_> = fs::read_dir(data(&repo))
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(left, ["bin"], "{}", both(&purged));
    assert!(theirs.is_file());
    assert!(!stdout(&purged).contains("--purge"), "{}", both(&purged));
}

#[cfg(unix)]
#[test]
fn purge_deletes_a_link_and_not_what_it_points_to() {
    let repo = Repo::new();
    records(&repo, &[]);
    let theirs = repo.root.path().join("theirs");
    touch(&theirs.join("notes"), "mine");
    std::os::unix::fs::symlink(&theirs, data(&repo).join("sources")).unwrap();
    let purged = repo.run(&["setup", "--remove", "--purge", "--yes"], &[]);
    assert_eq!(code(&purged), 0, "{}", both(&purged));
    assert!(!data(&repo).join("sources").exists(), "{}", both(&purged));
    assert!(theirs.join("notes").is_file());
}

#[test]
fn a_store_that_does_not_open_does_not_stop_the_removal() {
    let repo = Repo::new();
    touch(&data(&repo).join("events.db"), "not a database, just text");
    let output = repo.run(&["setup", "--remove", "--yes"], &[]);
    assert_eq!(code(&output), 0, "{}", both(&output));
    assert!(
        stderr(&output).contains("cannot read which other repositories"),
        "{}",
        both(&output)
    );
}

#[test]
fn each_install_route_gets_its_own_command() {
    let temp = tempfile::TempDir::new().unwrap();
    let root = temp.path();
    let none = inputs(&[]);
    let unix = |exe: &Path| left::program_commands(&none, exe, Platform::Unix);

    let uv = root.join("uv/tools/oncebitten/bin/oncebitten");
    assert_eq!(unix(&uv), ["uv tool uninstall oncebitten"]);
    let pipx = root.join("pipx/venvs/oncebitten/bin/oncebitten");
    assert_eq!(unix(&pipx), ["pipx uninstall oncebitten"]);

    touch(&root.join("venv/pyvenv.cfg"), "");
    let venv = unix(&root.join("venv/bin/oncebitten"));
    assert!(venv[0].starts_with("pip uninstall oncebitten"), "{venv:?}");

    let listed = "[v1]\n\"oncebitten 0.9.0 (git)\" = [\"oncebitten\"]\n";
    touch(&root.join("cargo/.crates.toml"), listed);
    assert_eq!(
        unix(&root.join("cargo/bin/oncebitten")),
        ["cargo uninstall oncebitten"]
    );

    let caches = root.join("caches");
    let found = inputs(&[("XDG_CACHE_HOME", &caches)]);
    let version = caches.join("oncebitten").join("0.9.0");
    touch(&version.join("oncebitten"), "");
    let npm = left::program_commands(&found, &version.join("oncebitten"), Platform::Unix);
    assert_eq!(npm[0], "npm rm -g oncebitten");
    assert_eq!(npm[1], format!("rm -r '{}'", version.display()));
    // The same shape elsewhere is a hand install.
    let hand = root.join("opt/oncebitten/0.9.0");
    assert!(unix(&hand.join("oncebitten")).is_empty());
    touch(&hand.join("oncebitten"), "");
    assert_eq!(
        unix(&hand.join("oncebitten")),
        [format!("rm '{}'", hand.join("oncebitten").display())]
    );
    let moved = root.join("elsewhere");
    let chosen = inputs(&[("ONCEBITTEN_CACHE_DIR", &moved)]);
    touch(&moved.join("0.9.0/oncebitten"), "");
    let npm = left::program_commands(&chosen, &moved.join("0.9.0/oncebitten"), Platform::Unix);
    assert_eq!(npm[0], "npm rm -g oncebitten");

    let bin = root.join("it's [a]\u{2019}/bin");
    touch(&bin.join("oncebitten"), "");
    touch(&bin.join("oncebitten-checker"), "");
    let quoted = bin.display().to_string().replace('\'', r"'\''");
    let sep = std::path::MAIN_SEPARATOR;
    assert_eq!(
        unix(&bin.join("oncebitten")),
        [format!(
            "rm '{quoted}{sep}oncebitten' '{quoted}{sep}oncebitten-checker'"
        )]
    );
    touch(&bin.join("oncebitten.exe"), "");
    touch(&bin.join("oncebitten-checker.exe"), "");
    let windows = left::program_commands(&none, &bin.join("oncebitten.exe"), Platform::Windows);
    let quoted = bin
        .display()
        .to_string()
        .replace('\'', "''")
        .replace('\u{2019}', "\u{2019}\u{2019}");
    assert_eq!(
        windows,
        [format!(
            "Remove-Item -LiteralPath '{quoted}{sep}oncebitten.exe', '{quoted}{sep}oncebitten-checker.exe'"
        )]
    );
}

#[test]
fn the_npm_launchers_copies_are_named_and_nothing_beside_them() {
    let temp = tempfile::TempDir::new().unwrap();
    let cache = temp.path().join("shared");
    let set = inputs(&[("ONCEBITTEN_CACHE_DIR", &cache)]);
    let commands = || {
        let exe = temp.path().join("uv/tools/oncebitten/bin/oncebitten");
        left::program_commands(&set, &exe, Platform::Unix)
    };
    let uv = "uv tool uninstall oncebitten".to_owned();
    assert_eq!(commands(), std::slice::from_ref(&uv));

    touch(&cache.join("notes.txt"), "mine");
    touch(&cache.join("1.0/oncebitten"), "");
    touch(&cache.join("1.0/other-tool"), "mine");
    touch(&cache.join("tools/oncebitten"), "mine");
    touch(&cache.join("2.0/other-tool"), "mine");
    fs::create_dir_all(cache.join("3.0")).unwrap();
    assert_eq!(commands(), std::slice::from_ref(&uv));

    let (old, new) = (cache.join("0.8.4"), cache.join("0.9.0"));
    touch(&old.join("oncebitten"), "");
    touch(&new.join("oncebitten.exe"), "");
    touch(&new.join("oncebitten-checker.exe"), "");
    let both = format!("rm -r '{}' '{}'", old.display(), new.display());
    assert_eq!(commands(), [uv, both]);
}

#[test]
fn the_removal_names_a_copy_in_the_default_cache() {
    let repo = Repo::new();
    let caches = repo.root.path().join("caches");
    let copy = caches.join("oncebitten").join("0.9.0");
    touch(&copy.join("oncebitten"), "");
    let env = [
        ("XDG_CACHE_HOME", caches.to_str().unwrap()),
        ("ONCEBITTEN_CACHE_DIR", ""),
    ];
    let output = repo.run(&["setup", "--remove", "--yes"], &env);
    let named = stdout(&output).contains(&copy.display().to_string());
    assert_eq!(named, cfg!(unix), "{}", both(&output));
}

#[test]
fn the_folders_that_setup_made_go_and_a_folder_with_your_files_stays() {
    let repo = Repo::new();
    let home = repo.root.path().join("home");
    let codex = home.join(".codex");
    fs::create_dir_all(&home).unwrap();
    let ran = |args: &[&str]| {
        let output = repo.run(args, &[]);
        assert_eq!(code(&output), 0, "{}", both(&output));
        stdout(&output)
    };
    let install = ["setup", "--host", "codex", "--yes"];
    let remove = ["setup", "--remove", "--purge", "--yes"];

    ran(&install);
    assert!(codex.join("hooks.json").is_file());
    let planned = ran(&["setup", "--remove", "--dry-run"]);
    let line = format!("{}: delete if nothing is left in it", codex.display());
    assert!(planned.contains(&line), "{planned}");
    let said = ran(&remove);
    assert!(!codex.exists() && !data(&repo).exists(), "{said}");
    let again = ran(&remove);
    assert!(again.contains("nothing to remove"), "{again}");

    ran(&install);
    touch(&codex.join("config.toml"), "mine");
    let said = ran(&remove);
    assert!(codex.join("config.toml").is_file(), "{said}");
    assert!(!data(&repo).exists(), "{said}");

    // A folder that was there before setup is not setup's, empty or not.
    fs::remove_file(codex.join("config.toml")).unwrap();
    ran(&install);
    let said = ran(&remove);
    assert!(codex.is_dir(), "{said}");
}

#[test]
fn the_removal_names_your_config_and_the_temporary_folders_of_background_runs() {
    let repo = Repo::new();
    repo.run(&["setup", "--learn", "off"], &[]);
    let paths = stdout(&repo.run(&["config", "path"], &[]));
    let config = paths.lines().find_map(|line| line.strip_prefix("user"));
    let config = PathBuf::from(config.unwrap().trim());
    assert!(config.is_file(), "{paths}");
    let config = config.parent().unwrap().to_owned();
    let temp = repo.root.path().join("temp");
    let of_run = temp.join("claude-1002/-tmp-oncebitten-triage-aB3xY9");
    let theirs = temp.join("claude-1002/-home-you-oncebitten-triage-notes-mine");
    for dir in [&of_run, &theirs] {
        fs::create_dir_all(dir).unwrap();
    }
    let env = [("CLAUDE_CODE_TMPDIR", temp.to_str().unwrap())];
    let output = repo.run(&["setup", "--remove", "--yes"], &env);
    let said = stdout(&output);
    let line = format!(
        "  your settings: {}",
        left::delete(&[config], true, Platform::current())
    );
    assert!(said.contains(&line), "{line}: {said}");
    let line = said
        .lines()
        .find(|line| line.contains(&temp.display().to_string()) && line.contains("background run"))
        .unwrap_or_else(|| panic!("{said}"));
    assert!(line.contains("kept of 1 background run: "), "{line}");
    assert!(of_run.is_dir());

    #[cfg(unix)]
    {
        let command = line.split_once(": ").unwrap().1;
        let ran = Command::new("/bin/sh").args(["-c", command]).status();
        assert!(ran.unwrap().success());
        assert!(!of_run.exists() && theirs.is_dir());
    }
}
