use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{bail, Context, Result};

use crate::config::Platform;
use crate::redact::redact;

const APP_DIR: &str = "oncebitten";
const SOURCES_DIR: &str = "sources";
/// A bare repository under the sources root for commits no clone holds; a leading dot keeps it apart from source names.
const PINNED_DIR: &str = ".pinned.git";
const GIT_CONFIG_GLOBAL: &str = "GIT_CONFIG_GLOBAL";

pub fn sources_root(vars: &BTreeMap<String, String>, platform: Platform) -> Result<PathBuf> {
    let base = match vars
        .get("XDG_DATA_HOME")
        .filter(|dir| platform.is_absolute(dir))
    {
        Some(dir) => PathBuf::from(dir),
        None => match platform {
            Platform::Windows => PathBuf::from(
                vars.get("LOCALAPPDATA")
                    .filter(|dir| platform.is_absolute(dir))
                    .context("neither XDG_DATA_HOME nor LOCALAPPDATA is an absolute path")?,
            ),
            Platform::Unix => PathBuf::from(
                vars.get("HOME")
                    .filter(|dir| platform.is_absolute(dir))
                    .context("neither XDG_DATA_HOME nor HOME is an absolute path")?,
            )
            .join(".local")
            .join("share"),
        },
    };
    Ok(base.join(APP_DIR).join(SOURCES_DIR))
}

pub fn is_cloned(dir: &Path) -> bool {
    dir.join(".git").exists()
}

pub fn git(vars: &BTreeMap<String, String>, dir: &Path, args: &[&str]) -> Result<String> {
    Ok(String::from_utf8_lossy(&git_bytes(vars, dir, args)?)
        .trim()
        .to_owned())
}

/// Runs git and returns its stdout exactly as written.
pub fn git_bytes(vars: &BTreeMap<String, String>, dir: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let output = git_command(vars, dir, args)
        .output()
        .with_context(|| format!("running git {}", args.join(" ")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let failed = format!("git {}: {}", args.join(" "), stderr.trim());
        // A remote's URL can hold a password.
        bail!("{}", redact(&failed));
    }
    Ok(output.stdout)
}

/// `git -C <dir> <args>`, with `GIT_CONFIG_GLOBAL` taken from `vars`.
pub fn git_command(vars: &BTreeMap<String, String>, dir: &Path, args: &[&str]) -> Command {
    let mut command = Command::new("git");
    command.arg("-C").arg(dir).args(args);
    if let Some(config) = vars.get(GIT_CONFIG_GLOBAL) {
        command.env(GIT_CONFIG_GLOBAL, config);
    }
    command
}

/// A repository that holds `commit`: the clone of source `name`, or a shared bare
/// one it is fetched into from `url`. The clone's checkout stays as it is.
pub fn repository_with(
    vars: &BTreeMap<String, String>,
    root: &Path,
    name: &str,
    url: &str,
    commit: &str,
) -> Result<PathBuf> {
    let clone = root.join(name);
    if is_cloned(&clone) && has_commit(vars, &clone, commit) {
        return Ok(clone);
    }
    let pinned = root.join(PINNED_DIR);
    if !pinned.exists() {
        fs::create_dir_all(root).with_context(|| format!("creating {}", root.display()))?;
        git(vars, root, &["init", "--quiet", "--bare", PINNED_DIR])?;
    }
    if !has_commit(vars, &pinned, commit)
        && git(vars, &pinned, &["fetch", "--quiet", url, commit]).is_err()
    {
        let refs = format!("+refs/heads/*:refs/pinned/{name}/*");
        git(vars, &pinned, &["fetch", "--quiet", url, &refs])?;
    }
    if !has_commit(vars, &pinned, commit) {
        bail!("{url} has no commit {commit}");
    }
    Ok(pinned)
}

fn has_commit(vars: &BTreeMap<String, String>, dir: &Path, commit: &str) -> bool {
    let object = format!("{commit}^{{commit}}");
    git(vars, dir, &["cat-file", "-e", &object]).is_ok()
}

pub fn sync_source(
    vars: &BTreeMap<String, String>,
    root: &Path,
    name: &str,
    url: &str,
    rev: Option<&str>,
) -> Result<String> {
    let dir = root.join(name);
    if is_cloned(&dir) {
        git(vars, &dir, &["remote", "set-url", "origin", url])?;
        git(vars, &dir, &["fetch", "--quiet", "--prune", "origin"])?;
    } else {
        clone_source(vars, root, name, url)?;
    }
    let commit = resolve(vars, &dir, name, rev)?;
    git(vars, &dir, &["checkout", "--quiet", "--detach", &commit])?;
    Ok(commit)
}

/// Checks out `commit`. A missing clone is cloned first; a fetch runs only when
/// the clone lacks `commit`.
pub fn checkout_locked(
    vars: &BTreeMap<String, String>,
    root: &Path,
    name: &str,
    url: &str,
    commit: &str,
) -> Result<()> {
    let dir = root.join(name);
    if !is_cloned(&dir) {
        clone_source(vars, root, name, url)?;
    }
    if !has_commit(vars, &dir, commit) {
        fetch_commit(vars, &dir, commit)?;
    }
    git(vars, &dir, &["checkout", "--quiet", "--detach", commit])?;
    Ok(())
}

/// Fetches `commit` by SHA, or all of `origin` when the server refuses fetch-by-SHA.
fn fetch_commit(vars: &BTreeMap<String, String>, dir: &Path, commit: &str) -> Result<()> {
    if git(vars, dir, &["fetch", "--quiet", "origin", commit]).is_err() {
        git(vars, dir, &["fetch", "--quiet", "origin"])?;
    }
    Ok(())
}

fn clone_source(vars: &BTreeMap<String, String>, root: &Path, name: &str, url: &str) -> Result<()> {
    fs::create_dir_all(root).with_context(|| format!("creating {}", root.display()))?;
    git(vars, root, &["clone", "--quiet", url, name])?;
    Ok(())
}

fn resolve(
    vars: &BTreeMap<String, String>,
    dir: &Path,
    name: &str,
    rev: Option<&str>,
) -> Result<String> {
    let candidates = match rev {
        Some(rev) => vec![format!("origin/{rev}"), rev.to_owned()],
        None => vec!["origin/HEAD".to_owned()],
    };
    candidates
        .iter()
        .find_map(|candidate| {
            git(
                vars,
                dir,
                &[
                    "rev-parse",
                    "--verify",
                    "--quiet",
                    &format!("{candidate}^{{commit}}"),
                ],
            )
            .ok()
            .filter(|sha| !sha.is_empty())
        })
        .with_context(|| {
            format!(
                "source `{name}` has no commit for {}",
                rev.unwrap_or("origin/HEAD")
            )
        })
}
