use std::collections::BTreeMap;
use std::env;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::Value;

use super::diff::glob_set;
use super::{Finding, Outcome};
use crate::sources::git_command;

/// The whole argument that stands for the changed files a rule's scope selects.
pub const FILES_PLACEHOLDER: &str = "{files}";

/// Byte budget for one command line; cmd.exe, which runs `.cmd` shims, caps a line at 8,191 characters.
pub const MAX_COMMAND_BYTES: usize = 6_000;

/// Where a project keeps its own tools, tried after `PATH`.
const PROJECT_BINS: [&str; 2] = [
    if cfg!(windows) {
        ".venv/Scripts"
    } else {
        ".venv/bin"
    },
    "node_modules/.bin",
];

/// What git sets for a hook to say which repository it runs in. A program finds
/// the repository from its working directory, which may be another checkout.
pub const GIT_LOCATION: [&str; 4] = ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_PREFIX"];

// Bytes an argument adds to a command line beyond its own: a space and two quotes.
const ARG_OVERHEAD: usize = 3;

pub fn run(command: &[String], fired_exit_codes: &[i32], cwd: &Path) -> Outcome {
    run_matching(command, fired_exit_codes, None, cwd)
}

/// Runs `command` with `{files}` replaced by the `changed` paths that match
/// `scope` (all paths when `None`). No match is clean without starting the
/// program. Paths that overflow `MAX_COMMAND_BYTES` run in several invocations:
/// any could-not-run wins, else any fired invocation fires with all findings.
pub fn run_scoped(
    command: &[String],
    scope: Option<&[String]>,
    fired_exit_codes: &[i32],
    fired_output_contains: Option<&str>,
    changed: &[String],
    cwd: &Path,
) -> Outcome {
    if !command.iter().any(|arg| arg == FILES_PLACEHOLDER) {
        return run_matching(command, fired_exit_codes, fired_output_contains, cwd);
    }
    let operands: Vec<String> = match scope {
        None => changed.iter().map(|path| as_operand(path)).collect(),
        Some(patterns) => match glob_set(patterns) {
            Ok(set) => changed
                .iter()
                .filter(|path| set.is_match(path))
                .map(|path| as_operand(path))
                .collect(),
            Err(error) => return Outcome::CouldNotRun(error),
        },
    };
    if operands.is_empty() {
        return Outcome::Clean;
    }
    let fixed: usize = command
        .iter()
        .filter(|arg| *arg != FILES_PLACEHOLDER)
        .map(|arg| arg.len() + ARG_OVERHEAD)
        .sum();
    let mut findings = Vec::new();
    for chunk in chunked(&operands, MAX_COMMAND_BYTES.saturating_sub(fixed)) {
        let argv: Vec<String> = command
            .iter()
            .flat_map(|arg| {
                if arg == FILES_PLACEHOLDER {
                    chunk.to_vec()
                } else {
                    vec![arg.clone()]
                }
            })
            .collect();
        match run_matching(&argv, fired_exit_codes, fired_output_contains, cwd) {
            Outcome::Fired(mut found) => findings.append(&mut found),
            Outcome::Clean => {}
            could_not_run @ Outcome::CouldNotRun(_) => return could_not_run,
        }
    }
    if findings.is_empty() {
        Outcome::Clean
    } else {
        Outcome::Fired(findings)
    }
}

/// Whether `run_scoped` starts the program or has an error to report for these files.
pub fn has_work(command: &[String], scope: Option<&[String]>, changed: &[String]) -> bool {
    if !command.iter().any(|arg| arg == FILES_PLACEHOLDER) {
        return true;
    }
    scope.map_or(!changed.is_empty(), |patterns| {
        glob_set(patterns).is_ok_and(|set| changed.iter().any(|path| set.is_match(path)))
    })
}

/// Splits `operands`, in order, into runs whose bytes fit `budget`; an operand larger than it runs alone.
fn chunked(operands: &[String], budget: usize) -> Vec<&[String]> {
    let mut chunks = Vec::new();
    let mut start = 0;
    let mut used = 0;
    for (index, operand) in operands.iter().enumerate() {
        let cost = operand.len() + ARG_OVERHEAD;
        if index > start && used + cost > budget {
            chunks.push(&operands[start..index]);
            start = index;
            used = 0;
        }
        used += cost;
    }
    chunks.push(&operands[start..]);
    chunks
}

// A changed file named like an option (`--fix`) reaches the tool as a path, never a flag.
fn as_operand(path: &str) -> String {
    if path.starts_with('-') {
        format!("./{path}")
    } else {
        path.to_owned()
    }
}

pub fn run_matching(
    command: &[String],
    fired_exit_codes: &[i32],
    fired_output_contains: Option<&str>,
    cwd: &Path,
) -> Outcome {
    let Some((program, args)) = command.split_first() else {
        return Outcome::CouldNotRun("native command is empty".to_owned());
    };
    let found = match find_program(program, cwd) {
        Ok(found) => found,
        Err(why) => return Outcome::CouldNotRun(format!("{program}: {why}")),
    };
    let mut command = Command::new(found);
    command.args(args).current_dir(cwd);
    for name in GIT_LOCATION {
        command.env_remove(name);
    }
    let output = match command.output() {
        Ok(output) => output,
        Err(error) => return Outcome::CouldNotRun(format!("{program}: {error}")),
    };
    match output.status.code() {
        Some(0) => Outcome::Clean,
        Some(code) if fired_exit_codes.contains(&code) => match fired_output_contains {
            None => Outcome::Fired(vec![finding(message(program, code, &output))]),
            Some(needle) => {
                let matched = matching_lines(&output, needle);
                if matched.is_empty() {
                    Outcome::CouldNotRun(format!(
                        "{program} exited with {code} without output containing `{needle}`"
                    ))
                } else {
                    Outcome::Fired(vec![finding(matched.join("\n"))])
                }
            }
        },
        Some(code) => Outcome::CouldNotRun(format!("{program} exited with {code}")),
        None => Outcome::CouldNotRun(format!("{program} was terminated by a signal")),
    }
}

/// Finds `program` in `dirs` by trying each extension in `pathext`, in order.
/// A name that already has an extension is tried as given first. An
/// extensionless name is never tried bare, so a POSIX shell script beside a
/// `.cmd` shim does not win on Windows.
pub fn resolve_in(program: &str, dirs: &[PathBuf], pathext: &[String]) -> Option<PathBuf> {
    let has_extension = Path::new(program).extension().is_some();
    for dir in dirs {
        if has_extension {
            let exact = dir.join(program);
            if exact.is_file() {
                return Some(exact);
            }
        }
        for ext in pathext {
            let candidate = dir.join(format!("{program}{ext}"));
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// The program to spawn. On Windows, PATHEXT resolves shims such as `npx.cmd`,
/// which `CreateProcess` does not find by bare name. Elsewhere the name passes through.
pub fn spawn_path(program: &str) -> OsString {
    if !cfg!(windows) {
        return OsString::from(program);
    }
    find_on_path(program).map_or_else(|| OsString::from(program), PathBuf::into_os_string)
}

/// What to spawn for `program` in the repository `repo`: a path as written, else
/// the one on `PATH`, else the project's own in `.venv` or `node_modules`, unless a
/// commit put it there. The error says why there is none.
pub fn find_program(program: &str, repo: &Path) -> Result<PathBuf, String> {
    if program.contains(['/', '\\']) || find_on_path(program).is_some() {
        return Ok(PathBuf::from(spawn_path(program)));
    }
    find_in_project(program, repo).map_err(|why| format!("not on PATH, {why}"))
}

/// The project's own `program` in `.venv` or `node_modules`, unless a commit put it there.
pub fn find_in_project(program: &str, repo: &Path) -> Result<PathBuf, String> {
    let mut committed = None;
    for dir in PROJECT_BINS {
        match resolve_in(program, &[repo.join(dir)], &pathext()) {
            Some(found) if comes_with_repository(repo, &found) => committed = Some(dir),
            Some(found) => return Ok(found),
            None => {}
        }
    }
    Err(committed.map_or_else(
        || format!("in {} or in {}", PROJECT_BINS[0], PROJECT_BINS[1]),
        |dir| format!("and the one in {dir} is not run because git tracks files there"),
    ))
}

/// Whether git tracks anything in the top directory of `repo` that holds `program`,
/// or cannot tell.
fn comes_with_repository(repo: &Path, program: &Path) -> bool {
    let real = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_owned());
    [
        (repo.to_owned(), program.to_owned()),
        (real(repo), real(program)),
    ]
    .iter()
    .filter_map(|(base, path)| path.strip_prefix(base).ok()?.components().next())
    .any(|top| {
        let spec = format!(":(icase,literal){}", top.as_os_str().to_string_lossy());
        let mut list = git_command(&BTreeMap::new(), repo, &["ls-files", "-z", "--", &spec]);
        for name in GIT_LOCATION {
            list.env_remove(name);
        }
        list.output().map_or(true, |listed| {
            !listed.status.success() || !listed.stdout.is_empty()
        })
    })
}

/// Where `program` lives on `PATH`, trying each PATHEXT extension on Windows.
pub fn find_on_path(program: &str) -> Option<PathBuf> {
    find_in(program, &path_dirs())
}

pub fn find_in(program: &str, dirs: &[PathBuf]) -> Option<PathBuf> {
    resolve_in(program, dirs, &pathext())
}

pub fn path_dirs() -> Vec<PathBuf> {
    env::var_os("PATH")
        .map(|path| env::split_paths(&path).collect())
        .unwrap_or_default()
}

fn pathext() -> Vec<String> {
    if !cfg!(windows) {
        return vec![String::new()];
    }
    match env::var("PATHEXT") {
        Ok(value) => value
            .split(';')
            .filter(|ext| !ext.is_empty())
            .map(str::to_owned)
            .collect(),
        Err(_) => [".COM", ".EXE", ".BAT", ".CMD"].map(String::from).to_vec(),
    }
}

fn finding(message: String) -> Finding {
    Finding {
        path: None,
        line: None,
        message,
        text: None,
    }
}

fn matching_lines(output: &Output, needle: &str) -> Vec<String> {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    stdout
        .lines()
        .chain(stderr.lines())
        .filter(|line| line.contains(needle))
        .map(str::trim_end)
        .map(rendered)
        .collect()
}

fn rendered(line: &str) -> String {
    serde_json::from_str::<Value>(line)
        .ok()
        .and_then(|value| value["message"]["rendered"].as_str().map(str::to_owned))
        .unwrap_or_else(|| line.to_owned())
}

fn message(program: &str, code: i32, output: &Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let text = if stderr.trim().is_empty() {
        stdout
    } else {
        stderr
    };
    let text = text.trim();
    if text.is_empty() {
        format!("{program} exited with {code}")
    } else {
        text.to_owned()
    }
}
