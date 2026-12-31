//! The directory each command of a shell line acts on, for rules with
//! `checkout = "main"`. [`Walk`] follows `cd`, `git -C` and their kind through
//! the text and is pure; [`Here`] compares the result with the main checkout
//! on disk. A directory nothing can resolve counts as the main checkout,
//! because the key guards it.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::config::{home_dir, main_repo, repo_root, Platform};
use crate::shell::GIT_VALUE_OPTIONS;
use crate::triage::code::native;

/// More directories than this that a command may run in count as unknown.
const MAX_DIRS: usize = 16;
/// A longer path counts as unknown; Linux takes no longer one.
const MAX_PATH: usize = 4096;
const HOME: &str = "~";
const HOME_VARIABLES: &[&str] = &["$HOME", "${HOME}"];
const GIT_DIR: &str = "GIT_DIR";
const GIT_WORK_TREE: &str = "GIT_WORK_TREE";
const GIT_MARKER: &str = ".git";
/// Git keeps this file in a linked worktree's git directory only.
const COMMON_DIR: &str = "commondir";
/// `git worktree add` options that take the next word as their value.
const WORKTREE_VALUE_OPTIONS: &[&str] = &["-b", "-B", "--reason"];
/// Launchers that start their command in another directory, with the option's short and long form.
const CHDIR_OPTIONS: &[(&str, Option<char>, &str)] = &[
    ("env", Some('C'), "--chdir"),
    ("nsenter", None, "--wd"),
    ("run0", Some('D'), "--chdir"),
    ("sudo", Some('D'), "--chdir"),
    ("systemd-run", None, "--working-directory"),
    ("unshare", Some('w'), "--wd"),
    ("wsl", None, "--cd"),
];

/// What ends a simple command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    /// `;`, a newline, `)` or the end of the text.
    Seq,
    And,
    Or,
    Pipe,
    Background,
}

/// A directory a command acts on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    /// As written, relative to the session's directory; `~` stands for the
    /// home directory and `None` for a directory the text does not tell.
    path: Option<String>,
    /// Whether `path` is a git directory instead of a working tree.
    git_dir: bool,
    /// Whether `git worktree add` creates the directory earlier on the line.
    made: bool,
}

impl Place {
    pub(crate) fn at(path: impl Into<String>) -> Place {
        Place {
            path: Some(path.into()),
            git_dir: false,
            made: false,
        }
    }

    pub fn unknown() -> Place {
        Place {
            path: None,
            git_dir: false,
            made: false,
        }
    }

    /// The path on disk for a session in `cwd`.
    pub fn on_disk(&self, cwd: &Path, home: Option<&Path>) -> Option<PathBuf> {
        let path = self.path.as_deref()?;
        match path.strip_prefix(HOME) {
            Some(rest) => Some(home?.join(rest.trim_start_matches('/'))),
            None => Some(cwd.join(native(path))),
        }
    }

    /// The directory `word` names for a command that runs in `self`.
    fn join(&self, word: &str) -> Place {
        let path = expanded(word).and_then(|step| {
            if step.is_empty() {
                return self.path.clone();
            }
            if is_rooted(&step) {
                return Some(step);
            }
            let base = self.path.as_deref()?;
            Some(match base {
                "" => step,
                _ => format!("{}/{step}", base.trim_end_matches('/')),
            })
        });
        Place {
            path: path.filter(|path| path.len() <= MAX_PATH),
            git_dir: false,
            made: false,
        }
    }

    /// The memory it takes, in bytes.
    pub fn size(&self) -> usize {
        size_of::<Place>() + self.path.as_ref().map_or(0, String::len)
    }
}

/// `word` with a leading home variable as `~`, or `None` when it holds any other expansion.
fn expanded(word: &str) -> Option<String> {
    let home = HOME_VARIABLES
        .iter()
        .filter_map(|name| word.strip_prefix(name))
        .find(|rest| rest.is_empty() || rest.starts_with('/'));
    let word = home.map_or_else(|| word.to_owned(), |rest| format!("{HOME}{rest}"));
    let other_home = word
        .strip_prefix(HOME)
        .is_some_and(|rest| !rest.is_empty() && !rest.starts_with('/'));
    // The control characters are the parser's marks for a command substitution.
    let expands = word.contains(['$', '`']) || word.contains(char::is_control);
    (!other_home && !expands).then_some(word)
}

fn is_rooted(path: &str) -> bool {
    path.starts_with(['/', '\\', '~']) || path.as_bytes().get(1) == Some(&b':')
}

/// A folder that a `git` command makes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Made {
    pub path: Place,
    /// Where `git worktree add` runs; `None` for a clone or a new repository.
    pub repository: Option<Place>,
    /// The branch it creates.
    pub branch: Option<String>,
}

impl Made {
    /// What the `git` subcommand and arguments in `rest` make when they act on `places`.
    pub fn by(places: &[Place], rest: &[String]) -> Vec<Made> {
        let [dir] = places else {
            return Vec::new();
        };
        let own = |path: Place| Made {
            path,
            repository: None,
            branch: None,
        };
        let words = rest.iter().skip(1).filter(|word| !word.starts_with('-'));
        match rest.first().map(String::as_str) {
            Some("worktree") if rest.get(1).is_some_and(|word| word == "add") => {
                let Some((path, branch)) = new_worktree(&rest[2..]) else {
                    return Vec::new();
                };
                vec![Made {
                    path: dir.join(path),
                    repository: Some(dir.clone()),
                    branch: branch.map(str::to_owned),
                }]
            }
            // Which word is the folder depends on the options, so each may be.
            Some("clone") => words
                .flat_map(|word| {
                    let name = word.trim_end_matches('/').trim_end_matches(".git");
                    [word, name.rsplit(['/', ':']).next().unwrap_or_default()]
                })
                .map(|word| own(dir.join(word)))
                .collect(),
            Some("init") => match words.clone().next() {
                None => vec![own(dir.clone())],
                Some(_) => words.map(|word| own(dir.join(word))).collect(),
            },
            _ => Vec::new(),
        }
    }
}

/// The folder and the new branch in the arguments of `git worktree add`.
fn new_worktree(args: &[String]) -> Option<(&str, Option<&str>)> {
    let mut branch = None;
    let mut words = args.iter();
    while let Some(word) = words.next() {
        if WORKTREE_VALUE_OPTIONS.contains(&word.as_str()) {
            let value = words.next().map(String::as_str);
            if word != "--reason" {
                branch = value;
            }
        } else if !word.starts_with('-') {
            return Some((word, branch));
        }
    }
    None
}

/// A compound command that is still open.
#[derive(Debug, Clone)]
struct Block {
    kind: Kind,
    dirs: Vec<Place>,
    start: Vec<Place>,
    optional: bool,
    /// Whether the block may not run, or runs in a subshell.
    guarded: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// `{ ...; }`, which always runs unless guarded.
    Group,
    Case,
    /// `if`, `while`, `until`, `for`, `select`.
    Branch,
}

/// The shell's directory while its commands run in order.
#[derive(Debug, Clone)]
pub struct Walk {
    /// Where the next command may run: several when a condition decides.
    dirs: Vec<Place>,
    /// `dirs` at the start of the current `&&`/`||` list.
    start: Vec<Place>,
    /// Whether the list already holds a command that can fail.
    seen: bool,
    /// Whether the list holds a `cd` that a failure before it skips.
    optional: bool,
    moved: bool,
    last: End,
    piped: bool,
    /// Whether the next block is the body of a function, which runs later if at all.
    body: bool,
    blocks: Vec<Block>,
    /// Worktrees the line creates; the flag holds while `&&` ties a later `cd` to their creation.
    made: Vec<(String, bool)>,
    git_dir: Option<String>,
    work_tree: Option<String>,
}

impl Default for Walk {
    fn default() -> Self {
        Walk::in_dirs(vec![Place::at("")])
    }
}

impl Walk {
    fn in_dirs(dirs: Vec<Place>) -> Walk {
        Walk {
            start: dirs.clone(),
            dirs,
            seen: false,
            optional: false,
            moved: false,
            last: End::Seq,
            piped: false,
            body: false,
            blocks: Vec::new(),
            made: Vec::new(),
            git_dir: None,
            work_tree: None,
        }
    }

    /// A subshell or a script started here; its `cd` does not reach this shell.
    pub fn subshell(&self) -> Walk {
        Walk {
            made: self.made.clone(),
            git_dir: self.git_dir.clone(),
            work_tree: self.work_tree.clone(),
            ..Walk::in_dirs(self.dirs.clone())
        }
    }

    /// Notes that a subshell ran between two commands.
    pub fn after_subshell(&mut self) {
        self.seen = true;
        self.last = End::Seq;
    }

    /// Whether a newline here only continues the list: it follows `&&`, `||` or `|`.
    pub fn continues(&self) -> bool {
        matches!(self.last, End::And | End::Or | End::Pipe)
    }

    pub fn here(&self) -> Vec<Place> {
        self.dirs.clone()
    }

    /// The places that `word` may name for the next command.
    pub fn named(&self, word: &str) -> Vec<Place> {
        let mut places = Vec::new();
        for dir in &self.dirs {
            add(&mut places, &[dir.join(word)]);
        }
        places
    }

    /// The next command runs in `dir`.
    pub fn start_in(&mut self, dir: Place) {
        self.dirs = vec![dir];
    }

    /// No later command's directory is known.
    pub fn lose(&mut self) {
        self.dirs = vec![Place::unknown()];
        self.start = self.dirs.clone();
    }

    /// The next block is a function's body.
    pub fn define(&mut self) {
        self.body = true;
    }

    /// Reads the command's leading keywords before it runs.
    pub fn begin(&mut self, words: &[String], end: End) {
        self.moved = false;
        self.piped = self.last == End::Pipe || end == End::Pipe;
        for word in words {
            let kind = match word.as_str() {
                "{" => Kind::Group,
                "case" => Kind::Case,
                "if" | "while" | "until" | "for" | "select" => Kind::Branch,
                "else" | "elif" => {
                    if let Some(block) = self.blocks.last() {
                        add(&mut self.dirs, &block.dirs);
                    }
                    self.start = self.dirs.clone();
                    continue;
                }
                "}" | "fi" | "done" | "esac" => {
                    self.close(end);
                    continue;
                }
                "!" | "then" | "do" => continue,
                _ => break,
            };
            self.blocks.push(Block {
                kind,
                dirs: self.dirs.clone(),
                start: self.start.clone(),
                optional: self.optional,
                guarded: std::mem::take(&mut self.body)
                    || self.seen
                    || matches!(self.last, End::Or | End::Pipe),
            });
            self.last = End::Seq;
            self.piped = end == End::Pipe;
            self.start = self.dirs.clone();
            self.seen = false;
            self.optional = false;
            if matches!(word.as_str(), "for" | "case" | "select") {
                break;
            }
        }
    }

    fn close(&mut self, end: End) {
        let Some(block) = self.blocks.pop() else {
            return;
        };
        if block.kind != Kind::Group || block.guarded {
            add(&mut self.dirs, &block.dirs);
        } else if end == End::Pipe {
            self.dirs = block.dirs;
        }
        self.start = block.start;
        self.optional = block.optional;
    }

    /// Reads what follows the command.
    pub fn finish(&mut self, end: End) {
        self.seen |= !self.moved;
        match end {
            End::And | End::Pipe => {}
            End::Or => {
                self.settle();
                self.untie();
            }
            End::Seq => {
                self.settle();
                self.new_list();
            }
            End::Background => {
                self.dirs = self.start.clone();
                self.new_list();
            }
        }
        self.last = end;
        if self.dirs.len() > MAX_DIRS {
            self.elsewhere();
            self.start = self.dirs.clone();
        }
    }

    /// Adds the directory the list started in when its `cd` may have been skipped.
    fn settle(&mut self) {
        if self.optional {
            let start = std::mem::take(&mut self.start);
            add(&mut self.dirs, &start);
            self.start = start;
        }
    }

    fn new_list(&mut self) {
        self.start = self.dirs.clone();
        self.seen = false;
        self.optional = false;
        self.untie();
    }

    fn untie(&mut self) {
        self.made.iter_mut().for_each(|(_, tied)| *tied = false);
    }

    /// Runs `cd`, `pushd` or `popd` and returns where it goes.
    pub fn cd(&mut self, program: &str, args: &[String]) -> Vec<Place> {
        let target = args
            .iter()
            .find(|word| *word == "-" || !word.starts_with('-'))
            .map(String::as_str);
        let next: Vec<Place> = match (program, target) {
            ("cd", None) => vec![Place::at(HOME)],
            ("popd", _) | (_, None | Some("-")) => vec![Place::unknown()],
            ("pushd", Some(word)) if word.starts_with('+') => vec![Place::unknown()],
            (_, Some(word)) => self
                .dirs
                .iter()
                .map(|dir| self.marked(dir.join(word), true))
                .collect(),
        };
        self.go(next.clone());
        next
    }

    /// Keeps the worktrees a command created that ran in `other`.
    pub fn learn(&mut self, other: Walk) {
        self.made = other.made;
    }

    /// Takes over where the script of an `eval` ended.
    pub fn adopt(&mut self, script: Walk) {
        if script.dirs != self.dirs {
            self.go(script.dirs);
        }
        self.made = script.made;
        self.git_dir = script.git_dir;
        self.work_tree = script.work_tree;
    }

    fn go(&mut self, next: Vec<Place>) {
        // Each side of a pipe runs in a subshell.
        if self.piped {
            return;
        }
        let in_case = self.blocks.last().is_some_and(|b| b.kind == Kind::Case);
        if self.last == End::Or || in_case {
            add(&mut self.dirs, &next);
        } else {
            self.dirs = next;
            self.optional |= self.seen;
        }
        self.moved = true;
    }

    /// The directory a launcher's options start its command in.
    pub fn launch(&mut self, launcher: &str, options: &[String]) {
        let Some((_, short, long)) = CHDIR_OPTIONS.iter().find(|(name, ..)| *name == launcher)
        else {
            return;
        };
        let mut words = options.iter();
        while let Some(word) = words.next() {
            let value = match word.strip_prefix(long) {
                Some("") => words.next().map(String::as_str),
                Some(rest) => rest.strip_prefix('='),
                None => match short {
                    Some(short) if word.starts_with('-') && !word.starts_with("--") => {
                        match word.split_once(*short) {
                            Some((_, "")) => words.next().map(String::as_str),
                            Some((_, attached)) => Some(attached),
                            None => None,
                        }
                    }
                    _ => None,
                },
            };
            if let Some(value) = value {
                self.dirs = self.dirs.iter().map(|dir| dir.join(value)).collect();
            }
        }
    }

    /// The next command runs in directories the text does not tell.
    pub fn elsewhere(&mut self) {
        self.dirs = vec![Place::unknown()];
    }

    /// Reads `GIT_DIR=` and `GIT_WORK_TREE=` among `words`.
    pub fn assign(&mut self, words: &[String]) {
        for word in words {
            match word.split_once('=') {
                Some((GIT_DIR, value)) => self.git_dir = Some(value.to_owned()),
                Some((GIT_WORK_TREE, value)) => self.work_tree = Some(value.to_owned()),
                _ => {}
            }
        }
    }

    /// Reads a `git` command: `options` before the subcommand and `rest` from
    /// it on. Returns the places it acts on and, for each directory it runs in
    /// that is not the session's, the path as `git -C` takes it.
    pub fn git(&mut self, options: &[String], rest: &[String]) -> (Vec<Place>, Vec<String>) {
        let mut dirs = self.dirs.clone();
        let mut git_dir = self.git_dir.clone();
        let mut work_tree = self.work_tree.clone();
        let mut words = options.iter();
        while let Some(word) = words.next() {
            let (name, value) = match word.split_once('=') {
                Some((name, value)) if name.starts_with("--") => (name, Some(value)),
                _ => (word.as_str(), None),
            };
            let mut value = || value.or_else(|| words.next().map(String::as_str));
            match name {
                "-C" => {
                    let step = value().unwrap_or_default();
                    dirs = dirs
                        .iter()
                        .map(|dir| self.marked(dir.join(step), false))
                        .collect();
                }
                "--git-dir" => git_dir = value().map(str::to_owned),
                "--work-tree" => work_tree = value().map(str::to_owned),
                _ if GIT_VALUE_OPTIONS.contains(&name) => {
                    value();
                }
                _ => {}
            }
        }
        let mut places = Vec::new();
        for dir in &dirs {
            let tree = work_tree
                .as_ref()
                .map(|path| self.marked(dir.join(path), false));
            let repository = git_dir.as_ref().map(|path| Place {
                git_dir: true,
                ..dir.join(path)
            });
            if tree.is_none() || repository.is_none() {
                add(&mut places, std::slice::from_ref(dir));
            }
            add(
                &mut places,
                &Vec::from_iter(tree.into_iter().chain(repository)),
            );
        }
        if let [first, second, args @ ..] = rest {
            if first == "worktree" && second == "add" && !self.piped {
                self.make(&dirs, args);
            }
        }
        let paths = dirs
            .into_iter()
            .filter_map(|dir| dir.path.filter(|path| !path.is_empty()))
            .collect();
        (places, paths)
    }

    fn make(&mut self, dirs: &[Place], args: &[String]) {
        if let Some((word, _)) = new_worktree(args) {
            if let Some(path) = dirs[0].join(word).path {
                self.made.push((path, true));
            }
        }
    }

    /// `place`, marked when it lies in a worktree the line creates. A `cd`
    /// needs `tied`: after a failed creation it would stay where it was.
    fn marked(&self, place: Place, tied: bool) -> Place {
        let made = place.path.as_deref().is_some_and(|path| {
            self.made.iter().any(|(root, still)| {
                (*still || !tied)
                    && path
                        .strip_prefix(root.trim_end_matches('/'))
                        .is_some_and(|rest| {
                            (rest.is_empty() || rest.starts_with('/')) && !rest.contains("..")
                        })
            })
        });
        Place { made, ..place }
    }
}

/// Adds the places of `more` that `places` lacks.
pub fn add(places: &mut Vec<Place>, more: &[Place]) {
    for place in more {
        if !places.contains(place) {
            places.push(place.clone());
        }
    }
}

/// The session's directory and the main checkout of its repository.
#[derive(Debug, Clone)]
pub struct Here {
    cwd: PathBuf,
    home: Option<PathBuf>,
    main: Option<PathBuf>,
    missing_is_main: bool,
}

impl Here {
    pub fn session(cwd: &Path, vars: &BTreeMap<String, String>) -> Here {
        Here {
            cwd: cwd.to_path_buf(),
            home: home_dir(vars, Platform::current()),
            main: main_checkout(cwd),
            missing_is_main: true,
        }
    }

    /// The main checkout that holds the rule in `dir`, as if a session ran
    /// there. A path in a fixture may be gone or another machine's, so it
    /// counts as the main checkout only for the event that must match.
    pub fn fixture(dir: &Path, must_match: bool) -> Here {
        let main = main_checkout(dir);
        Here {
            cwd: main.clone().unwrap_or_else(|| dir.to_path_buf()),
            home: None,
            main,
            missing_is_main: must_match,
        }
    }

    pub fn is_main(&self, place: &Place) -> bool {
        let path = match place.path.as_deref() {
            None => return true,
            Some("") if self.main.is_none() => return true,
            Some(_) => place,
        };
        let found = path
            .on_disk(&self.cwd, self.home.as_deref())
            .and_then(|path| path.canonicalize().ok())
            .filter(|path| place.git_dir || path.is_dir());
        let (Some(found), Some(main)) = (found, &self.main) else {
            return self.missing_is_main && !place.made;
        };
        if !place.git_dir {
            return repo_root(&found).as_ref() == Some(main);
        }
        match found.parent() {
            Some(tree) if found.ends_with(GIT_MARKER) => tree == main,
            _ => found.starts_with(main.join(GIT_MARKER)) && !found.join(COMMON_DIR).is_file(),
        }
    }
}

/// The main checkout of the repository at `dir`, its symlinks resolved.
fn main_checkout(dir: &Path) -> Option<PathBuf> {
    main_repo(&repo_root(dir)?).canonicalize().ok()
}
