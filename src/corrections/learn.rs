//! Themes from a scan, recorded as evidence and queued as proposals on the
//! path review comments use: co-change becomes a diff rule, a dropped call an
//! ast-grep rule with a self-check, anything else a judge draft that waits
//! for the step 16 precision gate.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::LazyLock;

use anyhow::Result;
use ast_grep_core::Language;
use ast_grep_language::SupportLang;
use globset::GlobSet;
use regex::Regex;

use super::shape::{self, Edit};
use super::{git, Found, Kind, Marked, Scan, Scope};
use crate::config::Inputs;
use crate::evidence::{self, Cluster};
use crate::forge::ReviewComment;
use crate::proof::Replayed;
use crate::proposals::{self, Recorded};
use crate::reviews::{self, Shape, Theme as ReviewTheme};
use crate::rule::Rule;
use crate::signal::Signal;
use crate::store::{hex_sha256, Capture, NewEvent, Store};
use crate::triage::verdict::{Answer, FixKind, Generality, Verdict as TriageVerdict};

/// The `events.host` of every commit-mined theme.
pub const HOST: &str = "commits";
const KEY_LEN: usize = 16;
const SHA_LEN: usize = 12;
const SHORT_SHA: usize = 7;
const MIN_TEXT_CHARS: usize = 12;
const MAX_SHAPE_CHARS: usize = 80;
const MAX_SNIPPET_CHARS: usize = 60;
const MAX_CALLS_PER_HUNK: usize = 2;
const MAX_CO_CHANGE_PATHS: usize = 3;
/// A correcting commit that touches more paths than this is a batch of
/// changes; pairing each corrected path with each other path is noise.
const MAX_CO_CHANGE_TOUCHED: usize = 4;

static CONVENTIONAL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[A-Za-z]+(?:\([^)]*\))?!?:\s*").expect("conventional regex compiles")
});

/// A squash merge's subject names its pull request: `feat: x (#12)`.
static SQUASH_PR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\(#(\d+)\)\s*$").expect("squash regex compiles"));

/// A stored summary's pull request suffix: `... PR #12`.
static SUMMARY_PR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r" PR #(\d+)$").expect("summary regex compiles"));

/// One theme: what the rule would say, its cluster key and the snippet
/// that shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Theme {
    pub kind: Kind,
    pub shape: Shape,
    pub text: String,
    pub key: String,
    /// The correcting commit.
    pub commit: String,
    pub introduced: Option<String>,
    pub path: Option<String>,
    pub before: Vec<String>,
    pub after: Vec<String>,
}

impl Theme {
    pub fn tool(&self) -> &'static str {
        match self.shape {
            Shape::CoChange { .. } => reviews::SHAPE_CO_CHANGE,
            Shape::Banned { .. } => reviews::SHAPE_BANNED,
            Shape::Judge => reviews::SHAPE_JUDGE,
        }
    }

    /// The stored summary: the theme, then where it came from and the first
    /// line on each side. Never more than the store's summary limit keeps.
    pub fn summary(&self) -> String {
        let short = |sha: &str| sha[..SHORT_SHA.min(sha.len())].to_owned();
        let mut out = self.text.clone();
        let origin = match &self.introduced {
            Some(intro) => format!("{}->{}", short(intro), short(&self.commit)),
            None => short(&self.commit),
        };
        out.push_str(&format!(" [{origin}"));
        if let Some(pair) = self.pair() {
            out.push_str(&format!(" {pair}"));
        } else if let Some(path) = &self.path {
            out.push_str(&format!(" {path}"));
        }
        out.push(']');
        out
    }

    /// The path with the first line on each side: the same text under two
    /// commits is one change replayed (a cherry-pick, a reopened pull
    /// request, its squash merge), not a second occurrence.
    fn pair(&self) -> Option<String> {
        let path = self.path.as_ref()?;
        let b = first_line(&self.before)?;
        Some(match first_line(&self.after) {
            Some(a) => format!("{path}: `{b}` => `{a}`"),
            None => format!("{path}: `{b}` removed"),
        })
    }
}

/// What `learn` did with one theme.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Learned {
    pub theme: Theme,
    pub cluster: String,
    pub sessions: usize,
    pub status: &'static str,
    pub queued: Option<std::result::Result<Recorded, String>>,
}

fn first_line(lines: &[String]) -> Option<String> {
    let line = lines.iter().map(|l| l.trim()).find(|l| !l.is_empty())?;
    Some(clip(line, MAX_SNIPPET_CHARS))
}

fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_owned()
    } else {
        format!("{}...", text.chars().take(max).collect::<String>())
    }
}

fn short_hash(text: &str) -> String {
    hex_sha256(text.as_bytes())[..KEY_LEN].to_owned()
}

/// The themes of a scan. `tracked` holds the repo's tracked paths: a
/// co-change theme names only paths that still exist.
pub fn themes(
    repo: &Path,
    scan: &Scan,
    tracked: &BTreeSet<String>,
    ignored: &GlobSet,
    min_co_change_percent: u8,
) -> Result<Vec<Theme>> {
    let mut out = Vec::new();
    for found in &scan.found {
        match found.kind {
            Kind::Correction | Kind::EmbeddedFix => out.extend(banned(found)),
            Kind::RefactorPattern => out.extend(pattern(found)),
        }
    }
    let mut touched_cache: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut touched = |sha: &str| -> Result<Vec<String>> {
        if let Some(paths) = touched_cache.get(sha) {
            return Ok(paths.clone());
        }
        let paths = git::touched(repo, sha)?;
        touched_cache.insert(sha.to_owned(), paths.clone());
        Ok(paths)
    };
    let mut by_commit: BTreeMap<&str, Vec<&Found>> = BTreeMap::new();
    let mut order = Vec::new();
    for found in scan.found.iter().filter(|f| f.kind == Kind::Correction) {
        if !by_commit.contains_key(found.commit.sha.as_str()) {
            order.push(found.commit.sha.as_str());
        }
        by_commit.entry(&found.commit.sha).or_default().push(found);
    }
    for sha in order {
        let finds = &by_commit[sha];
        let first = finds[0];
        let when: Vec<String> = unique(finds.iter().map(|f| f.path.clone()));
        let mut corrected: BTreeSet<String> = BTreeSet::new();
        for intro in unique(finds.iter().map(|f| f.introduced.clone())) {
            corrected.extend(touched(&intro)?);
        }
        out.extend(co_change(
            sha,
            &when,
            &corrected,
            &touched(sha)?,
            tracked,
            ignored,
        ));
        out.extend(judge(&first.commit.subject, &first.why, sha, Some(first)));
    }
    for marked in &scan.marked {
        out.extend(marked_themes(marked, &mut touched, tracked, ignored)?);
    }
    let mut history: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut commits = |path: &str| -> Result<BTreeSet<String>> {
        if let Some(shas) = history.get(path) {
            return Ok(shas.clone());
        }
        let shas = git::path_commits(repo, path)?;
        history.insert(path.to_owned(), shas.clone());
        Ok(shas)
    };
    let mut kept = Vec::with_capacity(out.len());
    for theme in out {
        if let Shape::CoChange { when, require } = &theme.shape {
            if !tracked.contains(when)
                || !co_changes_often(&commits(when)?, &commits(require)?, min_co_change_percent)
            {
                continue;
            }
        }
        kept.push(theme);
    }
    Ok(kept)
}

/// Whether `require` changed in at least `min_percent` of `when`'s commits.
fn co_changes_often(when: &BTreeSet<String>, require: &BTreeSet<String>, min_percent: u8) -> bool {
    let both = when.intersection(require).count();
    !when.is_empty() && both * 100 >= when.len() * usize::from(min_percent)
}

fn marked_themes(
    marked: &Marked,
    touched: &mut dyn FnMut(&str) -> Result<Vec<String>>,
    tracked: &BTreeSet<String>,
    ignored: &GlobSet,
) -> Result<Vec<Theme>> {
    let mut out = Vec::new();
    if let Some(target) = &marked.target {
        let when: Vec<String> = touched(target)?
            .into_iter()
            .filter(|p| !ignored.is_match(p))
            .collect();
        let corrected: BTreeSet<String> = when.iter().cloned().collect();
        out.extend(co_change(
            &marked.commit.sha,
            &when,
            &corrected,
            &touched(&marked.commit.sha)?,
            tracked,
            ignored,
        ));
    }
    out.extend(judge(
        &marked.commit.subject,
        &marked.why,
        &marked.commit.sha,
        None,
    ));
    Ok(out)
}

fn unique(items: impl Iterator<Item = String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for item in items {
        if !out.contains(&item) {
            out.push(item);
        }
    }
    out
}

fn base(found: &Found, shape: Shape, text: String, key: String) -> Theme {
    Theme {
        kind: found.kind,
        shape,
        text,
        key,
        commit: found.commit.sha.clone(),
        introduced: Some(found.introduced.clone()),
        path: Some(found.path.clone()),
        before: found.before.clone(),
        after: found.after.clone(),
    }
}

/// A call the correction replaced, in a language ast-grep parses. A pure
/// deletion names no replacement, so it yields none.
fn banned(found: &Found) -> Vec<Theme> {
    let Some(language) = SupportLang::from_path(&found.path) else {
        return Vec::new();
    };
    found
        .replaced
        .iter()
        .take(MAX_CALLS_PER_HUNK)
        .cloned()
        .map(|code| {
            let key = short_hash(&format!("banned\0{language}\0{code}"));
            let text = format!("Avoid `{code}`: a later commit replaced it.");
            base(found, Shape::Banned { language, code }, text, key)
        })
        .collect()
}

/// A refactor hunk keyed by its normalised before => after shape. A rename
/// keys on the old and new name; a dropped call drafts an ast-grep rule.
/// Prose, and edits that only change literals, have no shape to repeat.
fn pattern(found: &Found) -> Option<Theme> {
    if super::PROSE_PATH.is_match(&found.path) {
        return None;
    }
    let language = SupportLang::from_path(&found.path);
    if found.edit == Edit::Rename {
        if let Some((old, new)) = shape::renamed(&found.before, &found.after)
            .into_iter()
            .next()
        {
            let key = short_hash(&format!("rename\0{old}\0{new}"));
            let text = format!("Name `{old}` `{new}`: commits renamed it.");
            let shape = match language {
                Some(language) => Shape::Banned {
                    language,
                    code: old.clone(),
                },
                None => Shape::Judge,
            };
            return Some(base(found, shape, text, key));
        }
    }
    let (before, after) = shape::normalise(&found.before, &found.after);
    if before == after {
        return None;
    }
    let key = short_hash(&format!("rewrite\0{before}\0{after}"));
    let text = if after.is_empty() {
        format!("Remove `{}`.", clip(&before, MAX_SHAPE_CHARS))
    } else {
        format!(
            "Rewrite `{}` as `{}`.",
            clip(&before, MAX_SHAPE_CHARS),
            clip(&after, MAX_SHAPE_CHARS)
        )
    };
    let shape = match (language, found.replaced.first()) {
        (Some(language), Some(code)) => Shape::Banned {
            language,
            code: code.clone(),
        },
        _ => Shape::Judge,
    };
    Some(base(found, shape, text, key))
}

/// "Changing a corrected path needs this path too": paths the correcting
/// commit changed that the corrected commits never touched.
fn co_change(
    commit: &str,
    when: &[String],
    corrected: &BTreeSet<String>,
    touched: &[String],
    tracked: &BTreeSet<String>,
    ignored: &GlobSet,
) -> Vec<Theme> {
    if touched.len() > MAX_CO_CHANGE_TOUCHED {
        return Vec::new();
    }
    let required: Vec<&String> = touched
        .iter()
        .filter(|p| !corrected.contains(*p) && !when.contains(p))
        .filter(|p| tracked.contains(*p) && !ignored.is_match(p))
        .take(MAX_CO_CHANGE_PATHS)
        .collect();
    let mut out = Vec::new();
    for when in when.iter().take(MAX_CO_CHANGE_PATHS) {
        for require in &required {
            out.push(Theme {
                kind: Kind::Correction,
                shape: Shape::CoChange {
                    when: when.clone(),
                    require: (*require).clone(),
                },
                text: format!("When `{when}` changes, also update `{require}`."),
                key: short_hash(&format!("co-change\0{when}\0{require}")),
                commit: commit.to_owned(),
                introduced: None,
                path: None,
                before: Vec::new(),
                after: Vec::new(),
            });
        }
    }
    out
}

/// The correcting commit's subject as a judge rubric. A `fixup!` or
/// `squash!` subject repeats the corrected commit's, so it says nothing.
fn judge(subject: &str, why: &[String], commit: &str, found: Option<&Found>) -> Option<Theme> {
    if why.iter().any(|w| w == "fixup" || w == "squash") {
        return None;
    }
    let text = CONVENTIONAL.replace(subject.trim(), "").trim().to_owned();
    if text.chars().count() < MIN_TEXT_CHARS {
        return None;
    }
    let words: Vec<String> = crate::duplicates::tokens(&text).into_iter().collect();
    Some(Theme {
        kind: Kind::Correction,
        shape: Shape::Judge,
        key: short_hash(&format!("judge\0{}", words.join(" "))),
        text,
        commit: commit.to_owned(),
        introduced: found.map(|f| f.introduced.clone()),
        path: found.map(|f| f.path.clone()),
        before: found.map(|f| f.before.clone()).unwrap_or_default(),
        after: found.map(|f| f.after.clone()).unwrap_or_default(),
    })
}

/// The independent occurrence a theme belongs to. A pull request or local
/// branch is keyed by its first commit: stacked pull requests that share
/// commits, and a branch read first as a range and later as its pull
/// request, count once. A main-line commit is its own merged change.
pub fn session(source: &str, scope: &Scope, root: Option<&str>, commit: &str) -> String {
    let short = |sha: &str| sha[..SHA_LEN.min(sha.len())].to_owned();
    match scope {
        Scope::Pr(_) | Scope::Range(_) => format!("{source}@{}", short(root.unwrap_or(commit))),
        Scope::History(_) => format!("{source}@{}", short(commit)),
    }
}

/// The pull request a main-line commit's subject names, as a squash merge's
/// does. None when git cannot say.
fn squash_pr(repo: &Path, sha: &str) -> Option<u64> {
    let subject = git::run(repo, &["log", "-1", "--format=%s", sha]).ok()?;
    SQUASH_PR.captures(subject.trim())?[1].parse().ok()
}

/// The pull request a stored summary ends with.
fn summary_pr(summary: &str) -> Option<u64> {
    SUMMARY_PR.captures(summary)?[1].parse().ok()
}

/// Records each theme as evidence of its kind, then queues a proposal for
/// every cluster this run brought to its threshold. A theme recorded before
/// (same session, commit and key) stores nothing new.
/// A theme joins an earlier session of its cluster with the same first line
/// on each side, or with the same pull request (a squash subject's `(#n)`).
#[allow(clippy::too_many_arguments)]
pub fn learn(
    store: &Store,
    inputs: &Inputs,
    repo: &Path,
    scope: &Scope,
    root: Option<&str>,
    themes: &[Theme],
    prove: &dyn Fn(&Rule) -> Replayed,
    now: i64,
) -> Result<Vec<Learned>> {
    let repo_key = proposals::repo_key(repo);
    let source = reviews::source(repo)?;
    let mut keyed = Vec::with_capacity(themes.len());
    let mut seen: BTreeMap<(String, String), String> = BTreeMap::new();
    let mut by_pr: BTreeMap<(String, u64), String> = BTreeMap::new();
    let own_source = format!("{source}@");
    for cluster in evidence::load(store)? {
        for occurrence in &cluster.occurrences {
            let event = &occurrence.event;
            if event.host == HOST {
                seen.entry((cluster.id.clone(), event.summary.clone()))
                    .or_insert_with(|| event.session_id.clone());
                if let Some(pr) = summary_pr(&event.summary) {
                    if event.session_id.starts_with(&own_source) {
                        by_pr
                            .entry((cluster.id.clone(), pr))
                            .or_insert_with(|| event.session_id.clone());
                    }
                }
            }
        }
    }
    let mut subjects: BTreeMap<String, Option<u64>> = BTreeMap::new();
    for theme in themes {
        let id = evidence::cluster_id(theme.kind.signal(), theme.tool(), &theme.key);
        let own = session(&source, scope, root, &theme.commit);
        let pr = match scope {
            Scope::Pr(pr) => Some(*pr),
            Scope::Range(_) => None,
            Scope::History(_) => *subjects
                .entry(theme.commit.clone())
                .or_insert_with(|| squash_pr(repo, &theme.commit)),
        };
        let by_pair = theme.pair().and_then(|pair| {
            seen.iter()
                .find(|((cluster, summary), _)| *cluster == id && summary.contains(&pair))
                .map(|(_, session)| session.clone())
        });
        let session_id = by_pair
            .or_else(|| pr.and_then(|pr| by_pr.get(&(id.clone(), pr)).cloned()))
            .unwrap_or(own);
        if let Some(pair) = theme.pair() {
            seen.entry((id.clone(), pair))
                .or_insert_with(|| session_id.clone());
        }
        if let Some(pr) = pr {
            by_pr
                .entry((id.clone(), pr))
                .or_insert_with(|| session_id.clone());
        }
        let event = NewEvent {
            ts: now,
            host: HOST.to_owned(),
            session_id,
            repo: Some(repo_key.clone()),
            kind: theme.kind.signal().to_owned(),
            tool: Some(theme.tool().to_owned()),
            summary: match pr {
                Some(pr) => format!("{} PR #{pr}", theme.summary()),
                None => theme.summary(),
            },
        };
        let capture = Capture {
            git_head: Some(theme.commit.clone()),
            tool_use_id: Some(format!("{}:{}", theme.commit, theme.key)),
        };
        let signal = Signal {
            kind: theme.kind.signal(),
            detail: theme.key.clone(),
        };
        store.record_captured(&event, &[signal], &capture)?;
        keyed.push((theme, id));
    }
    let mut out = Vec::with_capacity(keyed.len());
    let mut done = BTreeSet::new();
    let clusters_now = evidence::load(store)?;
    let mut clusters = clusters_now;
    for (theme, id) in keyed {
        let cluster = evidence::find(&clusters, &id)?.clone();
        let fresh = cluster.is_candidate() && done.insert(id.clone());
        let queued = if fresh && store.proposal(&id)?.is_none() {
            let result = queue(store, inputs, repo, &cluster, theme, prove, now)
                .map_err(|error| format!("{error:#}"));
            clusters = evidence::load(store)?;
            Some(result)
        } else {
            None
        };
        out.push(Learned {
            theme: theme.clone(),
            cluster: id,
            sessions: cluster.sessions(),
            status: cluster.status(),
            queued,
        });
    }
    Ok(out)
}

/// The draft for a theme: the review-comment drafts, fed a hunk whose added
/// side is the corrected code and whose removed side is the correction.
pub fn draft(theme: &Theme, cluster: &str) -> Option<crate::triage::draft::Draft> {
    let mut hunk = String::from("@@ -1 +1 @@\n");
    for line in &theme.after {
        hunk.push_str(&format!("-{line}\n"));
    }
    for line in &theme.before {
        hunk.push_str(&format!("+{line}\n"));
    }
    let comment = ReviewComment {
        path: theme.path.clone(),
        hunk: theme.path.as_ref().map(|_| hunk),
        ..ReviewComment::default()
    };
    let review = ReviewTheme {
        shape: theme.shape.clone(),
        text: theme.text.clone(),
        comment: 0,
        position: 0,
    };
    reviews::draft(&review, &comment, cluster)
}

fn queue(
    store: &Store,
    inputs: &Inputs,
    repo: &Path,
    cluster: &Cluster,
    theme: &Theme,
    prove: &dyn Fn(&Rule) -> Replayed,
    now: i64,
) -> Result<Recorded> {
    let answer = Answer {
        verdict: TriageVerdict {
            repeatable: true,
            user_correction: false,
            root_cause: theme.text.clone(),
            proposed_fix_kind: FixKind::Lint,
            generality: Generality::Project,
            mistake_class: None,
        },
        draft: draft(theme, &cluster.id),
    };
    let in_repo = Inputs {
        cwd: repo.to_path_buf(),
        vars: inputs.vars.clone(),
    };
    let prove = |rule: &Rule| reviews::prove_or_wait(rule, prove);
    proposals::record(store, &in_repo, cluster, &answer, &prove, now)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sessions_follow_the_scope() {
        let src = "https://github.com/o/r.git";
        assert_eq!(
            session(src, &Scope::Pr(7), Some("aaaa"), "bbbb"),
            "https://github.com/o/r.git@aaaa"
        );
        assert_eq!(
            session(
                src,
                &Scope::Range("a..b".into()),
                Some("0123456789abcdef"),
                "ff"
            ),
            "https://github.com/o/r.git@0123456789ab"
        );
        assert_eq!(
            session(
                src,
                &Scope::History("HEAD".into()),
                None,
                "fedcba9876543210"
            ),
            "https://github.com/o/r.git@fedcba987654"
        );
    }
}
