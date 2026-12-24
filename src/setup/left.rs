//! What `setup --remove` leaves on the machine, and the command that takes
//! each part away: other repositories, the records and the programs.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::Result;

use super::{plan_push, push_paths, PushStep};
use crate::approval;
use crate::config::{Inputs, Platform};
use crate::sources;
use crate::store::{self, Store};

const PROGRAMS: [&str; 2] = ["oncebitten", "oncebitten-checker"];
/// Where uv and pipx keep a tool's own environment.
const TOOL_DIRS: [(&str, &str); 2] = [
    ("/uv/tools/oncebitten/", "uv tool uninstall oncebitten"),
    ("/pipx/venvs/oncebitten/", "pipx uninstall oncebitten"),
];
const VENV_FILE: &str = "pyvenv.cfg";
/// Where cargo lists what it installed, beside its `bin`.
const CARGO_FILE: &str = ".crates.toml";
const NPM_CACHE_VAR: &str = "ONCEBITTEN_CACHE_DIR";
const NPM_CACHE_NAMES: [&str; 2] = ["oncebitten", "cache"];

/// Repositories in the store, other than the one at `root`, whose push still runs the gate.
pub fn other_repos(inputs: &Inputs, root: Option<&Path>) -> Result<Vec<PathBuf>> {
    let db = store::events_db_path_for(&inputs.vars, Platform::current())?;
    if !db.is_file() {
        return Ok(Vec::new());
    }
    // Worktrees of one repository share the hook.
    let hook = |repo: &Path| {
        let (own, _) = push_paths(inputs, repo).ok()?;
        Some(dunce::canonicalize(own.parent()?.parent()?).unwrap_or(own))
    };
    let mut seen: BTreeSet<PathBuf> = root.and_then(hook).into_iter().collect();
    let mut found = Vec::new();
    for repo in Store::open(&db)?.repos()? {
        if !repo.is_dir() || !hook(&repo).is_some_and(|hook| seen.insert(hook)) {
            continue;
        }
        if matches!(plan_push(inputs, &repo, false), Ok(PushStep::Present(_))) {
            found.push(repo);
        }
    }
    Ok(found)
}

/// What oncebitten recorded on this machine, for every repository: each path and what it holds.
pub fn records(inputs: &Inputs) -> Result<Vec<(PathBuf, &'static str)>> {
    let platform = Platform::current();
    let db = store::events_db_path_for(&inputs.vars, platform)?;
    let beside = |suffix: &str| {
        let mut name = db.as_os_str().to_owned();
        name.push(suffix);
        PathBuf::from(name)
    };
    let all = [
        (
            db.clone(),
            "recorded prompts, commands and proposals of every repository",
        ),
        (beside("-wal"), "part of the same record"),
        (beside("-shm"), "part of the same record"),
        (
            approval::grants_dir(&db),
            "questions about turning a rule on",
        ),
        (
            sources::sources_root(&inputs.vars, platform)?,
            "copies of shared and shipped rules, with any commit you made there and did not push",
        ),
    ];
    Ok(all.into_iter().filter(|(path, _)| path.exists()).collect())
}

/// The commands that remove both programs, by the way `exe` was installed.
pub fn program_commands(inputs: &Inputs, exe: &Path, platform: Platform) -> Vec<String> {
    let text = exe.to_string_lossy().replace('\\', "/");
    if let Some((_, command)) = TOOL_DIRS.iter().find(|(dir, _)| text.contains(dir)) {
        return vec![(*command).to_owned()];
    }
    let dir = exe.parent().unwrap_or(exe);
    let above = dir.parent().unwrap_or(dir);
    if above.join(VENV_FILE).is_file() {
        return vec![format!(
            "pip uninstall oncebitten  (in the environment {})",
            above.display()
        )];
    }
    let listed = fs::read_to_string(above.join(CARGO_FILE));
    if listed.is_ok_and(|text| text.contains("\"oncebitten ")) {
        return vec!["cargo uninstall oncebitten".to_owned()];
    }
    if is_npm_cache(inputs, dir, above) {
        return vec![
            "npm rm -g oncebitten".to_owned(),
            delete(&[above.to_owned()], true, platform),
        ];
    }
    let programs: Vec<PathBuf> = PROGRAMS
        .iter()
        .map(|name| match exe.extension() {
            Some(extension) => dir.join(name).with_extension(extension),
            None => dir.join(name),
        })
        .filter(|path| path.is_file())
        .collect();
    vec![delete(&programs, false, platform)]
}

/// The npm launcher keeps the programs in `<cache>/<version>/`.
fn is_npm_cache(inputs: &Inputs, dir: &Path, above: &Path) -> bool {
    let name = |path: &Path| {
        let name = path.file_name().unwrap_or_default();
        name.to_string_lossy().into_owned()
    };
    let chosen = inputs.vars.get(NPM_CACHE_VAR);
    name(dir).starts_with(|first: char| first.is_ascii_digit())
        && (NPM_CACHE_NAMES.contains(&name(above).as_str())
            || chosen.is_some_and(|cache| Path::new(cache) == above))
}

/// A line for the shell people have there: a POSIX one, or PowerShell.
fn delete(paths: &[PathBuf], tree: bool, platform: Platform) -> String {
    let (program, flag, escaped, between) = match platform {
        Platform::Unix => ("rm", " -r", r"'\''", " "),
        Platform::Windows => ("Remove-Item", " -Recurse", "''", ", "),
    };
    let quoted: Vec<String> = paths
        .iter()
        .map(|path| format!("'{}'", path.display().to_string().replace('\'', escaped)))
        .collect();
    let flag = if tree { flag } else { "" };
    format!("{program}{flag} {}", quoted.join(between))
}
