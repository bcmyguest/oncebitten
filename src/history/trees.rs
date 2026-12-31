//! Which repository a folder that no longer exists was a git worktree of. Three
//! things prove it: capture saw the worktree while it existed, git still lists it, or
//! a past session ran the `git worktree add` that made it. A name proves nothing, and
//! a folder that two repositories fit, or where one was cloned or created, has none.

use std::collections::{BTreeSet, HashMap};
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result};
use jiff::Timestamp;
use serde::Deserialize;
use serde_json::Value;

use super::{typed_text, Scope};
use crate::config::{self, Inputs, Platform};
use crate::proposals::resolved;
use crate::shell;
use crate::sources;
use crate::store::Store;

/// What a transcript line that names a command of interest holds.
const COMMANDS: [&str; 3] = ["worktree", "clone", "init"];
const ANSWER: &str = "tool_result";
/// What git prints once a worktree is made, and not before.
const MADE: &str = "HEAD is now at ";
const FAILED: &str = "fatal:";
/// Other `git` subcommands that print `MADE`.
const ALSO_SAY_MADE: [&str; 5] = ["reset", "checkout", "switch", "stash", "bisect"];
const LISTED: &str = "worktree ";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Peek {
    cwd: Option<String>,
    git_branch: Option<String>,
    timestamp: Option<String>,
}

#[derive(Deserialize)]
struct Said {
    message: Message,
}

#[derive(Deserialize)]
struct Message {
    content: Value,
}

/// A command a past session ran, and what it printed.
struct Ran {
    cwd: String,
    command: String,
    ts: i64,
    output: String,
}

/// What the transcripts say about folders and the commands that make them.
#[derive(Default)]
struct Seen {
    /// Each folder with the branches it was on and when last.
    folders: HashMap<String, HashMap<String, i64>>,
    commands: Vec<Ran>,
}

/// One proof about a folder.
struct Claim {
    /// The main checkout; `None` for a repository nothing here can name.
    root: Option<PathBuf>,
    /// When the folder became its worktree, or the start of time when unknown.
    from: i64,
}

/// The proofs, by folder without links.
#[derive(Default)]
pub(super) struct Trees(HashMap<PathBuf, Vec<Claim>>);

/// Where a session in a deleted worktree belongs.
pub(super) struct Found {
    pub root: PathBuf,
    /// The worktree as the session wrote it.
    pub checkout: PathBuf,
    /// Nothing is known about the folder before this.
    pub from: i64,
}

impl Seen {
    fn read(&mut self, path: &Path) -> Result<()> {
        let file = File::open(path).with_context(|| format!("reading {}", path.display()))?;
        let mut file = BufReader::new(file);
        let mut waiting: HashMap<String, Ran> = HashMap::new();
        let mut buffer = Vec::new();
        while file.read_until(b'\n', &mut buffer)? > 0 {
            if let Ok(line) = std::str::from_utf8(&buffer) {
                self.read_line(line, &mut waiting);
            }
            buffer.clear();
        }
        Ok(())
    }

    fn read_line(&mut self, line: &str, waiting: &mut HashMap<String, Ran>) {
        let Ok(Peek {
            cwd: Some(cwd),
            git_branch,
            timestamp: Some(at),
        }) = serde_json::from_str(line)
        else {
            return;
        };
        let Ok(ts) = at.parse::<Timestamp>().map(Timestamp::as_millisecond) else {
            return;
        };
        if !self.folders.contains_key(&cwd) {
            self.folders.insert(cwd.clone(), HashMap::new());
        }
        if let (Some(branches), Some(branch)) = (self.folders.get_mut(&cwd), git_branch) {
            let last = branches.entry(branch).or_insert(ts);
            *last = ts.max(*last);
        }
        let answers = !waiting.is_empty() && line.contains(ANSWER);
        if !answers && !COMMANDS.iter().any(|word| line.contains(word)) {
            return;
        }
        let Ok(said) = serde_json::from_str::<Said>(line) else {
            return;
        };
        for block in said.message.content.as_array().into_iter().flatten() {
            if let Some(ran) = block["tool_use_id"]
                .as_str()
                .and_then(|id| waiting.remove(id))
            {
                let output = typed_text(&block["content"]).unwrap_or_default();
                self.commands.push(Ran { output, ..ran });
            }
            let command = block["input"]["command"].as_str();
            if let (Some(id), Some(command)) = (block["id"].as_str(), command) {
                if COMMANDS.iter().any(|word| command.contains(word)) {
                    let ran = Ran {
                        cwd: cwd.clone(),
                        command: command.to_owned(),
                        ts,
                        output: String::new(),
                    };
                    waiting.insert(id.to_owned(), ran);
                }
            }
        }
        if answers {
            // The shell moved before these ran, so where they ran is unknown.
            waiting.retain(|_, ran| ran.cwd == cwd);
        }
    }
}

/// `path` without links and `..`, also when its end no longer exists.
fn settled(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Prefix(_) | Component::RootDir => out.push(part),
            Component::Normal(name) => out = resolved(&out.join(name)),
        }
    }
    out
}

/// The main checkout of the repository that holds the existing folder `dir`.
fn main_checkout(dir: &Path) -> Option<PathBuf> {
    if !dir.is_absolute() || !dir.is_dir() {
        return None;
    }
    let root = resolved(&config::main_repo(&config::repo_root(dir)?));
    config::holds_checkout(&root).then_some(root)
}

impl Trees {
    pub(super) fn find<'a>(
        inputs: &Inputs,
        store: &Store,
        scope: &Scope,
        transcripts: impl Iterator<Item = &'a PathBuf>,
    ) -> Result<Trees> {
        let mut seen = Seen::default();
        for path in transcripts {
            seen.read(path)?;
        }
        let mut trees = Trees::default();
        let (live, gone): (Vec<_>, Vec<_>) = seen
            .folders
            .iter()
            .partition(|(dir, _)| Path::new(dir).is_dir());
        if gone.is_empty() {
            return Ok(trees);
        }
        let mut known: BTreeSet<PathBuf> = live
            .iter()
            .filter_map(|(dir, _)| main_checkout(Path::new(dir)))
            .collect();
        if let Scope::Project(here) = scope {
            known.extend(main_checkout(here));
        }
        for (path, main) in store.worktrees()? {
            let root = main_checkout(Path::new(&main));
            known.extend(root.clone());
            trees.claim(settled(Path::new(&path)), root, i64::MIN);
        }
        for root in known {
            let args = ["worktree", "list", "--porcelain"];
            let Ok(listed) = sources::git(&inputs.vars, &root, &args) else {
                continue;
            };
            let paths = listed.lines().filter_map(|line| line.strip_prefix(LISTED));
            for path in paths.skip(1) {
                trees.claim(settled(Path::new(path)), Some(root.clone()), i64::MIN);
            }
        }
        let mut branches: HashMap<PathBuf, Vec<&HashMap<String, i64>>> = HashMap::new();
        for (dir, on) in gone {
            branches
                .entry(settled(Path::new(dir)))
                .or_default()
                .push(on);
        }
        let home = config::home_dir(&inputs.vars, Platform::current());
        seen.commands.sort_by_key(|ran| ran.ts);
        for ran in &seen.commands {
            trees.learn(ran, home.as_deref(), &branches);
        }
        Ok(trees)
    }

    fn claim(&mut self, path: PathBuf, root: Option<PathBuf>, from: i64) {
        self.0.entry(path).or_default().push(Claim { root, from });
    }

    /// Takes what `ran` proves about the folders it made.
    fn learn(
        &mut self,
        ran: &Ran,
        home: Option<&Path>,
        branches: &HashMap<PathBuf, Vec<&HashMap<String, i64>>>,
    ) {
        let line = shell::parse(&ran.command);
        let made = line.made.iter().filter(|made| made.repository.is_some());
        let shown = ran.output.matches(MADE).count() == made.count()
            && !line.commands.iter().any(|command| {
                let words = command.strip_prefix("git ").unwrap_or_default();
                ALSO_SAY_MADE.contains(&words.split(' ').next().unwrap_or_default())
            });
        let cwd = Path::new(&ran.cwd);
        for made in &line.made {
            let Some(path) = made.path.on_disk(cwd, home) else {
                continue;
            };
            let path = settled(&path);
            let Some(repository) = &made.repository else {
                self.claim(path, None, ran.ts);
                continue;
            };
            let on_its_branch = made.branch.as_ref().is_some_and(|branch| {
                let seen = branches.get(&path).into_iter().flatten();
                seen.filter_map(|on| on.get(branch)).any(|at| *at >= ran.ts)
            });
            if ran.output.contains(FAILED) || !(shown || on_its_branch) {
                continue;
            }
            let from = repository.on_disk(cwd, home);
            let root = from.and_then(|dir| match dir.is_dir() {
                true => main_checkout(&dir),
                false => self.of(&dir, ran.ts).map(|found| found.root),
            });
            self.claim(path, root, ran.ts);
        }
    }

    /// The one repository that `cwd`, which no longer exists, belonged to at `ts`.
    fn of(&self, cwd: &Path, ts: i64) -> Option<Found> {
        self.found(cwd).filter(|found| found.from <= ts)
    }

    /// The one repository that `cwd`, which no longer exists, belonged to.
    pub(super) fn found(&self, cwd: &Path) -> Option<Found> {
        let dir = settled(cwd);
        let (tree, claims) = dir.ancestors().find_map(|at| Some((at, self.0.get(at)?)))?;
        let root = claims.first()?.root.clone()?;
        if claims
            .iter()
            .any(|claim| claim.root.as_ref() != Some(&root))
        {
            return None;
        }
        // Another repository may have been inside the worktree.
        let inside = dir.strip_prefix(tree).ok()?;
        let same = root.join(inside);
        if !same.is_dir() || config::repo_root(&same)? != root {
            return None;
        }
        let checkout = cwd.ancestors().nth(inside.components().count())?;
        (settled(checkout) == tree).then(|| Found {
            root,
            checkout: checkout.to_path_buf(),
            from: claims
                .iter()
                .map(|claim| claim.from)
                .min()
                .unwrap_or(i64::MIN),
        })
    }
}
