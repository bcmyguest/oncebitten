//! The git reads behind `corrections`: commit lists, `-U0` diffs and blame,
//! each an argument list run in the repo, never a shell string.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::Command;

use anyhow::{bail, Context, Result};

const FIELD: char = '\u{1f}';
const RECORD: char = '\u{1e}';
const LOG_FORMAT: &str = "--format=%H%x1f%P%x1f%ct%x1f%s%x1f%b%x1e";
const NULL_PATH: &str = "/dev/null";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Commit {
    pub sha: String,
    pub parents: Vec<String>,
    /// Committer time, unix seconds.
    pub time: i64,
    pub subject: String,
    pub body: String,
}

/// One `-U0` hunk: the lines it removed from `old_path` starting at
/// `old_start`, and the lines it added to `path`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hunk {
    pub old_path: Option<String>,
    pub path: Option<String>,
    pub old_start: u64,
    pub removed: Vec<String>,
    pub added: Vec<String>,
}

pub fn run(repo: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new("git")
        .args(["-c", "core.quotePath=false"])
        .args(args)
        .current_dir(repo)
        .output()
        .with_context(|| format!("running git {}", args.first().unwrap_or(&"")))?;
    if !output.status.success() {
        bail!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Whether `sha` names a commit in `repo`.
pub fn has_commit(repo: &Path, sha: &str) -> bool {
    run(repo, &["cat-file", "-e", &format!("{sha}^{{commit}}")]).is_ok()
}

pub fn rev_parse(repo: &Path, rev: &str) -> Result<String> {
    Ok(run(
        repo,
        &["rev-parse", "--verify", "-q", &format!("{rev}^{{commit}}")],
    )?
    .trim()
    .to_owned())
}

/// The commits of `range`, oldest first. `first_parent` follows only the
/// first parent, the line a squash-merging main branch is made of.
pub fn log(repo: &Path, range: &str, first_parent: bool) -> Result<Vec<Commit>> {
    let mut args = vec!["log", "--reverse", LOG_FORMAT];
    if first_parent {
        args.push("--first-parent");
    }
    args.extend([range, "--"]);
    Ok(parse_log(&run(repo, &args)?))
}

/// The named commits, in the given order.
pub fn show(repo: &Path, shas: &[String]) -> Result<Vec<Commit>> {
    if shas.is_empty() {
        return Ok(Vec::new());
    }
    let mut args = vec!["log", "--no-walk=unsorted", LOG_FORMAT];
    args.extend(shas.iter().map(String::as_str));
    args.push("--");
    Ok(parse_log(&run(repo, &args)?))
}

fn parse_log(text: &str) -> Vec<Commit> {
    text.split(RECORD)
        .filter_map(|record| {
            let mut fields = record.trim_start_matches('\n').splitn(5, FIELD);
            let sha = fields.next()?.trim().to_owned();
            if sha.is_empty() {
                return None;
            }
            Some(Commit {
                sha,
                parents: fields
                    .next()?
                    .split_whitespace()
                    .map(str::to_owned)
                    .collect(),
                time: fields.next()?.trim().parse().ok()?,
                subject: fields.next()?.to_owned(),
                body: fields.next().unwrap_or("").trim().to_owned(),
            })
        })
        .collect()
}

/// The `-U0` hunks of `commit` against its first parent. Whitespace-only and
/// blank-line changes are left out, and renames are followed.
pub fn hunks(repo: &Path, commit: &Commit) -> Result<Vec<Hunk>> {
    let Some(parent) = commit.parents.first() else {
        return Ok(Vec::new());
    };
    let text = run(
        repo,
        &[
            "diff",
            "--no-color",
            "--no-ext-diff",
            "-U0",
            "-M",
            "-w",
            "--ignore-blank-lines",
            parent,
            &commit.sha,
            "--",
        ],
    )?;
    Ok(parse_diff(&text))
}

pub fn parse_diff(text: &str) -> Vec<Hunk> {
    let mut out: Vec<Hunk> = Vec::new();
    let (mut old_path, mut path) = (None, None);
    let mut current: Option<Hunk> = None;
    for line in text.lines() {
        if line.starts_with("diff --git ") {
            out.extend(current.take());
            (old_path, path) = (None, None);
        } else if let Some(rest) = line.strip_prefix("--- ") {
            old_path = diff_path(rest, "a/");
        } else if let Some(rest) = line.strip_prefix("+++ ") {
            path = diff_path(rest, "b/");
        } else if line.starts_with("@@") {
            out.extend(current.take());
            current = Some(Hunk {
                old_path: old_path.clone(),
                path: path.clone(),
                old_start: old_start(line).unwrap_or(0),
                removed: Vec::new(),
                added: Vec::new(),
            });
        } else if let Some(hunk) = current.as_mut() {
            if let Some(text) = line.strip_prefix('-') {
                hunk.removed.push(text.to_owned());
            } else if let Some(text) = line.strip_prefix('+') {
                hunk.added.push(text.to_owned());
            }
        }
    }
    out.extend(current);
    out
}

fn diff_path(rest: &str, prefix: &str) -> Option<String> {
    let rest = rest.trim_end();
    if rest == NULL_PATH {
        return None;
    }
    Some(rest.strip_prefix(prefix).unwrap_or(rest).to_owned())
}

fn old_start(header: &str) -> Option<u64> {
    let old = header.split_whitespace().nth(1)?.strip_prefix('-')?;
    old.split(',').next()?.parse().ok()
}

/// The commit that last touched each of lines `start..start+count` of `path`
/// at `rev`, ignoring whitespace and following lines moved within the file,
/// with each such commit's committer time (unix seconds).
pub fn blame(
    repo: &Path,
    rev: &str,
    path: &str,
    start: u64,
    count: usize,
) -> Result<(Vec<String>, BTreeMap<String, i64>)> {
    let range = format!("{start},+{count}");
    let text = run(
        repo,
        &[
            "blame",
            "--porcelain",
            "-w",
            "-M",
            "-L",
            &range,
            rev,
            "--",
            path,
        ],
    )?;
    let mut lines = Vec::new();
    let mut times = BTreeMap::new();
    let mut current = String::new();
    for line in text.lines() {
        if line.starts_with('\t') {
            lines.push(current.clone());
        } else if let Some(time) = line.strip_prefix("committer-time ") {
            times.insert(current.clone(), time.trim().parse().unwrap_or(0));
        } else if let Some(sha) = line.split(' ').next() {
            if sha.len() == 40 && sha.chars().all(|c| c.is_ascii_hexdigit()) {
                current = sha.to_owned();
            }
        }
    }
    Ok((lines, times))
}

/// The paths `sha` changed against its first parent.
pub fn touched(repo: &Path, sha: &str) -> Result<Vec<String>> {
    Ok(run(
        repo,
        &[
            "diff-tree",
            "--no-commit-id",
            "--name-only",
            "-r",
            "-M",
            "--root",
            sha,
        ],
    )?
    .lines()
    .filter(|line| !line.is_empty())
    .map(str::to_owned)
    .collect())
}

/// The commits reachable from `HEAD` that changed `path`.
pub fn path_commits(repo: &Path, path: &str) -> Result<BTreeSet<String>> {
    Ok(run(repo, &["log", "--format=%H", "HEAD", "--", path])?
        .lines()
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect())
}

/// Whether the tree at `rev` defines the function `call` names
/// (`.name()`, `path::name()` or `name()`): the project's own code, which a
/// later commit reshaping is no API choice.
pub fn defines(repo: &Path, rev: &str, call: &str) -> bool {
    let name = call.trim_start_matches('.').trim_end_matches("()");
    let name = name.rsplit("::").next().unwrap_or(name);
    if name.ends_with('!') || name.is_empty() {
        return false;
    }
    if !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return false;
    }
    let pattern = format!("(^|[^A-Za-z0-9_])(fn|def|function)[[:space:]]+{name}([^A-Za-z0-9_]|$)");
    run(repo, &["grep", "-q", "-E", &pattern, rev, "--"]).is_ok()
}

/// Commits reachable from `to` and not from `from`.
pub fn distance(repo: &Path, from: &str, to: &str) -> Result<u64> {
    Ok(
        run(repo, &["rev-list", "--count", &format!("{from}..{to}")])?
            .trim()
            .parse()
            .unwrap_or(u64::MAX),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diffs_split_into_hunks_per_file() {
        let text = "diff --git a/x.rs b/y.rs\nsimilarity index 90%\nrename from x.rs\nrename to y.rs\n--- a/x.rs\n+++ b/y.rs\n@@ -3,2 +3 @@ fn a()\n-one\n-two\n+three\ndiff --git a/n.md b/n.md\nnew file mode 100644\n--- /dev/null\n+++ b/n.md\n@@ -0,0 +1 @@\n+hello\n";
        let hunks = parse_diff(text);
        assert_eq!(hunks.len(), 2);
        assert_eq!(hunks[0].old_path.as_deref(), Some("x.rs"));
        assert_eq!(hunks[0].path.as_deref(), Some("y.rs"));
        assert_eq!(hunks[0].old_start, 3);
        assert_eq!(hunks[0].removed, vec!["one", "two"]);
        assert_eq!(hunks[1].old_path, None);
        assert_eq!(hunks[1].added, vec!["hello"]);
    }
}
