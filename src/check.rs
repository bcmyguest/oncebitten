use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, Result};

use crate::config::{self, Inputs};
use crate::doctor::install_hint;
use crate::engine::{astgrep, diff, native, Finding, Outcome};
use crate::exceptions;
use crate::hooks;
use crate::ignores::{self, Ignores, Note};
use crate::needs;
use crate::registry::{Layer, Resolved};
use crate::rule::{Check, Mode, Status};
use crate::rules::{self, Failure};
use crate::sources::{git, git_bytes};

/// The project's rule directories. Their `fixtures/bad.*` exist to violate
/// the rule, so `check` and the gate never scan them.
pub const RULES_PREFIX: &str = ".oncebitten/rules/";
/// The local rule layer, treated the same way.
pub const LOCAL_RULES_PREFIX: &str = ".oncebitten/rules.local/";
// A visible marker, because GitHub Actions trims leading whitespace before matching `::`.
const CONTINUATION: &str = "\n  | ";
/// GitHub Actions' legacy workflow command prefix, and the inert form it becomes.
const LEGACY_COMMAND: &str = "##[";
const LEGACY_COMMAND_SPLIT: &str = "# #[";

#[derive(Clone)]
pub struct Checked {
    pub id: String,
    pub outcome: Outcome,
}

/// Outcomes with excepted findings removed, and how many were excepted.
pub struct Ran {
    pub checked: Vec<Checked>,
    pub excepted: usize,
    /// What the ignore comments in the changed files do.
    pub ignores: Vec<Note>,
    /// Ids of the `warn` rules, whose outcomes never change the exit code.
    pub warn_only: BTreeSet<String>,
    /// Rules skipped for their `[needs]`.
    pub warnings: Vec<String>,
}

pub fn run(inputs: &Inputs, base: &str) -> Result<Ran, Failure> {
    let rules = rules::load(inputs, false)?;
    let repo = config::repo_root(&inputs.cwd)
        .ok_or_else(|| Failure::CouldNotRun(anyhow!("not inside a git repository")))?;
    let exceptions = exceptions::read(&repo).map_err(Failure::CouldNotRun)?;
    let changed = changed_paths(inputs, &repo, base).map_err(Failure::CouldNotRun)?;
    let checked = run_rules(rules.iter(), &repo, &changed, false);
    let mut ignores = Ignores::new(ignores::read_files(&repo, &changed), &rules, |_| false);
    ignores.count(&checked);
    let (checked, excepted) =
        exceptions::apply(ignores.apply(checked), &exceptions, exceptions::today());
    Ok(Ran {
        checked,
        excepted,
        ignores: ignores.notes(),
        warn_only: warn_only(&rules),
        warnings: skipped_needs(rules.iter()),
    })
}

/// The ids of the `warn` rules among `rules`.
pub fn warn_only<'a>(rules: impl IntoIterator<Item = &'a Resolved>) -> BTreeSet<String> {
    rules
        .into_iter()
        .filter(|resolved| resolved.rule.mode == Mode::Warn)
        .map(|resolved| resolved.id.clone())
        .collect()
}

/// Runs the active block and warn rules among `rules` against the changed repo-relative
/// paths. Steer rules are skipped: they act in the agent, not on git changes.
/// Judge rules are skipped: `gate pr` runs them. Rules with `[needs]` run only
/// when `with_needs` is set.
pub fn run_rules<'a>(
    rules: impl IntoIterator<Item = &'a Resolved>,
    repo: &Path,
    changed: &[String],
    with_needs: bool,
) -> Vec<Checked> {
    rules
        .into_iter()
        .filter(|resolved| runs(resolved, with_needs))
        .map(|resolved| Checked {
            id: resolved.id.clone(),
            outcome: run_rule(resolved, repo, changed).or_message(&resolved.rule.description),
        })
        .collect()
}

/// Whether `run_rules` runs the rule: active, block or warn mode, not a judge, and
/// without `[needs]` unless `with_needs`.
pub fn runs(resolved: &Resolved, with_needs: bool) -> bool {
    resolved.rule.status == Status::Active
        && resolved.rule.mode.runs_in_gate()
        && !matches!(resolved.rule.check, Check::Judge { .. })
        && (with_needs || resolved.rule.needs.is_empty())
}

/// Runs `git -c core.quotePath=false <args>` in `repo` and returns its
/// non-empty output lines, such as a ref.
pub fn git_paths(inputs: &Inputs, repo: &Path, args: &[&str]) -> Result<Vec<String>> {
    let mut full = vec!["-c", "core.quotePath=false"];
    full.extend_from_slice(args);
    Ok(git(&inputs.vars, repo, &full)?
        .lines()
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect())
}

/// Runs `git -c core.quotePath=false <args>` in `repo` and returns the
/// NUL-separated paths in its output, untrimmed. `args` must include `-z`, so names
/// with tabs or newlines arrive intact. Each path is repo-relative and `/`-separated.
/// A name that is not UTF-8 is an error, so it cannot slip past a rule unchecked.
pub fn git_names(inputs: &Inputs, repo: &Path, args: &[&str]) -> Result<Vec<String>> {
    let mut full = vec!["-c", "core.quotePath=false"];
    full.extend_from_slice(args);
    git_bytes(&inputs.vars, repo, &full)?
        .split(|byte| *byte == 0)
        .filter(|name| !name.is_empty())
        .map(utf8_name)
        .collect()
}

pub fn utf8_name(name: &[u8]) -> Result<String> {
    String::from_utf8(name.to_vec()).map_err(|_| {
        anyhow!(
            "changed path {:?} is not UTF-8",
            String::from_utf8_lossy(name)
        )
    })
}

/// One warning per active block or warn rule that declares `[needs]`, for the stages
/// that skip such rules.
pub fn skipped_needs<'a>(rules: impl IntoIterator<Item = &'a Resolved>) -> Vec<String> {
    rules
        .into_iter()
        .filter(|resolved| {
            resolved.rule.status == Status::Active
                && resolved.rule.mode.runs_in_gate()
                && !resolved.rule.needs.is_empty()
        })
        .map(|resolved| {
            format!(
                "{} skipped: needs {}",
                resolved.id,
                needs::describe(&resolved.rule.needs)
            )
        })
        .collect()
}

/// How to get past a rule that could not run: what to repair, else how to turn it off.
pub fn way_out(inputs: &Inputs, repo: &Path, resolved: &Resolved) -> String {
    format!(
        "{}; or a person may turn the rule off: {}",
        repair(repo, resolved),
        turn_off(inputs, resolved)
    )
}

/// What makes a rule that could not run able to.
pub fn repair(repo: &Path, resolved: &Resolved) -> String {
    match &resolved.rule.check {
        Check::Native { command } => command
            .first()
            .filter(|program| native::find_program(program, repo).is_err())
            .map(|program| format!("get {program}: {}", install_hint(program))),
        _ => None,
    }
    .unwrap_or_else(|| "repair what stopped it".to_owned())
}

/// The command or the config line that turns the rule off.
pub fn turn_off(inputs: &Inputs, resolved: &Resolved) -> String {
    let id = &resolved.id;
    match &resolved.layer {
        Layer::Local | Layer::Project | Layer::Everywhere => {
            format!(
                "{} rules retire {id} --reason \"<why>\"",
                hooks::command_name()
            )
        }
        Layer::Example => format!(
            "delete \"{}\" from use_examples in {}",
            resolved.rule.id,
            listing_config(inputs, &resolved.rule.id)
        ),
        Layer::Source(name) => format!(
            "add a project rule that sets overrides = \"{id}\", or retire it in the rules repo `{name}`"
        ),
    }
}

/// The config file that lists the example `id`.
fn listing_config(inputs: &Inputs, id: &str) -> String {
    let Ok(paths) = config::config_paths(inputs) else {
        return "the config".to_owned();
    };
    let lists = |path: &PathBuf| {
        std::fs::read_to_string(path).is_ok_and(|text| text.contains(&format!("\"{id}\"")))
    };
    match paths.project {
        Some(project) if lists(&project) || !lists(&paths.user) => project,
        _ => paths.user,
    }
    .display()
    .to_string()
}

/// 2 if a rule could not run, 1 if one fired, 0 otherwise. Rules in
/// `warn_only` count for nothing.
pub fn exit_code(checked: &[Checked], warn_only: &BTreeSet<String>) -> i32 {
    let mut code = 0;
    for item in checked.iter().filter(|item| !warn_only.contains(&item.id)) {
        match item.outcome {
            Outcome::Clean => {}
            Outcome::Fired(_) => code = code.max(1),
            Outcome::CouldNotRun(_) => code = 2,
        }
    }
    code
}

pub fn format_finding(id: &str, finding: &Finding) -> String {
    terminal_safe(&match (&finding.path, finding.line) {
        (Some(path), Some(line)) => format!("{id}: {}:{line}: {}", path.display(), finding.message),
        (Some(path), None) => format!("{id}: {}: {}", path.display(), finding.message),
        (None, _) => format!("{id}: {}", finding.message),
    })
}

/// `text` with control characters other than `\n` replaced, each
/// continuation line prefixed and `##[` split, so tool or model output cannot
/// drive a terminal or start a CI workflow command such as `::error::` or a
/// legacy `##[error]`, which GitHub Actions matches anywhere in a line.
pub fn terminal_safe(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '\n' => CONTINUATION.to_owned(),
            c if c.is_control() => char::REPLACEMENT_CHARACTER.to_string(),
            c => c.to_string(),
        })
        .collect::<String>()
        .replace(LEGACY_COMMAND, LEGACY_COMMAND_SPLIT)
}

pub fn run_rule(resolved: &Resolved, repo: &Path, changed: &[String]) -> Outcome {
    let rule = &resolved.rule;
    let missing = needs::unmet(resolved);
    if !missing.is_empty() {
        return Outcome::CouldNotRun(format!("needs unmet: {}", missing.join("; ")));
    }
    match &rule.check {
        Check::AstGrep { file } => astgrep::run_in(file, repo, &existing_files(repo, changed)),
        Check::Native { command } => native::run_scoped(
            command,
            rule.files.as_deref(),
            &rule.fired_exit_codes,
            rule.fired_output_contains.as_deref(),
            &existing_files(repo, changed),
            repo,
        ),
        Check::Diff {
            when_changed,
            require_changed,
        } => diff::run(when_changed, require_changed, changed),
        Check::Steer(_) => {
            Outcome::CouldNotRun("steer rules have nothing to check in git".to_owned())
        }
        Check::Judge { .. } => Outcome::CouldNotRun("judge rules run only in gate pr".to_owned()),
    }
}

/// The changed paths that are still files, so a deleted path never reaches a tool.
pub fn existing_files(repo: &Path, changed: &[String]) -> Vec<String> {
    changed
        .iter()
        // git reports `/`-separated paths; join natively for Windows.
        .filter(|path| repo.join(path.split('/').collect::<PathBuf>()).is_file())
        .cloned()
        .collect()
}

/// The paths that differ between `base` and the working tree, plus untracked
/// files git does not ignore, minus the rule directories.
pub fn changed_paths(inputs: &Inputs, repo: &Path, base: &str) -> Result<Vec<String>> {
    let mut paths = git_names(inputs, repo, &["diff", "-z", "--name-only", base])?;
    paths.extend(git_names(
        inputs,
        repo,
        &["ls-files", "-z", "--others", "--exclude-standard"],
    )?);
    Ok(without_rule_dirs(paths))
}

/// Drops paths under [`RULES_PREFIX`] and [`LOCAL_RULES_PREFIX`].
pub fn without_rule_dirs(paths: Vec<String>) -> Vec<String> {
    paths
        .into_iter()
        .filter(|path| !path.starts_with(RULES_PREFIX) && !path.starts_with(LOCAL_RULES_PREFIX))
        .collect()
}
