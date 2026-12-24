use std::fs;
use std::path::PathBuf;
use std::process::Command;

use oncebitten::engine::native::{find_program, resolve_in};
use tempfile::TempDir;

fn pathext() -> Vec<String> {
    [".COM", ".EXE", ".CMD"].map(String::from).to_vec()
}

#[test]
fn cmd_shim_resolves_through_pathext() {
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join("npx.CMD"), "@echo off\n").unwrap();

    let found = resolve_in("npx", &[dir.path().to_path_buf()], &pathext());

    assert_eq!(found, Some(dir.path().join("npx.CMD")));
}

#[test]
fn extensionless_script_is_skipped_when_pathext_applies() {
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join("npx"), "#!/bin/sh\n").unwrap();
    fs::write(dir.path().join("npx.CMD"), "@echo off\n").unwrap();

    let found = resolve_in("npx", &[dir.path().to_path_buf()], &pathext());

    assert_eq!(found, Some(dir.path().join("npx.CMD")));
}

#[test]
fn first_directory_on_path_wins() {
    let first = TempDir::new().unwrap();
    let second = TempDir::new().unwrap();
    fs::write(first.path().join("eslint.EXE"), "").unwrap();
    fs::write(second.path().join("eslint.CMD"), "").unwrap();
    let dirs: Vec<PathBuf> = vec![first.path().into(), second.path().into()];

    let found = resolve_in("eslint", &dirs, &pathext());

    assert_eq!(found, Some(first.path().join("eslint.EXE")));
}

#[test]
fn missing_program_resolves_to_none() {
    let dir = TempDir::new().unwrap();

    let found = resolve_in("eslint", &[dir.path().to_path_buf()], &pathext());

    assert_eq!(found, None);
}

#[test]
fn a_program_not_on_path_is_found_among_the_projects_own() {
    let repo = TempDir::new().unwrap();
    let (venv, ext) = match cfg!(windows) {
        true => (".venv/Scripts", ".exe"),
        false => (".venv/bin", ""),
    };
    let missing = find_program("ob-no-such-tool", repo.path()).unwrap_err();
    assert!(missing.starts_with("not on PATH, in "), "{missing}");
    let init = Command::new("git")
        .args(["init", "-q"])
        .current_dir(repo.path())
        .status();
    assert!(init.unwrap().success());
    for dir in ["node_modules/.bin", venv] {
        let dir = repo.path().join(dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(format!("ob-no-such-tool{ext}")), "").unwrap();
        let found = find_program("ob-no-such-tool", repo.path()).unwrap();
        assert!(found.starts_with(&dir), "{}", found.display());
    }
}
