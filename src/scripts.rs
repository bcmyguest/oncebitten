//! The files a command line runs, read for the steer hook only: shell scripts
//! and the scripts of a package.json. `src/shell.rs` parses what this returns.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::value::RawValue;

use crate::config::{home_dir, Platform};
use crate::ignores::{Comment, Comments};
use crate::shell::{self, basename, Line};
use crate::workdir::Place;

/// The longest file that is read.
const MAX_BYTES: u64 = 256 * 1024;
/// Limits for all files of one command line together: how many are run, the
/// bytes parsed, and the memory for the commands found.
const MAX_RUNS: usize = 256;
const MAX_PARSED: usize = 1024 * 1024;
const MAX_FOUND: usize = 32 * 1024 * 1024;
/// The last resort, for a slow disk or machine.
const BUDGET: Duration = Duration::from_secs(1);
const PACKAGE_FILE: &str = "package.json";

/// What a word that names a file to run turned out to be.
pub(crate) enum Found {
    Script(Script),
    /// Its commands are listed already.
    Listed,
    /// A compiled program.
    Program,
    Unreadable,
}

pub(crate) struct Script {
    /// The path as the message names it.
    pub file: Arc<str>,
    pub text: Rc<str>,
}

/// The scripts that one `npm run <name>` starts, in order.
pub(crate) struct Package {
    pub file: Arc<str>,
    /// Where they run; `None` for the directory the command runs in.
    pub dir: Option<Place>,
    /// The line of each in the file, and its command line.
    pub scripts: Vec<(usize, String)>,
}

/// A file and, for a package.json, the script.
type Key = (PathBuf, Option<String>);

#[derive(Deserialize)]
struct Manifest<'a> {
    #[serde(borrow, default)]
    scripts: BTreeMap<String, &'a RawValue>,
}

/// Reads the files that one command line runs.
pub struct Files {
    cwd: PathBuf,
    home: Option<PathBuf>,
    /// Set when the first file is read.
    deadline: Option<Instant>,
    /// The scripts being read, outermost first.
    open: Vec<Key>,
    /// The scripts run since the line's last command, with where they ran.
    seen: Vec<(Key, Vec<Place>)>,
    /// The files read, and their content.
    contents: BTreeMap<PathBuf, Option<Rc<str>>>,
    runs: usize,
    parsed: usize,
    found: usize,
    /// The limit that ended the reading.
    spent: Option<&'static str>,
    /// What earlier commands of the line write.
    written: Vec<PathBuf>,
    comments: Comments,
}

/// `command` with the commands of the scripts it runs, and the ignore comments in them.
pub fn read(command: &str, cwd: &Path, vars: &BTreeMap<String, String>) -> (Line, Comments) {
    let mut files = Files {
        cwd: cwd.to_path_buf(),
        home: home_dir(vars, Platform::current()),
        deadline: None,
        open: Vec::new(),
        seen: Vec::new(),
        contents: BTreeMap::new(),
        runs: 0,
        parsed: 0,
        found: 0,
        spent: None,
        written: Vec::new(),
        comments: Comments::new(),
    };
    let line = shell::parse_with(command, &mut files);
    if let Some(limit) = files.spent {
        eprintln!("oncebitten steer: stopped reading the scripts of this command: {limit}");
    }
    (line, files.comments)
}

impl Files {
    /// Whether a limit for this command line is reached.
    pub(crate) fn spent(&mut self) -> bool {
        if self.spent.is_none() {
            self.spent = match () {
                () if self.runs > MAX_RUNS => Some("too many scripts"),
                () if self.parsed > MAX_PARSED => Some("too much text"),
                () if self.found > MAX_FOUND => Some("too many commands"),
                () if self.deadline.is_some_and(|end| Instant::now() >= end) => Some("out of time"),
                () => None,
            };
        }
        self.spent.is_some()
    }

    /// Counts `bytes` of memory for the commands found.
    pub(crate) fn found(&mut self, bytes: usize) {
        self.found += bytes;
    }

    /// The script at `place`, being read until [`Files::leave`]. With `by_path` the
    /// system picks its interpreter, not a shell. `from` is where it runs, `None`
    /// for a sourced one, which may move the shell each time.
    pub(crate) fn script(
        &mut self,
        place: &Place,
        by_path: bool,
        from: Option<Vec<Place>>,
    ) -> Found {
        let Some(path) = place.on_disk(&self.cwd, self.home.as_deref()) else {
            return Found::Unreadable;
        };
        let Ok(real) = dunce::canonicalize(&path) else {
            return Found::Unreadable;
        };
        let key = (real, None);
        if self.listed(&key, from.as_ref()) {
            return Found::Listed;
        }
        let Some(text) = self.text(&key.0) else {
            return Found::Unreadable;
        };
        if text.contains('\0') {
            return match by_path {
                true => Found::Program,
                false => Found::Unreadable,
            };
        }
        if by_path && !for_a_shell(&text) {
            return Found::Unreadable;
        }
        self.enter(key, from);
        Found::Script(Script {
            file: self.name(&path),
            text,
        })
    }

    /// What `run <name>` starts from `place`, being read until [`Files::leave`]
    /// unless it has no scripts, which are listed already. `None` when no
    /// package.json tells.
    pub(crate) fn package(&mut self, place: &Place, name: &str) -> Option<Package> {
        let from = place.on_disk(&self.cwd, self.home.as_deref())?;
        let from = dunce::canonicalize(from).ok()?;
        let dir = from
            .ancestors()
            .find(|dir| dir.join(PACKAGE_FILE).is_file())?;
        let path = dir.join(PACKAGE_FILE);
        let key = (path, Some(name.to_owned()));
        let package = Package {
            file: self.name(&key.0),
            dir: (dir != from).then(|| Place::at(dir.to_string_lossy())),
            scripts: Vec::new(),
        };
        let run_in = package.dir.clone().unwrap_or_else(|| place.clone());
        let run_in = Some(vec![run_in]);
        if self.listed(&key, run_in.as_ref()) {
            return Some(package);
        }
        let text = self.text(&key.0)?;
        let manifest: Manifest = serde_json::from_str(&text).ok()?;
        manifest.scripts.get(name)?;
        let scripts = ["pre", "", "post"]
            .iter()
            .filter_map(|step| {
                let raw = manifest.scripts.get(&format!("{step}{name}"))?.get();
                let before = raw.as_ptr() as usize - text.as_ptr() as usize;
                let line = text[..before].matches('\n').count() + 1;
                Some((line, serde_json::from_str(raw).ok()?))
            })
            .collect();
        self.enter(key, run_in);
        Some(Package { scripts, ..package })
    }

    /// Whether the script `key` is being read already, or was `from` the same
    /// places since the line's last command: its commands are listed then.
    fn listed(&self, key: &Key, from: Option<&Vec<Place>>) -> bool {
        let run_before = |from| self.seen.iter().any(|(k, at)| k == key && at == from);
        self.open.contains(key) || !self.open.is_empty() && from.is_some_and(run_before)
    }

    fn enter(&mut self, key: Key, from: Option<Vec<Place>>) {
        if self.open.is_empty() {
            self.seen.clear();
        }
        self.seen.extend(from.map(|from| (key.clone(), from)));
        self.open.push(key);
    }

    /// Ends the script that was read last.
    pub(crate) fn leave(&mut self) {
        self.open.pop();
    }

    /// Notes what a command writes: a script there is not known yet.
    pub(crate) fn wrote(&mut self, places: &[Place]) {
        let home = self.home.as_deref();
        let paths = places
            .iter()
            .filter_map(|place| place.on_disk(&self.cwd, home));
        self.written.extend(paths);
    }

    pub(crate) fn keep_comments(&mut self, file: &str, comments: Vec<Comment>) {
        if !comments.is_empty() {
            self.comments.insert(file.to_owned(), comments);
        }
    }

    /// The content of `path`, from disk the first time.
    fn text(&mut self, path: &Path) -> Option<Rc<str>> {
        self.runs += 1;
        self.deadline.get_or_insert_with(|| Instant::now() + BUDGET);
        let rewritten = |written: &PathBuf| dunce::canonicalize(written).is_ok_and(|at| at == path);
        if self.written.iter().any(rewritten) || self.spent() {
            return None;
        }
        let text = self
            .contents
            .entry(path.to_path_buf())
            .or_insert_with(|| content(path))
            .clone()?;
        self.parsed += text.len();
        (!self.spent()).then_some(text)
    }

    /// `path` from the session's directory, or in full outside it.
    fn name(&self, path: &Path) -> Arc<str> {
        let real = dunce::canonicalize(&self.cwd).unwrap_or_default();
        let inside = path
            .strip_prefix(&self.cwd)
            .or_else(|_| path.strip_prefix(real));
        let name = match inside {
            Ok(inside) => inside
                .components()
                .filter(|part| *part != Component::CurDir)
                .map(|part| part.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/"),
            Err(_) => path.to_string_lossy().into_owned(),
        };
        name.into()
    }
}

/// The content of a regular file of at most `MAX_BYTES`; of a longer binary, its start.
fn content(path: &Path) -> Option<Rc<str>> {
    if !fs::metadata(path).ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    let file = File::open(path).ok()?;
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes).ok()?;
    let fits = bytes.len() as u64 <= MAX_BYTES || bytes.contains(&0);
    fits.then(|| String::from_utf8_lossy(&bytes).replace("\r\n", "\n").into())
}

/// Whether the system starts `text` with a shell, as it does without a `#!` line.
fn for_a_shell(text: &str) -> bool {
    let Some(rest) = text.strip_prefix("#!") else {
        return true;
    };
    let mut words = rest.lines().next().unwrap_or_default().split_whitespace();
    let mut program = words.next().map(basename);
    if program == Some("env") {
        program = words
            .find(|word| !word.starts_with('-') && !word.contains('='))
            .map(basename);
    }
    program.is_some_and(|program| shell::SHELLS.contains(&program))
}
