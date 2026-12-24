//! What `setup --remove` leaves on the machine, and the command that takes
//! each part away: other repositories, the records and the programs.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::Result;
use regex::Regex;

use super::{created, plan_push, push_paths, PushStep};
use crate::approval;
use crate::config::{self, Inputs, Platform};
use crate::shell_edits;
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
/// Where Claude Code keeps a folder per working directory, in the folder for temporary files.
const HOST_TEMP: &str = r"^claude(?:-\d+)?$";
/// Its folder for the working directory of a triage run.
const RUN_TEMP: &str = r"^[\w-]*-oncebitten-triage-[A-Za-z0-9]{6}$";
const RUN_TEMP_GLOB: &str = "*-oncebitten-triage-??????";
/// What PowerShell reads as a single quote.
const POWERSHELL_QUOTES: [char; 5] = ['\'', '\u{2018}', '\u{2019}', '\u{201A}', '\u{201B}'];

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
            shell_edits::dir(&inputs.vars)?,
            "when a shell command started, and hashes of the findings an agent was told",
        ),
        (
            created::record_path(&inputs.vars)?,
            "which agent settings files and folders setup created",
        ),
        (
            sources::sources_root(&inputs.vars, platform)?,
            "copies of shared and shipped rules, with any commit you made there and did not push",
        ),
    ];
    Ok(all.into_iter().filter(|(path, _)| path.exists()).collect())
}

/// The folders that Claude Code made for background runs and left in the folder for temporary
/// files: how many, and the command that deletes them, per folder they are in.
pub fn run_folders(inputs: &Inputs, platform: Platform) -> Vec<(usize, String)> {
    let vars = ["CLAUDE_CODE_TMPDIR", "TMPDIR", "TEMP", "TMP"];
    let mut bases: BTreeSet<PathBuf> = vars
        .iter()
        .filter_map(|name| inputs.vars.get(*name))
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .collect();
    if platform == Platform::Unix {
        bases.insert(PathBuf::from("/tmp"));
    }
    let within = |dir: &Path, pattern: &str| -> BTreeSet<PathBuf> {
        let named = Regex::new(pattern).expect("the pattern is a constant");
        let entries = fs::read_dir(dir).into_iter().flatten().flatten();
        entries
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
            .filter(|entry| named.is_match(&entry.file_name().to_string_lossy()))
            .map(|entry| entry.path())
            .collect()
    };
    let hosts: BTreeSet<PathBuf> = bases
        .iter()
        .flat_map(|base| within(base, HOST_TEMP))
        .collect();
    let counted = hosts
        .into_iter()
        .map(|dir| (within(&dir, RUN_TEMP).len(), dir));
    counted
        .filter(|(count, _)| *count > 0)
        .map(|(count, dir)| (count, delete_runs(&dir, platform)))
        .collect()
}

fn delete_runs(dir: &Path, platform: Platform) -> String {
    let dir = quoted(dir, platform);
    match platform {
        Platform::Unix => format!("rm -r {dir}/{RUN_TEMP_GLOB}"),
        Platform::Windows => format!(
            "Get-ChildItem -LiteralPath {dir} -Filter '{RUN_TEMP_GLOB}' | Remove-Item -Recurse"
        ),
    }
}

/// The commands that remove both programs, by the way `exe` was installed, and
/// the copies of the npm launcher, which a push hook can still run after `npm rm`.
pub fn program_commands(inputs: &Inputs, exe: &Path, platform: Platform) -> Vec<String> {
    let copies = npm_copies(inputs, platform);
    let real = |path: &Path| dunce::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    let from_npm = |copy: &PathBuf| exe.parent().is_some_and(|dir| real(dir) == real(copy));
    let mut commands = match copies.iter().any(from_npm) {
        true => vec!["npm rm -g oncebitten".to_owned()],
        false => installed_by(exe, platform),
    };
    if !copies.is_empty() {
        commands.push(delete(&copies, true, platform));
    }
    commands
}

fn installed_by(exe: &Path, platform: Platform) -> Vec<String> {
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
    let programs: Vec<PathBuf> = PROGRAMS
        .iter()
        .map(|name| match exe.extension() {
            Some(extension) => dir.join(name).with_extension(extension),
            None => dir.join(name),
        })
        .filter(|path| path.is_file())
        .collect();
    if programs.is_empty() {
        return Vec::new();
    }
    vec![delete(&programs, false, platform)]
}

/// The `<cache>/<version>` directories that hold nothing but the programs; the
/// cache itself may be a directory that other software uses too.
fn npm_copies(inputs: &Inputs, platform: Platform) -> Vec<PathBuf> {
    let Some(cache) = npm_cache(inputs, platform) else {
        return Vec::new();
    };
    let entries = |dir: &Path| -> Vec<fs::DirEntry> {
        fs::read_dir(dir).map_or_else(|_| Vec::new(), |found| found.flatten().collect())
    };
    let is_program = |entry: &fs::DirEntry| {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        PROGRAMS.contains(&name.strip_suffix(".exe").unwrap_or(&name))
            && entry.file_type().is_ok_and(|kind| kind.is_file())
    };
    let mut found: Vec<PathBuf> = entries(&inputs.cwd.join(cache))
        .into_iter()
        .filter(|entry| {
            let version = entry
                .file_name()
                .to_string_lossy()
                .starts_with(|c: char| c.is_ascii_digit());
            // A link is not followed.
            let own = version && entry.file_type().is_ok_and(|kind| kind.is_dir());
            let inside = if own {
                entries(&entry.path())
            } else {
                Vec::new()
            };
            !inside.is_empty() && inside.iter().all(is_program)
        })
        .map(|entry| entry.path())
        .collect();
    found.sort();
    found
}

/// The cache of the npm launcher, as `cacheRoot` in `packaging/npm/oncebitten/lib/launch.js` finds it.
fn npm_cache(inputs: &Inputs, platform: Platform) -> Option<PathBuf> {
    let var = |name: &str| inputs.vars.get(name).filter(|value| !value.is_empty());
    if let Some(chosen) = var(NPM_CACHE_VAR) {
        return Some(PathBuf::from(chosen));
    }
    match platform {
        Platform::Windows => config::windows_app_dir(&inputs.vars, "LOCALAPPDATA", "Local")
            .map(|base| base.join("oncebitten").join("cache")),
        Platform::Unix => var("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .or_else(|| Some(config::home_dir(&inputs.vars, platform)?.join(".cache")))
            .map(|base| base.join("oncebitten")),
    }
}

/// A line for the shell people have there: a POSIX one, or PowerShell.
pub fn delete(paths: &[PathBuf], tree: bool, platform: Platform) -> String {
    let quoted: Vec<String> = paths.iter().map(|path| quoted(path, platform)).collect();
    match platform {
        Platform::Unix => {
            let flag = if tree { " -r" } else { "" };
            format!("rm{flag} {}", quoted.join(" "))
        }
        Platform::Windows => {
            let flag = if tree { " -Recurse" } else { "" };
            // `-LiteralPath`, because `[` in a path is a wildcard otherwise.
            format!("Remove-Item{flag} -LiteralPath {}", quoted.join(", "))
        }
    }
}

fn quoted(path: &Path, platform: Platform) -> String {
    let path = path.display().to_string();
    match platform {
        Platform::Unix => format!("'{}'", path.replace('\'', r"'\''")),
        Platform::Windows => {
            let doubled = |c: char| match POWERSHELL_QUOTES.contains(&c) {
                true => vec![c, c],
                false => vec![c],
            };
            format!("'{}'", path.chars().flat_map(doubled).collect::<String>())
        }
    }
}
