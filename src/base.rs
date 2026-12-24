//! The `.oncebitten/` of a commit, written to a temporary directory. `gate pr`
//! judges with the base branch's, so an edit to the rules in the pull request
//! cannot let a violation through (docs/gate.md, "Rules come from the base
//! branch"); `gate pre-push` with the pushed commit's ("What a push is judged on").

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use anyhow::{bail, Context, Result};
use tempfile::TempDir;

use crate::baseline::{self, Baseline, Entry};
use crate::check;
use crate::commit::{self, Object};
use crate::config::{self, Config, Inputs, Platform};
use crate::exceptions::{self, Exception};
use crate::lockfile::{self, Lockfile};
use crate::registry::Resolved;
use crate::rule::Check;
use crate::rules::{self, Failure};
use crate::sources::{self, git};

const PROJECT_DIR: &str = ".oncebitten";
const RULES_PREFIX: &str = ".oncebitten/rules/";
const BASELINE_PATH: &str = ".oncebitten/baseline.json";
/// Files outside `rules/` that decide what the gate lets through.
const GATE_FILES: [&str; 4] = [
    ".oncebitten/config.toml",
    ".oncebitten/rules.lock",
    BASELINE_PATH,
    ".oncebitten/exceptions.toml",
];
const SOURCES_DIR: &str = "sources";
const PROJECT_TREE: &str = "project";
const SYMLINK_MODE: &str = "120000";
const EXECUTABLE_MODE: &str = "100755";
const SUBMODULE_MODE: &str = "160000";

/// The rules and settings of one commit.
pub struct Base {
    pub commit: String,
    pub rules: Vec<Resolved>,
    pub config: Config,
    pub baseline: Baseline,
    pub exceptions: Vec<Exception>,
    /// False when the base holds no `.oncebitten/`, so no rule gates.
    pub set_up: bool,
    /// Holds the files `rules` point to.
    _tree: TempDir,
}

/// What `export` does with a symlink.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Links {
    /// Fails on one the gate would read: its target may be a file the pull request holds.
    Refuse,
    /// Writes it, and fails when it leads to a file outside the export.
    Inside,
}

/// Whose rules `load_commit` loads.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Layering {
    /// What everybody shares, at the locked commits only.
    Shared,
    /// That plus this machine's local rules, with its clone of a source the commit does not lock.
    Machine,
}

struct TreeEntry {
    mode: String,
    oid: String,
    path: String,
}

/// Loads what the base branch holds. A base without `.oncebitten/` has no
/// rules, so nothing gates the pull request that adds the first ones.
pub fn load(inputs: &Inputs, repo: &Path, base: &str) -> Result<Base, Failure> {
    load_commit(
        inputs,
        repo,
        base,
        &format!("the rules of the base `{base}` cannot be used"),
        Layering::Shared,
    )
}

/// Loads the pull request's commit as a later gate loads its base, so a file
/// that stops that gate, or that it reads differently, never merges.
pub fn load_merged(inputs: &Inputs, repo: &Path, to: &str) -> Result<Base, Failure> {
    load_commit(
        inputs,
        repo,
        to,
        "the gate cannot use the rules this pull request would merge",
        Layering::Shared,
    )
}

/// Loads what judges a push of `commit`: its shared rules, config, baseline and
/// exceptions, and this machine's local rules with their baseline and exceptions.
/// `None` when the commit holds no shared file, as for a personal setup.
pub fn load_pushed(inputs: &Inputs, repo: &Path, commit: &str) -> Result<Option<Base>, Failure> {
    let mut args = vec![
        "--literal-pathspecs",
        "ls-tree",
        "-r",
        "-z",
        "--name-only",
        "--full-tree",
        commit,
        "--",
    ];
    let mut wanted = vec![PROJECT_DIR.to_owned()];
    wanted.extend(config_places(repo, &inputs.cwd));
    args.extend(wanted.iter().map(String::as_str));
    let held = check::git_names(inputs, repo, &args).map_err(Failure::CouldNotRun)?;
    if !held.iter().any(|path| gates(path)) {
        return Ok(None);
    }
    let problem = format!(
        "the rules in the pushed commit {} cannot be used",
        commit::short(commit)
    );
    let mut base = load_commit(inputs, repo, commit, &problem, Layering::Machine)?;
    // Only a local rule's entries belong in that uncommitted file.
    let local = baseline::read_all_local(repo).map_err(Failure::CouldNotRun)?;
    base.baseline.entries.extend(
        local
            .into_iter()
            .filter(|entry| entry.rule.starts_with(baseline::LOCAL_PREFIX)),
    );
    let own = exceptions::read(repo).map_err(Failure::CouldNotRun)?;
    for exception in own {
        let local = exception.rule.starts_with(baseline::LOCAL_PREFIX);
        if local && !base.exceptions.iter().any(|held| held.same(&exception)) {
            base.exceptions.push(exception);
        }
    }
    Ok(Some(base))
}

/// The shared files under `.oncebitten/` whose changes in the folder are not
/// committed, so a push is not judged by them.
pub fn uncommitted(inputs: &Inputs, repo: &Path) -> Result<Vec<String>> {
    let lines = check::git_names(
        inputs,
        repo,
        &[
            "--no-optional-locks",
            "status",
            "--porcelain",
            "-z",
            "--no-renames",
            "--untracked-files=all",
            "--",
            PROJECT_DIR,
        ],
    )?;
    Ok(lines
        .iter()
        .filter_map(|line| line.get(3..))
        .filter(|path| gates(path))
        .map(str::to_owned)
        .collect())
}

/// Whether a path of the range can change what `load_merged` returns.
pub fn touches_rules(paths: &[String]) -> bool {
    paths
        .iter()
        .any(|path| path.split('/').any(|part| part == PROJECT_DIR))
}

fn load_commit(
    inputs: &Inputs,
    repo: &Path,
    rev: &str,
    problem: &str,
    layering: Layering,
) -> Result<Base, Failure> {
    let explained = |error: anyhow::Error| error.context(problem.to_owned());
    let could_not_run = |error: anyhow::Error| Failure::CouldNotRun(explained(error));
    let vars = &inputs.vars;
    let commit = git(
        vars,
        repo,
        &["rev-parse", "--verify", &format!("{rev}^{{commit}}")],
    )
    .map_err(could_not_run)?;
    let tree = tempfile::tempdir()
        .context("creating a temporary directory")
        .map_err(could_not_run)?;
    // The project config may sit in any directory from the working one up to the root.
    let configs = config_places(repo, &inputs.cwd);
    let mut wanted = vec![PROJECT_DIR.to_owned()];
    wanted.extend(configs.iter().cloned());
    let project = tree.path().join(PROJECT_TREE);
    export(vars, repo, &commit, &wanted, &project, Links::Refuse).map_err(could_not_run)?;
    let config_file = configs
        .iter()
        .map(|place| project.join(place))
        .find(|path| path.is_file());
    let config = config::load_with_project(inputs, config_file)
        .map_err(could_not_run)?
        .config;
    let locked = layering == Layering::Shared && !config.rules.sources.is_empty();
    let lock = if lockfile::path(&project).is_file() || locked {
        lockfile::read(&project).map_err(could_not_run)?
    } else {
        Lockfile::default()
    };
    let clones = sources::sources_root(vars, Platform::current()).map_err(could_not_run)?;
    let mut dirs = Vec::new();
    let pinned = match (rules::pair_locked(&config.rules.sources, &lock), layering) {
        (Ok(pinned), _) => pinned,
        (Err(error), Layering::Shared) => return Err(could_not_run(error)),
        (Err(_), Layering::Machine) => {
            dirs = rules::cloned(&config, &clones).map_err(could_not_run)?;
            Vec::new()
        }
    };
    for (source, locked) in pinned {
        let dir = tree.path().join(SOURCES_DIR).join(&source.name);
        sources::repository_with(vars, &clones, &source.name, &source.url, &locked.commit)
            .and_then(|from| export(vars, &from, &locked.commit, &[], &dir, Links::Inside))
            .with_context(|| format!("source `{}` at {}", source.name, locked.commit))
            .map_err(could_not_run)?;
        dirs.push((source.name.clone(), dir));
    }
    let machine = (layering == Layering::Machine).then_some(repo);
    let rules =
        rules::load_exported(&config, &project, dirs, &clones, machine).map_err(|failure| {
            match failure {
                Failure::Invalid(errors) => {
                    Failure::Invalid(errors.into_iter().map(explained).collect())
                }
                Failure::CouldNotRun(error) => could_not_run(error),
            }
        })?;
    let baseline = baseline::read(&project).map_err(could_not_run)?;
    let exceptions = exceptions::read(&project).map_err(could_not_run)?;
    Ok(Base {
        commit,
        rules,
        config,
        baseline,
        exceptions,
        set_up: project.join(PROJECT_DIR).is_dir(),
        _tree: tree,
    })
}

/// Adds, for each file the range renames, its known violations under the new
/// name, so moving a file does not turn a baselined violation into a new one.
/// Returns the old path of each renamed file by its new one.
pub fn follow_renames(
    inputs: &Inputs,
    repo: &Path,
    from: &str,
    to: &str,
    baseline: &mut Baseline,
) -> Result<BTreeMap<String, String>> {
    let names = check::git_names(
        inputs,
        repo,
        &[
            "diff",
            "-z",
            "--name-status",
            "-M",
            "--diff-filter=R",
            from,
            to,
        ],
    )?;
    let mut fields = names.iter().map(String::as_str);
    let mut renames = BTreeMap::new();
    while let (Some(_status), Some(old), Some(new)) = (fields.next(), fields.next(), fields.next())
    {
        renames.insert(old, new);
    }
    let moved: Vec<Entry> = baseline
        .entries
        .iter()
        .filter_map(|entry| {
            let new = renames.get(entry.path.as_deref()?)?;
            Some(Entry {
                path: Some((*new).to_owned()),
                ..entry.clone()
            })
        })
        .collect();
    baseline.entries.extend(moved);
    Ok(renames
        .into_iter()
        .map(|(old, new)| (new.to_owned(), old.to_owned()))
        .collect())
}

/// One line per rule and gate file the range `from..to` changes.
pub fn changes(inputs: &Inputs, repo: &Path, from: &str, to: &str) -> Result<Vec<String>> {
    let paths = check::git_names(
        inputs,
        repo,
        &[
            "diff",
            "-z",
            "--no-renames",
            "--name-only",
            from,
            to,
            "--",
            PROJECT_DIR,
        ],
    )?;
    let vars = &inputs.vars;
    let exists = |rev: &str, path: &str| {
        git(vars, repo, &["cat-file", "-e", &format!("{rev}:{path}")]).is_ok()
    };
    let verb = |path: &str| match (exists(from, path), exists(to, path)) {
        (false, _) => "adds",
        (_, false) => "removes",
        _ => "changes",
    };
    let mut out = Vec::new();
    let names: BTreeSet<&str> = paths
        .iter()
        .filter_map(|path| path.strip_prefix(RULES_PREFIX)?.split_once('/'))
        .map(|(name, _)| name)
        .collect();
    for name in names {
        let dir = format!("{RULES_PREFIX}{name}");
        out.push(match verb(&dir) {
            "removes" => format!("removes the rule {name}, which still gates here"),
            "changes" => format!("changes the rule {name}, which gates here as the base has it"),
            verb => format!("{verb} the rule {name}"),
        });
    }
    for file in GATE_FILES {
        if !paths.iter().any(|path| path == file) {
            continue;
        }
        let detail = if file == BASELINE_PATH {
            baseline_detail(vars, repo, from, to)
        } else {
            String::new()
        };
        out.push(format!("{} {file}{detail}", verb(file)));
    }
    Ok(out)
}

/// ` (+2 -1 entries)`, or nothing when a side does not parse.
fn baseline_detail(vars: &BTreeMap<String, String>, repo: &Path, from: &str, to: &str) -> String {
    let at = |rev: &str| match git(vars, repo, &["show", &format!("{rev}:{BASELINE_PATH}")]) {
        Ok(text) => baseline::parse(&text).ok(),
        Err(_) => Some(Baseline::default()),
    };
    let (Some(old), Some(new)) = (at(from), at(to)) else {
        return String::new();
    };
    format!(
        " (+{} -{} entries)",
        new.entries.difference(&old.entries).count(),
        old.entries.difference(&new.entries).count()
    )
}

/// Each native rule whose command names a file the range changes: the gate
/// runs the pull request's copy of that file.
pub fn edited_programs(rules: &[&Resolved], paths: &[String]) -> Vec<String> {
    rules
        .iter()
        .filter_map(|resolved| {
            let Check::Native { command, .. } = &resolved.rule.check else {
                return None;
            };
            let named = command
                .iter()
                .map(|arg| arg.strip_prefix("./").unwrap_or(arg))
                .find(|arg| paths.iter().any(|path| path == arg))?;
            Some(format!(
                "{} runs {named}, which this pull request changes: review that change",
                resolved.id
            ))
        })
        .collect()
}

/// `.oncebitten/config.toml` in `cwd` and each directory above it up to `repo`,
/// nearest first, `/`-separated.
fn config_places(repo: &Path, cwd: &Path) -> Vec<String> {
    let inside = cwd.strip_prefix(repo).unwrap_or(Path::new(""));
    inside
        .ancestors()
        .map(|dir| {
            dir.components()
                .map(|part| part.as_os_str().to_string_lossy().into_owned())
                .chain([GATE_FILES[0].to_owned()])
                .collect::<Vec<_>>()
                .join("/")
        })
        .collect()
}

/// Writes the files of `commit` under `paths` (all files when empty) to `dest`
/// as git stores them, so no attribute or filter from the checkout applies.
fn export(
    vars: &BTreeMap<String, String>,
    repo: &Path,
    commit: &str,
    paths: &[String],
    dest: &Path,
    links: Links,
) -> Result<()> {
    fs::create_dir_all(dest).with_context(|| format!("creating {}", dest.display()))?;
    let mut args = vec![
        "--literal-pathspecs",
        "ls-tree",
        "-r",
        "-z",
        "--full-tree",
        commit,
        "--",
    ];
    args.extend(paths.iter().map(String::as_str));
    let listing = sources::git_bytes(vars, repo, &args)?;
    let entries = listing
        .split(|byte| *byte == 0)
        .filter(|line| !line.is_empty())
        .map(tree_entry)
        .collect::<Result<Vec<_>>>()?;
    let (special, mut all): (Vec<_>, Vec<_>) = entries
        .iter()
        .partition(|entry| [SYMLINK_MODE, SUBMODULE_MODE].contains(&entry.mode.as_str()));
    match links {
        Links::Refuse => {
            if let Some(entry) = special.iter().find(|entry| gates(&entry.path)) {
                bail!(
                    "{} is a symlink or a submodule; the gate reads only files committed under {PROJECT_DIR}/",
                    entry.path
                );
            }
        }
        Links::Inside => all.extend(
            special
                .iter()
                .copied()
                .filter(|entry| entry.mode == SYMLINK_MODE),
        ),
    }
    let blobs = blobs(vars, repo, &all)?;
    for (entry, bytes) in all.iter().zip(blobs) {
        let path = entry
            .path
            .split('/')
            .fold(dest.to_path_buf(), |dir, part| dir.join(part));
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        }
        write_entry(entry, &path, &bytes).with_context(|| format!("writing {}", path.display()))?;
    }
    let root = fs::canonicalize(dest).with_context(|| format!("resolving {}", dest.display()))?;
    for link in all.iter().filter(|entry| entry.mode == SYMLINK_MODE) {
        // A dangling link has no canonical path and holds nothing to read.
        if fs::canonicalize(dest.join(&link.path)).is_ok_and(|path| !path.starts_with(&root)) {
            bail!(
                "{} is a symlink to a file outside its repository",
                link.path
            );
        }
    }
    Ok(())
}

/// Whether the gate reads `path`, or would find its files behind it.
fn gates(path: &str) -> bool {
    path == PROJECT_DIR
        || path == RULES_PREFIX.trim_end_matches('/')
        || path.starts_with(RULES_PREFIX)
        || GATE_FILES.iter().any(|file| path.ends_with(file))
}

/// Parses `<mode> <type> <oid>\t<path>`.
fn tree_entry(line: &[u8]) -> Result<TreeEntry> {
    let text = std::str::from_utf8(line)
        .with_context(|| format!("not UTF-8: {}", String::from_utf8_lossy(line)))?;
    let (head, path) = text
        .split_once('\t')
        .with_context(|| format!("unexpected ls-tree line `{text}`"))?;
    let fields: Vec<&str> = head.split(' ').collect();
    let [mode, _, oid] = fields[..] else {
        bail!("unexpected ls-tree line `{text}`");
    };
    Ok(TreeEntry {
        mode: mode.to_owned(),
        oid: oid.to_owned(),
        path: path.to_owned(),
    })
}

/// The content of each entry, in order, from one `git cat-file --batch`.
fn blobs(
    vars: &BTreeMap<String, String>,
    repo: &Path,
    entries: &[&TreeEntry],
) -> Result<Vec<Vec<u8>>> {
    let ids: Vec<String> = entries.iter().map(|entry| entry.oid.clone()).collect();
    let mut found = Vec::new();
    commit::read_objects(vars, repo, &ids, |index, object| {
        let Object::Blob(bytes) = object else {
            bail!("git has no content for {}", entries[index].path);
        };
        found.push(bytes);
        Ok(())
    })?;
    Ok(found)
}

#[cfg(unix)]
fn write_entry(entry: &TreeEntry, path: &Path, bytes: &[u8]) -> Result<()> {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::PermissionsExt;
    if entry.mode == SYMLINK_MODE {
        std::os::unix::fs::symlink(std::ffi::OsStr::from_bytes(bytes), path)?;
        return Ok(());
    }
    fs::write(path, bytes)?;
    if entry.mode == EXECUTABLE_MODE {
        fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
    }
    Ok(())
}

/// Windows: a symlink becomes a text file that holds its target, as git writes it without `core.symlinks`.
#[cfg(not(unix))]
fn write_entry(_entry: &TreeEntry, path: &Path, bytes: &[u8]) -> Result<()> {
    Ok(fs::write(path, bytes)?)
}
