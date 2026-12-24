//! `oncebitten corrections`: corrections mined from commit history, with no
//! model call. A hunk that rewrites lines an earlier commit added pairs the
//! introducing commit with the correcting one; git blame finds the pair.
//!
//! Three kinds come out: `commit-correction` (inside a branch, or a `fix:`
//! or revert on the main line), `embedded-fix` (a fix inside a feat or chore
//! commit, found from body cues or fresh-code churn) and `refactor-pattern`
//! (renames, extractions and rewrites, clustered by their normalised shape).
//! See docs/corrections.md.

pub mod cli;
pub mod git;
pub mod learn;
pub mod shape;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::LazyLock;

use anyhow::{bail, Context, Result};
use globset::{Glob, GlobSet, GlobSetBuilder};
use regex::Regex;

use crate::config::Corrections as Settings;
use git::{Commit, Hunk};
use shape::Edit;

pub const COMMIT_CORRECTION: &str = "commit-correction";
pub const EMBEDDED_FIX: &str = "embedded-fix";
pub const REFACTOR_PATTERN: &str = "refactor-pattern";
const DAY_SECS: i64 = 86_400;
/// Larger rewrites have unique shapes; they never recur, so they are skipped.
const MAX_PATTERN_LINES: usize = 8;
const FIXUP_PREFIXES: [(&str, &str); 3] = [
    ("fixup! ", "fixup"),
    ("squash! ", "squash"),
    ("amend! ", "amend"),
];

static FIX_SUBJECT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:fix(?:\([^)]*\))?!?:|fix(?:es|ed)?\b)").expect("fix regex compiles")
});
static REVERT_SUBJECT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)^(?:revert "|revert(?:\([^)]*\))?!?:)"#).expect("revert regex compiles")
});
static REFACTOR_SUBJECT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^refactor(?:\([^)]*\))?!?:").expect("refactor regex compiles")
});
static FIXES_TRAILER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?im)^fixes:\s*\S").expect("trailer regex compiles"));
static ISSUE_REF: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(?:fix(?:e[sd])?|close[sd]?|resolve[sd]?)\s*:?\s+#(\d+)")
        .expect("issue regex compiles")
});
static TEST_PATH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)(?:^|/)(?:tests?|spec|__tests__)/|[._-](?:test|spec)\.[a-z]+$|(?:^|/)test_[^/]*$",
    )
    .expect("test path regex compiles")
});
static PROSE_PATH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\.(?:md|mdx|rst|txt|adoc)$|(?:^|/)(?:LICENSE|CHANGELOG)[^/]*$")
        .expect("prose path regex compiles")
});
static TEST_MARK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"#\[test\]|#\[tokio::test\]|\bdef test_|\b(?:it|test)\(")
        .expect("test mark compiles")
});

/// Which commits to read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Scope {
    /// The commits of one pull request, read through `gh`.
    Pr(u64),
    /// A branch's own commits, `<base>..<head>`: unpushed work.
    Range(String),
    /// The main line, first parent only: each commit is one merged change.
    History(String),
}

impl Scope {
    fn is_series(&self) -> bool {
        !matches!(self, Scope::History(_))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Correction,
    EmbeddedFix,
    RefactorPattern,
}

impl Kind {
    pub fn signal(self) -> &'static str {
        match self {
            Kind::Correction => COMMIT_CORRECTION,
            Kind::EmbeddedFix => EMBEDDED_FIX,
            Kind::RefactorPattern => REFACTOR_PATTERN,
        }
    }
}

/// One hunk of `commit` that rewrote lines `introduced` added: the pair
/// (introducing commit, correcting commit) and the before/after snippet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub kind: Kind,
    pub edit: Edit,
    pub commit: Commit,
    /// Why the commit counts: `fixup`, `revert`, `lexicon:<phrase>`, `fix`,
    /// `overlap`, `churn`, `body:<phrase>`, `bug:#<n>`, `refactor`...
    pub why: Vec<String>,
    pub introduced: String,
    pub path: String,
    /// The introducing commit's lines this hunk removed.
    pub before: Vec<String>,
    /// The lines this hunk added in their place.
    pub after: Vec<String>,
    /// The commit also changed a test of `path`.
    pub tested: bool,
    /// Calls `before` made that no line the commit added makes, when the
    /// hunk replaced its lines: the API the commit moved away from.
    pub replaced: Vec<String>,
}

/// A branch commit marked as a correction (`fixup!`, a revert, a lexicon
/// subject) and the earlier branch commit it names, if any.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Marked {
    pub commit: Commit,
    pub why: Vec<String>,
    pub target: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Scan {
    pub commits: usize,
    pub found: Vec<Found>,
    pub marked: Vec<Marked>,
    /// Hunk pairs that rewrote lines of an eligible earlier commit, before
    /// any classification.
    pub candidates: usize,
    /// Hunk pairs left out, by reason: `move`, `format`, `ignored`, `extend`,
    /// `literal`, `prose`, `large`, `embedded-not-code`, `embedded-off`.
    pub dropped: BTreeMap<&'static str, usize>,
    /// The newest commit read, the cursor a history run stores.
    pub head: Option<String>,
}

impl Scan {
    pub fn count(&self, kind: Kind) -> usize {
        self.found.iter().filter(|f| f.kind == kind).count()
    }
}

/// What `scan` needs besides the repo: the settings and a lookup of whether
/// issue `#n` carries a bug label (false when it cannot tell).
pub struct ScanContext<'a> {
    pub settings: &'a Settings,
    pub is_bug: &'a dyn Fn(u64) -> bool,
}

/// The commits of `scope`, oldest first. A pull request's commits come from
/// `gh api` (GitHub keeps them after a squash merge); missing ones are
/// fetched from `refs/pull/<n>/head`.
pub fn commits(repo: &Path, scope: &Scope, history_from: Option<&str>) -> Result<Vec<Commit>> {
    match scope {
        Scope::Pr(pr) => {
            let shas = pr_commit_shas(repo, *pr)?;
            if shas.iter().any(|sha| !git::has_commit(repo, sha)) {
                git::run(
                    repo,
                    &["fetch", "-q", "origin", &format!("refs/pull/{pr}/head")],
                )
                .with_context(|| format!("fetching the commits of pull request #{pr}"))?;
            }
            git::show(repo, &shas)
        }
        Scope::Range(range) => {
            if !range.contains("..") {
                bail!("--range takes <base>..<head>, got `{range}`");
            }
            git::log(repo, range, false)
        }
        Scope::History(range) => {
            let range = match history_from {
                Some(from) if !range.contains("..") => format!("{from}..{range}"),
                _ => range.clone(),
            };
            git::log(repo, &range, true)
        }
    }
}

fn pr_commit_shas(repo: &Path, pr: u64) -> Result<Vec<String>> {
    let output = std::process::Command::new("gh")
        .args([
            "api",
            "--paginate",
            &format!("repos/{{owner}}/{{repo}}/pulls/{pr}/commits"),
            "--jq",
            ".[].sha",
        ])
        .current_dir(repo)
        .output()
        .context("running gh api (reading pull request commits needs GitHub's `gh`)")?;
    if !output.status.success() {
        bail!(
            "gh api pulls/{pr}/commits failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&output.stdout)
        .split_whitespace()
        .map(str::to_owned)
        .collect())
}

/// Whether a commit subject or pull request title says it is a fix.
pub fn is_fix_subject(subject: &str) -> bool {
    FIX_SUBJECT.is_match(subject.trim())
}

/// Finds every correction in `commits`. Merge commits and root commits are
/// skipped: their diffs belong to other commits.
pub fn scan(repo: &Path, scope: &Scope, commits: &[Commit], ctx: &ScanContext) -> Result<Scan> {
    let ignored = globs(&ctx.settings.ignore)?;
    let lexicon = phrases(&ctx.settings.lexicon)?;
    let body_lexicon = phrases(&ctx.settings.embedded_phrases)?;
    let series: BTreeSet<&str> = commits.iter().map(|c| c.sha.as_str()).collect();
    let mut out = Scan {
        commits: commits.len(),
        head: commits.last().map(|c| c.sha.clone()),
        ..Scan::default()
    };
    for commit in commits.iter().filter(|c| c.parents.len() == 1) {
        let hunks = git::hunks(repo, commit)?;
        let markers = if scope.is_series() {
            series_markers(commit, &lexicon)
        } else {
            history_markers(commit)
        };
        let cues = if scope.is_series() || !markers.is_empty() {
            Vec::new()
        } else {
            cues(commit, &body_lexicon, ctx.is_bug)
        };
        let found_before = out.found.len();
        scan_commit(
            repo,
            scope,
            commit,
            &hunks,
            &markers,
            &cues,
            &series,
            &ignored,
            ctx.settings,
            &mut out,
        )?;
        let marked = scope.is_series()
            && markers.iter().any(|m| m != "fix")
            && out.found[found_before..]
                .iter()
                .all(|f| f.kind != Kind::Correction);
        if marked {
            out.marked.push(Marked {
                commit: commit.clone(),
                why: markers.clone(),
                target: fixup_target(commit, commits),
            });
        }
    }
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
fn scan_commit(
    repo: &Path,
    scope: &Scope,
    commit: &Commit,
    hunks: &[Hunk],
    markers: &[String],
    cues: &[String],
    series: &BTreeSet<&str>,
    ignored: &GlobSet,
    settings: &Settings,
    out: &mut Scan,
) -> Result<()> {
    let parent = &commit.parents[0];
    let all_removed: Vec<String> = hunks.iter().flat_map(|h| h.removed.clone()).collect();
    let commit_removed = shape::tokens(&all_removed);
    let all_added: Vec<String> = hunks.iter().flat_map(|h| h.added.clone()).collect();
    let commit_added = shape::tokens(&all_added);
    let refactor = REFACTOR_SUBJECT.is_match(&commit.subject);
    let is_fix = !markers.is_empty();
    for (index, hunk) in hunks.iter().enumerate() {
        let (Some(old_path), false) = (&hunk.old_path, hunk.removed.is_empty()) else {
            continue;
        };
        let path = hunk.path.clone().unwrap_or_else(|| old_path.clone());
        let (blamed, times) =
            git::blame(repo, parent, old_path, hunk.old_start, hunk.removed.len())?;
        let mut groups: BTreeMap<&str, Vec<String>> = BTreeMap::new();
        for (line, sha) in hunk.removed.iter().zip(&blamed) {
            if line.chars().any(char::is_alphanumeric) {
                groups.entry(sha.as_str()).or_default().push(line.clone());
            }
        }
        let elsewhere: Vec<String> = hunks
            .iter()
            .enumerate()
            .filter(|(other, _)| *other != index)
            .flat_map(|(_, h)| h.added.clone())
            .collect();
        for (introduced, before) in groups {
            let eligible = if scope.is_series() {
                series.contains(introduced)
            } else {
                introduced != commit.sha
            };
            if !eligible {
                continue;
            }
            out.candidates += 1;
            if ignored.is_match(&path) || ignored.is_match(old_path) {
                *out.dropped.entry("ignored").or_default() += 1;
                continue;
            }
            let edit = shape::classify(
                &before,
                &hunk.added,
                &elsewhere,
                &commit_removed,
                &commit_added,
            );
            if edit.is_noise() {
                *out.dropped.entry(edit.as_str()).or_default() += 1;
                continue;
            }
            let tested = tests_touched(hunks, &path);
            let mut why: Vec<String> = markers.to_vec();
            // In a fix commit, code moved into another hunk is usually the fix itself.
            let structural = edit == Edit::Rename || (edit == Edit::Extract && !is_fix);
            let kind = if refactor && !tested {
                why.push("refactor".into());
                Kind::RefactorPattern
            } else if structural {
                Kind::RefactorPattern
            } else if scope.is_series() {
                if why.is_empty() {
                    why.push("overlap".into());
                }
                Kind::Correction
            } else if is_fix {
                Kind::Correction
            } else {
                let fresh = fresh(repo, commit, introduced, &times, settings)?;
                if refactor || !cues.is_empty() || fresh {
                    if !settings.embedded {
                        *out.dropped.entry("embedded-off").or_default() += 1;
                        continue;
                    }
                    why.extend(cues.iter().cloned());
                    if fresh {
                        why.push("churn".into());
                    }
                    if refactor {
                        why.push("refactor+test".into());
                    }
                    Kind::EmbeddedFix
                } else {
                    Kind::RefactorPattern
                }
            };
            let drop = match kind {
                Kind::Correction => None,
                _ if edit == Edit::Extend => Some("extend"),
                _ if !before.is_empty() && {
                    let (b, a) = shape::normalise(&before, &hunk.added);
                    b == a
                } =>
                {
                    Some("literal")
                }
                Kind::EmbeddedFix if TEST_PATH.is_match(&path) || PROSE_PATH.is_match(&path) => {
                    Some("embedded-not-code")
                }
                Kind::RefactorPattern if PROSE_PATH.is_match(&path) => Some("prose"),
                Kind::RefactorPattern
                    if before.len() > MAX_PATTERN_LINES || hunk.added.len() > MAX_PATTERN_LINES =>
                {
                    Some("large")
                }
                _ => None,
            };
            if let Some(reason) = drop {
                *out.dropped.entry(reason).or_default() += 1;
                continue;
            }
            let replaced = if hunk.added.is_empty() {
                Vec::new()
            } else {
                shape::dropped_calls(&before, &all_added, &all_removed)
                    .into_iter()
                    .filter(|code| !git::defines(repo, parent, code))
                    .collect()
            };
            out.found.push(Found {
                kind,
                edit,
                commit: commit.clone(),
                why,
                introduced: introduced.to_owned(),
                path: path.clone(),
                before,
                replaced,
                after: hunk.added.clone(),
                tested,
            });
        }
    }
    Ok(())
}

/// Whether `introduced` lies within the churn window before `commit`.
fn fresh(
    repo: &Path,
    commit: &Commit,
    introduced: &str,
    times: &BTreeMap<String, i64>,
    settings: &Settings,
) -> Result<bool> {
    let Some(&time) = times.get(introduced) else {
        return Ok(false);
    };
    if commit.time - time > i64::from(settings.churn_days) * DAY_SECS {
        return Ok(false);
    }
    Ok(git::distance(repo, introduced, &commit.sha)? <= u64::from(settings.churn_commits))
}

fn series_markers(commit: &Commit, lexicon: &[(String, Regex)]) -> Vec<String> {
    let mut out = Vec::new();
    for (prefix, name) in FIXUP_PREFIXES {
        if commit.subject.starts_with(prefix) {
            out.push(name.to_owned());
        }
    }
    out.extend(history_markers(commit));
    for (phrase, regex) in lexicon {
        if regex.is_match(&commit.subject) {
            out.push(format!("lexicon:{phrase}"));
        }
    }
    out
}

/// `fix` for a fix subject, `revert` for a revert: the commits a history
/// run reads as corrections.
fn history_markers(commit: &Commit) -> Vec<String> {
    let mut out = Vec::new();
    if REVERT_SUBJECT.is_match(&commit.subject) {
        out.push("revert".to_owned());
    } else if FIX_SUBJECT.is_match(&commit.subject) {
        out.push("fix".to_owned());
    }
    out
}

/// Body cues that a non-fix commit also fixes something.
fn cues(
    commit: &Commit,
    body_lexicon: &[(String, Regex)],
    is_bug: &dyn Fn(u64) -> bool,
) -> Vec<String> {
    let mut out = Vec::new();
    if FIXES_TRAILER.is_match(&commit.body) {
        out.push("trailer:Fixes".to_owned());
    }
    for caps in ISSUE_REF.captures_iter(&commit.body) {
        if let Ok(n) = caps[1].parse::<u64>() {
            if is_bug(n) {
                out.push(format!("bug:#{n}"));
            }
        }
    }
    for (phrase, regex) in body_lexicon {
        if regex.is_match(&commit.body) {
            out.push(format!("body:{phrase}"));
        }
    }
    out
}

/// The earlier branch commit a `fixup!`, `squash!` or `amend!` subject names.
fn fixup_target(commit: &Commit, commits: &[Commit]) -> Option<String> {
    let mut subject = commit.subject.as_str();
    while let Some(rest) = FIXUP_PREFIXES
        .iter()
        .find_map(|(prefix, _)| subject.strip_prefix(prefix))
    {
        subject = rest;
    }
    if subject == commit.subject {
        return None;
    }
    commits
        .iter()
        .take_while(|c| c.sha != commit.sha)
        .filter(|c| c.subject == subject)
        .last()
        .map(|c| c.sha.clone())
}

/// Whether one of the commit's hunks touches a test of `path`: a test file
/// naming the file's stem, or test code added to the file itself.
fn tests_touched(hunks: &[Hunk], path: &str) -> bool {
    let stem = Path::new(path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    hunks.iter().any(|hunk| {
        let Some(other) = hunk.path.as_deref() else {
            return false;
        };
        if other == path {
            return hunk.added.iter().any(|l| TEST_MARK.is_match(l));
        }
        TEST_PATH.is_match(other)
            && stem.len() >= 3
            && (other.contains(stem) || hunk.added.iter().any(|l| l.contains(stem)))
    })
}

pub(crate) fn globs(patterns: &[String]) -> Result<GlobSet> {
    let mut builder = GlobSetBuilder::new();
    for pattern in patterns {
        builder.add(
            Glob::new(pattern).with_context(|| format!("corrections.ignore glob `{pattern}`"))?,
        );
    }
    Ok(builder.build()?)
}

fn phrases(list: &[String]) -> Result<Vec<(String, Regex)>> {
    list.iter()
        .map(|phrase| {
            let regex = Regex::new(&format!(r"(?i)\b{}\b", regex::escape(phrase.trim())))?;
            Ok((phrase.trim().to_owned(), regex))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn commit(subject: &str, body: &str) -> Commit {
        Commit {
            sha: "c".into(),
            parents: vec!["p".into()],
            time: 0,
            subject: subject.into(),
            body: body.into(),
        }
    }

    #[test]
    fn subjects_mark_fixes_reverts_and_fixups() {
        let lexicon = phrases(&["address review".to_owned()]).unwrap();
        assert_eq!(history_markers(&commit("fix(gate): x", "")), vec!["fix"]);
        assert_eq!(history_markers(&commit("Fixes the gate", "")), vec!["fix"]);
        assert!(history_markers(&commit("fixture: add x", "")).is_empty());
        assert_eq!(
            history_markers(&commit("Revert \"feat: x\"", "")),
            vec!["revert"]
        );
        assert_eq!(
            series_markers(&commit("fixup! feat: x", ""), &lexicon),
            vec!["fixup"]
        );
        assert_eq!(
            series_markers(&commit("chore: Address review notes", ""), &lexicon),
            vec!["lexicon:address review"]
        );
    }

    #[test]
    fn body_cues_need_a_bug_label_for_issue_refs() {
        let lexicon = phrases(&["regression".to_owned()]).unwrap();
        let is_bug = |n: u64| n == 7;
        let found = cues(
            &commit(
                "feat: x",
                "Closes #7. Fixes #8.\nThis was a regression.\n\nFixes: abc123",
            ),
            &lexicon,
            &is_bug,
        );
        assert_eq!(found, vec!["trailer:Fixes", "bug:#7", "body:regression"]);
    }

    #[test]
    fn test_files_naming_the_corrected_file_count() {
        let hunk = |path: &str, added: &str| Hunk {
            old_path: Some(path.into()),
            path: Some(path.into()),
            old_start: 1,
            removed: vec![],
            added: vec![added.into()],
        };
        assert!(tests_touched(&[hunk("tests/gate.rs", "x")], "src/gate.rs"));
        assert!(tests_touched(
            &[hunk("src/gate.rs", "#[test]")],
            "src/gate.rs"
        ));
        assert!(!tests_touched(
            &[hunk("tests/store.rs", "x")],
            "src/gate.rs"
        ));
    }
}
