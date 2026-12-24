//! Which files a shell command changed, read from the repository and not from
//! the command. The steer hook notes the time before the command; the post-edit
//! hook then asks git for the files that changed since. What git itself put
//! there (a checkout, merge, pull or stash) is not the agent's work.
//! docs/lsp.md, "Shell commands".

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, Metadata};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{bail, Context, Result};

use crate::check;
use crate::config::{self, Inputs, Platform};
use crate::host::{self, ShellCall};
use crate::proof::text_sha256;
use crate::rules;
use crate::sources::{git, git_command};
use crate::store;

const DIR: &str = "shell-edits";
/// How long the note of a command that never ran, or of a past session, is kept.
const KEPT: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// In the git directory; the noted size tells which entries a command added.
const REFLOG: &str = "logs/HEAD";
/// Reflog entries that hold the agent's own work; a merge, pull, rebase or checkout has another name.
const COMMIT_ENTRIES: [&str; 2] = ["commit: ", "commit ("];
/// In the git directory while an operation is stopped halfway, its files in the working tree.
const OPERATIONS: [&str; 5] = [
    "MERGE_HEAD",
    "CHERRY_PICK_HEAD",
    "REVERT_HEAD",
    "rebase-merge",
    "rebase-apply",
];

/// What a shell command changed.
#[derive(Debug)]
pub struct Changed {
    pub paths: Vec<PathBuf>,
    began: SystemTime,
}

impl Changed {
    /// Whether the file at `path` changed too, or is gone, whoever did it.
    pub fn touched(&self, path: &Path) -> bool {
        fs::symlink_metadata(path).map_or(true, |meta| since(&meta, self.began))
    }
}

/// The findings the agent already heard of in this session, by file. Locked
/// while it is held, so that two parallel commands do not tell the same hit.
pub struct Told {
    file: File,
    keys: BTreeMap<String, Vec<String>>,
}

impl Told {
    /// Whether the agent heard of any finding in `session`.
    pub fn any(vars: &BTreeMap<String, String>, session: Option<&str>) -> Result<bool> {
        Ok(told_file(&dir(vars)?, session).exists())
    }

    pub fn open(vars: &BTreeMap<String, String>, session: Option<&str>) -> Result<Told> {
        let dir = dir(vars)?;
        fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
        let path = told_file(&dir, session);
        let mut file = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .with_context(|| format!("opening {}", path.display()))?;
        file.lock()?;
        let mut text = String::new();
        file.read_to_string(&mut text)?;
        let keys = serde_json::from_str(&text).unwrap_or_default();
        Ok(Told { file, keys })
    }

    /// The files with a finding the agent heard of.
    pub fn paths(&self) -> Vec<PathBuf> {
        self.keys.keys().map(PathBuf::from).collect()
    }

    pub fn of(&self, path: &Path) -> &[String] {
        self.keys.get(&path_key(path)).map_or(&[], Vec::as_slice)
    }

    pub fn set(&mut self, path: &Path, keys: Vec<String>) {
        if keys.is_empty() {
            self.keys.remove(&path_key(path));
        } else {
            self.keys.insert(path_key(path), keys);
        }
    }

    pub fn save(mut self) -> Result<()> {
        let text = serde_json::to_string(&self.keys)?;
        self.file.set_len(0)?;
        self.file.seek(SeekFrom::Start(0))?;
        self.file.write_all(text.as_bytes())?;
        Ok(())
    }
}

/// Where the notes are, beside the evidence store.
pub fn dir(vars: &BTreeMap<String, String>) -> Result<PathBuf> {
    Ok(store::events_db_path_for(vars, Platform::current())?.with_file_name(DIR))
}

/// Notes that a shell command is about to run; any other payload does nothing.
pub fn begin(vars: &BTreeMap<String, String>, payload: &str) -> Result<()> {
    let Some(call) = host::shell_before(payload)? else {
        return Ok(());
    };
    let Some(cwd) = call.cwd.as_deref() else {
        return Ok(());
    };
    let Some(repo) = config::repo_root(Path::new(cwd)) else {
        return Ok(());
    };
    let logged = fs::metadata(git_dir(&repo).join(REFLOG)).map_or(0, |meta| meta.len());
    let dir = dir(vars)?;
    fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    let note = note(&dir, &call);
    fs::write(&note, format!("{logged}\n{cwd}"))
        .with_context(|| format!("writing {}", note.display()))
}

/// The files `call` changed, in the repository it started in and the one it
/// ended in. `None` when nothing noted its start.
pub fn changed(vars: &BTreeMap<String, String>, call: &ShellCall) -> Result<Option<Changed>> {
    let dir = dir(vars)?;
    let note = note(&dir, call);
    let Ok(began) = fs::metadata(&note).and_then(|meta| meta.modified()) else {
        return Ok(None);
    };
    let text = fs::read_to_string(&note).unwrap_or_default();
    let (logged, started_in) = text.split_once('\n').unwrap_or_default();
    let _ = fs::remove_file(&note);
    prune(&dir);
    let start = config::repo_root(Path::new(started_in));
    let end = call
        .cwd
        .as_deref()
        .and_then(|cwd| config::repo_root(Path::new(cwd)));
    let mut paths = Vec::new();
    for repo in BTreeSet::from([&start, &end]).into_iter().flatten() {
        if has_rules(vars, repo) {
            let logged = logged.parse().ok().filter(|_| start.as_ref() == Some(repo));
            let names = changed_in(vars, repo, began, logged)?;
            paths.extend(names.iter().map(|name| repo.join(name)));
        }
    }
    Ok(Some(Changed { paths, began }))
}

/// One spelling per file: on Windows git writes `/` and the hosts `\`.
fn path_key(path: &Path) -> String {
    let path: PathBuf = path.components().collect();
    path.to_string_lossy().into_owned()
}

fn told_file(dir: &Path, session: Option<&str>) -> PathBuf {
    dir.join(format!("told-{}", text_sha256(session.unwrap_or_default())))
}

fn note(dir: &Path, call: &ShellCall) -> PathBuf {
    let part = |text: &Option<String>| text.clone().unwrap_or_default();
    let key = format!("{}\n{}", part(&call.session), part(&call.call));
    dir.join(format!("began-{}", text_sha256(&key)))
}

fn prune(dir: &Path) {
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let old = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .is_ok_and(|at| at.elapsed().is_ok_and(|age| age > KEPT));
        if old {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// Whether a scan could report anything; broken rules count, so that a scan names them.
fn has_rules(vars: &BTreeMap<String, String>, repo: &Path) -> bool {
    let inputs = Inputs {
        cwd: repo.to_path_buf(),
        vars: vars.clone(),
    };
    rules::load_skipping_broken(&inputs).map_or(true, |(rules, _)| {
        rules.iter().any(|r| check::runs(r, false))
    })
}

fn changed_in(
    vars: &BTreeMap<String, String>,
    repo: &Path,
    began: SystemTime,
    logged: Option<usize>,
) -> Result<BTreeSet<String>> {
    let fresh = |name: &String| {
        fs::symlink_metadata(repo.join(name))
            .is_ok_and(|meta| meta.is_file() && since(&meta, began))
    };
    let mut committed = committed(vars, repo, began, logged);
    committed.retain(fresh);
    let mut dirty = dirty(vars, repo)?;
    dirty.retain(|name| fresh(name) && !committed.contains(name));
    if committed.is_empty() && dirty.is_empty() {
        return Ok(BTreeSet::new());
    }
    let git_dir = git_dir(repo);
    let stopped = OPERATIONS
        .iter()
        .any(|name| fs::metadata(git_dir.join(name)).is_ok_and(|meta| since(&meta, began)));
    if stopped {
        dirty.clear();
    }
    dirty.extend(committed);
    // git stored this content before the command, so git wrote the file: a stash, or a checkout of paths.
    let had = stored_before(vars, repo, &dirty, began).unwrap_or_default();
    Ok(dirty.difference(&had).cloned().collect())
}

/// Whether the file changed at `began` or later. A copy or a move keeps the
/// modification time, so the change time (on Windows, the creation time) counts too.
fn since(meta: &Metadata, began: SystemTime) -> bool {
    #[cfg(unix)]
    let other = {
        use std::os::unix::fs::MetadataExt;
        u64::try_from(meta.ctime())
            .ok()
            .map(|secs| UNIX_EPOCH + Duration::new(secs, meta.ctime_nsec() as u32))
    };
    #[cfg(not(unix))]
    let other = meta.created().ok();
    meta.modified()
        .ok()
        .max(other)
        .is_some_and(|at| at >= began)
}

/// The paths that differ from `HEAD` or are untracked.
fn dirty(vars: &BTreeMap<String, String>, repo: &Path) -> Result<BTreeSet<String>> {
    let output = git_command(
        vars,
        repo,
        &[
            "--no-optional-locks",
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--no-renames",
            "--ignore-submodules=all",
        ],
    )
    .output()
    .context("running git status")?;
    if !output.status.success() {
        bail!("git status: {}", String::from_utf8_lossy(&output.stderr));
    }
    Ok(output
        .stdout
        .split(|byte| *byte == 0)
        .filter_map(|entry| std::str::from_utf8(entry.get(3..)?).ok())
        .map(str::to_owned)
        .collect())
}

/// The paths of the commits made since the reflog had `logged` bytes, or since
/// `began` when nothing noted its size; for a merge, only those that differ
/// from every parent.
fn committed(
    vars: &BTreeMap<String, String>,
    repo: &Path,
    began: SystemTime,
    logged: Option<usize>,
) -> BTreeSet<String> {
    let began = began
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    let log = fs::read(git_dir(repo).join(REFLOG)).unwrap_or_default();
    let log = String::from_utf8_lossy(log.get(logged.unwrap_or(0)..).unwrap_or_default());
    let mut paths = BTreeSet::new();
    for line in log.lines() {
        // `<old> <new> <name> <email> <seconds> <zone>\t<action>`
        let Some((entry, action)) = line.split_once('\t') else {
            continue;
        };
        let at = entry.rsplit(' ').nth(1).and_then(|at| at.parse().ok());
        let recent = logged.is_some() || at.is_some_and(|at: u64| at >= began);
        let commit = entry.split(' ').nth(1);
        let (Some(commit), true) = (commit, recent) else {
            continue;
        };
        if !COMMIT_ENTRIES.iter().any(|name| action.starts_with(name)) {
            continue;
        }
        let diff = [
            "diff-tree",
            "--root",
            "-r",
            "-c",
            "-z",
            "--no-commit-id",
            "--no-renames",
            "--name-only",
            commit,
        ];
        let names = git(vars, repo, &diff).unwrap_or_default();
        paths.extend(names.split('\0').map(str::to_owned));
    }
    paths.remove("");
    paths
}

/// The git directory of the checkout at `repo`, a linked worktree's own one included.
fn git_dir(repo: &Path) -> PathBuf {
    let git = repo.join(".git");
    let link = fs::read_to_string(&git).ok();
    let target = link
        .as_deref()
        .and_then(|text| text.strip_prefix("gitdir:"));
    match target {
        Some(target) => repo.join(target.trim()),
        None => git,
    }
}

/// The `names` whose content was a git object before `began`.
fn stored_before(
    vars: &BTreeMap<String, String>,
    repo: &Path,
    names: &BTreeSet<String>,
    began: SystemTime,
) -> Result<BTreeSet<String>> {
    // git reads a name per line, and a quoted one as an escaped name.
    let names: Vec<&String> = names
        .iter()
        .filter(|name| !name.contains('\n') && !name.starts_with('"'))
        .collect();
    let list: String = names.iter().map(|name| format!("{name}\n")).collect();
    let ids = fed(vars, repo, &["hash-object", "--stdin-paths"], &list)?;
    let objects = repo.join(git(vars, repo, &["rev-parse", "--git-path", "objects"])?);
    let known = fed(vars, repo, &["cat-file", "--batch-check"], &ids)?;
    Ok(names
        .into_iter()
        .zip(ids.lines().zip(known.lines()))
        .filter(|(_, (id, known))| {
            let loose = id
                .split_at_checked(2)
                .and_then(|(dir, rest)| fs::metadata(objects.join(dir).join(rest)).ok());
            !known.ends_with(" missing") && !loose.is_some_and(|meta| since(&meta, began))
        })
        .map(|(name, _)| name.clone())
        .collect())
}

fn fed(vars: &BTreeMap<String, String>, repo: &Path, args: &[&str], input: &str) -> Result<String> {
    let mut child = git_command(vars, repo, args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("running git {}", args.join(" ")))?;
    let mut stdin = child.stdin.take().context("git has no stdin")?;
    // Both pipes can fill up, so one side runs on its own thread.
    let output = std::thread::scope(|scope| {
        scope.spawn(move || stdin.write_all(input.as_bytes()));
        child.wait_with_output()
    })?;
    if !output.status.success() {
        bail!("git {} failed", args.join(" "));
    }
    String::from_utf8(output.stdout).context("git output is not UTF-8")
}
