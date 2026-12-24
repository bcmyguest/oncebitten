//! `oncebitten gate`: the blocking check behind the pre-push hook and CI. It
//! runs the active block rules on the paths a push or pull request changes,
//! requires replay proofs (for active steer rules too), and lets baselined
//! violations through. `pr` judges with the base commit's rules (`base.rs`).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use anyhow::{anyhow, Result};

use crate::attachments;
use crate::base;
use crate::baseline::{self, Baseline};
use crate::check::{self, Checked};
use crate::config::{self, Config, Inputs, Runtime};
use crate::engine::judge::{self, Judged};
use crate::engine::{Finding, Outcome};
use crate::exceptions::{self, Exception};
use crate::forge::{self, Forge};
use crate::hooks;
use crate::known::{self, Past, WrittenAt};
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

/// The baseline that judges a pull request, as its messages name it.
const SHARED_BASELINE: &str = ".oncebitten/baseline.json";
/// The warning when the base branch has no `.oncebitten/`.
const NO_BASE_RULES: &str =
    "the base has no .oncebitten/, so no rule gated this pull request; rules it adds gate the next one";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    PrePush,
    Pr,
}

/// What the gate checked and which paths it checked them on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Range {
    Diff { from: String, to: String },
    AllTracked,
}

pub struct Report {
    pub range: Range,
    /// The commit whose rules judged a pull request; `None` for pre-push, which reads the checkout.
    pub rules_from: Option<String>,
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

/// `run`, with the forge `gate pr` reads attachment evidence from. `pre-push`
/// never calls it.
pub fn run_with_forge(
    inputs: &Inputs,
    stage: Stage,
    base: Option<&str>,
    forge_for: ForgeFor,
) -> Result<Report, Failure> {
    // The checkout's own files load and prove at both stages, so a pull request cannot merge a set that stops the gate.
    let own_rules = rules::load(inputs, stage == Stage::Pr)?;
    let repo = config::repo_root(&inputs.cwd)
        .ok_or_else(|| Failure::CouldNotRun(anyhow!("not inside a git repository")))?;
    let range = range(inputs, &repo, stage, base).map_err(Failure::CouldNotRun)?;
    let paths = range_paths(inputs, &repo, &range).map_err(Failure::CouldNotRun)?;
    let changed = check::without_rule_dirs(paths.clone());
    let own_baseline =
        baseline::read_all(&repo, stage == Stage::Pr).map_err(Failure::CouldNotRun)?;
    let own_exceptions = exceptions::read(&repo).map_err(Failure::CouldNotRun)?;
    let own_config = config::load(inputs).map_err(Failure::CouldNotRun)?.config;
    let judged_by = match (stage, base) {
        (Stage::Pr, Some(base)) => Some(base::load(inputs, &repo, base)?),
        _ => None,
    };
    // What this pull request merges judges the next one, so read it the same way.
    let merged = match (&judged_by, &range) {
        (Some(_), Range::Diff { to, .. }) if base::touches_rules(&paths) => {
            Some(base::load_merged(inputs, &repo, to)?)
        }
        _ => None,
    };
    let runtime = strictest(
        own_config.sandbox.runtime,
        judged_by.as_ref().map(|base| base.config.sandbox.runtime),
    );
    let (rules, config, mut baseline, exceptions) = match &judged_by {
        Some(base) => (
            &base.rules,
            &base.config,
            base.baseline.clone(),
            base.exceptions.clone(),
        ),
        None => (&own_rules, &own_config, own_baseline, own_exceptions),
    };
    let today = exceptions::today();
    let gated = gated(rules);
    let settings = &config.judge;
    let to_prove = merged.as_ref().map_or(&own_rules, |merged| &merged.rules);
    let warn_proofs = check::warn_only(to_prove);
    let proofs = proved(to_prove)
        .into_iter()
        .filter(|resolved| needs_proof(&resolved.rule.check))
        .filter_map(|resolved| match proof_validity(resolved, runtime) {
            Validity::Valid => None,
            other => Some((resolved.id.clone(), other)),
        })
        .collect();
    let mut changes = Vec::new();
    let mut renames = BTreeMap::new();
    let mut notices = Vec::new();
    if let (Some(judged_by), Range::Diff { from, to }) = (&judged_by, &range) {
        if !judged_by.set_up {
            notices.push(NO_BASE_RULES.to_owned());
        }
        changes = base::changes(inputs, &repo, from, to).map_err(Failure::CouldNotRun)?;
        notices.extend(base::edited_programs(&gated, &paths));
        renames = base::follow_renames(inputs, &repo, from, to, &mut baseline)
            .map_err(Failure::CouldNotRun)?;
    }
    let mut warnings: Vec<String> = baseline::ignored(&baseline)
        .map(|entry| {
            format!(
                "baseline entry for {} ignored: {}",
                entry.rule,
                baseline::NATIVE_HINT
            )
        })
        .chain(notices)
        .collect();
    let skipped = match stage {
        Stage::PrePush => skipped_needs(&gated),
        Stage::Pr => inactive_judges(&gated, settings),
    };
    let mut checked = check::run_rules(gated.iter().copied(), &repo, &changed, stage == Stage::Pr);
    let mut waived = 0;
    if stage == Stage::Pr {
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
    }
    let past = Past {
        vars: &inputs.vars,
        repo: &repo,
        from: match &range {
            Range::Diff { from, .. } => Some(from.clone()),
            Range::AllTracked => None,
        },
        remotes: stage == Stage::PrePush && base.is_none(),
        own_baseline: judged_by.is_some(),
        renames,
        on_disk: true,
        text: None,
        written_at: WrittenAt::default(),
    };
    let (checked, known) = apply_baseline(checked, &gated, &baseline, &past, &mut warnings);
    let known_in = match &judged_by {
        Some(_) => vec![SHARED_BASELINE.to_owned()],
        None => baseline::files_with(&repo, &known.iter().cloned().collect()),
    };
    let (checked, excepted) = exceptions::apply(checked, &exceptions, today);
    let excepted = excepted + waived;
    let expired = exceptions
        .into_iter()
        .filter(|exception| !exception.is_live(today))
        .collect();
    Ok(Report {
        rules_from: judged_by.as_ref().map(|base| base.commit.clone()),
        changes,
        range,
        proofs,
        warn_proofs,
        checked,
        warn_only: check::warn_only(gated.iter().copied()),
        known: known.len(),
        known_in,
        excepted,
        expired,
        warnings,
        skipped,
    })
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
/// exception covers are left out, so they fail the gate once the exception
/// expires. A rule that could not run fails the whole update, so a partial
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
    let (checked, _) = exceptions::apply(
        check::run_rules(gated.iter().copied(), &repo, &tracked, false),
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
fn strictest(own: Runtime, base: Option<Runtime>) -> Runtime {
    if own == Runtime::Openshell || base == Some(Runtime::Openshell) {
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

/// The note for one rule change in the pull request.
pub fn change_note(change: &str) -> String {
    format!(
        "this pull request {}; it takes effect after the merge",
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

fn range(inputs: &Inputs, repo: &Path, stage: Stage, base: Option<&str>) -> Result<Range> {
    if let Some(base) = base {
        return since_merge_base(inputs, repo, base);
    }
    if stage == Stage::Pr {
        return Err(anyhow!("gate pr needs --base <ref>"));
    }
    if let (Some(from), Some(to)) = (inputs.vars.get(FROM_REF), inputs.vars.get(TO_REF)) {
        return Ok(Range::Diff {
            from: from.clone(),
            to: to.clone(),
        });
    }
    let upstream = check::git_paths(
        inputs,
        repo,
        &[
            "rev-parse",
            "--abbrev-ref",
            "--symbolic-full-name",
            "@{upstream}",
        ],
    );
    match upstream.ok().and_then(|lines| lines.into_iter().next()) {
        Some(upstream) => since_merge_base(inputs, repo, &upstream),
        None => Ok(Range::AllTracked),
    }
}

/// The `<from> <to>` pairs git's pre-push hook sends on stdin, one line per
/// ref: `<local ref> <local id> <remote ref> <remote id>`. A deleted ref sends
/// nothing. A new branch counts from its first commit `remote` lacks; `None`
/// as `from` means the remote has no commit to compare with.
pub fn pushed(
    inputs: &Inputs,
    repo: &Path,
    remote: &str,
    updates: &str,
) -> Result<Vec<(Option<String>, String)>> {
    let is_zero = |id: &str| id.bytes().all(|byte| byte == b'0');
    let mut ranges = Vec::new();
    for line in updates.lines().filter(|line| !line.trim().is_empty()) {
        let fields: Vec<&str> = line.split_whitespace().collect();
        let [_, local, _, theirs] = fields.as_slice() else {
            return Err(anyhow!("cannot read git's pre-push line `{line}`"));
        };
        if is_zero(local) {
            continue;
        }
        let known = |id: &str| check::git_paths(inputs, repo, &["cat-file", "-t", id]).is_ok();
        if !is_zero(theirs) && known(theirs) {
            ranges.push((Some((*theirs).to_owned()), (*local).to_owned()));
            continue;
        }
        let new = check::git_paths(
            inputs,
            repo,
            &[
                "rev-list",
                "--topo-order",
                "--reverse",
                local,
                "--not",
                &format!("--remotes={remote}"),
            ],
        )?;
        let Some(first) = new.first() else {
            continue;
        };
        let parent = check::git_paths(
            inputs,
            repo,
            &["rev-parse", "--verify", "--quiet", &format!("{first}^")],
        )
        .ok()
        .and_then(|lines| lines.into_iter().next());
        ranges.push((parent, (*local).to_owned()));
    }
    ranges.dedup();
    Ok(ranges)
}

fn since_merge_base(inputs: &Inputs, repo: &Path, base: &str) -> Result<Range> {
    let from = check::git_paths(inputs, repo, &["merge-base", base, "HEAD"])?
        .into_iter()
        .next()
        .ok_or_else(|| anyhow!("{base} and HEAD share no commit"))?;
    Ok(Range::Diff {
        from,
        to: "HEAD".to_owned(),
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
