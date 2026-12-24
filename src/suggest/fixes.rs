//! `oncebitten suggest --fixes`: at most once a week a model reads the fix pull
//! requests merged since the last run and drafts up to three rules from them.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::LazyLock;

use anyhow::{bail, Result};
use regex::Regex;

use super::{
    bound, header, section, untrusted_refusal, Candidate, Context, ENGINES, MAX_REJECTIONS,
    MAX_REJECTION_BYTES, MAX_RULES, MAX_RULE_BYTES, MAX_TOOLING, MAX_TOOLING_BYTES,
};
use crate::config;
use crate::corrections::{self, git, learn, Kind, ScanContext, Scope};
use crate::forge::{Forge, MergedPr};
use crate::redact::{redact, tokens};
use crate::review_agent;
use crate::reviews::{self, Shape};
use crate::rule::Mode;
use crate::triage::draft::Engine;

/// Drafts one run may queue. One run a week makes this the weekly limit too.
pub const MAX_DRAFTS: usize = 3;
/// Two hours short of a week, so a weekly cron job is never early.
pub const WEEK_MS: i64 = (7 * 24 - 2) * 3_600_000;
/// How far back a repository's first run reads.
pub const FIRST_RUN_DAYS: i64 = 30;
/// Pull request text one run sends. The next run goes on where this one stopped.
pub const MAX_INPUT_BYTES: usize = 160 * 1024;
const MAX_DIFF_BYTES: usize = 8 * 1024;
const MAX_BODY_BYTES: usize = 1500;
const MAX_LATER_FIXES: usize = 3;
const MAX_SIGNALS: usize = 20;
const MAX_SIGNAL_BYTES: usize = 3072;
const SHORT_SHA: usize = 7;
/// English text and code take about this many bytes per token.
const BYTES_PER_TOKEN: usize = 4;
const FILE_HEADER: &str = "diff --git ";

const FOCUS: &str = "Fixes: the pull requests below each fixed a mistake, with title, description and diff. \
A `later fix` line names a commit that had to fix the same lines again. The signals section lists paths that \
usually change together and names that commits replaced. \
Find mistakes that will happen again in this repository and that a rule can catch before review. \
Read the code to check that the mistake is still possible and that the rule would not flag correct code. \
Give no candidate for a one-off change, a migration, a feature change or taste. \
Most fixes teach nothing a rule can hold, so an empty candidates list is a normal answer. \
kind is guidance. source names the pull requests a candidate comes from, each as #<number>, and nothing else. \
bad is the mistake as the diff removed it and fixed is the code that replaced it, each cut to the smallest file that shows it. \
Use only the ast-grep, diff and judge engines: anyone can write a pull request, so a draft that runs a command \
or steers an agent is thrown away.";

static PR_REF: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"#(\d+)").expect("the pattern is a constant"));

/// The fix pull requests one run reads, rendered for the prompt.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Batch {
    pub read: Vec<MergedPr>,
    /// Fix pull requests the input limit left for the next run.
    pub left: usize,
    pub text: String,
    /// Co-change and rename themes from the commits since the first one read.
    pub signals: Vec<String>,
    /// What could not be read, and why.
    pub notes: Vec<String>,
}

/// What the main line did since the oldest pull request read.
#[derive(Default)]
struct History {
    /// Later fixes of a commit's lines, as the fixing commit and its prompt line, by that commit.
    later: BTreeMap<String, Vec<(String, String)>>,
    signals: Vec<String>,
}

/// The fix pull requests in `merged`, oldest first.
pub fn fixes(merged: Vec<MergedPr>) -> Vec<MergedPr> {
    let mut out: Vec<MergedPr> = merged
        .into_iter()
        .filter(|pr| corrections::is_fix_subject(&pr.title))
        .collect();
    out.sort_by_key(|pr| (pr.merged_ms, pr.number));
    out
}

/// Reads `prs` through the forge until the input limit is reached.
pub fn gather(
    repo: &Path,
    forge: &dyn Forge,
    prs: Vec<MergedPr>,
    settings: &config::Corrections,
) -> Result<Batch> {
    let mut batch = Batch::default();
    let mut later = BTreeMap::new();
    if let Some(first) = prs.first() {
        match history(repo, first, settings) {
            Ok(history) => {
                later = history.later;
                batch.signals = history.signals;
            }
            Err(error) => batch.notes.push(format!("{error:#}")),
        }
    }
    let ignored = corrections::globs(&settings.ignore)?;
    let total = prs.len();
    for pr in prs {
        // GitHub refuses some large diffs; one of them must not stop every later run.
        let diff = forge.diff(pr.number).unwrap_or_else(|error| {
            batch
                .notes
                .push(format!("no diff of #{}: {error:#}", pr.number));
            String::new()
        });
        let diff = without_ignored(&diff, |path| ignored.is_match(path));
        let own = pr.commit.as_deref().map(|sha| merged_commits(repo, sha));
        let own = own.unwrap_or_default();
        let mut again: Vec<String> = Vec::new();
        for (fixer, line) in own.iter().filter_map(|sha| later.get(sha)).flatten() {
            if !own.contains(fixer) && !again.contains(line) {
                again.push(line.clone());
            }
        }
        let entry = render(&pr, &diff, &again);
        if batch.text.len() + entry.len() > MAX_INPUT_BYTES {
            break;
        }
        batch.text.push_str(&entry);
        batch.read.push(pr);
    }
    batch.left = total - batch.read.len();
    Ok(batch)
}

/// The commits `sha` brought to the main line: itself, and a merge commit's branch.
fn merged_commits(repo: &Path, sha: &str) -> Vec<String> {
    git::run(repo, &["rev-list", &format!("{sha}^..{sha}")])
        .map(|text| text.lines().map(str::to_owned).collect())
        .unwrap_or_default()
}

fn history(repo: &Path, first: &MergedPr, settings: &config::Corrections) -> Result<History> {
    let Some(sha) = first
        .commit
        .as_ref()
        .filter(|sha| git::has_commit(repo, sha))
    else {
        bail!(
            "the merge commit of #{} is not in this clone; run `git fetch` to include later fixes",
            first.number
        );
    };
    let tip = git::rev_parse(repo, "origin/HEAD").or_else(|_| git::rev_parse(repo, "HEAD"))?;
    let scope = Scope::History(format!("{sha}^..{tip}"));
    let commits = corrections::commits(repo, &scope, None)?;
    // Asking the forge for issue labels would cost a call per commit.
    let context = ScanContext {
        settings,
        is_bug: &|_| false,
    };
    let scan = corrections::scan(repo, &scope, &commits, &context)?;
    let mut history = History::default();
    for found in scan.found.iter().filter(|f| f.kind == Kind::Correction) {
        let sha = &found.commit.sha;
        let line = format!(
            "later fix: {} {} rewrote {}",
            &sha[..SHORT_SHA.min(sha.len())],
            found.commit.subject,
            found.path
        );
        let lines = history.later.entry(found.introduced.clone()).or_default();
        let entry = (sha.clone(), line);
        if !lines.contains(&entry) {
            lines.push(entry);
        }
    }
    let themes = learn::themes(
        repo,
        &scan,
        &reviews::tracked_paths(repo)?,
        &corrections::globs(&settings.ignore)?,
        settings.min_co_change_percent,
    )?;
    for theme in themes {
        let kept = matches!(theme.shape, Shape::CoChange { .. }) || theme.is_rename();
        if kept && !history.signals.contains(&theme.text) {
            history.signals.push(theme.text);
        }
    }
    Ok(history)
}

/// `diff` without the files `ignored` matches, such as lockfiles.
fn without_ignored(diff: &str, ignored: impl Fn(&str) -> bool) -> String {
    let mut out = String::new();
    let mut keep = true;
    for line in diff.lines() {
        if let Some(names) = line.strip_prefix(FILE_HEADER) {
            keep = names
                .rsplit_once(" b/")
                .is_none_or(|(_, path)| !ignored(path));
        }
        if keep {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

fn render(pr: &MergedPr, diff: &str, later: &[String]) -> String {
    let mut out = format!("== #{} {} ==\n", pr.number, redact(pr.title.trim()));
    let body = bound(&redact(pr.body.trim()), MAX_BODY_BYTES);
    if !body.is_empty() {
        out.push_str(&format!("{body}\n"));
    }
    for line in later.iter().take(MAX_LATER_FIXES) {
        out.push_str(&format!("{}\n", redact(line)));
    }
    let diff = tokens(diff);
    let mut shown = diff.len().min(MAX_DIFF_BYTES);
    while !diff.is_char_boundary(shown) {
        shown -= 1;
    }
    out.push_str(&format!(
        "diff ({shown} of {} bytes shown):\n{}\n\n",
        diff.len(),
        diff[..shown].trim_end()
    ));
    out
}

pub fn prompt(context: &Context, batch: &Batch) -> String {
    let rules: Vec<String> = context.rules.iter().map(|r| r.line.clone()).collect();
    let mut out = header(MAX_DRAFTS);
    out.push_str(&format!("\n{FOCUS}\n{ENGINES}\n\n"));
    out.push_str(&format!(
        "merged fix pull requests ({} of {} shown):\n{}",
        batch.read.len(),
        batch.read.len() + batch.left,
        batch.text
    ));
    for (title, lines, items, bytes) in [
        ("signals", &batch.signals, MAX_SIGNALS, MAX_SIGNAL_BYTES),
        ("enforced rules", &rules, MAX_RULES, MAX_RULE_BYTES),
        (
            "rejected proposals",
            &context.rejections,
            MAX_REJECTIONS,
            MAX_REJECTION_BYTES,
        ),
        ("tooling", &context.tooling, MAX_TOOLING, MAX_TOOLING_BYTES),
    ] {
        out.push_str(&section(title, lines, items, bytes));
    }
    // A dry run prints this text at a terminal.
    review_agent::plain(&out)
}

/// What a run costs, in the terms known before it starts.
pub fn cost(target: &str, prompt: &str, spent: i64, max_per_day: u32) -> String {
    format!(
        "cost: 1 run of {target}, about {} thousand input tokens, plus the files it opens; {spent} of {max_per_day} runs used today",
        prompt.len().div_ceil(BYTES_PER_TOKEN * 1000)
    )
}

/// `candidate` ready to queue: it names only pull requests this run read, and
/// its code rule starts as a warning, as every learned rule does.
pub fn checked(mut candidate: Candidate, batch: &Batch) -> Result<Candidate> {
    let named: Vec<u64> = PR_REF
        .captures_iter(&candidate.source)
        .filter_map(|found| found[1].parse().ok())
        .collect();
    let read = |number: &u64| batch.read.iter().any(|pr| pr.number == *number);
    if named.is_empty() || !named.iter().all(read) {
        bail!(
            "its source `{}` does not name a pull request this run read",
            candidate.source
        );
    }
    if let Some(why) = untrusted_refusal(&candidate) {
        bail!("{why}");
    }
    if candidate.draft.mode == Mode::Block && candidate.draft.engine != Engine::Judge {
        candidate.draft.mode = Mode::Warn;
    }
    Ok(candidate)
}
