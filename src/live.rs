//! The per-file scan `oncebitten lsp` and the post-edit hook share: the rules
//! `check` runs that can run on one file, minus baselined and excepted
//! findings, as `gate pre-push` filters them.

use std::collections::BTreeMap;
use std::ops::Range;
use std::path::Path;
use std::time::Instant;

use anyhow::{anyhow, Result};

use crate::baseline;
use crate::check::{self, Checked};
use crate::config::{self, Inputs};
use crate::engine::{astgrep, diff, native, Finding, Outcome};
use crate::exceptions;
use crate::gate;
use crate::ignores::{self, Comments, Ignores, Note};
use crate::known::{Past, Text, WrittenAt};
use crate::registry::Resolved;
use crate::rule::Check;
use crate::rules::{self, Failure};

/// Refs whose merge-base with `HEAD` diff rules compare the working tree with, in order.
const BASES: [&str; 2] = ["refs/remotes/origin/HEAD", "@{upstream}"];

/// One finding the gate would fail on.
#[derive(Debug, Clone)]
pub struct Hit {
    pub finding: Finding,
    /// The byte span of an ast-grep match in the scanned text.
    pub span: Option<Range<usize>>,
    /// The ast-grep rule's `note`, a fix hint.
    pub note: Option<String>,
}

/// A rule that fired or could not run on the file.
#[derive(Debug, Clone)]
pub struct RuleResult {
    pub resolved: Resolved,
    pub hits: Result<Vec<Hit>, String>,
}

#[derive(Debug, Clone)]
pub struct Scanned {
    /// The file's repo-relative `/`-separated path.
    pub rel: String,
    pub results: Vec<RuleResult>,
    /// Ids of the rules left unrun because `deadline` passed.
    pub skipped: Vec<String>,
    /// What the file's ignore comments do.
    pub ignores: Vec<Note>,
}

/// Runs the live rules on the file at `path` holding `text`. Judge rules,
/// rules with `[needs]` and native rules without `{files}` do not run.
/// `None` for a file outside a git repository, ignored by git or inside a
/// rule directory. Rules run cheapest first (ast-grep, diff, native); once
/// `deadline` passes, the rest are listed in `skipped` instead.
pub fn scan_file(
    vars: &BTreeMap<String, String>,
    path: &Path,
    text: &str,
    deadline: Option<Instant>,
) -> Result<Option<Scanned>> {
    let Some(dir) = path.parent() else {
        return Ok(None);
    };
    let Some(repo) = config::repo_root(dir) else {
        return Ok(None);
    };
    let Ok(inside) = path.strip_prefix(&repo) else {
        return Ok(None);
    };
    let rel = inside
        .components()
        .map(|part| part.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/");
    let inputs = Inputs {
        cwd: dir.to_path_buf(),
        vars: vars.clone(),
    };
    if check::without_rule_dirs(vec![rel.clone()]).is_empty() || ignored(&inputs, &repo, &rel)? {
        return Ok(None);
    }
    let (mut rules, dropped) =
        rules::load_skipping_broken(&inputs).map_err(|failure| match failure {
            Failure::Invalid(errors) => anyhow!(
                "{}",
                errors
                    .iter()
                    .map(|error| format!("{error:#}"))
                    .collect::<Vec<_>>()
                    .join("; ")
            ),
            Failure::CouldNotRun(error) => error,
        })?;
    let comments = Comments::from([(rel.clone(), ignores::read(&rel, text))]);
    let mut ignores = Ignores::new(comments, &rules, |_| !dropped.is_empty());
    for error in dropped {
        eprintln!("oncebitten: skipped: {error:#}");
    }
    rules.retain(|resolved| check::runs(resolved, false));
    rules.sort_by_key(|resolved| cost(&resolved.rule.check));
    let baseline = baseline::read_all(&repo, false)?;
    let exceptions = exceptions::read(&repo)?;
    let today = exceptions::today();
    let mut changed: Option<Option<Vec<String>>> = None;
    let mut past: Option<Past> = None;
    let mut scanned = Scanned {
        rel: rel.clone(),
        results: Vec::new(),
        skipped: Vec::new(),
        ignores: Vec::new(),
    };
    for resolved in &rules {
        if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
            if applies(resolved, &rel) {
                scanned.skipped.push(resolved.id.clone());
            }
            continue;
        }
        let hits = match &resolved.rule.check {
            Check::AstGrep { file } => astgrep::scan_source(file, &rel, text).map(|found| {
                found
                    .into_iter()
                    .map(|located| Hit {
                        finding: located.finding,
                        span: Some(located.span),
                        note: located.note,
                    })
                    .collect()
            }),
            Check::Native { command } if has_files(command) && repo.join(inside).is_file() => {
                let rule = &resolved.rule;
                outcome_hits(native::run_scoped(
                    command,
                    rule.files.as_deref(),
                    &rule.fired_exit_codes,
                    rule.fired_output_contains.as_deref(),
                    std::slice::from_ref(&rel),
                    &repo,
                ))
            }
            Check::Diff {
                when_changed,
                require_changed,
            } if triggers(when_changed, &rel) => {
                match changed.get_or_insert_with(|| changed_since_base(&inputs, &repo)) {
                    Some(paths) => outcome_hits(diff::run(when_changed, require_changed, paths)),
                    None => Ok(Vec::new()),
                }
            }
            _ => Ok(Vec::new()),
        };
        let hits = hits.map(|hits| {
            ignores.count(&[fired(resolved, &hits)]);
            if hits.is_empty() {
                return hits;
            }
            let past = past.get_or_insert_with(|| Past {
                vars,
                repo: &repo,
                from: Some(merge_base(&inputs, &repo).unwrap_or_else(|| "HEAD".to_owned())),
                remotes: true,
                own_baseline: false,
                renames: BTreeMap::new(),
                text: match std::fs::read_to_string(path) {
                    Ok(disk) if disk == text => Text::Disk,
                    _ => Text::Unsaved(text),
                },
                written_at: WrittenAt::default(),
            });
            let mut hits = kept(resolved, &baseline, past, &exceptions, today, hits);
            hits.retain(|hit| !ignores.hide(&resolved.id, &hit.finding));
            hits
        });
        if hits.as_ref().map_or(true, |hits| !hits.is_empty()) {
            scanned.results.push(RuleResult {
                resolved: resolved.clone(),
                hits,
            });
        }
    }
    scanned.ignores = ignores.notes();
    Ok(Some(scanned))
}

fn fired(resolved: &Resolved, hits: &[Hit]) -> Checked {
    Checked {
        id: resolved.id.clone(),
        outcome: Outcome::Fired(hits.iter().map(|hit| hit.finding.clone()).collect()),
    }
}

fn cost(check: &Check) -> u8 {
    match check {
        Check::AstGrep { .. } => 0,
        Check::Diff { .. } => 1,
        _ => 2,
    }
}

fn has_files(command: &[String]) -> bool {
    command.iter().any(|arg| arg == native::FILES_PLACEHOLDER)
}

/// Whether a rule left unrun could have fired on `rel`: a native rule with
/// `{files}`, a diff rule `rel` triggers, or an ast-grep rule that selects `rel`.
fn applies(resolved: &Resolved, rel: &str) -> bool {
    match &resolved.rule.check {
        Check::AstGrep { file } => astgrep::applies(file, rel),
        Check::Native { command } => has_files(command),
        Check::Diff { when_changed, .. } => triggers(when_changed, rel),
        _ => false,
    }
}

/// Whether git ignores `rel`; `check` never sees an ignored file.
fn ignored(inputs: &Inputs, repo: &Path, rel: &str) -> Result<bool> {
    let listed = check::git_names(
        inputs,
        repo,
        &[
            "ls-files",
            "-z",
            "--others",
            "--ignored",
            "--exclude-standard",
            "--",
            rel,
        ],
    )?;
    Ok(!listed.is_empty())
}

fn triggers(when_changed: &[String], rel: &str) -> bool {
    diff::glob_set(when_changed).is_ok_and(|set| set.is_match(rel))
}

/// The working tree's changed paths since the merge-base of `HEAD` with the
/// first ref in [`BASES`] that resolves; `None` when none does.
fn changed_since_base(inputs: &Inputs, repo: &Path) -> Option<Vec<String>> {
    check::changed_paths(inputs, repo, &merge_base(inputs, repo)?).ok()
}

fn merge_base(inputs: &Inputs, repo: &Path) -> Option<String> {
    BASES.iter().find_map(|base| {
        check::git_paths(inputs, repo, &["merge-base", base, "HEAD"])
            .ok()?
            .into_iter()
            .next()
    })
}

fn outcome_hits(outcome: Outcome) -> Result<Vec<Hit>, String> {
    match outcome {
        Outcome::Clean => Ok(Vec::new()),
        Outcome::Fired(findings) => Ok(findings
            .into_iter()
            .map(|finding| Hit {
                finding,
                span: None,
                note: None,
            })
            .collect()),
        Outcome::CouldNotRun(reason) => Err(reason),
    }
}

/// The hits the gate would still fail on: `apply_baseline` then
/// `exceptions::apply`, as `gate pre-push` runs them.
fn kept(
    resolved: &Resolved,
    baseline: &baseline::Baseline,
    past: &Past,
    exceptions: &[exceptions::Exception],
    today: jiff::civil::Date,
    hits: Vec<Hit>,
) -> Vec<Hit> {
    let checked = vec![fired(resolved, &hits)];
    let (checked, _) = gate::apply_baseline(checked, &[resolved], baseline, past, &mut Vec::new());
    let (checked, _) = exceptions::apply(checked, exceptions, today);
    let survivors = match checked.into_iter().next().map(|item| item.outcome) {
        Some(Outcome::Fired(findings)) => findings,
        _ => return Vec::new(),
    };
    hits.into_iter()
        .filter_map(|mut hit| {
            // The baseline may have added its count to the message.
            hit.finding = survivors
                .iter()
                .find(|left| {
                    left.line == hit.finding.line
                        && left.text == hit.finding.text
                        && left.message.starts_with(&hit.finding.message)
                })?
                .clone();
            Some(hit)
        })
        .collect()
}
