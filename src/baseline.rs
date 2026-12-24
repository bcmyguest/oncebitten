//! `.oncebitten/baseline.json`: violations that predate the gate. A violation
//! listed there is known and does not fail `oncebitten gate`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::check;
use crate::config;
use crate::engine::Finding;
use crate::proof::text_sha256;
use crate::rule::Check;

pub const BASELINE_FILE: &str = "baseline.json";
/// Gitignored; holds only the entries of local rules.
pub const LOCAL_BASELINE_FILE: &str = "baseline.local.json";
/// The id prefix of a local rule.
pub const LOCAL_PREFIX: &str = "local/";
/// Why a native finding has no entry, and what to use instead.
pub const NATIVE_HINT: &str =
    "native rules are never baselined: add an exception or use the tool's own baseline";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Baseline {
    pub entries: BTreeSet<Entry>,
}

/// Known violations: the file, the SHA-256 of an ast-grep finding's `shape`, and
/// how many matches of that shape the file held. oncebitten 0.9.0 and older
/// hashed the text as matched and wrote no count (`known.rs` decides what those cover). An entry without
/// a path is a native entry an older oncebitten wrote; the gate ignores it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub rule: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<usize>,
}

pub fn path(repo: &Path) -> PathBuf {
    repo.join(".oncebitten").join(BASELINE_FILE)
}

pub fn local_path(repo: &Path) -> PathBuf {
    repo.join(".oncebitten").join(LOCAL_BASELINE_FILE)
}

/// The repo's shared baseline; empty when the file does not exist.
pub fn read(repo: &Path) -> Result<Baseline> {
    read_file(&path(repo))
}

/// The repo's local baseline; empty when the file does not exist.
pub fn read_local(repo: &Path) -> Result<Baseline> {
    read_file(&local_path(repo))
}

/// The shared baseline, plus the local one unless `ci`. In a linked worktree the
/// main checkout's local entries count too, as its local rules do.
pub fn read_all(repo: &Path, ci: bool) -> Result<Baseline> {
    let mut all = read(repo)?;
    if !ci {
        all.entries.extend(read_all_local(repo)?);
    }
    Ok(all)
}

/// The baseline files that hold an entry for one of `known`, each a rule and a path:
/// relative to `repo`, or absolute for the main checkout's.
pub fn files_with(repo: &Path, known: &BTreeSet<(String, String)>) -> Vec<String> {
    let main = config::main_repo(repo);
    let mut files = vec![path(repo), local_path(repo)];
    // The pushed commit's entries, which the file on disk may lack.
    let shared = known
        .iter()
        .any(|(rule, _)| !rule.starts_with(LOCAL_PREFIX));
    if main != repo {
        files.push(local_path(&main));
    }
    files
        .into_iter()
        .filter(|file| {
            let is_shared = *file == path(repo);
            is_shared && shared
                || read_file(file).is_ok_and(|held| {
                    held.entries.iter().any(|entry| {
                        // A local file covers local rules only.
                        (is_shared || entry.rule.starts_with(LOCAL_PREFIX))
                            && known.iter().any(|(rule, path)| {
                                entry.rule == *rule && entry.path.as_deref() == Some(path)
                            })
                    })
                })
        })
        .map(|file| relative(repo, &file))
        .collect()
}

/// The local entries of the checkout at `repo` and of its main checkout.
pub fn read_all_local(repo: &Path) -> Result<BTreeSet<Entry>> {
    let mut entries = read_local(repo)?.entries;
    let main = config::main_repo(repo);
    if main != repo {
        entries.extend(read_local(&main)?.entries);
    }
    Ok(entries)
}

fn read_file(path: &Path) -> Result<Baseline> {
    if !path.exists() {
        return Ok(Baseline::default());
    }
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))
}

fn is_local(entry: &Entry) -> bool {
    entry.rule.starts_with(LOCAL_PREFIX)
}

/// The baseline entry for a finding, without a count, or `None` for a finding that is never
/// baselined: a diff or judge finding belongs to one change, and a native
/// finding has no path or text to tell a known violation from a new one.
fn entry(rule_id: &str, check: &Check, repo: &Path, finding: &Finding) -> Option<Entry> {
    match check {
        Check::AstGrep { .. } => Some(Entry {
            rule: rule_id.to_owned(),
            path: Some(relative(repo, finding.path.as_deref()?)),
            sha256: Some(text_sha256(&shape(finding.text.as_deref()?))),
            count: None,
        }),
        Check::Native { .. } | Check::Diff { .. } | Check::Judge { .. } | Check::Steer(_) => None,
    }
}

/// `text` without the whitespace around each line, which reindenting changes.
pub fn shape(text: &str) -> String {
    text.lines().map(str::trim).collect::<Vec<_>>().join("\n")
}

/// Entries with no path: native entries an older oncebitten wrote, which
/// match no finding now.
pub fn ignored(baseline: &Baseline) -> impl Iterator<Item = &Entry> {
    baseline.entries.iter().filter(|entry| entry.path.is_none())
}

impl Baseline {
    /// Whether oncebitten 0.9.0 or older wrote an entry of this file.
    pub fn has_uncounted(&self) -> bool {
        self.entries.iter().any(|entry| entry.count.is_none())
    }

    /// Whether a newer oncebitten wrote an entry of this file.
    pub fn has_counted(&self) -> bool {
        self.entries.iter().any(|entry| entry.count.is_some())
    }

    /// Adds the entries for one rule's findings, one per distinct match with its count.
    pub fn record<'a>(
        &mut self,
        rule_id: &str,
        check: &Check,
        repo: &Path,
        findings: impl IntoIterator<Item = &'a Finding>,
    ) {
        let mut counts: BTreeMap<Entry, usize> = BTreeMap::new();
        for found in findings
            .into_iter()
            .filter_map(|finding| entry(rule_id, check, repo, finding))
        {
            *counts.entry(found).or_default() += 1;
        }
        self.entries
            .extend(counts.into_iter().map(|(entry, count)| Entry {
                count: Some(count),
                ..entry
            }));
    }

    /// The counts recorded for a rule on a file, by match hash. Of two entries for
    /// one match, as a merge or a second file can leave, the higher count stands.
    pub fn counts(&self, rule_id: &str, path: &str) -> BTreeMap<&str, Option<usize>> {
        let mut counts: BTreeMap<&str, Option<usize>> = BTreeMap::new();
        for entry in &self.entries {
            if entry.rule != rule_id || entry.path.as_deref() != Some(path) {
                continue;
            }
            if let Some(sha) = entry.sha256.as_deref() {
                let count = counts.entry(sha).or_default();
                *count = (*count).max(entry.count);
            }
        }
        counts
    }
}

/// Writes the baseline as pretty JSON with entries sorted by rule, path and
/// hash, so a change to it reads as a short diff.
pub fn write(repo: &Path, baseline: &Baseline) -> Result<PathBuf> {
    write_file(&path(repo), baseline)
}

/// Writes the local-rule entries of `all` to the local file and the rest to
/// the shared one. The local file is left alone when it does not exist and
/// has no entries to hold. Returns the shared path and the local path when
/// written.
pub fn write_split(repo: &Path, all: &Baseline) -> Result<(PathBuf, Option<PathBuf>)> {
    let (local, shared): (BTreeSet<Entry>, BTreeSet<Entry>) =
        all.entries.iter().cloned().partition(is_local);
    let shared_path = write(repo, &Baseline { entries: shared })?;
    let local_path = local_path(repo);
    if local.is_empty() && !local_path.exists() {
        return Ok((shared_path, None));
    }
    let written = write_local(repo, &Baseline { entries: local })?;
    Ok((shared_path, Some(written)))
}

/// Replaces `rule_id`'s entries in the file that matches its layer with
/// `entries`. Returns the file written.
pub fn replace_rule(repo: &Path, rule_id: &str, entries: Vec<Entry>) -> Result<PathBuf> {
    let local = rule_id.starts_with(LOCAL_PREFIX);
    let mut merged = if local {
        read_local(repo)?
    } else {
        read(repo)?
    };
    merged.entries.retain(|entry| entry.rule != rule_id);
    merged.entries.extend(entries);
    if local {
        write_local(repo, &merged)
    } else {
        write(repo, &merged)
    }
}

/// Writes the local file and makes sure git ignores it.
fn write_local(repo: &Path, baseline: &Baseline) -> Result<PathBuf> {
    crate::rules::ensure_local_ignored(repo)?;
    let path = local_path(repo);
    let written = std::fs::metadata(&path).and_then(|file| file.modified());
    let path = write_file(&path, baseline)?;
    // The file's age dates the entries without a count (`known.rs`), so it must survive this write.
    if let (true, Ok(written)) = (baseline.has_uncounted(), written) {
        std::fs::File::options()
            .write(true)
            .open(&path)
            .and_then(|file| file.set_modified(written))
            .with_context(|| format!("dating {}", path.display()))?;
    }
    Ok(path)
}

/// Moves the local file's entries for `local/<id>` into the shared file as
/// `<id>`. Returns the entries moved, under their new id, or `None`.
pub fn promote(repo: &Path, id: &str) -> Result<Option<Vec<Entry>>> {
    let local_id = format!("{LOCAL_PREFIX}{id}");
    let mut local = read_local(repo)?;
    let moved: Vec<Entry> = local
        .entries
        .iter()
        .filter(|entry| entry.rule == local_id)
        .cloned()
        .collect();
    if moved.is_empty() {
        return Ok(None);
    }
    local.entries.retain(|entry| entry.rule != local_id);
    let moved: Vec<Entry> = moved
        .into_iter()
        .map(|entry| Entry {
            rule: id.to_owned(),
            ..entry
        })
        .collect();
    let mut shared = read(repo)?;
    shared.entries.extend(moved.iter().cloned());
    write(repo, &shared)?;
    write_local(repo, &local)?;
    Ok(Some(moved))
}

/// The findings by file, with their rules, that `current` lets through and `known` did not.
fn allowed<'a>(
    known: &Baseline,
    current: &'a Baseline,
) -> BTreeMap<&'a str, (usize, BTreeSet<&'a str>)> {
    let mut files: BTreeMap<&str, (usize, BTreeSet<&str>)> = BTreeMap::new();
    for entry in &current.entries {
        let (Some(path), Some(sha)) = (entry.path.as_deref(), entry.sha256.as_deref()) else {
            continue;
        };
        let found = entry.count.unwrap_or(1);
        // An entry without a count is sure to cover one match only (`known.rs`).
        let before = match known.counts(&entry.rule, path).get(sha) {
            None => 0,
            Some(count) => count.unwrap_or(1),
        };
        if found > before {
            let (count, rules) = files.entry(path).or_default();
            *count += found - before;
            rules.insert(&entry.rule);
        }
    }
    files
}

/// One line for each file in which `current` lets findings through that `known` did not.
pub fn allowed_lines(known: &Baseline, current: &Baseline) -> Vec<String> {
    allowed(known, current)
        .into_iter()
        .map(|(path, (count, rules))| {
            let rules: Vec<&str> = rules.into_iter().collect();
            let path = check::terminal_safe(path);
            format!("  {path}: {count} ({})", rules.join(", "))
        })
        .collect()
}

/// Says how many findings `current` lets through that `known` did not, and in which files.
pub fn allowed_text(known: &Baseline, current: &Baseline) -> String {
    let files = allowed(known, current);
    if files.is_empty() {
        return "allowed no finding that was not in the baseline before\n".to_owned();
    }
    let mut text = format!(
        "allowed {} finding(s) in {} file(s) that no longer fail the gate:\n",
        files.values().map(|(count, _)| count).sum::<usize>(),
        files.len()
    );
    for line in allowed_lines(known, current) {
        text.push_str(&format!("{line}\n"));
    }
    if known.has_uncounted() {
        text.push_str("the baseline before had entries without a count, so the gate may have let some of these through already\n");
    }
    text
}

/// A baseline file's text as `write` lays it out.
pub fn render(baseline: &Baseline) -> Result<String> {
    let mut text = serde_json::to_string_pretty(baseline)?;
    text.push('\n');
    Ok(text)
}

/// Parses a baseline file's text.
pub fn parse(text: &str) -> Result<Baseline> {
    Ok(serde_json::from_str(text)?)
}

fn write_file(path: &Path, baseline: &Baseline) -> Result<PathBuf> {
    let path = path.to_path_buf();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    let text = render(baseline)?;
    std::fs::write(&path, text).with_context(|| format!("writing {}", path.display()))?;
    Ok(path)
}

/// `path` relative to `repo`, `/`-separated.
pub fn relative(repo: &Path, path: &Path) -> String {
    path.strip_prefix(repo)
        .unwrap_or(path)
        .components()
        .map(|part| part.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
}
