//! Which ast-grep findings the baseline covers. A file may hold as many
//! identical matches as its entry counts, or as many as it held before the
//! change; one more is a new violation. docs/gate.md, "Baseline".

use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::UNIX_EPOCH;

use crate::baseline::{self, shape, Baseline};
use crate::config;
use crate::engine::astgrep::Scanner;
use crate::engine::Finding;
use crate::hooks;
use crate::proof::text_sha256;
use crate::sources::{git, git_bytes};

/// What a file held before the change under review.
pub struct Past<'a> {
    pub vars: &'a BTreeMap<String, String>,
    pub repo: &'a Path,
    /// The commit the change starts from, when there is one.
    pub from: Option<String>,
    /// Lines any remote branch already has are old too, so a merge of one adds nothing new.
    pub remotes: bool,
    /// The baseline is `from`'s own, so an entry `from` has no match for is one that was fixed.
    pub own_baseline: bool,
    /// Old path by new path, for the files the change renames.
    pub renames: BTreeMap<String, String>,
    pub text: Text,
    pub written_at: WrittenAt,
}

/// Where the scanned text is, for git to tell its old lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Text {
    /// The file on disk.
    Disk,
    /// An editor's unsaved text, which git cannot see.
    Unsaved,
    Commit(String),
}

/// The commits the shared and the local baseline file were written at.
#[derive(Default)]
pub struct WrittenAt {
    shared: OnceCell<Option<String>>,
    local: OnceCell<Option<String>>,
}

/// Matches that differ only in the whitespace around their lines.
struct Group {
    text: String,
    members: Vec<usize>,
}

/// The findings of rule `id` that `baseline` does not cover, in order. When a
/// file has too many identical matches, the added lines are reported if git can
/// tell them apart, else every match.
pub fn new_findings(
    id: &str,
    check_file: &Path,
    findings: Vec<Finding>,
    baseline: &Baseline,
    past: &Past,
    warnings: &mut Vec<String>,
) -> Vec<Finding> {
    let mut by_path: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (index, finding) in findings.iter().enumerate() {
        let path = finding.path.as_deref().unwrap_or(Path::new(""));
        by_path
            .entry(baseline::relative(past.repo, path))
            .or_default()
            .push(index);
    }
    let mut new: BTreeMap<usize, String> = BTreeMap::new();
    for (path, members) in by_path {
        let found: Vec<(usize, &Finding)> = members
            .into_iter()
            .map(|index| (index, &findings[index]))
            .collect();
        new.extend(new_in_file(
            id, check_file, &path, &found, baseline, past, warnings,
        ));
    }
    findings
        .into_iter()
        .enumerate()
        .filter_map(|(index, mut finding)| {
            finding.message.push_str(new.get(&index)?);
            Some(finding)
        })
        .collect()
}

/// The new findings of one file by index, with what to add to their messages.
fn new_in_file(
    id: &str,
    check_file: &Path,
    path: &str,
    found: &[(usize, &Finding)],
    baseline: &Baseline,
    past: &Past,
    warnings: &mut Vec<String>,
) -> Vec<(usize, String)> {
    let recorded = baseline.counts(id, path);
    if recorded.is_empty() {
        return found.iter().map(|(at, _)| (*at, String::new())).collect();
    }
    let texts: Vec<&str> = found
        .iter()
        .map(|(_, finding)| finding.text.as_deref().unwrap_or_default())
        .collect();
    let (before, when_written) = (OnceCell::new(), OnceCell::new());
    let uncounted = recorded.values().any(Option::is_none);
    let mut old_lines: Option<Option<BTreeSet<usize>>> = None;
    let mut new = Vec::new();
    for group in groups(&texts) {
        let hash = text_sha256(&group.text);
        let total = group.members.len();
        // What the entries of this shape allow, and whether one of them has no count.
        let entries = |hashes: &BTreeSet<String>| {
            let ours: Vec<Option<usize>> = recorded
                .iter()
                .filter(|(sha, count)| match count {
                    Some(_) => **sha == hash,
                    None => hashes.contains(**sha),
                })
                .map(|(_, count)| *count)
                .collect();
            let sum = ours
                .iter()
                .fold(0usize, |sum, count| sum.saturating_add(count.unwrap_or(1)));
            (sum, ours.contains(&None))
        };
        let mut hashes: BTreeSet<String> = group
            .members
            .iter()
            .map(|at| text_sha256(texts[*at]))
            .collect();
        let (allowed, _) = entries(&hashes);
        if total <= allowed {
            continue;
        }
        if allowed == 0 && !uncounted {
            new.extend(group.members.iter().map(|at| (found[*at].0, String::new())));
            continue;
        }
        let before = before.get_or_init(|| past.matches(check_file, past.from.as_deref(), path));
        let when_written = when_written.get_or_init(|| {
            if !uncounted {
                return Vec::new();
            }
            let commit = past.written_at(id.starts_with(baseline::LOCAL_PREFIX));
            past.matches(check_file, commit, path)
        });
        let mut like = |texts: &[String]| {
            let same: Vec<String> = texts
                .iter()
                .filter(|text| shape(text) == group.text)
                .map(|text| text_sha256(text))
                .collect();
            let count = same.len();
            hashes.extend(same);
            count
        };
        let (at_start, at_writing) = (like(before), like(when_written));
        // On the base branch a match gone since the writing was fixed; the old text only names the entry.
        let earlier = if past.own_baseline {
            at_start
        } else {
            at_start.max(at_writing)
        };
        let (allowed, no_count) = entries(&hashes);
        if allowed == 0 {
            new.extend(group.members.iter().map(|at| (found[*at].0, String::new())));
            continue;
        }
        let mut allowed = allowed.max(earlier);
        if total <= allowed {
            continue;
        }
        if earlier == 0 && !past.own_baseline && no_count {
            warnings.push(format!(
                "the baseline entry for {id} on {path} has no count, so {total} identical matches passed; run {} baseline update",
                hooks::command_name()
            ));
            continue;
        }
        let old_lines = old_lines
            .get_or_insert_with(|| past.old_lines(path))
            .as_ref();
        let on = |wanted: &dyn Fn(usize) -> bool| -> Vec<usize> {
            let members = group.members.iter().copied();
            members
                .filter(|at| found[*at].1.line.is_some_and(wanted))
                .collect()
        };
        let younger = on(&|line| !old_lines.is_some_and(|old| old.contains(&line)));
        allowed = allowed.max(total - younger.len());
        if total <= allowed {
            continue;
        }
        let excess = total - allowed;
        let reported = if younger.len() == excess {
            younger
        } else {
            // A line that a commit of the change moved is younger, yet no added line of the whole change.
            let added = past.added_lines(path);
            Some(on(&|line| added.contains(&line)))
                .filter(|added| added.len() == excess)
                .unwrap_or(group.members.clone())
        };
        let note =
            format!(" ({total} identical matches in this file; the baseline allows {allowed})");
        new.extend(reported.into_iter().map(|at| (found[at].0, note.clone())));
    }
    new
}

fn groups(texts: &[&str]) -> Vec<Group> {
    let mut groups: Vec<Group> = Vec::new();
    for (index, text) in texts.iter().enumerate() {
        let text = shape(text);
        match groups.iter_mut().find(|group| group.text == text) {
            Some(group) => group.members.push(index),
            None => groups.push(Group {
                text,
                members: vec![index],
            }),
        }
    }
    groups
}

impl Past<'_> {
    /// The texts the check matches in `path` as `rev` has it; none when `rev` lacks the file.
    fn matches(&self, check_file: &Path, rev: Option<&str>, path: &str) -> Vec<String> {
        let Some(rev) = rev else {
            return Vec::new();
        };
        let old = self.renames.get(path).map_or(path, String::as_str);
        let Ok(source) = git_bytes(self.vars, self.repo, &["show", &format!("{rev}:{old}")]) else {
            return Vec::new();
        };
        let shown = check_file.display().to_string();
        let scanner = std::fs::read_to_string(check_file)
            .map_err(|error| error.to_string())
            .and_then(|text| Scanner::new(&text, &shown));
        scanner.map_or_else(
            |_| Vec::new(),
            |scanner| {
                scanner
                    .scan(path, &String::from_utf8_lossy(&source))
                    .into_iter()
                    .filter_map(|finding| finding.text)
                    .collect()
            },
        )
    }

    /// The commit whose matches oncebitten 0.9.0 or older wrote the entries without a count for.
    fn written_at(&self, local: bool) -> Option<&str> {
        let last = |args: &[&str]| {
            git(self.vars, self.repo, args)
                .ok()
                .map(|out| out.trim().to_owned())
                .filter(|commit| !commit.is_empty())
        };
        if local {
            self.written_at.local.get_or_init(|| {
                // The local file is in no commit, so its age has to do.
                let written = [
                    self.repo.to_path_buf(),
                    config::main_repo(self.repo).to_path_buf(),
                ]
                .iter()
                .filter(|repo| baseline::read_local(repo).is_ok_and(|file| file.has_uncounted()))
                .filter_map(|repo| std::fs::metadata(baseline::local_path(repo)).ok())
                .filter_map(|file| file.modified().ok()?.duration_since(UNIX_EPOCH).ok())
                .max()?;
                last(&[
                    "rev-list",
                    "-1",
                    &format!("--before=@{}", written.as_secs()),
                    self.tip(),
                ])
            })
        } else {
            self.written_at.shared.get_or_init(|| {
                const FILE: &str = ".oncebitten/baseline.json";
                if self.own_baseline {
                    // A pull request's own commits must not vouch for its matches.
                    return last(&["rev-list", "-1", self.from.as_deref()?, "--", FILE]);
                }
                // A file with a count is a newer oncebitten's, which only kept the old entry.
                let commits = last(&["rev-list", self.tip(), "--", FILE])?;
                commits
                    .lines()
                    .find(|commit| {
                        git(self.vars, self.repo, &["show", &format!("{commit}:{FILE}")])
                            .ok()
                            .and_then(|text| baseline::parse(&text).ok())
                            .is_some_and(|file| !file.has_counted())
                    })
                    .map(str::to_owned)
            })
        }
        .as_deref()
    }

    /// The commit under review.
    fn tip(&self) -> &str {
        match &self.text {
            Text::Commit(commit) => commit,
            Text::Disk | Text::Unsaved => "HEAD",
        }
    }

    /// The line numbers of `path` that are older than the change; `None` when git cannot tell.
    fn old_lines(&self, path: &str) -> Option<BTreeSet<usize>> {
        if self.text == Text::Unsaved {
            return None;
        }
        let from = self.from.as_ref().map(|from| format!("^{from}"));
        // --root: git marks the first commit's lines like the excluded ones without it.
        let mut args = vec![
            "-c",
            "blame.ignoreRevsFile=",
            "blame",
            "--root",
            "--no-textconv",
            "-w",
            "--line-porcelain",
        ];
        if let Text::Commit(commit) = &self.text {
            args.push(commit);
        }
        args.extend(from.as_deref());
        if self.remotes {
            args.extend(["--not", "--remotes"]);
        }
        args.extend(["--", path]);
        let blamed = git_bytes(self.vars, self.repo, &args).ok()?;
        let mut old = BTreeSet::new();
        let mut line = 0;
        for record in blamed.split(|byte| *byte == b'\n') {
            if record.starts_with(b"\t") {
                line += 1;
            } else if record == b"boundary" {
                old.insert(line + 1);
            }
        }
        Some(old)
    }

    /// The line numbers of `path` that the change as a whole adds; none when git cannot tell.
    fn added_lines(&self, path: &str) -> BTreeSet<usize> {
        let Some(from) = self.from.as_ref().filter(|_| self.text != Text::Unsaved) else {
            return BTreeSet::new();
        };
        let mut args = vec![
            "--literal-pathspecs",
            "-c",
            "diff.interHunkContext=0",
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "-U0",
            "-w",
            from,
        ];
        if let Text::Commit(commit) = &self.text {
            args.push(commit);
        }
        args.extend(["--", path]);
        let diff = git_bytes(self.vars, self.repo, &args).unwrap_or_default();
        String::from_utf8_lossy(&diff)
            .lines()
            .filter_map(|line| {
                line.strip_prefix("@@ ")?
                    .split_once(" +")?
                    .1
                    .split_once(' ')
            })
            .flat_map(|(hunk, _)| {
                let (start, count) = hunk.split_once(',').unwrap_or((hunk, "1"));
                let start: usize = start.parse().unwrap_or(0);
                start..start + count.parse::<usize>().unwrap_or(0)
            })
            .collect()
    }
}
