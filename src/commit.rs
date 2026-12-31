//! What `gate pre-push` judges: the files of the pushed commit, read from git's
//! objects, so nothing in the working tree hides or causes a finding. Native
//! rules start a program, which needs real files: the working tree when it holds
//! exactly the commit, else a checkout of it. docs/gate.md, "What a push is judged on".

use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;

use anyhow::{anyhow, bail, Context, Result};
use tempfile::TempDir;

use crate::check::{self, Checked};
use crate::engine::astgrep::Scanner;
use crate::engine::native::{self, GIT_LOCATION};
use crate::engine::{Finding, Outcome};
use crate::ignores::{self, Comments};
use crate::registry::Resolved;
use crate::rule::Check;
use crate::sources::{self, git, git_bytes};

const SYMLINK_MODE: &str = "120000";
const FILE_MODES: [&str; 3] = ["100644", "100755", SYMLINK_MODE];
const PROJECT_DIR: &str = ".oncebitten/";
const LFS_POINTER: &[u8] = b"version https://git-lfs.github.com/spec/";
/// Makes git 2.41 and later read `.gitattributes` from a commit; older ones read the working tree's.
const ATTR_SOURCE: &str = "GIT_ATTR_SOURCE";
const SHORT: usize = 9;
/// First words of a `cat-file --follow-symlinks` header for a link that leads to no blob.
const DEAD_LINKS: [&str; 4] = ["symlink", "dangling", "loop", "notdir"];

struct File {
    path: String,
    mode: String,
    oid: String,
}

/// The paths a range changes, and the content they have in its last commit.
pub struct Snapshot<'a> {
    vars: &'a BTreeMap<String, String>,
    repo: &'a Path,
    commit: String,
    /// Every changed path outside the rule directories, deleted files and submodules included.
    pub changed: Vec<String>,
    files: Vec<File>,
    place: OnceCell<Result<Place, String>>,
}

/// Where a native rule's program runs.
enum Place {
    /// The working tree, which holds the commit and nothing else that git does not ignore.
    Folder,
    Checkout(Checkout),
}

/// A linked worktree in a temporary directory, removed on drop.
struct Checkout {
    repo: PathBuf,
    path: PathBuf,
    _dir: TempDir,
}

/// What `git cat-file` has for one object name.
pub enum Object {
    Blob(Vec<u8>),
    /// Not a file: a link that leads out of the commit or to a directory.
    Other,
    Missing(String),
}

impl<'a> Snapshot<'a> {
    /// The files `from..commit` changes, or every file of `commit` without a `from`.
    pub fn new(
        vars: &'a BTreeMap<String, String>,
        repo: &'a Path,
        from: Option<&str>,
        commit: &str,
    ) -> Result<Self> {
        let listed = match from {
            Some(from) => changed_files(&git_bytes(
                vars,
                repo,
                &["diff", "--raw", "--no-abbrev", "-z", from, commit],
            )?)?,
            None => all_files(&git_bytes(
                vars,
                repo,
                &["ls-tree", "-r", "-z", "--full-tree", commit],
            )?)?,
        };
        let changed = check::without_rule_dirs(listed.iter().map(|f| f.path.clone()).collect());
        let kept: BTreeSet<&String> = changed.iter().collect();
        let files = listed
            .into_iter()
            .filter(|file| FILE_MODES.contains(&file.mode.as_str()) && kept.contains(&file.path))
            .collect();
        Ok(Snapshot {
            vars,
            repo,
            commit: commit.to_owned(),
            changed,
            files,
            place: OnceCell::new(),
        })
    }

    /// Like `check::run_rules` without `[needs]`, on the commit's content; also its ignore comments.
    pub fn run_rules(
        &self,
        rules: &[&Resolved],
        warnings: &mut Vec<String>,
    ) -> (Vec<Checked>, Comments) {
        let rules: Vec<&Resolved> = rules
            .iter()
            .copied()
            .filter(|resolved| check::runs(resolved, false))
            .collect();
        let (mut scanned, comments) = self.scan(&rules, warnings);
        let checked = rules
            .iter()
            .enumerate()
            .map(|(index, resolved)| Checked {
                id: resolved.id.clone(),
                outcome: match &resolved.rule.check {
                    Check::AstGrep { .. } => scanned.remove(&index).unwrap_or(Outcome::Clean),
                    Check::Native { command } => self.run_program(resolved, command),
                    _ => check::run_rule(resolved, self.repo, &self.changed),
                }
                .or_message(&resolved.rule.description),
            })
            .collect();
        warnings.extend(self.checkout_note());
        (checked, comments)
    }

    /// The outcome of each ast-grep rule by its index, from one read of the files they select.
    fn scan(
        &self,
        rules: &[&Resolved],
        warnings: &mut Vec<String>,
    ) -> (BTreeMap<usize, Outcome>, Comments) {
        let mut outcomes = BTreeMap::new();
        let mut scanners = Vec::new();
        for (index, resolved) in rules.iter().enumerate() {
            let Check::AstGrep { file } = &resolved.rule.check else {
                continue;
            };
            let shown = file.display().to_string();
            match fs::read_to_string(file)
                .map_err(|error| format!("{shown}: {error}"))
                .and_then(|text| Scanner::new(&text, &shown))
            {
                Ok(scanner) => scanners.push((index, scanner)),
                Err(reason) => {
                    outcomes.insert(index, Outcome::CouldNotRun(reason));
                }
            }
        }
        let wanted: Vec<&File> = self
            .files
            .iter()
            .filter(|file| ignores::readable(&file.path))
            .collect();
        let mut found: BTreeMap<usize, Vec<Finding>> = BTreeMap::new();
        let mut comments = Comments::new();
        let read = self.read(&wanted, |file, content| {
            let content = match content {
                Object::Blob(content) => String::from_utf8(content)
                    .map_err(|_| format!("{}: its content is not UTF-8", file.path)),
                Object::Other => return,
                Object::Missing(why) => Err(format!("{}: {why}", file.path)),
            };
            if let Ok(text) = &content {
                let ignores = ignores::read(&file.path, text);
                if !ignores.is_empty() {
                    comments.insert(file.path.clone(), ignores);
                }
            }
            if scanners.iter().any(|(_, s)| s.applies(&file.path))
                && content
                    .as_ref()
                    .is_ok_and(|text| text.as_bytes().starts_with(LFS_POINTER))
            {
                warnings.push(format!(
                    "{} is stored in Git LFS and git lfs is not set up here, so code rules read only its pointer",
                    check::terminal_safe(&file.path)
                ));
            }
            for (index, scanner) in scanners.iter().filter(|(_, s)| s.applies(&file.path)) {
                match &content {
                    Ok(text) => found
                        .entry(*index)
                        .or_default()
                        .extend(scanner.scan(&file.path, text)),
                    Err(why) => {
                        outcomes
                            .entry(*index)
                            .or_insert_with(|| Outcome::CouldNotRun(why.clone()));
                    }
                }
            }
        });
        if let Err(error) = read {
            for (index, _) in &scanners {
                outcomes.insert(*index, Outcome::CouldNotRun(format!("{error:#}")));
            }
        }
        for (index, findings) in found {
            if !findings.is_empty() {
                outcomes.entry(index).or_insert(Outcome::Fired(findings));
            }
        }
        (outcomes, comments)
    }

    /// Hands over each file's content as a checkout would hold it, line endings aside.
    fn read(&self, files: &[&File], mut each: impl FnMut(&File, Object)) -> Result<()> {
        let filtered = self.filtered(files)?;
        let (smudged, raw): (Vec<&File>, Vec<&File>) = files
            .iter()
            .partition(|file| filtered.contains(&file.path) && file.mode != SYMLINK_MODE);
        let mut names = Vec::new();
        for file in &raw {
            names.push(if file.mode != SYMLINK_MODE {
                file.oid.clone()
            } else if file.path.contains('\n') {
                bail!("the symlink {:?} has a line break in its name", file.path);
            } else {
                format!("{}:{}", self.commit, file.path)
            });
        }
        read_objects(self.vars, self.repo, &names, |index, object| {
            each(raw[index], object);
            Ok(())
        })?;
        for file in smudged {
            let object = format!("{}:{}", self.commit, file.path);
            let output =
                sources::git_command(self.vars, self.repo, &["cat-file", "--filters", &object])
                    .env(ATTR_SOURCE, &self.commit)
                    .output()
                    .context("running git cat-file --filters")?;
            each(
                file,
                if output.status.success() {
                    Object::Blob(output.stdout)
                } else {
                    let said = String::from_utf8_lossy(&output.stderr);
                    Object::Missing(format!("its git filter failed: {}", said.trim()))
                },
            );
        }
        Ok(())
    }

    /// The files a filter such as Git LFS or git-crypt stores in another form.
    fn filtered(&self, files: &[&File]) -> Result<BTreeSet<String>> {
        if files.is_empty() {
            return Ok(BTreeSet::new());
        }
        let mut names = tempfile::tempfile().context("creating a temporary file")?;
        for file in files {
            write!(names, "{}\0", file.path)?;
        }
        names.seek(SeekFrom::Start(0))?;
        let output = sources::git_command(
            self.vars,
            self.repo,
            &["check-attr", "-z", "--stdin", "filter"],
        )
        .env(ATTR_SOURCE, &self.commit)
        .stdin(Stdio::from(names))
        .output()
        .context("running git check-attr")?;
        if !output.status.success() {
            bail!(
                "git check-attr: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        let text = String::from_utf8_lossy(&output.stdout);
        let fields: Vec<&str> = text.split('\0').collect();
        Ok(fields
            .as_chunks::<3>()
            .0
            .iter()
            .filter(|[_, _, value]| !["unspecified", "unset", "set"].contains(value))
            .map(|[path, _, _]| (*path).to_owned())
            .collect())
    }

    fn run_program(&self, resolved: &Resolved, command: &[String]) -> Outcome {
        let rule = &resolved.rule;
        let run = |files: &[String], cwd: &Path| {
            native::run_scoped(
                command,
                rule.files.as_deref(),
                &rule.fired_exit_codes,
                rule.fired_output_contains.as_deref(),
                files,
                cwd,
            )
        };
        let files: Vec<String> = self.files.iter().map(|file| file.path.clone()).collect();
        if !native::has_work(command, rule.files.as_deref(), &files) {
            return run(&[], self.repo);
        }
        let place = self
            .place
            .get_or_init(|| self.find_place().map_err(|error| format!("{error:#}")));
        match place {
            Err(why) => Outcome::CouldNotRun(why.clone()),
            Ok(Place::Folder) => run(&check::existing_files(self.repo, &files), self.repo),
            Ok(Place::Checkout(checkout)) => {
                let files = check::existing_files(&checkout.path, &files);
                match run(&files, &checkout.path) {
                    Outcome::Clean => Outcome::Clean,
                    Outcome::Fired(findings) => Outcome::Fired(
                        findings
                            .into_iter()
                            .map(|finding| Finding {
                                message: checkout.relative(&finding.message),
                                ..finding
                            })
                            .collect(),
                    ),
                    Outcome::CouldNotRun(why) => Outcome::CouldNotRun(format!(
                        "{} (it ran in a checkout of {}, which has none of your uncommitted files; with everything committed or stashed and that commit checked out, it runs in your folder)",
                        checkout.relative(&why),
                        short(&self.commit)
                    )),
                }
            }
        }
    }

    fn find_place(&self) -> Result<Place> {
        if self.folder_is_commit()? {
            return Ok(Place::Folder);
        }
        Checkout::new(self.vars, self.repo, &self.commit)
            .map(Place::Checkout)
            .with_context(|| format!("no checkout of {}", short(&self.commit)))
    }

    /// Whether the working tree holds the commit, no other change and no untracked file.
    fn folder_is_commit(&self) -> Result<bool> {
        if git(self.vars, self.repo, &["rev-parse", "HEAD"])
            .ok()
            .as_ref()
            != Some(&self.commit)
        {
            return Ok(false);
        }
        let status = git_bytes(
            self.vars,
            self.repo,
            &[
                "--no-optional-locks",
                "status",
                "--porcelain",
                "-z",
                "--untracked-files=normal",
                "--ignore-submodules=none",
            ],
        )?;
        // An untracked rule set is the machine's own; it holds no code under review.
        let ours = format!("?? {PROJECT_DIR}");
        if records(&status).any(|line| !line.starts_with(ours.as_bytes())) {
            return Ok(false);
        }
        // Files marked skip-worktree or assume-unchanged differ without a word from `git status`.
        let marked = git_bytes(self.vars, self.repo, &["ls-files", "-v", "-z"])?;
        let hidden = records(&marked).any(|line| line[0] == b'S' || line[0].is_ascii_lowercase());
        Ok(!hidden)
    }

    fn checkout_note(&self) -> Option<String> {
        let Some(Ok(Place::Checkout(checkout))) = self.place.get() else {
            return None;
        };
        let submodules = if checkout.path.join(".gitmodules").is_file() {
            "; submodules are empty there"
        } else {
            ""
        };
        Some(format!(
            "native rules ran in a checkout of {}, because your folder holds something else (another commit, or uncommitted or untracked files); a package installed from your folder is still read as it is there{submodules}",
            short(&self.commit)
        ))
    }
}

impl Checkout {
    fn new(vars: &BTreeMap<String, String>, repo: &Path, commit: &str) -> Result<Self> {
        let dir = tempfile::tempdir().context("creating a temporary directory")?;
        let no_hooks = dir.path().join("no-hooks");
        fs::create_dir(&no_hooks).context("creating a directory")?;
        let path = dunce::canonicalize(dir.path())
            .context("resolving the temporary directory")?
            .join(repo.file_name().unwrap_or("checkout".as_ref()));
        let hooks = format!("core.hooksPath={}", no_hooks.display());
        let mut command = sources::git_command(
            vars,
            repo,
            &[
                "-c",
                &hooks,
                "-c",
                "core.sparseCheckout=false",
                "-c",
                "core.fsmonitor=false",
                "worktree",
                "add",
                "--quiet",
                "--detach",
            ],
        );
        for name in GIT_LOCATION {
            command.env_remove(name);
        }
        let output = command
            .arg(&path)
            .arg(commit)
            .output()
            .context("running git worktree add")?;
        let checkout = Checkout {
            repo: repo.to_owned(),
            path,
            _dir: dir,
        };
        if !output.status.success() {
            bail!(
                "git worktree add: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        checkout.link_ignored(vars)?;
        Ok(checkout)
    }

    /// Links what git ignores, such as `node_modules` and `.venv`, and what the
    /// commit lacks of `.oncebitten/`, so a program finds what it finds in a clean folder.
    fn link_ignored(&self, vars: &BTreeMap<String, String>) -> Result<()> {
        let list = |more: &[&str]| {
            let args = [
                "ls-files",
                "-z",
                "--others",
                "--exclude-standard",
                "--directory",
            ];
            git_bytes(vars, &self.repo, &[&args, more].concat())
        };
        // A branch older than the rules is judged by the folder's, whose programs live there.
        let project = self.path.join(PROJECT_DIR.trim_end_matches('/'));
        let own = self.repo.join(PROJECT_DIR.trim_end_matches('/'));
        if own.is_dir() && project.symlink_metadata().is_err() {
            symlink(&own, &project).with_context(|| format!("linking {}", own.display()))?;
        }
        for listed in [list(&["--ignored"])?, list(&["--", PROJECT_DIR])?] {
            let names = records(&listed).filter_map(|name| std::str::from_utf8(name).ok());
            for name in names {
                let name = name.trim_end_matches('/');
                let link = self.path.join(name);
                if link.symlink_metadata().is_ok() {
                    continue;
                }
                let Some(parent) = link.parent() else {
                    continue;
                };
                // The commit may hold a link out of the checkout where the folder holds a directory.
                let held = parent
                    .ancestors()
                    .find(|dir| dir.symlink_metadata().is_ok());
                if !held
                    .and_then(|dir| dunce::canonicalize(dir).ok())
                    .is_some_and(|real| real.starts_with(&self.path))
                {
                    continue;
                }
                if name.starts_with(PROJECT_DIR) {
                    fs::create_dir_all(parent)
                        .with_context(|| format!("creating {}", parent.display()))?;
                }
                if !parent.is_dir() {
                    continue;
                }
                let target = self.repo.join(name);
                symlink(&target, &link).with_context(|| format!("linking {}", target.display()))?;
            }
        }
        Ok(())
    }

    /// `text` with the paths under the checkout made repo-relative.
    fn relative(&self, text: &str) -> String {
        let root = self.path.display().to_string();
        text.replace(&format!("{root}{}", std::path::MAIN_SEPARATOR), "")
    }
}

impl Drop for Checkout {
    fn drop(&mut self) {
        let mut command = sources::git_command(
            &BTreeMap::new(),
            &self.repo,
            &["worktree", "remove", "--force"],
        );
        for name in GIT_LOCATION {
            command.env_remove(name);
        }
        // The temporary directory goes either way; git drops a stale record on its own later.
        let _ = command.arg(&self.path).output();
    }
}

/// Reads each named object, in order, from one `git cat-file --batch`.
pub fn read_objects(
    vars: &BTreeMap<String, String>,
    repo: &Path,
    names: &[String],
    mut each: impl FnMut(usize, Object) -> Result<()>,
) -> Result<()> {
    if names.is_empty() {
        return Ok(());
    }
    let mut input = tempfile::tempfile().context("creating a temporary file")?;
    input.write_all(names.join("\n").as_bytes())?;
    input.write_all(b"\n")?;
    input.seek(SeekFrom::Start(0))?;
    let mut said = tempfile::tempfile().context("creating a temporary file")?;
    let args = ["cat-file", "--batch", "--follow-symlinks"];
    let mut child = sources::git_command(vars, repo, &args)
        .stdin(Stdio::from(input))
        .stdout(Stdio::piped())
        .stderr(Stdio::from(said.try_clone()?))
        .spawn()
        .context("running git cat-file --batch")?;
    let mut output = BufReader::new(child.stdout.take().context("git cat-file has no output")?);
    let read = names.iter().enumerate().try_for_each(|(index, name)| {
        let object = read_object(&mut output).with_context(|| format!("reading {name}"))?;
        each(index, object)
    });
    drop(output);
    let status = child.wait().context("waiting for git cat-file")?;
    if read.is_err() && !status.success() {
        let mut text = String::new();
        said.seek(SeekFrom::Start(0))?;
        said.read_to_string(&mut text)?;
        if !text.trim().is_empty() {
            bail!("git cat-file --batch: {}", text.trim());
        }
    }
    read
}

fn read_object(output: &mut impl BufRead) -> Result<Object> {
    let mut header = Vec::new();
    output.read_until(b'\n', &mut header)?;
    if header.pop() != Some(b'\n') {
        bail!("git cat-file ended early");
    }
    let header = String::from_utf8_lossy(&header).into_owned();
    if header.ends_with(" missing") {
        return Ok(Object::Missing("git has no content for it".to_owned()));
    }
    let size: usize = header
        .rsplit_once(' ')
        .and_then(|(_, size)| size.parse().ok())
        .ok_or_else(|| anyhow!("unexpected git cat-file line `{header}`"))?;
    let mut body = vec![0; size + 1];
    output.read_exact(&mut body)?;
    body.pop();
    let mut words = header.split(' ');
    let first = words.next().unwrap_or_default();
    Ok(
        if DEAD_LINKS.contains(&first) || words.next() != Some("blob") {
            Object::Other
        } else {
            Object::Blob(body)
        },
    )
}

/// Parses `git diff --raw -z`: `:<mode> <mode> <oid> <oid> <status>`, then the
/// path, or the old and the new path of a rename or a copy.
fn changed_files(raw: &[u8]) -> Result<Vec<File>> {
    let mut fields = raw.split(|byte| *byte == 0).filter(|f| !f.is_empty());
    let mut files = Vec::new();
    while let Some(head) = fields.next() {
        let head = String::from_utf8_lossy(head).into_owned();
        let words: Vec<&str> = head.split(' ').collect();
        let [_, mode, _, oid, status] = words[..] else {
            bail!("unexpected git diff line `{head}`");
        };
        if status.starts_with(['R', 'C']) {
            fields.next();
        }
        let path = fields.next().context("git diff names no path")?;
        files.push(file(path, mode, oid)?);
    }
    Ok(files)
}

/// Parses `git ls-tree -z`: `<mode> <type> <oid>\t<path>`.
fn all_files(raw: &[u8]) -> Result<Vec<File>> {
    records(raw)
        .map(|line| {
            let tab = line
                .iter()
                .position(|byte| *byte == b'\t')
                .context("git ls-tree names no path")?;
            let head = String::from_utf8_lossy(&line[..tab]).into_owned();
            let words: Vec<&str> = head.split(' ').collect();
            let [mode, _, oid] = words[..] else {
                bail!("unexpected git ls-tree line `{head}`");
            };
            file(&line[tab + 1..], mode, oid)
        })
        .collect()
}

fn file(path: &[u8], mode: &str, oid: &str) -> Result<File> {
    Ok(File {
        path: check::utf8_name(path)?,
        mode: mode.to_owned(),
        oid: oid.to_owned(),
    })
}

/// The non-empty records of git's `-z` output.
fn records(output: &[u8]) -> impl Iterator<Item = &[u8]> {
    output
        .split(|byte| *byte == 0)
        .filter(|record| !record.is_empty())
}

pub fn short(commit: &str) -> &str {
    commit.get(..SHORT).unwrap_or(commit)
}

#[cfg(unix)]
fn symlink(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

#[cfg(windows)]
fn symlink(target: &Path, link: &Path) -> std::io::Result<()> {
    if target.is_dir() {
        std::os::windows::fs::symlink_dir(target, link)
    } else {
        std::os::windows::fs::symlink_file(target, link)
    }
}
