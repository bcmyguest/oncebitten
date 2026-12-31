//! `oncebitten gate`: the blocking check behind the pre-push hook and CI. It
//! runs the active block rules on the paths a push or pull request changes,
//! requires replay proofs (for active steer rules too), and lets baselined
//! violations through. `pr` judges with the base commit's rules (`base.rs`),
//! `pre-push` the pushed commit (`commit.rs`) with the rules it holds, and
//! `pre-commit` the staged files with the base commit's rules.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use anyhow::{anyhow, Context, Result};

use crate::attachments;
use crate::base;
use crate::baseline::{self, Baseline};
use crate::check::{self, Checked};
use crate::commit::Snapshot;
use crate::config::{self, Config, Inputs, Runtime};
use crate::engine::judge::{self, Judged};
use crate::engine::{astgrep, diff, Finding, Outcome};
use crate::exceptions::{self, Exception};
use crate::forge::{self, Forge};
use crate::hooks;
use crate::ignores::{self, Ignores, Note};
use crate::known::{self, Past, Text, WrittenAt};
use crate::needs;
use crate::precision;
use crate::proof::{self, Validity};
use crate::registry::{Layer, Resolved};
use crate::replay::host::{InProcess, LIMITS};
use crate::replay::{replay_dir, Verdict};
use crate::rule::{Check, Rule, Status};
use crate::rules::{self, Failure};
use crate::sources;

/// Set by the pre-commit framework in the pre-push stage.
pub const FROM_REF: &str = "PRE_COMMIT_FROM_REF";
pub const TO_REF: &str = "PRE_COMMIT_TO_REF";
/// The ref the framework is pushing; it sets no other when the push holds a root commit.
const LOCAL_BRANCH: &str = "PRE_COMMIT_LOCAL_BRANCH";

/// The baseline that judges a pull request, as its messages name it.
const SHARED_BASELINE: &str = ".oncebitten/baseline.json";
/// The same for `gate pre-commit`.
const NO_BASE_RULES_STAGED: &str =
    "the base has no .oncebitten/, so no rule checked this commit; rules gate once they are merged";
/// The warning when the base branch has no `.oncebitten/`.
const NO_BASE_RULES: &str =
    "the base has no .oncebitten/, so no rule gated this pull request; rules it adds gate the next one";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    PreCommit,
    PrePush,
    Pr,
}

/// What the gate checked and which paths it checked them on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Range {
    Diff { from: String, to: String },
    AllTracked,
}

/// One ref of a push.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pushed {
    /// The local ref as git names it.
    pub name: String,
    /// The commit to compare with; `None` when the remote has none.
    pub from: Option<String>,
    pub to: String,
}

pub struct Report {
    pub range: Range,
    /// The commit whose rules judged; `None` when a pushed commit holds none, so the folder's did.
    pub rules_from: Option<String>,
    /// The rules that gated, for what to say about each.
    pub rules: Vec<Resolved>,
    /// Where a fix for a finding already is, when the push does not hold it.
    pub hints: Vec<String>,
    /// Rule changes in the pull request, which take effect after the merge.
    pub changes: Vec<String>,
    /// Rules in the checkout whose proof does not stand.
    pub proofs: Vec<(String, Validity)>,
    /// Ids of the checkout's `warn` rules, whose failing proof is only a warning.
    pub warn_proofs: BTreeSet<String>,
    /// Outcomes with baselined findings removed.
    pub checked: Vec<Checked>,
    /// Ids of the `warn` rules, whose outcomes never change the exit code.
    pub warn_only: BTreeSet<String>,
    /// Findings the baseline matched.
    pub known: usize,
    /// The baseline files that matched them.
    pub known_in: Vec<String>,
    /// Findings a live exception covered.
    pub excepted: usize,
    /// What the ignore comments in the checked files do.
    pub ignores: Vec<Note>,
    /// Exceptions past their `expires` date; they cover nothing.
    pub expired: Vec<Exception>,
    /// Problems that did not stop the gate, such as an unreadable pull request.
    pub warnings: Vec<String>,
    /// Gated rules this stage did not run, with the reason: `pre-push` skips rules with `[needs]`.
    pub skipped: Vec<(String, String)>,
}

/// Builds the forge backend for a kind, running its CLI from a directory.
pub type ForgeFor<'a> = &'a dyn Fn(forge::Kind, &Path) -> Box<dyn Forge>;

impl Report {
    /// 2 if a block rule could not run, or for `pr` its proof is missing or stale;
    /// 1 if a block rule fired on a new violation; 0 otherwise.
    pub fn exit_code(&self, stage: Stage) -> i32 {
        let code = check::exit_code(&self.checked, &self.warn_only);
        let unproven = |(id, _): &(String, Validity)| self.proof_level(stage, id) == "error";
        if self.proofs.iter().any(unproven) {
            2
        } else {
            code
        }
    }

    /// `error` when rule `id`'s failing proof fails this stage, else `warning`.
    pub fn proof_level(&self, stage: Stage, id: &str) -> &'static str {
        if stage == Stage::Pr && !self.warn_proofs.contains(id) {
            "error"
        } else {
            "warning"
        }
    }
}

pub fn run(inputs: &Inputs, stage: Stage, base: Option<&str>) -> Result<Report, Failure> {
    run_with_forge(inputs, stage, base, &forge::backend)
}

/// `run` at `pre-push`, for one ref git is about to push.
pub fn run_pushed(inputs: &Inputs, pushed: &Pushed) -> Result<Report, Failure> {
    let repo = repository(inputs)?;
    pre_push(
        inputs,
        &repo,
        &pushed.to,
        pushed_range(inputs, &repo, pushed),
        true,
    )
}

/// Writes the staged files as a commit no ref names, on top of `HEAD`. Reads the
/// index git's hook environment names, as `git commit -a` and `git commit <path>` set it.
pub fn staged_commit(inputs: &Inputs) -> Result<String, Failure> {
    let repo = repository(inputs)?;
    let written = || {
        let tree = sources::git(&inputs.vars, &repo, &["write-tree"])?;
        let head = commit_of(inputs, &repo, "HEAD")
            .ok_or_else(|| anyhow!("no commit yet, so there is no base to compare with"))?;
        let merged = commit_of(inputs, &repo, "MERGE_HEAD");
        let mut args = vec![
            "-c",
            "user.name=oncebitten",
            "-c",
            "user.email=oncebitten@localhost",
            "commit-tree",
            &tree,
            "-m",
            "staged files, for oncebitten gate pre-commit",
            "-p",
            &head,
        ];
        if let Some(merged) = &merged {
            args.extend(["-p", merged]);
        }
        sources::git(&inputs.vars, &repo, &args)
    };
    written()
        .context("reading the staged files")
        .map_err(Failure::CouldNotRun)
}

/// Judges `staged`, from `staged_commit`, with the rules of `base`.
pub fn run_staged(inputs: &Inputs, base: &str, staged: &str) -> Result<Report, Failure> {
    let repo = repository(inputs)?;
    let range = since_merge_base(inputs, &repo, base, staged).map_err(Failure::CouldNotRun)?;
    let judged_by = base::load(inputs, &repo, base)?;
    let from = range.from();
    let mut baseline = judged_by.baseline.clone();
    let mut warnings: Vec<String> = ignored_entries(&baseline).collect();
    if !judged_by.set_up {
        warnings.push(NO_BASE_RULES_STAGED.to_owned());
    }
    let (mut changes, mut renames) = (Vec::new(), BTreeMap::new());
    if let Some(from) = &from {
        changes = base::changes(inputs, &repo, from, staged).map_err(Failure::CouldNotRun)?;
        renames = base::follow_renames(inputs, &repo, from, staged, &mut baseline)
            .map_err(Failure::CouldNotRun)?;
    }
    let today = exceptions::today();
    let gated = gated(&judged_by.rules);
    let snapshot = Snapshot::new(&inputs.vars, &repo, from.as_deref(), staged)
        .map_err(Failure::CouldNotRun)?;
    let (checked, comments) = snapshot.run_rules(&gated, &mut warnings);
    let mut ignores = Ignores::new(comments, &judged_by.rules, |name| {
        rules::load_skipping_broken(inputs).is_ok_and(|(own, _)| rules::named(&own, name).is_ok())
    });
    ignores.count(&checked);
    let past = Past {
        vars: &inputs.vars,
        repo: &repo,
        from,
        remotes: false,
        own_baseline: true,
        renames,
        text: Text::Commit(staged.to_owned()),
        written_at: WrittenAt::default(),
    };
    let (checked, known) = apply_baseline(checked, &gated, &baseline, &past, &mut warnings);
    let (checked, excepted) =
        exceptions::apply(ignores.apply(checked), &judged_by.exceptions, today);
    Ok(Report {
        rules_from: Some(judged_by.commit.clone()),
        rules: gated.iter().copied().cloned().collect(),
        hints: Vec::new(),
        changes,
        range,
        proofs: failing_proofs(&judged_by.rules, judged_by.config.sandbox.runtime),
        warn_proofs: check::warn_only(&judged_by.rules),
        checked,
        warn_only: check::warn_only(gated.iter().copied()),
        known: known.len(),
        known_in: vec![SHARED_BASELINE.to_owned()],
        excepted,
        ignores: ignores.notes(),
        expired: expired(judged_by.exceptions.clone(), today),
        warnings,
        skipped: skipped_needs(&gated),
    })
}

fn repository(inputs: &Inputs) -> Result<PathBuf, Failure> {
    config::repo_root(&inputs.cwd)
        .ok_or_else(|| Failure::CouldNotRun(anyhow!("not inside a git repository")))
}

/// `run`, with the forge `gate pr` reads attachment evidence from. `pre-push`
/// never calls it.
pub fn run_with_forge(
    inputs: &Inputs,
    stage: Stage,
    base: Option<&str>,
    forge_for: ForgeFor,
) -> Result<Report, Failure> {
    let repo = repository(inputs)?;
    if stage == Stage::PrePush {
        let (range, to) = range(inputs, &repo, base).map_err(Failure::CouldNotRun)?;
        let to = commit_of(inputs, &repo, &to)
            .ok_or_else(|| Failure::CouldNotRun(anyhow!("`{to}` names no commit to check")))?;
        return pre_push(inputs, &repo, &to, range, base.is_none());
    }
    // The checkout's own files load and prove too, so a pull request cannot merge a set that stops the gate.
    let own_rules = rules::load(inputs, true)?;
    let base = base.ok_or_else(|| Failure::CouldNotRun(anyhow!("gate pr needs --base <ref>")))?;
    let range = since_merge_base(inputs, &repo, base, "HEAD").map_err(Failure::CouldNotRun)?;
    let paths = range_paths(inputs, &repo, &range).map_err(Failure::CouldNotRun)?;
    let changed = check::without_rule_dirs(paths.clone());
    baseline::read_all(&repo, true).map_err(Failure::CouldNotRun)?;
    exceptions::read(&repo).map_err(Failure::CouldNotRun)?;
    let own_config = config::load(inputs).map_err(Failure::CouldNotRun)?.config;
    let judged_by = base::load(inputs, &repo, base)?;
    // What this pull request merges judges the next one, so read it the same way.
    let merged = match &range {
        Range::Diff { to, .. } if base::touches_rules(&paths) => {
            Some(base::load_merged(inputs, &repo, to)?)
        }
        _ => None,
    };
    let runtime = strictest(own_config.sandbox.runtime, judged_by.config.sandbox.runtime);
    let (config, exceptions) = (&judged_by.config, judged_by.exceptions.clone());
    let mut baseline = judged_by.baseline.clone();
    let today = exceptions::today();
    let gated = gated(&judged_by.rules);
    let settings = &config.judge;
    let to_prove = merged.as_ref().map_or(&own_rules, |merged| &merged.rules);
    let warn_proofs = check::warn_only(to_prove);
    let proofs = failing_proofs(to_prove, runtime);
    let mut changes = Vec::new();
    let mut renames = BTreeMap::new();
    let mut notices = Vec::new();
    if let Range::Diff { from, to } = &range {
        if !judged_by.set_up {
            notices.push(NO_BASE_RULES.to_owned());
        }
        changes = base::changes(inputs, &repo, from, to).map_err(Failure::CouldNotRun)?;
        notices.extend(base::edited_programs(&gated, &paths));
        renames = base::follow_renames(inputs, &repo, from, to, &mut baseline)
            .map_err(Failure::CouldNotRun)?;
    }
    let mut warnings: Vec<String> = ignored_entries(&baseline).chain(notices).collect();
    let skipped = inactive_judges(&gated, settings);
    let mut checked = check::run_rules(gated.iter().copied(), &repo, &changed, true);
    let mut waived = 0;
    let active: Vec<&Resolved> = gated
        .iter()
        .copied()
        .filter(|resolved| !skipped.iter().any(|(id, _)| *id == resolved.id))
        .collect();
    let mut judged = run_judges(
        inputs,
        &repo,
        &range,
        &active,
        &changed,
        settings,
        &mut warnings,
    );
    for (id, reason) in exceptions::waive(&mut judged, &exceptions, today) {
        warnings.push(format!(
            "judge {id} could not run and is excepted on every path: {}",
            check::terminal_safe(&reason)
        ));
        waived += 1;
    }
    checked.extend(judged);
    accept_attachments(
        inputs,
        config,
        &repo,
        &gated,
        &mut checked,
        forge_for,
        &mut warnings,
    );
    let mut ignores = Ignores::new(
        ignores::read_files(&repo, &changed),
        &judged_by.rules,
        |name| rules::named(&own_rules, name).is_ok(),
    );
    ignores.count(&checked);
    let past = Past {
        vars: &inputs.vars,
        repo: &repo,
        from: range.from(),
        remotes: false,
        own_baseline: true,
        renames,
        text: Text::Disk,
        written_at: WrittenAt::default(),
    };
    let (checked, known) = apply_baseline(checked, &gated, &baseline, &past, &mut warnings);
    let (checked, excepted) = exceptions::apply(ignores.apply(checked), &exceptions, today);
    Ok(Report {
        rules_from: Some(judged_by.commit.clone()),
        rules: gated.iter().copied().cloned().collect(),
        hints: Vec::new(),
        changes,
        range,
        proofs,
        warn_proofs,
        checked,
        warn_only: check::warn_only(gated.iter().copied()),
        known: known.len(),
        known_in: vec![SHARED_BASELINE.to_owned()],
        excepted: excepted + waived,
        ignores: ignores.notes(),
        expired: expired(exceptions, today),
        warnings,
        skipped,
    })
}

/// Judges the commit `to`, whatever the working tree holds. `remotes`: lines any
/// remote branch has are old.
fn pre_push(
    inputs: &Inputs,
    repo: &Path,
    to: &str,
    range: Range,
    remotes: bool,
) -> Result<Report, Failure> {
    let judged_by = base::load_pushed(inputs, repo, to)?;
    let (own_rules, own_config);
    let (rules, runtime, baseline, exceptions) = match &judged_by {
        Some(held) => (
            &held.rules,
            held.config.sandbox.runtime,
            held.baseline.clone(),
            held.exceptions.clone(),
        ),
        None => {
            own_rules = rules::load(inputs, false)?;
            own_config = config::load(inputs).map_err(Failure::CouldNotRun)?.config;
            (
                &own_rules,
                own_config.sandbox.runtime,
                baseline::read_all(repo, false).map_err(Failure::CouldNotRun)?,
                exceptions::read(repo).map_err(Failure::CouldNotRun)?,
            )
        }
    };
    let today = exceptions::today();
    let gated = gated(rules);
    let head = commit_of(inputs, repo, "HEAD");
    let mut warnings: Vec<String> = ignored_entries(&baseline).collect();
    if judged_by.is_some() && head.as_deref() == Some(to) {
        warnings.extend(uncommitted_rules(
            &base::uncommitted(inputs, repo).map_err(Failure::CouldNotRun)?,
        ));
    }
    let from = range.from();
    let snapshot =
        Snapshot::new(&inputs.vars, repo, from.as_deref(), to).map_err(Failure::CouldNotRun)?;
    let (checked, comments) = snapshot.run_rules(&gated, &mut warnings);
    let mut ignores = Ignores::new(comments, rules, |_| false);
    ignores.count(&checked);
    let found = shapes(&ignores.apply(checked.clone()));
    let past = Past {
        vars: &inputs.vars,
        repo,
        from: from.clone(),
        remotes,
        own_baseline: false,
        renames: BTreeMap::new(),
        text: Text::Commit(to.to_owned()),
        written_at: WrittenAt::default(),
    };
    let (checked, known) = apply_baseline(checked, &gated, &baseline, &past, &mut warnings);
    let (checked, excepted) = exceptions::apply(ignores.apply(checked), &exceptions, today);
    let hints = hints(inputs, repo, from.as_deref(), to, &gated, &checked, &found);
    Ok(Report {
        rules_from: judged_by.as_ref().map(|held| held.commit.clone()),
        rules: gated.iter().copied().cloned().collect(),
        hints,
        changes: Vec::new(),
        range,
        proofs: failing_proofs(rules, runtime),
        warn_proofs: check::warn_only(rules),
        checked,
        warn_only: check::warn_only(gated.iter().copied()),
        known: known.len(),
        known_in: baseline::files_with(repo, &known.into_iter().collect()),
        excepted,
        ignores: ignores.notes(),
        expired: expired(exceptions, today),
        warnings,
        skipped: skipped_needs(&gated),
    })
}

fn uncommitted_rules(paths: &[String]) -> Option<String> {
    let first = check::terminal_safe(paths.first()?);
    let rest = match paths.len() - 1 {
        0 => String::new(),
        more => format!(" and {more} more"),
    };
    Some(format!(
        "your uncommitted change to {first}{rest} does not count; the push is judged by what the commit holds"
    ))
}

/// How often each rule matched each text in each file: (rule, path, shape).
type Shapes = HashMap<(String, String, String), usize>;

fn shapes(checked: &[Checked]) -> Shapes {
    let mut shapes = Shapes::new();
    for item in checked {
        if let Outcome::Fired(findings) = &item.outcome {
            for (path, shape) in findings.iter().filter_map(located) {
                *shapes.entry((item.id.clone(), path, shape)).or_default() += 1;
            }
        }
    }
    shapes
}

fn located(finding: &Finding) -> Option<(String, String)> {
    let path = finding.path.as_ref()?.to_string_lossy().into_owned();
    Some((path, baseline::shape(finding.text.as_deref()?)))
}

/// Says which findings the working tree no longer has, when it continues the pushed commit.
fn hints(
    inputs: &Inputs,
    repo: &Path,
    from: Option<&str>,
    to: &str,
    gated: &[&Resolved],
    checked: &[Checked],
    found: &Shapes,
) -> Vec<String> {
    let fired: Vec<&Checked> = checked
        .iter()
        .filter(|item| matches!(item.outcome, Outcome::Fired(_)))
        .collect();
    let continues = || {
        sources::git(
            &inputs.vars,
            repo,
            &["merge-base", "--is-ancestor", to, "HEAD"],
        )
        .is_ok()
    };
    if fired.is_empty() || !continues() {
        return Vec::new();
    }
    let mut unfixed = BTreeSet::new();
    let mut fixed = BTreeSet::new();
    let mut hints = Vec::new();
    for item in fired {
        let Outcome::Fired(findings) = &item.outcome else {
            continue;
        };
        let Some(resolved) = gated.iter().find(|resolved| resolved.id == item.id) else {
            continue;
        };
        match &resolved.rule.check {
            Check::AstGrep { file } => {
                for (key, reported) in shapes(std::slice::from_ref(item)) {
                    let (_, path, shape) = &key;
                    let left = folder_matches(repo, file, &item.id, path, shape);
                    let allowed = found
                        .get(&key)
                        .map_or(0, |all| all.saturating_sub(reported));
                    if left.is_some_and(|left| left <= allowed) {
                        fixed.insert(path.clone());
                    } else {
                        unfixed.insert(path.clone());
                    }
                }
            }
            Check::Diff {
                when_changed,
                require_changed,
            } if !findings.is_empty() => {
                let Some(paths) =
                    from.and_then(|from| check::changed_paths(inputs, repo, from).ok())
                else {
                    continue;
                };
                if diff::run(when_changed, require_changed, &paths) == Outcome::Clean {
                    hints.push(format!(
                        "the change {} asks for is in your folder but not in the commit you are pushing; commit it, or push the commit that has it",
                        item.id
                    ));
                }
            }
            _ => {}
        }
    }
    for path in fixed.difference(&unfixed) {
        let committed = sources::git(
            &inputs.vars,
            repo,
            &["--literal-pathspecs", "diff", "--quiet", "HEAD", "--", path],
        )
        .is_ok();
        let path = check::terminal_safe(path);
        hints.push(if committed {
            format!("{path} is fixed in the commit checked out but not in the commit you are pushing; push the commit with the fix")
        } else {
            format!("{path} is fixed in your folder but not in the commit you are pushing; commit the fix")
        });
    }
    hints
}

/// How many matches of `shape` the folder's copy of `path` has and does not ignore; none when it is gone.
fn folder_matches(
    repo: &Path,
    check_file: &Path,
    id: &str,
    path: &str,
    shape: &str,
) -> Option<usize> {
    let file = repo.join(path.split('/').collect::<PathBuf>());
    let text = match std::fs::read_to_string(file) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Some(0),
        Err(_) => return None,
    };
    let found = astgrep::scan_source(check_file, path, &text).ok()?;
    let comments = ignores::read(path, &text);
    Some(
        found
            .iter()
            .filter(|hit| {
                let line = hit.finding.line;
                !line.is_some_and(|line| ignores::covered(&comments, id, line))
            })
            .filter_map(|hit| hit.finding.text.as_deref())
            .filter(|text| baseline::shape(text) == shape)
            .count(),
    )
}

fn ignored_entries(baseline: &Baseline) -> impl Iterator<Item = String> + '_ {
    baseline::ignored(baseline).map(|entry| {
        format!(
            "baseline entry for {} ignored: {}",
            entry.rule,
            baseline::NATIVE_HINT
        )
    })
}

fn failing_proofs(rules: &[Resolved], runtime: Runtime) -> Vec<(String, Validity)> {
    proved(rules)
        .into_iter()
        .filter(|resolved| needs_proof(&resolved.rule.check))
        .filter_map(|resolved| match proof_validity(resolved, runtime) {
            Validity::Valid => None,
            other => Some((resolved.id.clone(), other)),
        })
        .collect()
}

fn expired(exceptions: Vec<Exception>, today: jiff::civil::Date) -> Vec<Exception> {
    exceptions
        .into_iter()
        .filter(|exception| !exception.is_live(today))
        .collect()
}

/// The gated rules with `[needs]`, which `pre-push` skips, and why.
fn skipped_needs(gated: &[&Resolved]) -> Vec<(String, String)> {
    gated
        .iter()
        .filter(|resolved| !resolved.rule.needs.is_empty())
        .map(|resolved| {
            (
                resolved.id.clone(),
                format!("needs {}", needs::describe(&resolved.rule.needs)),
            )
        })
        .collect()
}

/// The gated judge rules whose precision gate has not passed, which `pr` skips, and why.
fn inactive_judges(gated: &[&Resolved], settings: &config::Judge) -> Vec<(String, String)> {
    gated
        .iter()
        .filter(|resolved| matches!(resolved.rule.check, Check::Judge { .. }))
        .filter_map(|resolved| {
            precision::inactive_reason(&resolved.rule, settings)
                .map(|reason| (resolved.id.clone(), reason))
        })
        .collect()
}

/// Runs the judge rules among `gated` on the range's changed paths. Their
/// findings never enter the baseline.
fn run_judges(
    inputs: &Inputs,
    repo: &Path,
    range: &Range,
    gated: &[&Resolved],
    changed: &[String],
    settings: &config::Judge,
    warnings: &mut Vec<String>,
) -> Vec<Checked> {
    gated
        .iter()
        .filter(|resolved| matches!(resolved.rule.check, Check::Judge { .. }))
        .map(|resolved| {
            let judged = match range {
                Range::Diff { from, to } => {
                    judge::run(inputs, repo, from, to, resolved, changed, settings)
                }
                Range::AllTracked => Judged {
                    outcome: Outcome::CouldNotRun(
                        "judge rules need a commit range; pass --base".to_owned(),
                    ),
                    dropped: 0,
                },
            };
            if judged.dropped > 0 {
                warnings.push(format!(
                    "judge {}: dropped {} ungrounded finding(s)",
                    resolved.id, judged.dropped
                ));
            }
            Checked {
                id: resolved.id.clone(),
                outcome: judged.outcome,
            }
        })
        .collect()
}

/// A diff rule that fired because `require_changed` found no changed path is
/// satisfied when the pull request's description or comments link an
/// attachment of a type `require_changed` names. Any failure to read the
/// pull request leaves the rule fired and adds one warning.
fn accept_attachments(
    inputs: &Inputs,
    config: &Config,
    repo: &Path,
    gated: &[&Resolved],
    checked: &mut [Checked],
    forge_for: ForgeFor,
    warnings: &mut Vec<String>,
) {
    let mut text: Option<Option<String>> = None;
    for item in checked.iter_mut() {
        if !matches!(item.outcome, Outcome::Fired(_)) {
            continue;
        }
        let Some(Check::Diff {
            require_changed, ..
        }) = gated
            .iter()
            .find(|resolved| resolved.id == item.id)
            .map(|resolved| &resolved.rule.check)
        else {
            continue;
        };
        let text = text.get_or_insert_with(|| match pr_text(inputs, config, repo, forge_for) {
            Ok(text) => Some(text),
            Err(error) => {
                warnings.push(format!(
                    "could not read the pull request for attachment evidence: {error:#}; diff rules fire on the diff alone"
                ));
                None
            }
        });
        if text
            .as_deref()
            .is_some_and(|text| attachments::satisfies(text, require_changed))
        {
            item.outcome = Outcome::Clean;
        }
    }
}

/// The description and comments of the open pull request for the current branch.
fn pr_text(inputs: &Inputs, config: &Config, repo: &Path, forge_for: ForgeFor) -> Result<String> {
    let branch = sources::git(&inputs.vars, repo, &["rev-parse", "--abbrev-ref", "HEAD"])?;
    if branch == "HEAD" {
        return Err(anyhow!(
            "HEAD is detached, so the branch has no pull request"
        ));
    }
    let kind = forge::select(config.forge, forge::origin_url(repo)?.as_deref())?;
    let backend = forge_for(kind, repo);
    let pr = backend
        .find_open(&branch)?
        .ok_or_else(|| anyhow!("no open pull request for branch `{branch}`"))?;
    let text = backend.read(pr.number)?;
    Ok(std::iter::once(text.description)
        .chain(text.comments)
        .collect::<Vec<_>>()
        .join("\n"))
}

/// The violations the gated rules find in every tracked file now. Diff and
/// native rules do not run: their findings are never baselined. Findings a live
/// exception or a comment covers are left out, so they fail the gate once that is gone. A rule that could not run fails the whole update, so a partial
/// baseline is never written.
pub fn current_baseline(inputs: &Inputs) -> Result<(PathBuf, Baseline), Failure> {
    let rules = rules::load(inputs, false)?;
    let repo = config::repo_root(&inputs.cwd)
        .ok_or_else(|| Failure::CouldNotRun(anyhow!("not inside a git repository")))?;
    let tracked = changed(inputs, &repo, &Range::AllTracked).map_err(Failure::CouldNotRun)?;
    let exceptions = exceptions::read(&repo).map_err(Failure::CouldNotRun)?;
    let gated: Vec<&Resolved> = gated(&rules)
        .into_iter()
        .filter(|resolved| {
            !matches!(
                resolved.rule.check,
                Check::Diff { .. } | Check::Native { .. }
            )
        })
        .collect();
    let checks: HashMap<&str, &Check> = gated
        .iter()
        .map(|resolved| (resolved.id.as_str(), &resolved.rule.check))
        .collect();
    let mut baseline = Baseline::default();
    let ignores = Ignores::new(ignores::read_files(&repo, &tracked), &rules, |_| false);
    let (checked, _) = exceptions::apply(
        ignores.apply(check::run_rules(
            gated.iter().copied(),
            &repo,
            &tracked,
            false,
        )),
        &exceptions,
        exceptions::today(),
    );
    for item in checked {
        match item.outcome {
            Outcome::Clean => {}
            Outcome::Fired(findings) => {
                baseline.record(&item.id, checks[item.id.as_str()], &repo, &findings)
            }
            Outcome::CouldNotRun(reason) => {
                return Err(Failure::CouldNotRun(anyhow!(
                    "{}: could not run: {}",
                    item.id,
                    check::terminal_safe(&reason)
                )))
            }
        }
    }
    Ok((repo, baseline))
}

/// Writes the existing hits of one rule into the baseline, so an accepted
/// rule does not fail the gate on code that predates it. `rule_id` is the
/// qualified id; a local rule's entries go to the local baseline file.
/// Entries of other rules stay as they are.
pub fn baseline_rule(inputs: &Inputs, rule_id: &str) -> Result<PathBuf, Failure> {
    let (repo, current) = current_baseline(inputs)?;
    let ours = current
        .entries
        .into_iter()
        .filter(|entry| entry.rule == rule_id)
        .collect();
    baseline::replace_rule(&repo, rule_id, ours).map_err(Failure::CouldNotRun)
}

/// The rules the gate runs: active and in block or warn mode.
pub fn gated(rules: &[Resolved]) -> Vec<&Resolved> {
    rules
        .iter()
        .filter(|resolved| {
            resolved.rule.status == Status::Active && resolved.rule.mode.runs_in_gate()
        })
        .collect()
}

/// The rules whose proofs the gate checks: the gated rules plus the active
/// steer rules, which the gate never runs but which act in every agent.
pub fn proved(rules: &[Resolved]) -> Vec<&Resolved> {
    rules
        .iter()
        .filter(|resolved| {
            resolved.rule.status == Status::Active
                && (resolved.rule.mode.runs_in_gate()
                    || matches!(resolved.rule.check, Check::Steer(_)))
        })
        .collect()
}

/// OpenShell when either side requires it: a pull request cannot drop the
/// requirement, and one that adds it must already meet it.
fn strictest(own: Runtime, base: Runtime) -> Runtime {
    if own == Runtime::Openshell || base == Runtime::Openshell {
        Runtime::Openshell
    } else {
        Runtime::Local
    }
}

/// Whether the rule's proof stands for this binary under `sandbox.runtime`.
/// `proof.json` is text anybody can write, so this reruns the fixtures. A shipped
/// example comes out of this binary without one, so the rerun is its proof.
pub fn proof_validity(entry: &Resolved, runtime: Runtime) -> Validity {
    if entry.layer != Layer::Example {
        let validity = proof::validity_under(&entry.rule, runtime);
        if validity != Validity::Valid {
            return validity;
        }
    }
    rerun(&entry.rule)
}

/// Replays a steer rule's fixtures with the matcher, any other's with the checker in this process.
fn rerun(rule: &Rule) -> Validity {
    let dir = proof::rule_dir(rule);
    let (what, verdict) = match &rule.check {
        Check::Steer(steer) => (
            "matcher replay",
            crate::steer::replay_for(dir, steer, rule.checkout),
        ),
        Check::AstGrep { .. } | Check::Diff { .. } => (
            "rerun of its fixtures",
            // InProcess starts no checker, so the path stays empty.
            replay_dir(dir, Path::new(""), &InProcess(LIMITS)),
        ),
        Check::Native { .. } | Check::Judge { .. } => return Validity::Valid,
    };
    match verdict {
        Verdict::Proven => Validity::Valid,
        Verdict::Rejected(reason) => Validity::NotProven(format!("{what}: {reason}")),
        Verdict::CouldNotRun(reason) => {
            Validity::NotProven(format!("{what} could not run: {reason}"))
        }
    }
}

/// Native-linter and judge rules are exempt from replay proofs: replay cannot run
/// their toolchain or model. The gate still runs them.
pub fn needs_proof(check: &Check) -> bool {
    !matches!(check, Check::Native { .. } | Check::Judge { .. })
}

/// `<id> skipped: <reason>`, the warning for a rule the stage did not run.
pub fn skip_warning(id: &str, reason: &str) -> String {
    format!("{id} skipped: {reason}")
}

/// The note for one rule change in the pull request, or in the branch before a commit.
pub fn change_note(stage: Stage, change: &str) -> String {
    let what = match stage {
        Stage::PreCommit => "this branch",
        Stage::PrePush | Stage::Pr => "this pull request",
    };
    format!(
        "{what} {}; it takes effect after the merge",
        check::terminal_safe(change)
    )
}

pub fn describe(id: &str, validity: &Validity) -> String {
    match validity {
        Validity::Valid => format!("{id}: proof is valid"),
        Validity::Missing => {
            format!(
                "{id}: no replay proof (proof.json); run {} replay {id}",
                hooks::command_name()
            )
        }
        Validity::Stale(reason) => {
            format!(
                "{id}: stale replay proof: {reason}; run {} replay {id}",
                hooks::command_name()
            )
        }
        Validity::NotProven(reason) => format!("{id}: replay proof not accepted: {reason}"),
    }
}

impl Range {
    fn from(&self) -> Option<String> {
        match self {
            Range::Diff { from, .. } => Some(from.clone()),
            Range::AllTracked => None,
        }
    }
}

/// What `pre-push` checks without git's stdin, and the revision that ends it.
fn range(inputs: &Inputs, repo: &Path, base: Option<&str>) -> Result<(Range, String)> {
    const HEAD: &str = "HEAD";
    if let Some(base) = base {
        return Ok((since_merge_base(inputs, repo, base, HEAD)?, HEAD.to_owned()));
    }
    if let (Some(from), Some(to)) = (inputs.vars.get(FROM_REF), inputs.vars.get(TO_REF)) {
        let range = Range::Diff {
            from: from.clone(),
            to: to.clone(),
        };
        return Ok((range, to.clone()));
    }
    if let Some(name) = inputs.vars.get(LOCAL_BRANCH) {
        if let Some(to) = commit_of(inputs, repo, name) {
            let pushed = Pushed {
                name: name.clone(),
                from: None,
                to: to.clone(),
            };
            return Ok((pushed_range(inputs, repo, &pushed), to));
        }
    }
    let range = match upstream(inputs, repo, "") {
        Some(upstream) => since_merge_base(inputs, repo, &upstream, HEAD)?,
        None => Range::AllTracked,
    };
    Ok((range, HEAD.to_owned()))
}

/// The range of one pushed ref. A ref the remote has no commit of, root included,
/// counts from its upstream on another remote, else every file counts.
fn pushed_range(inputs: &Inputs, repo: &Path, pushed: &Pushed) -> Range {
    if let Some(from) = &pushed.from {
        return Range::Diff {
            from: from.clone(),
            to: pushed.to.clone(),
        };
    }
    let branch = pushed.name.strip_prefix("refs/heads/");
    branch
        .or((pushed.name == "HEAD").then_some(""))
        .and_then(|branch| upstream(inputs, repo, branch))
        .and_then(|upstream| since_merge_base(inputs, repo, &upstream, &pushed.to).ok())
        .unwrap_or(Range::AllTracked)
}

/// The upstream of `branch`, or of the one checked out when it is empty.
fn upstream(inputs: &Inputs, repo: &Path, branch: &str) -> Option<String> {
    let name = format!("{branch}@{{upstream}}");
    let args = ["rev-parse", "--abbrev-ref", "--symbolic-full-name", &name];
    first_line(inputs, repo, &args)
}

/// The commit `rev` names, through a tag.
fn commit_of(inputs: &Inputs, repo: &Path, rev: &str) -> Option<String> {
    let name = format!("{rev}^{{commit}}");
    first_line(inputs, repo, &["rev-parse", "--verify", "--quiet", &name])
}

fn first_line(inputs: &Inputs, repo: &Path, args: &[&str]) -> Option<String> {
    check::git_paths(inputs, repo, args)
        .ok()?
        .into_iter()
        .next()
}

/// The refs git's pre-push hook names on stdin, one line per ref:
/// `<local ref> <local id> <remote ref> <remote id>`, and a warning for each that
/// holds no commit. A deleted ref sends nothing. A new branch counts from its
/// first commit `remote` lacks; no `from` means the remote has no commit to
/// compare with.
pub fn pushed(
    inputs: &Inputs,
    repo: &Path,
    remote: &str,
    updates: &str,
) -> Result<(Vec<Pushed>, Vec<String>)> {
    let is_zero = |id: &str| id.bytes().all(|byte| byte == b'0');
    let mut found: Vec<Pushed> = Vec::new();
    let mut warnings = Vec::new();
    for line in updates.lines().filter(|line| !line.trim().is_empty()) {
        // The local side may be an expression with spaces, such as `HEAD@{1 day ago}`.
        let fields: Vec<&str> = line.rsplitn(4, ' ').collect();
        let [theirs, _, local, name] = fields.as_slice() else {
            return Err(anyhow!("cannot read git's pre-push line `{line}`"));
        };
        if is_zero(local) {
            continue;
        }
        let Some(to) = commit_of(inputs, repo, local) else {
            warnings.push(format!(
                "{name} is not a commit, so the gate did not judge it"
            ));
            continue;
        };
        let theirs = (!is_zero(theirs))
            .then(|| commit_of(inputs, repo, theirs))
            .flatten();
        let from = match theirs {
            Some(theirs) => Some(theirs),
            None => {
                let new = check::git_paths(
                    inputs,
                    repo,
                    &[
                        "rev-list",
                        "--topo-order",
                        "--reverse",
                        &to,
                        "--not",
                        &format!("--remotes={remote}"),
                    ],
                )?;
                let Some(first) = new.first() else {
                    continue;
                };
                commit_of(inputs, repo, &format!("{first}^"))
            }
        };
        if !found.iter().any(|ours| ours.from == from && ours.to == to) {
            found.push(Pushed {
                name: (*name).to_owned(),
                from,
                to,
            });
        }
    }
    Ok((found, warnings))
}

fn since_merge_base(inputs: &Inputs, repo: &Path, base: &str, to: &str) -> Result<Range> {
    let from = check::git_paths(inputs, repo, &["merge-base", base, to])?
        .into_iter()
        .next()
        .ok_or_else(|| anyhow!("{base} and {to} share no commit"))?;
    Ok(Range::Diff {
        from,
        to: to.to_owned(),
    })
}

/// The range's paths, minus the project's rule directories: their
/// `fixtures/bad.*` exist to violate the rule.
fn changed(inputs: &Inputs, repo: &Path, range: &Range) -> Result<Vec<String>> {
    range_paths(inputs, repo, range).map(check::without_rule_dirs)
}

fn range_paths(inputs: &Inputs, repo: &Path, range: &Range) -> Result<Vec<String>> {
    match range {
        Range::Diff { from, to } => {
            check::git_names(inputs, repo, &["diff", "-z", "--name-only", from, to])
        }
        Range::AllTracked => check::git_names(inputs, repo, &["ls-files", "-z"]),
    }
}

/// Removes the findings `baseline` covers, given what the files held in the
/// `past`. Returns the remaining outcomes, and the rule and path of each finding it removed.
pub fn apply_baseline(
    checked: Vec<Checked>,
    gated: &[&Resolved],
    baseline: &Baseline,
    past: &Past,
    warnings: &mut Vec<String>,
) -> (Vec<Checked>, Vec<(String, String)>) {
    let checks: HashMap<&str, &Check> = gated
        .iter()
        .map(|resolved| (resolved.id.as_str(), &resolved.rule.check))
        .collect();
    let mut known = Vec::new();
    let checked = checked
        .into_iter()
        .map(|item| {
            let (Outcome::Fired(findings), Check::AstGrep { file }) =
                (&item.outcome, checks[item.id.as_str()])
            else {
                return item;
            };
            let new =
                known::new_findings(&item.id, file, findings.clone(), baseline, past, warnings);
            let paths = |findings: &[Finding]| -> Vec<String> {
                let paths = findings.iter().filter_map(|found| found.path.as_deref());
                paths
                    .map(|path| baseline::relative(past.repo, path))
                    .collect()
            };
            let mut left = paths(&new);
            for path in paths(findings) {
                match left.iter().position(|new| *new == path) {
                    Some(at) => drop(left.swap_remove(at)),
                    None => known.push((item.id.clone(), path)),
                }
            }
            Checked {
                outcome: if new.is_empty() {
                    Outcome::Clean
                } else {
                    Outcome::Fired(new)
                },
                id: item.id,
            }
        })
        .collect();
    (checked, known)
}
