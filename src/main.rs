use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use oncebitten::approval::{self, Change, Off, Wish};
use oncebitten::baseline::{self, Baseline};
use oncebitten::capture;
use oncebitten::check::{self, Checked};
use oncebitten::codex_trust;
use oncebitten::commit;
use oncebitten::config::{self, Inputs, Platform, Runtime};
use oncebitten::corrections::{self, Scope as CorrectionScope};
use oncebitten::delivery;
use oncebitten::doctor;
use oncebitten::draft_diff;
use oncebitten::drafting::{self, Forms, Look};
use oncebitten::engine::native::GIT_LOCATION;
use oncebitten::engine::Outcome;
use oncebitten::evidence::{self, Cluster};
use oncebitten::exceptions::{self, Exception};
use oncebitten::fires;
use oncebitten::forge;
use oncebitten::gate::{self, Stage};
use oncebitten::gate_json;
use oncebitten::gate_sarif;
use oncebitten::harvest;
use oncebitten::held;
use oncebitten::history;
use oncebitten::hits;
use oncebitten::hooks::{self, HookKind, Scope};
use oncebitten::host::{Host, ALL_HOSTS};
use oncebitten::ignores;
use oncebitten::init;
use oncebitten::learning;
use oncebitten::lifecycle;
use oncebitten::linter_setting::{self, Plan};
use oncebitten::pipe;
use oncebitten::precision;
use oncebitten::proof::{self, BackendKind};
use oncebitten::proposals::{self, Kind, ProposalRow, Recorded, State};
use oncebitten::redact;
use oncebitten::registry::{Resolved, EVERYWHERE_PREFIX, EVERYWHERE_SOURCE};
use oncebitten::replay::host::{Bounded, LIMITS};
use oncebitten::replay::openshell::OpenShell;
use oncebitten::replay::{Backend, Verdict};
use oncebitten::review_agent;
use oncebitten::review_draft;
use oncebitten::reviews;
use oncebitten::rule::{self, Check, Effect, Rule, Status, Trigger};
use oncebitten::rules::{self, Failure, Home};
use oncebitten::setup::{self, ConfigStep, HookState, PushStep};
use oncebitten::starter;
use oncebitten::stated;
use oncebitten::stats;
use oncebitten::steer;
use oncebitten::store::{self, Decision, Store};
use oncebitten::suggest;
use oncebitten::triage;
use oncebitten::triage::verdict::Answer;

/// A drafted rule whose replay passed: nothing but its fixtures was tried.
const OWN_EXAMPLES: &str = "a rule that passes its own examples";
const ALL_HOSTS_ARG: &str = "all";
/// One of these is set in every shell that Claude Code or Codex runs.
const NOTICED_SHELL_VARS: [&str; 2] = ["CLAUDECODE", "CODEX_THREAD_ID"];
/// This preset checks the whole crate, so one old hit would refuse every push.
/// How long the exception a refused push suggests lasts.
const EXCEPTION_DAYS: i64 = 30;
const ANY_SENTENCE: &str = "\"Never use X, use Y\"";

#[derive(Parser)]
#[command(
    name = "oncebitten",
    version,
    about = "Stop your coding agent from repeating the same mistakes: corrections, reverts and repeated failures become rules you approve"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Record an agent hook payload from stdin (always exits 0)
    Capture {
        /// Agent host that sent the payload
        #[arg(long)]
        host: String,
    },
    /// Match an agent hook payload from stdin against the active steer rules and
    /// print the host's guidance or deny decision (always exits 0)
    Steer {
        /// Agent host that sent the payload
        #[arg(long)]
        host: String,
    },
    /// Run the per-file rules on the files an agent's post-tool hook payload
    /// from stdin names and print the host's feedback (always exits 0)
    PostEdit {
        /// Agent host that sent the payload
        #[arg(long)]
        host: String,
    },
    /// Inspect mistake clusters built from captured signals
    Evidence {
        #[command(subcommand)]
        action: EvidenceAction,
    },
    /// Ask the configured host for a one-shot verdict on an evidence cluster; exit 0 verdict, 2 could not run
    Triage {
        /// Cluster id from `oncebitten evidence list`
        id: String,
        /// Host to ask (default: the configured triage default)
        #[arg(long)]
        host: Option<String>,
        /// Background mode capture starts: take the cluster's lock, queue the answer, print nothing
        #[arg(long, hide = true)]
        queue: bool,
    },
    /// Turn one sentence into a tested rule that waits for a person's yes; exit 0 drafted, 2 refused
    Draft {
        #[command(subcommand)]
        rule: DraftRule,
    },
    /// Ask a coding agent, read-only, which rules the repo's written guidance needs that no rule enforces; queue its candidates as proposals; exit 0 done, 2 error
    Suggest {
        /// Host to ask (default: suggest.host, else the triage target)
        #[arg(long)]
        host: Option<String>,
        /// Print the agent's argv and prompt and call nothing
        #[arg(long)]
        dry_run: bool,
        /// Leave recent pull request review comments out of the prompt
        #[arg(long)]
        no_review_comments: bool,
        /// What to look for: written guidance, design conventions in the code, or both
        #[arg(long, value_enum, default_value_t = suggest::Focus::All)]
        focus: suggest::Focus,
        /// Read the fix pull requests merged since the last run instead, once a week, and draft at most 3 rules; needs `suggest.fixes = true`
        #[arg(long, conflicts_with_all = ["focus", "no_review_comments"])]
        fixes: bool,
        /// With --fixes, run without asking after the cost is printed
        #[arg(long, requires = "fixes", conflicts_with = "dry_run")]
        yes: bool,
    },
    /// Exit 1 when a file has more lines than its cap: `--max`, or the count `--allow <path>=<lines>` names; the native check of a suggested file-size cap
    #[command(hide = true)]
    FileLines {
        /// Line cap for files `--allow` does not name
        #[arg(long)]
        max: usize,
        /// `<path>=<lines>`: a file over the cap today, held at its size
        #[arg(long, value_parser = suggest::size_cap::parse_allow)]
        allow: Vec<(String, usize)>,
        /// Files to check; missing files are skipped
        files: Vec<String>,
    },
    /// Read review comments now, record their recurring themes as evidence and queue proposals: one pull request, or without a number every pull request closed since the last harvest; exit 0 done, 2 error
    ReviewComments {
        /// Pull request number on the `origin` forge; omit to harvest closed pull requests
        pr: Option<u64>,
        /// Harvest pull requests closed since `<N>d`, `<N>w`, a date or an RFC 3339 timestamp, instead of since the cursor (first harvest: 90 days)
        #[arg(long, conflicts_with = "pr")]
        since: Option<String>,
        /// Read at most this many pull requests, oldest first; the next harvest goes on from there
        #[arg(long, conflicts_with = "pr")]
        limit: Option<usize>,
        /// Print the themes and write nothing, not even the cursor
        #[arg(long)]
        dry_run: bool,
        /// Harvest review comments only, not each pull request's commit-history corrections
        #[arg(long, conflicts_with = "pr")]
        no_corrections: bool,
    },
    /// Learn from the review agent you already use (coderabbit, claude, codex, bugbot, copilot) and show what its past comments hold; without a name, look for it and ask; no model runs; exit 0 done, 2 error
    ReviewAgent {
        /// One or more names, replacing the earlier choice, or `none`
        agents: Vec<String>,
        /// Ask a model once for rules the agent repeats in other words; prints what it sends and asks first
        #[arg(long, conflicts_with = "agents")]
        draft: bool,
        /// With --draft, send without asking
        #[arg(long, requires = "draft")]
        yes: bool,
    },
    /// Review rules triage drafted: list, show, accept or reject
    Proposals {
        #[command(subcommand)]
        action: ProposalsAction,
    },
    /// Mine corrections from commit history (no model call) and record their recurring themes as evidence; they draft no rule: one pull request's commits, a local range, or the main line; exit 0 done, 2 error
    Corrections {
        /// Pull request number on the `origin` forge (GitHub)
        pr: Option<u64>,
        /// A branch's own commits, `<base>..<head>`
        #[arg(long, conflicts_with = "pr")]
        range: Option<String>,
        /// The main line, first parent only: `<a>..<b>`, or a rev to read from the stored cursor (default HEAD)
        #[arg(long, conflicts_with_all = ["pr", "range"], num_args = 0..=1, default_missing_value = "HEAD")]
        history: Option<String>,
        /// Print the corrections and themes and write nothing
        #[arg(long)]
        dry_run: bool,
    },
    /// Install everything in one step: hooks for each detected agent host, the presets init enables and the pre-push gate; exit 0 done or declined, 1 a host failed, 2 error
    Setup {
        /// Write without asking
        #[arg(long)]
        yes: bool,
        /// Print the plan and write nothing
        #[arg(long, conflicts_with = "yes")]
        dry_run: bool,
        /// Only this host, detected or not (repeatable; default: every detected host)
        #[arg(long = "host")]
        hosts: Vec<String>,
        /// Learn from this review agent, or `none` (repeatable; default: the ones that already comment)
        #[arg(long = "review-agent")]
        review_agents: Vec<String>,
        /// Where the hooks go
        #[arg(long, value_enum, default_value = "user")]
        scope: Scope,
        /// Set the repository up for everybody: put the gate in the pre-commit config and let git show `.oncebitten/`
        #[arg(long)]
        share: bool,
        /// Draft rules from your corrections in the background, on your agent account; without --yes, change only this
        #[arg(long, value_enum, value_name = "ON|OFF", conflicts_with = "dry_run")]
        learn: Option<Switch>,
        /// Undo setup: take out its push hook, gate entry, agent hooks and the config it created; rules and records stay
        #[arg(long, conflicts_with_all = ["hosts", "review_agents", "scope", "share", "learn"])]
        remove: bool,
        /// With --remove: also delete what oncebitten recorded on this machine, for every repository
        #[arg(long, requires = "remove")]
        purge: bool,
    },
    /// Learn from sessions you already had with your agent
    Learn {
        /// Read past Claude Code sessions of this project, show what was found and ask before storing or drafting anything
        #[arg(long, required = true)]
        history: bool,
        /// Read sessions since `<N>d`, `<N>w`, a date or an RFC 3339 timestamp
        #[arg(long, default_value = history::DEFAULT_SINCE)]
        since: String,
        /// Read the sessions of every project
        #[arg(long)]
        all: bool,
        /// Show what was found and stop
        #[arg(long, conflicts_with = "yes")]
        dry_run: bool,
        /// Store and draft without asking; an agent cannot use it
        #[arg(long)]
        yes: bool,
    },
    /// Detect the tools this repository uses and enable the shipped presets that fit; exit 0 done or declined, 2 error
    Init {
        /// Write without asking
        #[arg(long)]
        yes: bool,
        /// Personal mode: add `.oncebitten/` to `.git/info/exclude` so the config stays out of git
        #[arg(long)]
        personal: bool,
        /// Only this preset, of those that fit (repeatable; default: all of them)
        #[arg(long = "preset")]
        presets: Vec<String>,
        /// Print the plan and write nothing
        #[arg(long, conflicts_with = "yes")]
        dry_run: bool,
    },
    /// Inspect the layered configuration
    Config {
        #[command(subcommand)]
        action: ConfigAction,
    },
    /// Install or remove the capture hooks in an agent's settings
    Hooks {
        #[command(subcommand)]
        action: HooksAction,
    },
    /// Sync, list and validate rules
    Rules {
        #[command(subcommand)]
        action: RulesAction,
    },
    /// Run each active rule against changes since a revision; exit 0 clean, 1 fired, 2 could not run
    Check {
        /// Revision the working tree is compared with
        #[arg(long, default_value = "HEAD")]
        base: String,
    },
    /// Serve rule findings as diagnostics to an agent or editor over stdio (Language Server Protocol)
    Lsp,
    /// Print the capture-to-rule funnel per mistake class; read-only
    Stats {
        /// Count only records from the last N days
        #[arg(long)]
        since: Option<u32>,
        /// Print the report as JSON
        #[arg(long)]
        json: bool,
    },
    /// Block a push or pull request on new violations of active block rules
    Gate {
        #[command(subcommand)]
        stage: GateStage,
    },
    /// Check the installation and this repository read-only; exit 1 when a check fails
    Doctor {
        /// OpenShell gateway endpoint (default: the openshell CLI's own)
        #[arg(long)]
        gateway: Option<String>,
    },
    /// Manage .oncebitten/exceptions.toml: findings a rule lets through on named paths until a date
    Exception {
        #[command(subcommand)]
        action: ExceptionAction,
    },
    /// Manage .oncebitten/baseline.json, the violations the gate lets through
    Baseline {
        #[command(subcommand)]
        action: BaselineAction,
    },
    /// Replay an ast-grep rule against its fixtures and corpus; exit 0 proven, 1 rejected, 2 could not run
    Replay {
        /// Qualified rule id, as `rules list` prints it
        #[arg(required_unless_present = "stale", conflicts_with = "stale")]
        rule: Option<String>,
        /// Replay every project rule that is active or proposed and has a missing or stale proof
        #[arg(long)]
        stale: bool,
        /// The oncebitten-checker binary to run (default: next to oncebitten)
        #[arg(long)]
        checker: Option<PathBuf>,
        /// Replay in OpenShell through this gateway endpoint, whatever sandbox.runtime says
        #[arg(long)]
        gateway: Option<String>,
        /// Run on this machine, print the verdict and write no proof
        #[arg(long)]
        local: bool,
    },
    /// Measure judge rules against their fixtures and corpus
    Judge {
        #[command(subcommand)]
        action: JudgeAction,
    },
}

#[derive(Subcommand)]
enum DraftRule {
    /// Block a code pattern in the agent and at git push
    Code {
        #[command(flatten)]
        examples: DraftExamples,
        /// python, rust, javascript, typescript or tsx
        #[arg(long)]
        lang: String,
        /// ast-grep pattern of the mistake, such as `eval($$$ARGS)`; repeatable, and any of them is the mistake (default: the call in the bad example that the sentence names)
        #[arg(long, conflicts_with = "check")]
        pattern: Vec<String>,
        /// A full ast-grep rule file, when one pattern is not enough
        #[arg(long)]
        check: Option<PathBuf>,
        /// Where the rule looks: a directory or a glob from the repository root, such as `lib/**`; repeatable (default: every file)
        #[arg(long, conflicts_with = "check")]
        paths: Vec<String>,
        /// Where the rule does not look: a directory or a glob from the repository root; repeatable
        #[arg(long, conflicts_with = "check")]
        ignore: Vec<String>,
        /// Also find the pattern under any name a Python import gives it: `t.time()` after `import time as t`
        #[arg(long, conflicts_with = "check")]
        renamed_imports: bool,
    },
    /// Block a push that changes some files without another, such as code without its changelog; it makes the examples itself
    Diff {
        /// What a change needs: "Changing src/api/** needs a line in CHANGELOG.md"
        sentence: String,
        /// The files whose change needs another: a path, a directory or a glob from the repository root, such as `src/api/**`; repeatable
        #[arg(long, required = true, value_name = "GLOB")]
        changed: Vec<String>,
        /// The file that must change too, in the same push; repeatable, and any one of them is enough
        #[arg(long, required = true, value_name = "GLOB")]
        needs: Vec<String>,
        /// Rule name (default: from the sentence)
        #[arg(long)]
        id: Option<String>,
        /// An active rule to change: it is retired when a person accepts this one
        #[arg(long, value_name = "RULE")]
        replaces: Option<String>,
    },
    /// Block a shell command the agent runs
    Command {
        #[command(flatten)]
        examples: DraftExamples,
        /// Regex on one simple command, such as `^sudo\b` (default: the bad example's program, subcommand and first flag, and the forms known to do the same, such as `git push -f` for `git push --force`)
        #[arg(long)]
        regex: Option<String>,
        /// Block the command only when it also contains text this regex matches, here-document bodies included, such as `(?i)co-authored-by:`
        #[arg(long, value_name = "REGEX", requires = "regex")]
        contains: Option<String>,
        /// Block the command only when its output is piped into a command this regex matches, such as `^tail\b`; `.` is any command (default, when the pipe is the mistake: any command)
        #[arg(long, value_name = "REGEX")]
        piped_into: Option<String>,
        /// Block only the program, subcommand and first flag of the bad example
        #[arg(long, conflicts_with_all = ["regex", "wider"])]
        exact: bool,
        /// Add the same tool's other spellings to `--regex`, and forms that do less than the bad example, where the draft says so
        #[arg(long)]
        wider: bool,
    },
}

#[derive(clap::Args)]
struct DraftExamples {
    /// What must not happen and what to do instead: "Never use X, use Y"
    sentence: String,
    /// The mistake, as short code or one command
    #[arg(long)]
    bad: String,
    /// The same thing done right
    #[arg(long)]
    fixed: String,
    /// Something similar that must stay allowed; repeatable
    #[arg(long)]
    clean: Vec<String>,
    /// Rule name (default: from the sentence)
    #[arg(long)]
    id: Option<String>,
    /// An active rule to change: it is retired when a person accepts this one
    #[arg(long, value_name = "RULE")]
    replaces: Option<String>,
    /// Apply it in every directory you work in, not in this repository only (command rules)
    #[arg(long)]
    everywhere: bool,
}

#[derive(Subcommand)]
enum JudgeAction {
    /// Score a judge rule's fixtures and corpus on a backend; exit 0 gate passes, 1 fails, 2 could not run
    Eval {
        /// The rule directory, holding rule.toml
        dir: PathBuf,
        /// Backend to ask (default: the rule's [needs].model); only the rule's own backend writes precision.json
        #[arg(long)]
        backend: Option<String>,
    },
}

#[derive(Subcommand)]
enum EvidenceAction {
    /// Print candidate clusters: id, class, status, sessions, occurrences, tool, pattern
    List {
        /// Include clusters below the threshold and rejected clusters
        #[arg(long)]
        all: bool,
    },
    /// Print one cluster and the provenance of each occurrence
    Show { id: String },
    /// Record that a cluster is not a rule, so it is never a candidate again
    Reject {
        id: String,
        #[arg(long)]
        reason: String,
    },
}

#[derive(Subcommand)]
enum ExceptionAction {
    /// Let a rule's findings through on the given paths until a date
    Add {
        /// Qualified rule id, as `rules list` prints it
        rule: String,
        /// Globs of repo-relative paths; `**` covers every path and pathless findings
        #[arg(long, required = true, num_args = 1..)]
        paths: Vec<String>,
        /// Why the rule does not apply here
        #[arg(long)]
        reason: String,
        /// Last day (UTC) the exception applies, as YYYY-MM-DD
        #[arg(long)]
        expires: String,
    },
    /// Print every exception as rule, paths, expires, live or expired, and reason
    List,
}

#[derive(Subcommand)]
enum ProposalsAction {
    /// Print this repository's queued proposals and findings: id, state, kind, rule, proof
    List {
        /// Include rows and triage failures from every repository
        #[arg(long)]
        all: bool,
        /// Print only the drafts held back from review, each with its reason
        #[arg(long)]
        held: bool,
    },
    /// Print one proposal: its rule, rationale, verdict, proof note and evidence
    Show { id: String },
    /// Make a proposed rule active; exit 2 unless it has a valid proof.
    /// The rule then does what `proposals show` prints as its effect.
    Accept {
        id: String,
        /// Block the command, for a command rule drafted as a reminder
        #[arg(long)]
        deny: bool,
        /// Block nothing: a command rule reminds the agent, a code rule warns
        #[arg(long, conflicts_with = "deny")]
        remind: bool,
    },
    /// Write a code rule as a setting of the project's own linter: shows the change, asks,
    /// then tests it with the linter and puts the file back if it fails
    Linter { id: String },
    /// Leave a waiting proposal for later: it stays in the list, and no agent or push mentions it
    Snooze { id: String },
    /// Reject a proposal; its cluster is never proposed again
    Reject {
        id: String,
        #[arg(
            long,
            required_unless_present = "duplicate_of",
            conflicts_with = "duplicate_of"
        )]
        reason: Option<String>,
        /// Reject as a duplicate of another proposal, recording the link
        #[arg(long, conflicts_with = "reason")]
        duplicate_of: Option<String>,
    },
    /// Commit a proposed rule to the current branch or to the writable rules source; exit 2 on a finding or a rejected proposal
    Deliver {
        id: String,
        /// `pr` commits on the current branch; `rules-repo` commits to a branch of the writable source.
        /// Default: `pr` when the forge reports an open PR for the branch, else `rules-repo`
        #[arg(long, value_enum)]
        to: Option<DeliverTarget>,
        /// Push the commit after showing it and asking; a rules-repo push also opens a PR
        #[arg(long)]
        push: bool,
        /// Push without asking; needed when no terminal can answer
        #[arg(long, requires = "push")]
        yes: bool,
    },
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum DeliverTarget {
    Pr,
    RulesRepo,
}

#[derive(Subcommand)]
enum BaselineAction {
    /// Replace the baseline with the current violations of active block rules in every tracked file
    ///
    /// Letting more findings through needs a person's yes: in a terminal, or at the agent's
    /// permission prompt. Removing entries does not.
    Update {
        /// Do not ask: for a script or CI job; refused in an agent's shell
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
enum Switch {
    On,
    Off,
}

#[derive(Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
enum Format {
    Text,
    Json,
    Sarif,
}

#[derive(Subcommand)]
enum GateStage {
    /// A pre-commit hook: checks the staged files with the base branch's rules, as `pr` does in CI
    PreCommit {
        /// The branch whose rules judge, such as origin/main
        #[arg(long)]
        base: String,
        /// Output format on stdout
        #[arg(long, value_enum, default_value_t = Format::Text)]
        format: Format,
    },
    /// The pre-push hook: checks what the push sends; a missing or stale proof is a warning
    PrePush {
        /// Check changes since the merge-base with this ref instead of the pushed range
        #[arg(long)]
        base: Option<String>,
        /// Read the pushed refs from stdin, as git's own pre-push hook gets them for this remote
        #[arg(long, value_name = "REMOTE", conflicts_with = "base")]
        git_hook: Option<String>,
        /// Output format on stdout
        #[arg(long, value_enum, default_value_t = Format::Text)]
        format: Format,
    },
    /// CI: checks the pull request against the merge-base with its target; needs rules.lock and valid proofs
    Pr {
        /// The pull request's target branch, such as origin/main
        #[arg(long)]
        base: String,
        /// Output format on stdout
        #[arg(long, value_enum, default_value_t = Format::Text)]
        format: Format,
    },
}

#[derive(Subcommand)]
enum HooksAction {
    /// Add the capture hooks (idempotent)
    Install {
        /// Agent host, or `all` for every host found on this machine
        #[arg(long)]
        host: String,
        #[arg(long, value_enum)]
        scope: Scope,
    },
    /// Remove only oncebitten's capture hooks
    Uninstall {
        /// Agent host, or `all` for every host found on this machine
        #[arg(long)]
        host: String,
        #[arg(long, value_enum)]
        scope: Scope,
    },
}

#[derive(Subcommand)]
enum RulesAction {
    /// Clone or fetch each source and write .oncebitten/rules.lock
    Sync {
        /// Check out the commits in rules.lock, fetching only a commit the clone lacks; never writes the lock; exit 2 if it cannot
        #[arg(long)]
        frozen: bool,
    },
    /// Print each resolved rule as id, mode, status and origin
    List {
        /// Check sources against rules.lock without fetching; exit 2 if they differ
        #[arg(long)]
        ci: bool,
    },
    /// Retire a project rule: it never runs again and needs no proof
    Retire {
        /// Rule id, as `rules list` or `draft` prints it
        id: String,
        /// Why the rule no longer applies; recorded as retired_reason
        #[arg(long)]
        reason: String,
    },
    /// Return an active project rule to proposed, keeping its files and proof
    Rollback {
        /// Rule id, as `rules list` or `draft` prints it
        id: String,
    },
    /// Make an active rule that warns, or reminds about a command, block; run it in your own terminal, because an agent may not
    Promote {
        /// Rule id, as `rules list` or `draft` prints it
        id: String,
    },
    /// Load and resolve every rule; exit 1 on rule errors, 2 if the check cannot run
    Validate {
        /// Check sources against rules.lock without fetching; exit 2 if they differ
        #[arg(long)]
        ci: bool,
    },
}

#[derive(Subcommand)]
enum ConfigAction {
    /// Print the merged configuration as TOML
    Show {
        /// Annotate each value with the layer it came from
        #[arg(long)]
        origin: bool,
    },
    /// Print the configuration file paths
    Path,
}

fn main() -> Result<()> {
    pipe::exit_quietly_when_closed();
    let cli = Cli::parse();
    hooks::name_for_person();
    match cli.command {
        Command::Capture { host } => {
            if let Err(err) = capture::run_from_process(&host) {
                eprintln!("oncebitten capture: {err:#}");
            }
            Ok(())
        }
        Command::Steer { host } => {
            if let Err(err) = steer::run_from_process(&host) {
                eprintln!("oncebitten steer: {err:#}");
            }
            Ok(())
        }
        Command::PostEdit { host } => {
            if let Err(err) = oncebitten::post_edit::run_from_process(&host) {
                eprintln!("oncebitten post-edit: {err:#}");
            }
            Ok(())
        }
        Command::Evidence { action } => run_evidence(action),
        Command::Triage { id, host, queue } => run_triage(&id, host.as_deref(), queue),
        Command::ReviewComments {
            pr,
            since,
            limit,
            dry_run,
            no_corrections,
        } => run_review_comments(pr, since.as_deref(), limit, dry_run, !no_corrections),
        Command::ReviewAgent { agents, draft, yes } => {
            let done = if draft {
                run_review_draft(yes)
            } else {
                review_agent::run(&agents, &ask_at_terminal)
            };
            if let Err(error) = done {
                eprintln!("oncebitten review-agent: {error:#}");
                std::process::exit(2);
            }
            Ok(())
        }
        Command::Proposals { action } => run_proposals(action),
        Command::FileLines { max, allow, files } => {
            let cwd = std::env::current_dir()?;
            let over = suggest::size_cap::over_cap(&cwd, max, &allow, &files);
            for line in &over {
                println!("{line}");
            }
            if !over.is_empty() {
                std::process::exit(1);
            }
            Ok(())
        }
        Command::Draft { rule } => {
            if let Err(error) = run_draft(rule) {
                eprintln!("oncebitten draft: {error:#}");
                std::process::exit(2);
            }
            Ok(())
        }
        Command::Suggest {
            host,
            dry_run,
            no_review_comments,
            focus,
            fixes,
            yes,
        } => {
            let result = if fixes {
                run_suggest_fixes(host.as_deref(), dry_run, yes)
            } else {
                run_suggest(host.as_deref(), dry_run, !no_review_comments, focus)
            };
            if let Err(error) = result {
                eprintln!("oncebitten suggest: {error:#}");
                std::process::exit(2);
            }
            Ok(())
        }
        Command::Learn {
            history: _,
            since,
            all,
            dry_run,
            yes,
        } => {
            if let Err(error) = run_learn_history(&since, all, dry_run, yes) {
                eprintln!("oncebitten learn: {error:#}");
                std::process::exit(2);
            }
            Ok(())
        }
        Command::Setup {
            yes,
            dry_run,
            hosts,
            review_agents,
            scope,
            share,
            learn,
            remove,
            purge,
        } => match if remove {
            run_setup_remove(yes, dry_run, purge)
        } else {
            match (learn, yes) {
                (Some(learn), false) => run_setup_learn(learn),
                _ => run_setup(yes, dry_run, &hosts, &review_agents, scope, share, learn),
            }
        } {
            Ok(code) => std::process::exit(code),
            Err(error) => {
                eprintln!("oncebitten setup: {error:#}");
                std::process::exit(2)
            }
        },
        Command::Init {
            yes,
            personal,
            presets,
            dry_run,
        } => run_init(yes, personal, &presets, dry_run),
        Command::Config { action } => run_config(action),
        Command::Hooks { action } => run_hooks(action),
        Command::Rules { action } => run_rules(action),
        Command::Check { base } => run_check(&base),
        Command::Lsp => oncebitten::lsp::serve(),
        Command::Stats { since, json } => run_stats(since, json),
        Command::Corrections {
            pr,
            range,
            history,
            dry_run,
        } => run_corrections(pr, range, history, dry_run),
        Command::Gate { stage } => run_gate(stage),
        Command::Exception { action } => run_exception(action),
        Command::Doctor { gateway } => {
            let lines = doctor::run(&Inputs::from_process()?, gateway.as_deref());
            for line in &lines {
                println!("{line}");
            }
            std::process::exit(doctor::exit_code(&lines))
        }
        Command::Baseline {
            action: BaselineAction::Update { yes },
        } => run_baseline_update(yes),
        Command::Replay {
            rule,
            stale,
            checker,
            gateway,
            local,
        } => run_replay(rule.as_deref(), stale, checker, gateway, local),
        Command::Judge {
            action: JudgeAction::Eval { dir, backend },
        } => run_judge_eval(&dir, backend.as_deref()),
    }
}

fn run_judge_eval(dir: &Path, backend: Option<&str>) -> Result<()> {
    match judge_eval(dir, backend) {
        Ok(code) => std::process::exit(code),
        Err(error) => {
            eprintln!("oncebitten judge eval: {error:#}");
            std::process::exit(2)
        }
    }
}

fn judge_eval(dir: &Path, backend: Option<&str>) -> Result<i32> {
    let inputs = Inputs::from_process()?;
    let settings = config::load(&inputs)?.config.judge;
    let rule = oncebitten::rule::load_rule(dir)?;
    let Check::Judge { .. } = rule.check else {
        anyhow::bail!("{} is not a judge rule", rule.id);
    };
    let own = rule.needs.model.as_deref().unwrap_or_default();
    let backend = backend.unwrap_or(own);
    if !oncebitten::needs::MODELS.contains(&backend) {
        anyhow::bail!(
            "unknown backend `{backend}`; expected {}",
            oncebitten::needs::MODELS.join(", ")
        );
    }
    if let Some(reason) = oncebitten::needs::model_unmet(backend, &settings) {
        anyhow::bail!("{reason}");
    }
    let answered = precision::evaluate(&rule, backend, &settings)?;
    for answer in &answered {
        let expected = if answer.case.should_fire {
            "fire"
        } else {
            "clean"
        };
        println!(
            "{}: expected {expected}{}, reported lines {:?}",
            answer.case.path,
            if answer.case.expected_lines.is_empty() {
                String::new()
            } else {
                format!(" on {:?}", answer.case.expected_lines)
            },
            answer.fired_lines
        );
    }
    let scores = precision::score(&answered);
    let passes = precision::passes(&scores, settings.min_precision_percent);
    println!(
        "{} on {backend}: {} cases, precision {}, recall {}, line accuracy {}; gate (precision >= {}%) {}",
        rule.id,
        scores.cases,
        precision::percent(scores.precision),
        precision::percent(scores.recall),
        precision::percent(scores.line_accuracy),
        settings.min_precision_percent,
        if passes { "passes" } else { "fails" }
    );
    if backend == own {
        let path = precision::write(&rule, backend, scores)?;
        println!("wrote {}", path.display());
    } else {
        println!("the rule names backend `{own}`, not `{backend}`; wrote no precision record");
    }
    Ok(if passes { 0 } else { 1 })
}

fn run_init(yes: bool, personal: bool, presets: &[String], dry_run: bool) -> Result<()> {
    if let Err(error) = init_repo(yes, personal, presets, dry_run) {
        eprintln!("oncebitten init: {error:#}");
        std::process::exit(2);
    }
    Ok(())
}

fn init_repo(yes: bool, personal: bool, presets: &[String], dry_run: bool) -> Result<()> {
    let inputs = Inputs::from_process()?;
    let root = config::repo_root(&inputs.cwd).context("not inside a git repository")?;
    let fitting = init::plan(&root).presets;
    if let Some(id) = presets
        .iter()
        .find(|id| fitting.iter().all(|preset| preset.id != id.as_str()))
    {
        anyhow::bail!(
            "no preset `{id}` fits this repository; run oncebitten init --dry-run to see which do"
        );
    }
    let leave_off: Vec<&str> = fitting
        .iter()
        .map(|preset| preset.id)
        .filter(|id| !presets.is_empty() && !presets.iter().any(|wanted| wanted == id))
        .collect();
    let (plan, config_path, config) = setup::plan_presets(&root, &leave_off)?;
    if plan.tools.is_empty() {
        println!("detected: nothing");
    }
    for tool in &plan.tools {
        println!("detected: {} ({})", tool.name, tool.evidence);
    }
    for preset in &plan.presets {
        println!("preset: {} for {}", preset.id, preset.reason);
    }
    for note in &plan.notes {
        println!("note: {note}");
    }
    let personal =
        personal || (!yes && !dry_run && confirm("Personal mode: keep .oncebitten/ out of git?")?);
    let exclude = if personal {
        if init::project_dir_tracked(&inputs, &root)? {
            eprintln!("warning: git already tracks files in .oncebitten/; the exclude line does not untrack them");
        }
        let path = init::exclude_path(&inputs, &root)?;
        let current = std::fs::read_to_string(&path).unwrap_or_default();
        init::excluded(&current).map(|text| (path, text))
    } else {
        None
    };
    if config.is_none() && exclude.is_none() {
        println!("nothing to write");
        return Ok(());
    }
    let verb = if dry_run { "would write" } else { "write" };
    if let Some((_, added)) = &config {
        println!(
            "{verb}: {} rules.use_examples += {}",
            config_path.display(),
            added.join(", ")
        );
    }
    if let Some((path, _)) = &exclude {
        println!("{verb}: {} += {}", path.display(), init::PERSONAL_EXCLUDE);
    }
    if dry_run || !(yes || confirm("Write these files?")?) {
        return Ok(());
    }
    if let Some((text, _)) = &config {
        init::write(&config_path, text)?;
    }
    if let Some((path, text)) = &exclude {
        init::write(path, text)?;
    }
    println!("done; next: oncebitten doctor, then oncebitten check");
    Ok(())
}

/// Asks a yes/no question on stderr; anything but `y` or `yes`, end of input included, is no.
fn confirm(question: &str) -> Result<bool> {
    eprint!("{question} [y/N] ");
    let mut answer = String::new();
    std::io::stdin()
        .read_line(&mut answer)
        .context("reading the answer")?;
    Ok(matches!(answer.trim().to_lowercase().as_str(), "y" | "yes"))
}

/// The person's answer, or `None` when stdin is not a terminal.
fn ask_at_terminal(question: &str) -> Result<Option<bool>> {
    use std::io::IsTerminal;

    if !std::io::stdin().is_terminal() {
        return Ok(None);
    }
    confirm(question).map(Some)
}

fn run_triage(id: &str, host: Option<&str>, queue: bool) -> Result<()> {
    let result = if queue {
        triage_queued(id, host)
    } else {
        triage_now(id, host)
    };
    if let Err(error) = result {
        if queue {
            // Nobody reads a background run's stderr, so the store keeps the
            // error for `proposals list`. A store that cannot take it has no
            // other place to report to.
            let _ = record_triage_failure(id, host, &error);
        } else {
            eprintln!("error: {error:#}");
        }
        std::process::exit(2)
    }
    Ok(())
}

/// Stores a background run's error against the host that was asked: `host`,
/// or the configured default when capture passed none.
fn record_triage_failure(id: &str, host: Option<&str>, error: &anyhow::Error) -> Result<()> {
    let inputs = Inputs::from_process()?;
    let store = open_store(&inputs)?;
    let asked = match host {
        Some(host) => host.to_owned(),
        None => {
            let loaded = config::load(&inputs)?;
            loaded.config.triage.default.host.as_str().to_owned()
        }
    };
    let error = redact::redact(&format!("{error:#}"));
    store.record_triage_failure(id, Some(&asked), now_millis()?, &error)
}

/// Everything a triage run needs: the cluster's store, config and host target.
struct TriageSetup {
    inputs: Inputs,
    store: Store,
    triage: config::Triage,
    error_output: bool,
    host: config::Host,
    agent: String,
    max_per_day: u32,
}

fn triage_setup(host: Option<&str>) -> Result<TriageSetup> {
    let inputs = Inputs::from_process()?;
    let loaded = config::load(&inputs)?;
    let store = open_store(&inputs)?;
    let host = host
        .map(|name| config::Host::parse(name).with_context(|| format!("unknown host `{name}`")))
        .transpose()?;
    let (host, agent) = triage::flow::target(&loaded.config.triage, host)?;
    Ok(TriageSetup {
        inputs,
        store,
        triage: loaded.config.triage.clone(),
        error_output: loaded.config.capture.error_output,
        host,
        agent,
        max_per_day: loaded.config.triage.max_per_day,
    })
}

fn ask(setup: &TriageSetup, cluster: &Cluster, context: &str) -> Result<Answer> {
    triage::flow::ask_cluster_with_context(
        &triage::run::ProcessRunner,
        setup.host,
        &setup.agent,
        &setup.store,
        cluster,
        &setup.triage,
        context,
        setup.error_output,
        triage::flow::DEFAULT_TIMEOUT,
    )
}

/// Replays a new proposal: a steer rule with the matcher, any other where the
/// `sandbox.runtime` of the rule's own repository says.
fn prove_rule(inputs: &Inputs, checker: &Path, rule: &Rule) -> proof::Replayed {
    let matcher = std::env::current_exe().unwrap_or_else(|_| checker.to_path_buf());
    let runtime = match config::runtime_at(&inputs.vars, proof::rule_dir(rule)) {
        Ok(runtime) => runtime,
        Err(error) => {
            return proof::Replayed {
                verdict: Verdict::CouldNotRun(format!("{error:#}")),
                written: None,
            }
        }
    };
    let (backend, kind) = backend_for(runtime, None);
    proof::replay_any(rule, checker, &matcher, backend.as_ref(), kind)
}

/// The backend a runtime names; a `gateway` asks for OpenShell whatever it is.
fn backend_for(runtime: Runtime, gateway: Option<String>) -> (Box<dyn Backend>, BackendKind) {
    match (runtime, &gateway) {
        (Runtime::Local, None) => (Box::new(Bounded(LIMITS)), BackendKind::Local),
        _ => (Box::new(OpenShell::new(gateway)), BackendKind::OpenShell),
    }
}

/// Prints the verdict, then queues it and its draft. Queueing problems are
/// warnings: the verdict stands.
fn triage_now(id: &str, host: Option<&str>) -> Result<()> {
    let setup = triage_setup(host)?;
    proposals::confine(&setup.store, &setup.inputs, id)?;
    let clusters = evidence::load(&setup.store)?;
    let cluster = evidence::find(&clusters, id)?;
    let answer = match stated::answer(&setup.store, &setup.inputs, cluster)? {
        Some(stated) => stated,
        None => ask_by_hand(&setup, cluster, id)?,
    };
    println!("{}", serde_json::to_string_pretty(&answer.verdict)?);
    let checker = default_checker()?;
    let prove = |rule: &Rule| prove_rule(&setup.inputs, &checker, rule);
    let recorded = proposals::record_upgrading(
        &setup.store,
        &setup.inputs,
        cluster,
        &answer,
        &prove,
        now_millis()?,
    );
    match recorded {
        Ok(Recorded::Proposed { proven: true }) => {
            eprintln!("proposed {OWN_EXAMPLES}: oncebitten proposals show {id}")
        }
        Ok(Recorded::Proposed { proven: false }) => {
            eprintln!("proposed an unproven rule: oncebitten proposals show {id}");
            let runtime = config::runtime_at(&setup.inputs.vars, &setup.inputs.cwd);
            let sandboxed = matches!(runtime, Ok(Runtime::Openshell))
                && answer
                    .draft
                    .as_ref()
                    .is_some_and(|d| d.engine != oncebitten::triage::draft::Engine::Steer);
            if let Some(notice) = doctor::openshell_notice(sandboxed, doctor::openshell_on_path()) {
                eprintln!("{notice}");
            }
        }
        Ok(Recorded::Finding) => eprintln!("queued as a finding without a rule draft"),
        Ok(Recorded::FindingKept) => {
            eprintln!("{id} stays a finding: the answer drafted no rule; nothing written")
        }
        Ok(Recorded::AlreadyQueued) => eprintln!("{id} is already queued; nothing written"),
        Ok(Recorded::Rejected) => eprintln!("{id} was rejected; nothing written"),
        Err(error) => eprintln!("warning: not queued: {error:#}"),
    }
    Ok(())
}

/// Asks the model, also past the daily budget, which it warns about.
fn ask_by_hand(setup: &TriageSetup, cluster: &Cluster, id: &str) -> Result<Answer> {
    let now = now_millis()?;
    let day = store::local_day_start_ms(now)?;
    let spent = setup.store.triage_runs_since(day)?;
    if !store::within_budget(spent, setup.max_per_day) {
        eprintln!(
            "warning: triage budget spent: {spent} of {} runs today; running anyway",
            setup.max_per_day
        );
    }
    setup.store.record_triage(
        id,
        Some(setup.host.as_str()),
        now,
        store::TriageOutcome::Started,
    )?;
    let context = proposals::triage_context_for(&setup.store, &setup.inputs, id)?;
    ask(setup, cluster, &context)
}

fn triage_queued(id: &str, host: Option<&str>) -> Result<()> {
    let setup = triage_setup(host)?;
    proposals::confine(&setup.store, &setup.inputs, id)?;
    let checker = default_checker()?;
    let prove = |rule: &Rule| prove_rule(&setup.inputs, &checker, rule);
    let context = proposals::triage_context_for(&setup.store, &setup.inputs, id)?;
    let ask = |cluster: &Cluster| ask(&setup, cluster, &context);
    proposals::triage_queued(&setup.store, &setup.inputs, id, &ask, &prove, now_millis()?)?;
    Ok(())
}

/// Tests and queues one hand-written rule, then prints it with the command that asks for the yes.
fn run_draft(rule: DraftRule) -> Result<()> {
    let inputs = Inputs::from_process()?;
    let mut renamed = false;
    let (examples, look) = match rule {
        DraftRule::Diff {
            sentence,
            changed,
            needs,
            id,
            replaces,
        } => {
            let asked = draft_diff::Asked {
                sentence,
                changed,
                needs,
                id,
                replaces,
            };
            return queue_draft(&inputs, &draft_diff::request(&inputs, asked)?);
        }
        DraftRule::Code {
            examples,
            lang,
            pattern,
            check: None,
            paths,
            ignore,
            renamed_imports,
        } => {
            let patterns = match pattern.is_empty() {
                true => {
                    let found = drafting::pattern_from(
                        &lang,
                        &examples.sentence,
                        &examples.bad,
                        &examples.fixed,
                    )?;
                    println!("pattern: {found} (from your bad example)");
                    vec![found]
                }
                false => pattern,
            };
            renamed = renamed_imports;
            (
                examples,
                Look::Pattern {
                    language: lang,
                    patterns,
                    paths,
                    ignores: ignore,
                    renamed: Vec::new(),
                },
            )
        }
        DraftRule::Code {
            examples,
            lang,
            check: Some(path),
            ..
        } => {
            let text = std::fs::read_to_string(&path)
                .with_context(|| format!("reading {}", path.display()))?;
            (
                examples,
                Look::CheckFile {
                    language: lang,
                    text,
                },
            )
        }
        DraftRule::Command {
            examples,
            regex,
            contains,
            piped_into,
            exact,
            wider,
        } => {
            let forms = match (exact, wider) {
                (true, _) => Forms::Typed,
                (_, true) => Forms::Wider,
                _ => Forms::Same,
            };
            let look = Look::Command {
                regex,
                contains,
                piped_into,
                forms,
            };
            (examples, look)
        }
    };
    let request = drafting::Request {
        sentence: examples.sentence,
        look,
        bad: examples.bad,
        fixed: examples.fixed,
        clean: examples.clean,
        id: examples.id,
        replaces: examples.replaces,
        everywhere: examples.everywhere,
    };
    let request = match renamed {
        true => drafting::with_renamed_imports(&inputs, &request)?,
        false => request,
    };
    queue_draft(&inputs, &request)
}

fn queue_draft(inputs: &Inputs, request: &drafting::Request) -> Result<()> {
    let store = open_store(inputs)?;
    let checker = default_checker()?;
    let prove = |rule: &Rule| prove_rule(inputs, &checker, rule);
    let queued = drafting::queue(&store, inputs, request, &prove, now_millis()?)?;
    let row = proposals::find(&store, &queued.proposal)?;
    let replaces = approval::replaced(&store, inputs, &row, Wish::AsDrafted)?;
    println!(
        "{}",
        approval::preview(inputs, &row, Wish::AsDrafted, replaces.as_deref())?
    );
    let mut tried = drafting::code_notes(inputs, request);
    tried.extend(draft_diff::notes(inputs, request));
    if let Some(dir) = &row.dir {
        tried.extend(drafting::tried(&rule::load_rule(dir)?, request));
    }
    if row.proven {
        println!("{}", drafting::tested(request));
        for line in &tried {
            println!("{line}");
        }
        println!("not active yet; to turn it on (an agent shows it to the user first):");
    } else {
        let dir = row.dir.as_deref();
        let dir = dir.context("the draft names no rule directory")?;
        let runtime = config::runtime_at(&inputs.vars, &inputs.cwd)?;
        let fix = proposals::proof_fix(&rule::load_rule(dir)?, dir, runtime);
        println!("not ready, accept refuses it without a proof: {fix}");
        for line in &tried {
            println!("{line}");
        }
        println!("then turn it on (an agent shows it to the user first):");
    }
    let name = hooks::command_name();
    println!("  {name} proposals accept {}", queued.proposal);
    println!("or, to block nothing and only be told:");
    println!("  {name} proposals accept {} --remind", queued.proposal);
    println!("to leave it for now, without another mention:");
    println!("  {name} proposals snooze {}", queued.proposal);
    for line in drafting::offer_everywhere(request) {
        println!("{line}");
    }
    // A rule without a setting is an error there and no news here.
    if let Ok(Plan::Write(edit)) = linter_setting::plan(inputs, &row) {
        println!(
            "or write the linter's setting into {}, after a look at the change:",
            edit.file
        );
        println!("  {name} proposals linter {}", queued.proposal);
    }
    Ok(())
}

/// Gathers the repo's guidance, rules, tooling and history, asks the host
/// read-only for rule candidates and queues each through the proposal path.
fn run_suggest(
    host: Option<&str>,
    dry_run: bool,
    review_comments: bool,
    focus: suggest::Focus,
) -> Result<()> {
    let inputs = Inputs::from_process()?;
    let repo = config::repo_root(&inputs.cwd).context("not inside a git repository")?;
    let loaded = config::load(&inputs)?;
    let settings = &loaded.config.suggest;
    let (host, agent) = suggest_target(&loaded.config, host)?;
    let store = suggest_store(&inputs, dry_run)?;
    let rules = rule_summaries(&inputs);
    let rejections = rejection_reasons(store.as_ref())?;
    let reviews = if review_comments {
        recent_review_comments(&repo, &loaded.config).unwrap_or_else(|error| {
            eprintln!("note: review comments left out: {error:#}");
            Vec::new()
        })
    } else {
        Vec::new()
    };
    let digest = suggest::digest::Digest::load(&repo);
    let size_cap = focus
        .architecture()
        .then(|| suggest::size_cap::infer(&digest))
        .flatten();
    let context = suggest::Context {
        focus,
        digest: if focus.architecture() {
            digest.render()
        } else {
            String::new()
        },
        guidance: suggest::guidance_files(&repo, &settings.guidance),
        rules: rules.clone(),
        rejections,
        tooling: init::tooling(&repo),
        log: suggest::recent_log(&repo),
        reviews,
    };
    let prompt = suggest::prompt(&context, settings.max_candidates);
    let scratch = tempfile::Builder::new()
        .prefix("oncebitten-suggest-")
        .tempdir()
        .context("cannot create a scratch directory")?;
    let inv = suggest::invocation(
        host,
        &agent,
        &prompt,
        &repo,
        scratch.path(),
        settings.max_candidates,
        focus,
    )?;
    if dry_run {
        println!("host: {}:{agent}", host.as_str());
        println!("focus: {}", focus.as_str());
        if let Some(cap) = &size_cap {
            let candidate = cap.candidate();
            println!(
                "size cap: {} ({})",
                candidate.draft.description, candidate.evidence
            );
        }
        return print_call(&repo, &inv, &prompt);
    }
    let store = store.context("no event store")?;
    eprintln!(
        "asking {}:{agent}, read-only, in {}",
        host.as_str(),
        repo.display()
    );
    use triage::run::Runner;
    let captured = triage::run::ProcessRunner
        .run(&inv, &repo, suggest::DEFAULT_TIMEOUT)
        .map_err(|error| anyhow::anyhow!("{error}"))?;
    let (mut candidates, invalid) = suggest::parse(&inv, &captured, &repo, focus)?;
    candidates.extend(size_cap.map(|cap| cap.candidate()));
    suggest::rank(&mut candidates);
    for line in &invalid {
        eprintln!("invalid candidate {line}");
    }
    candidates.truncate(settings.max_candidates);
    queue_candidates(&store, &inputs, &repo, &candidates, &rules)
}

/// The host and agent a `suggest` call uses: `--host`, `suggest.host`, else the triage target.
fn suggest_target(config: &config::Config, host: Option<&str>) -> Result<(config::Host, String)> {
    let asked = host
        .map(|name| config::Host::parse(name).with_context(|| format!("unknown host `{name}`")))
        .transpose()?;
    if let Some(asked) = asked {
        suggest::check_host(asked)?;
    }
    let (host, agent) = match (asked, &config.suggest.host) {
        (None, Some(target)) => (target.host, target.agent.clone()),
        (Some(asked), Some(target)) if target.host == asked => (asked, target.agent.clone()),
        (asked, _) => triage::flow::target(&config.triage, asked)?,
    };
    suggest::check_host(host)?;
    Ok((host, agent))
}

/// A dry run opens an existing store read-only and creates none.
fn suggest_store(inputs: &Inputs, dry_run: bool) -> Result<Option<Store>> {
    if !dry_run {
        return Ok(Some(open_store(inputs)?));
    }
    let path = store::events_db_path_for(&inputs.vars, Platform::current())?;
    Ok(match store::probe(&path)? {
        store::Probe::Current => Some(Store::open_read_only(&path)?),
        _ => None,
    })
}

fn rule_summaries(inputs: &Inputs) -> Vec<suggest::RuleSummary> {
    let known = rules::known_here(inputs);
    known.iter().filter_map(suggest::summarize).collect()
}

fn rejection_reasons(store: Option<&Store>) -> Result<Vec<String>> {
    let mut reasons: Vec<String> = Vec::new();
    for rejection in store
        .map(Store::rejections)
        .transpose()?
        .unwrap_or_default()
    {
        if !reasons.contains(&rejection.reason) {
            reasons.push(rejection.reason);
        }
    }
    Ok(reasons)
}

fn print_call(repo: &Path, inv: &triage::host::Invocation, prompt: &str) -> Result<()> {
    println!("cwd: {}", repo.display());
    println!(
        "argv: {}",
        serde_json::to_string(
            &std::iter::once(&inv.program)
                .chain(&inv.args)
                .collect::<Vec<_>>()
        )?
    );
    println!("prompt:\n{}", redact::tokens(prompt));
    Ok(())
}

/// Queues each candidate as a proposal and prints what became of it.
fn queue_candidates(
    store: &Store,
    inputs: &Inputs,
    repo: &Path,
    candidates: &[suggest::Candidate],
    rules: &[suggest::RuleSummary],
) -> Result<()> {
    let checker = default_checker()?;
    let prove = |rule: &Rule| prove_rule(inputs, &checker, rule);
    let now = now_millis()?;
    for candidate in candidates {
        let id = &candidate.draft.id;
        match suggest::queue(store, inputs, repo, candidate, rules, &prove, now) {
            Ok(suggest::Outcome::Queued { cluster, recorded }) => {
                let what = match recorded {
                    Recorded::Proposed { proven: true } => OWN_EXAMPLES,
                    Recorded::Proposed { proven: false } => "an unproven rule",
                    Recorded::Rejected => "nothing: rejected earlier",
                    _ => "nothing: already queued",
                };
                println!(
                    "{cluster}  {id}  queued {what}  from {}  ({}, {} cited, {} violations)",
                    candidate.source,
                    candidate.category.as_str(),
                    candidate.support,
                    candidate.violations.len()
                );
            }
            Ok(suggest::Outcome::Skipped(reason)) => eprintln!("skipped {id}: {reason}"),
            Err(error) => eprintln!("skipped {id}: {error:#}"),
        }
    }
    println!("next: {}", proposals::LIST_HINT);
    Ok(())
}

/// The paid step of `review-agent`: shows what one model call would send, asks,
/// and queues the drafts it returns.
fn run_review_draft(yes: bool) -> Result<()> {
    let inputs = Inputs::from_process()?;
    let repo = config::repo_root(&inputs.cwd).context("not inside a git repository")?;
    let plan = review_draft::plan(&inputs, &repo)?;
    println!("{}", plan.estimate());
    if !yes {
        match ask_at_terminal("Run it?")? {
            Some(true) => {}
            Some(false) => {
                println!("nothing sent");
                return Ok(());
            }
            None => {
                println!("nothing sent; to run it: oncebitten review-agent --draft --yes");
                return Ok(());
            }
        }
    }
    let (drafts, dropped) = plan.ask(&repo)?;
    for line in &dropped {
        eprintln!("dropped {line}");
    }
    if drafts.is_empty() {
        println!("no draft: the model found no rule that repeats");
        return Ok(());
    }
    let store = open_store(&inputs)?;
    queue_candidates(&store, &inputs, &repo, &drafts, &plan.rules)
}

/// One weekly run over the fix pull requests merged since the last one. It
/// prints its cost, then asks unless `yes`, and counts in the day's triage budget.
fn run_suggest_fixes(host: Option<&str>, dry_run: bool, yes: bool) -> Result<()> {
    use std::io::IsTerminal;
    use suggest::fixes;
    use triage::run::{RunError, Runner};
    let inputs = Inputs::from_process()?;
    let repo = config::repo_root(&inputs.cwd).context("not inside a git repository")?;
    let loaded = config::load(&inputs)?;
    if !dry_run && !loaded.config.suggest.fixes {
        anyhow::bail!(
            "reading merged fixes is off; `oncebitten suggest --fixes --dry-run` shows what a run sends and costs, and `fixes = true` under `[suggest]` in the config turns it on"
        );
    }
    let (host, agent) = suggest_target(&loaded.config, host)?;
    let store = suggest_store(&inputs, dry_run)?;
    let source = reviews::source(&repo)?;
    let now = now_millis()?;
    let last = store
        .as_ref()
        .map(|store| store.fix_run(&source))
        .transpose()?
        .flatten();
    if let Some(due) = last
        .map(|run| run.ts + fixes::WEEK_MS)
        .filter(|due| *due > now)
    {
        println!(
            "last run less than a week ago; the next one can start at {}",
            harvest::search_bound(due)?
        );
        if !dry_run {
            return Ok(());
        }
    }
    let kind = forge::select(loaded.config.forge, forge::origin_url(&repo)?.as_deref())?;
    let backend = forge::backend(kind, &repo);
    let from_ms = last.map_or(now - fixes::FIRST_RUN_DAYS * capture::DAY_MS, |run| {
        run.merged_ms
    });
    let since = harvest::search_bound(from_ms)?;
    let mut prs = fixes::fixes(backend.merged_prs(from_ms, now)?);
    prs.retain(|pr| last.is_none_or(|run| (pr.merged_ms, pr.number) > (run.merged_ms, run.pr)));
    let batch = fixes::gather(&repo, backend.as_ref(), prs, &loaded.config.corrections)?;
    let Some(newest) = batch.read.last() else {
        println!("no fix pull request merged since {since}; nothing to read");
        return Ok(());
    };
    println!(
        "reads {} fix pull request(s) merged since {since}, up to #{}; {} left for the next run",
        batch.read.len(),
        newest.number,
        batch.left
    );
    for note in &batch.notes {
        eprintln!("note: {note}");
    }
    let rules = rule_summaries(&inputs);
    let context = suggest::Context {
        rules: rules.clone(),
        rejections: rejection_reasons(store.as_ref())?,
        tooling: init::tooling(&repo),
        ..suggest::Context::default()
    };
    let prompt = fixes::prompt(&context, &batch);
    let day = store::local_day_start_ms(now)?;
    let spent = match &store {
        Some(store) => store.triage_runs_since(day)?,
        None => 0,
    };
    let max_per_day = loaded.config.triage.max_per_day;
    let target = format!("{}:{agent}", host.as_str());
    println!("{}", fixes::cost(&target, &prompt, spent, max_per_day));
    let scratch = tempfile::Builder::new()
        .prefix("oncebitten-suggest-")
        .tempdir()
        .context("cannot create a scratch directory")?;
    let focus = suggest::Focus::Guidance;
    let inv = suggest::invocation(
        host,
        &agent,
        &prompt,
        &repo,
        scratch.path(),
        fixes::MAX_DRAFTS,
        focus,
    )?;
    if dry_run {
        return print_call(&repo, &inv, &prompt);
    }
    let store = store.context("no event store")?;
    if !yes {
        if !std::io::stdin().is_terminal() {
            anyhow::bail!(
                "stdin is not a terminal, so nobody can agree to the cost; rerun with --yes"
            );
        }
        if !confirm("Run it?")? {
            println!("nothing sent");
            return Ok(());
        }
    }
    let send = || -> Result<()> {
        if store.fix_run(&source)? != last {
            anyhow::bail!("another run has just read these pull requests; nothing sent");
        }
        let run = format!("suggest-fixes:{now}");
        let Some(claim) =
            store.claim_triage_run(&run, Some(host.as_str()), now, day, max_per_day)?
        else {
            anyhow::bail!(
                "the day's {max_per_day} runs are used (triage.max_per_day); try again tomorrow"
            );
        };
        let captured = match triage::run::ProcessRunner.run(&inv, &repo, suggest::DEFAULT_TIMEOUT) {
            Ok(captured) => captured,
            Err(error) => {
                if matches!(error, RunError::Missing(_) | RunError::Spawn(_)) {
                    store.set_triage_outcome(claim, store::TriageOutcome::SpawnFailed)?;
                }
                anyhow::bail!("{error}");
            }
        };
        let (parsed, invalid) = suggest::parse(&inv, &captured, &repo, focus)?;
        for line in &invalid {
            eprintln!("invalid candidate {line}");
        }
        let mut candidates = Vec::new();
        for candidate in parsed.into_iter().take(fixes::MAX_DRAFTS) {
            let id = candidate.draft.id.clone();
            match fixes::checked(candidate, &batch) {
                Ok(candidate) => candidates.push(candidate),
                Err(error) => {
                    eprintln!(
                        "invalid candidate {}",
                        review_agent::plain(&format!("{id}: {error:#}"))
                    );
                }
            }
        }
        if candidates.is_empty() {
            println!("nothing worth a rule in these pull requests");
        } else {
            queue_candidates(&store, &inputs, &repo, &candidates, &rules)?;
        }
        store.set_fix_run(
            &source,
            &store::FixRun {
                ts: now,
                merged_ms: newest.merged_ms,
                pr: newest.number,
            },
        )
    };
    let lock = format!("suggest-fixes:{source}");
    if !store.try_lock_triage(&lock, now_millis()?, proposals::TRIAGE_LOCK_STALE_MS)? {
        anyhow::bail!("another run is reading the fixes of this repository; nothing sent");
    }
    let done = send();
    let unlocked = store.unlock_triage(&lock);
    done?;
    unlocked
}

/// Reviewer comments of the five newest pull requests closed in the last 90 days.
fn recent_review_comments(repo: &Path, config: &config::Config) -> Result<Vec<String>> {
    const DAYS: i64 = 90;
    const PRS: usize = 5;
    let kind = forge::select(config.forge, forge::origin_url(repo)?.as_deref())?;
    let backend = forge::backend(kind, repo);
    let bound = harvest::search_bound(now_millis()? - DAYS * capture::DAY_MS)?;
    let mut prs = backend.closed_prs(&bound)?;
    prs.sort_by_key(|pr| std::cmp::Reverse(pr.closed_ms));
    let mut lines = Vec::new();
    for pr in prs.into_iter().take(PRS) {
        for comment in backend.review_comments(pr.number)? {
            if !reviews::is_reviewer(&comment) {
                continue;
            }
            let place = match (&comment.path, comment.line) {
                (Some(path), Some(line)) => format!(" {path}:{line}"),
                (Some(path), None) => format!(" {path}"),
                _ => String::new(),
            };
            lines.push(format!("#{}{place}: {}", pr.number, comment.body));
        }
    }
    Ok(lines)
}

/// What every pull request of one `review-comments` run shares. `store` is
/// None in a dry run.
struct ReviewRun<'a> {
    inputs: &'a Inputs,
    repo: &'a Path,
    forge: &'a dyn forge::Forge,
    agents: &'a [review_agent::Agent],
    tracked: &'a BTreeSet<String>,
    store: Option<&'a Store>,
    prove: &'a dyn Fn(&Rule) -> proof::Replayed,
    now: i64,
    corrections: bool,
}

/// Reads one pull request's review comments, or harvests every pull request
/// closed in the window, through the forge CLI. Comments stay in memory.
/// With `corrections`, a harvest mines each pull request's commits too.
/// Expired evidence goes first.
fn run_review_comments(
    pr: Option<u64>,
    since: Option<&str>,
    limit: Option<usize>,
    dry_run: bool,
    corrections: bool,
) -> Result<()> {
    let inputs = Inputs::from_process()?;
    let repo = config::repo_root(&inputs.cwd).context("not inside a git repository")?;
    let loaded = config::load(&inputs)?;
    let kind = forge::select(loaded.config.forge, forge::origin_url(&repo)?.as_deref())?;
    let backend = forge::backend(kind, &repo);
    let tracked = reviews::tracked_paths(&repo)?;
    let now = now_millis()?;
    let store = if dry_run {
        None
    } else {
        let store = open_store(&inputs)?;
        store.expire(now - i64::from(loaded.config.evidence.ttl_days) * capture::DAY_MS)?;
        Some(store)
    };
    let checker = default_checker()?;
    let prove = |rule: &Rule| prove_rule(&inputs, &checker, rule);
    let run = ReviewRun {
        inputs: &inputs,
        repo: &repo,
        forge: backend.as_ref(),
        agents: &loaded.config.reviews.agents,
        tracked: &tracked,
        store: store.as_ref(),
        prove: &prove,
        now,
        corrections: corrections && pr.is_none(),
    };
    match pr {
        Some(pr) => review_one(&run, pr),
        None => review_harvest(&run, since, limit),
    }
}

/// Reads the pull requests closed in the harvest window, oldest first, and
/// moves the cursor past each one read. A failure stops the harvest; the
/// next run resumes after the last pull request read.
fn review_harvest(run: &ReviewRun, since: Option<&str>, limit: Option<usize>) -> Result<()> {
    let source = reviews::source(run.repo)?;
    let cursor = match run.store {
        Some(store) => store.review_cursor(&source)?,
        None => read_only_review_cursor(run.inputs, &source)?,
    };
    let cursor = cursor.map(|(closed_ms, pr)| harvest::Cursor { closed_ms, pr });
    let since_ms = since
        .map(|text| harvest::parse_since(text, run.now))
        .transpose()?;
    let window = harvest::window(since_ms, cursor, run.now);
    let bound = harvest::search_bound(window.from_ms)?;
    let mut pending = harvest::pending(&run.forge.closed_prs(&bound)?, window);
    let total = pending.len();
    pending.truncate(limit.unwrap_or(total));
    let reading = pending.len();
    match window.after {
        Some(after) => println!(
            "{source}: {total} pull requests closed after #{} ({bound}), reading {reading}",
            after.pr
        ),
        None => println!("{source}: {total} pull requests closed since {bound}, reading {reading}"),
    }
    for pr in pending {
        review_one(run, pr.number)?;
        if let Some(store) = run.store {
            store.advance_review_cursor(&source, pr.closed_ms, pr.number)?;
        }
    }
    Ok(())
}

/// The harvest cursor without creating, migrating or writing the store.
fn read_only_review_cursor(inputs: &Inputs, source: &str) -> Result<Option<(i64, u64)>> {
    let path = store::events_db_path_for(&inputs.vars, Platform::current())?;
    match store::probe(&path)? {
        store::Probe::Current => Store::open_read_only(&path)?.review_cursor(source),
        _ => Ok(None),
    }
}

/// Reads one pull request's review comments and, with `run.corrections`,
/// its commit-history corrections; prints both sources' themes.
fn review_one(run: &ReviewRun, pr: u64) -> Result<()> {
    let comments = run.forge.review_comments(pr)?;
    let themes = reviews::themes_with(&comments, run.tracked, run.agents);
    let reviewers = comments
        .iter()
        .filter(|c| reviews::reads(c, run.agents))
        .count();
    let mined = run
        .corrections
        .then(|| {
            corrections::cli::run(run.inputs, &CorrectionScope::Pr(pr), run.store, run.now)
                .with_context(|| format!("reading the commit corrections of pull request #{pr}"))
        })
        .transpose()?;
    let counts = match &mined {
        Some(report) => format!(
            "; {} commits, {} correction themes",
            report.scan.commits,
            report.themes.len()
        ),
        None => String::new(),
    };
    println!(
        "PR #{pr}: {} comments, {} from reviewers, {} themes{counts}",
        comments.len(),
        reviewers,
        themes.len()
    );
    let corrections_text = mined
        .as_ref()
        .map(|report| corrections::cli::render_themes(report, run.store.is_none()))
        .unwrap_or_default();
    let Some(store) = run.store else {
        for theme in &themes {
            println!("{:<10}  {}", theme.tool(), theme.text);
        }
        print!("{corrections_text}");
        return Ok(());
    };
    let learned = reviews::learn(
        store, run.inputs, run.repo, pr, &comments, &themes, run.prove, run.now,
    )?;
    if !learned.is_empty() {
        println!(
            "{:<10}  {:<3}  {:<12}  {:<15}  text",
            "shape", "prs", "cluster", "status"
        );
    }
    for item in &learned {
        println!(
            "{:<10}  {:<3}  {:<12}  {:<15}  {}",
            item.theme.tool(),
            item.prs,
            item.cluster,
            item.status,
            item.theme.text
        );
    }
    for item in &learned {
        let id = &item.cluster;
        match &item.queued {
            None => {}
            Some(Ok(Recorded::Proposed { proven })) => {
                let rule = if *proven {
                    OWN_EXAMPLES
                } else {
                    "an unproven rule"
                };
                println!("queued {rule}: oncebitten proposals show {id}")
            }
            Some(Ok(Recorded::Finding)) => {
                println!(
                    "queued finding (no fixtures to draft from): oncebitten proposals show {id}"
                )
            }
            Some(Ok(other)) => println!("{id}: not queued ({other:?})"),
            Some(Err(error)) => eprintln!("warning: {id} not queued: {error}"),
        }
    }
    print!("{corrections_text}");
    Ok(())
}

fn open_store(inputs: &Inputs) -> Result<Store> {
    Store::open(&store::events_db_path_for(
        &inputs.vars,
        Platform::current(),
    )?)
}

/// Accepts a proposal (with another effect than the drafted one, a steer rule is
/// re-proved with this binary as its matcher), then baselines the rule's existing hits in the
/// proposal's own repo, whatever the cwd. The rule is active once `accept`
/// returns, so a failed baseline leaves it active.
fn run_accept(store: &Store, inputs: &Inputs, id: &str, wish: Wish) -> Result<()> {
    use std::io::IsTerminal;

    let row = proposals::find(store, id)?;
    let terminal = std::io::stdin().is_terminal();
    let replaces = store.replaces(&row.cluster)?;
    approval::require(
        inputs,
        &row,
        wish,
        approval::replaced(store, inputs, &row, wish)?.as_deref(),
        terminal,
        now_millis()?,
    )?;
    let typed = approval::no_person(inputs, terminal).is_none();
    let wish = match wish {
        Wish::AsDrafted if typed => asked_wish(&row)?,
        given => given,
    };
    if typed && row.state == State::Waiting {
        if let Some(text) = approval::replaced(store, inputs, &row, wish)? {
            println!("{text}");
            if !confirm("Turn the new rule on in its place?")? {
                anyhow::bail!("nothing changed: {id} still waits");
            }
        }
    }
    let everywhere = proposals::is_everywhere(&row, inputs);
    let repo = PathBuf::from(row.repo);
    let runtime = config::runtime_at(&inputs.vars, &repo)?;
    let exe = std::env::current_exe().context("locating the oncebitten binary")?;
    let dir = match wish {
        Wish::AsDrafted => proposals::accept_under(store, id, runtime)?,
        Wish::Block => proposals::accept_deny(store, id, |rule| proof::replay_steer(rule, &exe))?,
        Wish::Remind => {
            proposals::accept_remind(store, id, runtime, |rule| proof::replay_steer(rule, &exe))?
        }
    };
    let in_repo = Inputs {
        cwd: repo,
        vars: inputs.vars.clone(),
    };
    let rule = rule::load_rule(&dir)?;
    let qualified = match everywhere {
        true => format!("{EVERYWHERE_PREFIX}{}", rule.id),
        false => qualified_id(&in_repo, &dir)?,
    };
    let replaced = replaces.map(|old| (lifecycle::replace(&in_repo, &old, &qualified), old));
    // A rule about commands has no hits in files, and here there is no repository to baseline.
    let baselined = match everywhere {
        true => Ok(None),
        false => gate::baseline_rule(&in_repo, &qualified).map(Some),
    };
    match baselined {
        Ok(path) => {
            let effect = approval::effect_text(&rule, Wish::AsDrafted);
            let reach = if everywhere { " everywhere" } else { "" };
            print!(
                "accepted {id}: {} is active{reach} and {effect}",
                dir.display()
            );
            match (&rule.check, path) {
                (Check::Steer(_), _) | (_, None) => println!(),
                (_, Some(path)) => println!("; existing hits baselined in {}", path.display()),
            }
            if rule.may_block() || rule.effect() == Effect::Warns {
                println!(
                    "to make it block, run in your own terminal: {} rules promote {qualified}",
                    hooks::command_name()
                );
            }
            replaced.map_or(Ok(()), |(result, old)| report_replaced(result, &old))
        }
        Err(failure) => exit_could_not_run(failure),
    }
}

/// Writes a proposal's rule as a setting of the project's linter, after a person's yes.
fn run_linter_setting(store: &Store, inputs: &Inputs, id: &str) -> Result<()> {
    let lines = match linter_setting::plan(inputs, &proposals::find(store, id)?)? {
        Plan::Paste(paste) => paste.lines(),
        Plan::Write(edit) => {
            person_agrees(inputs, &Change::configure(&edit, id)?, "Write it?")?;
            edit.apply()?
        }
    };
    for line in lines {
        println!("{line}");
    }
    Ok(())
}

fn report_replaced(result: Result<Option<PathBuf>, Failure>, old: &str) -> Result<()> {
    match result {
        Ok(None) => {}
        Ok(Some(file)) => {
            println!("retired {old}: {}", file.display());
            if !old.starts_with(baseline::LOCAL_PREFIX) && !old.starts_with(EVERYWHERE_PREFIX) {
                println!("{old} is shared: commit its rule.toml, and share the new rule with oncebitten proposals deliver");
            }
        }
        Err(failure) => {
            eprintln!("the new rule is on, and {old} is still on too; retire it: {} rules retire {old} --reason \"<why>\"", hooks::command_name());
            exit_could_not_run(failure)
        }
    }
    Ok(())
}

/// Asks whether a waiting command rule should block or remind; Enter keeps what it was
/// drafted as. No question for any other rule.
fn asked_wish(row: &ProposalRow) -> Result<Wish> {
    use std::io::Write;

    let Some(dir) = row
        .dir
        .as_deref()
        .filter(|_| row.state == State::Waiting && row.kind == Kind::Proposal)
    else {
        return Ok(Wish::AsDrafted);
    };
    let rule = rule::load_rule(dir)?;
    let Check::Steer(steer) = &rule.check else {
        return Ok(Wish::AsDrafted);
    };
    if !matches!(steer.trigger, Trigger::Tool { .. }) {
        return Ok(Wish::AsDrafted);
    }
    let choice = match rule.may_block() {
        true => "block/REMIND",
        false => "BLOCK/remind",
    };
    println!("{}: {}", rule.id, rule.description);
    println!("effect: {}", approval::effect_text(&rule, Wish::AsDrafted));
    print!("Block the command, or only remind the agent? [{choice}] ");
    std::io::stdout().flush()?;
    let mut answer = String::new();
    std::io::stdin()
        .read_line(&mut answer)
        .context("reading the answer")?;
    match answer.trim().to_lowercase().as_str() {
        "" => Ok(Wish::AsDrafted),
        "block" | "b" if rule.may_block() => Ok(Wish::Block),
        "block" | "b" => Ok(Wish::AsDrafted),
        "remind" | "r" if rule.may_block() => Ok(Wish::AsDrafted),
        "remind" | "r" => Ok(Wish::Remind),
        other => anyhow::bail!("`{other}` is neither block nor remind; the rule is not active"),
    }
}

/// The qualified id of the loaded rule whose directory is `dir`.
fn qualified_id(inputs: &Inputs, dir: &Path) -> Result<String> {
    let dir = std::fs::canonicalize(dir).with_context(|| format!("resolving {}", dir.display()))?;
    let loaded = match rules::load(inputs, false) {
        Ok(loaded) => loaded,
        Err(failure) => exit_could_not_run(failure),
    };
    loaded
        .into_iter()
        .find(|entry| {
            entry
                .rule
                .file
                .parent()
                .and_then(|parent| std::fs::canonicalize(parent).ok())
                .is_some_and(|parent| parent == dir)
        })
        .map(|entry| entry.id)
        .with_context(|| format!("no loaded rule lives in {}", dir.display()))
}

fn run_proposals(action: ProposalsAction) -> Result<()> {
    let inputs = Inputs::from_process()?;
    let store = open_store(&inputs)?;
    let result = match action {
        ProposalsAction::List { all, held } => list_proposals(&store, &inputs, all, held),
        ProposalsAction::Show { id } => show_proposal(&store, &inputs, &id),
        ProposalsAction::Accept { id, deny, remind } => {
            let wish = match (deny, remind) {
                (true, _) => Wish::Block,
                (_, true) => Wish::Remind,
                _ => Wish::AsDrafted,
            };
            run_accept(&store, &inputs, &id, wish)
        }
        ProposalsAction::Snooze { id } => proposals::snooze(&store, &id)
            .map(|()| println!("{id} stays in the list; nothing mentions it any more")),
        ProposalsAction::Linter { id } => run_linter_setting(&store, &inputs, &id),
        ProposalsAction::Deliver { id, to, push, yes } => {
            run_deliver(&store, &inputs, &id, to, push, yes)
        }
        ProposalsAction::Reject {
            id,
            reason,
            duplicate_of,
        } => match (duplicate_of, reason) {
            (Some(other), _) => proposals::reject_duplicate(&store, &id, &other, now_millis()?)
                .map(|()| println!("rejected {id} as a duplicate of {other}")),
            (None, Some(reason)) => proposals::reject(&store, &id, &reason, now_millis()?)
                .map(|()| println!("rejected {id}")),
            (None, None) => anyhow::bail!("reject needs --reason or --duplicate-of"),
        },
    };
    if let Err(error) = result {
        eprintln!("error: {error:#}");
        std::process::exit(2)
    }
    Ok(())
}

fn run_deliver(
    store: &Store,
    inputs: &Inputs,
    id: &str,
    to: Option<DeliverTarget>,
    push: bool,
    yes: bool,
) -> Result<()> {
    use std::io::IsTerminal;

    if push && !yes && !std::io::stdin().is_terminal() {
        anyhow::bail!(
            "no terminal to ask before the push; run without --push to see what it sends, or add --yes"
        );
    }
    let checker = default_checker()?;
    let prove = |rule: &Rule| prove_rule(inputs, &checker, rule);
    let to = to.map(|target| match target {
        DeliverTarget::Pr => delivery::Target::Pr,
        DeliverTarget::RulesRepo => delivery::Target::RulesRepo,
    });
    let ask = |preview: &str| {
        println!("{preview}");
        Ok(yes || confirm("Send it?")?)
    };
    let push_with: Option<delivery::Ask> = if push { Some(&ask) } else { None };
    let delivered = delivery::deliver(store, inputs, id, to, push_with, &prove, &forge::backend)?;
    if !push {
        println!("{}", delivered.preview);
    } else if !delivered.pushed && delivered.push_hint.is_none() {
        println!(
            "nothing sent; the commit and its branch were taken back, so you can deliver again"
        );
        return Ok(());
    } else if !delivered.pushed {
        println!("nothing sent; the commit stays on this machine");
    }
    println!(
        "delivered {id} to {}: commit {}",
        delivered.target.as_str(),
        delivered.commit
    );
    if let Some(branch) = &delivered.branch {
        println!("branch: {branch}");
    }
    if let delivery::Proof::Unproven(reason) = &delivered.proof {
        println!("unproven: {reason}");
    }
    if let Some(url) = &delivered.pr_url {
        println!("pr: {url}");
    }
    if let Some(hint) = &delivered.push_hint {
        println!("to publish: {hint}");
    }
    Ok(())
}

/// `proposals list`: this repository's rows, or every row with `all`, then
/// the counts that explain what the session-start notice reports.
fn list_proposals(store: &Store, inputs: &Inputs, all: bool, held: bool) -> Result<()> {
    let here = config::repo_root(&inputs.cwd);
    let scoped = |repo: &str| {
        all || here
            .as_deref()
            .is_none_or(|root| proposals::queued_in(repo, root))
    };
    let rows = store.proposals()?;
    let (here_rows, hidden): (Vec<_>, Vec<_>) = rows
        .into_iter()
        .partition(|row| scoped(&row.repo) || proposals::is_everywhere(row, inputs));
    let mut shown = Vec::new();
    let mut held_back = 0;
    for row in here_rows {
        let reason = held::reason(store, &row)?;
        held_back += usize::from(reason.is_some());
        if reason.is_some() != held {
            continue;
        }
        println!("{}", proposal_line(inputs, &row));
        if let Some(reason) = reason {
            println!("  held back: {reason}");
        }
        for line in proposals::mark_lines(&store.proposal_marks(&row.cluster)?.unwrap_or_default())
        {
            println!("  {line}");
        }
        shown.push(row);
    }
    if held {
        return Ok(());
    }
    if held_back > 0 {
        println!(
            "{held_back} draft{} held back: oncebitten proposals list --held{}",
            plural(held_back),
            if all { " --all" } else { "" }
        );
    }
    let clusters = evidence::load(store)?;
    let failure_here = |cluster: &str| {
        clusters.iter().find(|c| c.id == cluster).is_some_and(|c| {
            c.repos()
                .iter()
                .any(|repo| scoped(&proposals::repo_key(Path::new(repo))))
        })
    };
    for limit in store.usage_limits()? {
        eprintln!(
            "background triage waits for {}: {}; it tries again once an hour",
            limit.host.as_deref().unwrap_or("unknown host"),
            limit.error
        );
    }
    let mut hidden_failures = 0;
    for failure in store.triage_failures()? {
        if !all && !failure_here(&failure.cluster) {
            hidden_failures += 1;
            continue;
        }
        eprintln!(
            "triage failed for {} ({}): {}; retry: oncebitten triage {}",
            failure.cluster,
            failure.host.as_deref().unwrap_or("unknown host"),
            failure.error,
            failure.cluster
        );
    }
    if all || here.is_none() {
        return Ok(());
    }
    if !shown.is_empty() {
        let waiting = |kind: Kind| {
            shown
                .iter()
                .filter(|row| row.kind == kind && row.state == State::Waiting)
                .count()
        };
        let (rules, findings) = (waiting(Kind::Proposal), waiting(Kind::Finding));
        println!(
            "{rules} rule proposal{} waiting here (the count the session-start notice and gate report), \
             {findings} finding{} waiting",
            plural(rules),
            plural(findings),
        );
    }
    if !hidden.is_empty() || hidden_failures > 0 {
        println!(
            "hidden: {} row{} from other repositories, {} triage failure{}: oncebitten proposals list --all",
            hidden.len(),
            plural(hidden.len()),
            hidden_failures,
            plural(hidden_failures),
        );
    }
    Ok(())
}

fn plural(n: usize) -> &'static str {
    if n == 1 {
        ""
    } else {
        "s"
    }
}

/// Whether a proposal names a rule directory that no longer exists.
fn rule_dir_missing(row: &ProposalRow) -> bool {
    row.kind == Kind::Proposal && row.dir.as_ref().is_some_and(|dir| !dir.is_dir())
}

fn proposal_line(inputs: &Inputs, row: &ProposalRow) -> String {
    let proof = match row.kind {
        Kind::Finding => "-",
        Kind::Proposal if rule_dir_missing(row) => "rule-dir-missing",
        Kind::Proposal if row.proven => "passes-own-examples",
        Kind::Proposal => "unproven",
    };
    let hits = row.hits.as_ref().map_or("-".to_owned(), hits::summary_text);
    format!(
        "{}  {}  {}  {}  {}  {}  {}",
        row.cluster,
        row.state.as_str(),
        row.kind.as_str(),
        row.rule.as_deref().unwrap_or("-"),
        proof,
        hits,
        match proposals::is_everywhere(row, inputs) {
            true => EVERYWHERE_SOURCE,
            false => &row.repo,
        }
    )
}

fn show_proposal(store: &Store, inputs: &Inputs, id: &str) -> Result<()> {
    let Some(row) = store.proposal(id)? else {
        anyhow::bail!("no proposal `{id}`; see {}", proposals::LIST_HINT);
    };
    println!("{}", proposal_line(inputs, &row));
    let ran_in = proposals::learned_in(store, &row)?;
    if proposals::is_everywhere(&row, inputs) && !ran_in.is_empty() {
        let ran_in: Vec<String> = ran_in.iter().map(|dir| dir.display().to_string()).collect();
        println!("learned in: {}", ran_in.join(", "));
    }
    if let (State::Waiting, Some(dir)) = (row.state, &row.dir) {
        if let Ok(rule) = rule::load_rule(dir) {
            if let Some(line) = approval::reach(inputs, &row, &rule) {
                println!("{line}");
            }
            if let Some(note) = proposals::narrow_note(&row, &rule, dir) {
                println!("{note}");
            }
            let effect = approval::effect_text(&rule, Wish::AsDrafted);
            println!("effect once accepted: {effect}");
            println!("{}", approval::contents_line(&proof::dir_hash(dir)?));
        }
        if let Some(text) = approval::replaced(store, inputs, &row, Wish::AsDrafted)? {
            println!("{text}");
        }
    }
    for line in proposals::mark_lines(&store.proposal_marks(&row.cluster)?.unwrap_or_default()) {
        println!("{line}");
    }
    if let Some(reason) = held::reason(store, &row)? {
        println!("held back: {reason}");
    }
    let check = row
        .dir
        .as_deref()
        .filter(|dir| dir.is_dir())
        .and_then(|dir| oncebitten::rule::load_rule(dir).ok())
        .map(|rule| rule.check);
    match (&row.hits, &check) {
        (Some(hits), Some(check)) if !hits::baselined(check) => {
            println!(
                "existing hits: {} (cited by suggest)",
                hits::summary_text(hits)
            );
            for sample in &hits.samples {
                println!("  {sample}");
            }
        }
        (Some(hits), _) => {
            println!("existing hits: {}", hits::summary_text(hits));
            for sample in &hits.samples {
                println!("  {sample}");
            }
            println!("existing hits will be baselined");
        }
        (None, Some(check)) if row.kind == Kind::Proposal => {
            println!(
                "existing hits: not measured: {}",
                hits::unmeasured_reason(check)
            )
        }
        (None, _) if row.kind == Kind::Proposal => println!("existing hits: not measured"),
        (None, _) => {}
    }
    if let (State::Waiting, Some(dir)) = (row.state, row.dir.as_deref().filter(|dir| dir.is_dir()))
    {
        let plain = rule::load_rule(dir).ok();
        let plain = plain.and_then(|rule| drafting::plainly_in(dir, &rule, rule.effect()));
        if let Some(plain) = plain {
            println!("{plain}");
        }
        if row.proven {
            println!("{}", drafting::tested_in(dir));
        }
        let everywhere = proposals::is_everywhere(&row, inputs);
        for line in drafting::tried_in(dir, everywhere, store.replaces(&row.cluster)?) {
            println!("{line}");
        }
    }
    if let Some(dir) = &row.dir {
        if rule_dir_missing(&row) {
            println!(
                "rule dir: {} (rule dir missing: accept cannot load it; reject it)",
                dir.display()
            );
        } else {
            println!("rule dir: {}", dir.display());
            print_rule_files(dir)?;
        }
    }
    if let (Some(target), Some(commit)) = (&row.target, &row.commit) {
        println!("delivered: {target} {commit}");
    }
    if let Some(url) = &row.pr_url {
        println!("pr: {url}");
    }
    if let Some(rationale) = &row.rationale {
        println!("rationale: {rationale}");
    }
    if let Some(note) = &row.note {
        println!("proof: {note}");
    }
    println!("verdict: {}", row.verdict);
    println!(
        "cluster: {}  (oncebitten evidence show {})",
        row.cluster, row.cluster
    );
    match store.decision(id)? {
        Some(decision) => println!("{}", decided_line(&decision)),
        None => {
            let ids: Vec<String> = row.occurrences.iter().map(i64::to_string).collect();
            println!("occurrences: {} (event ids {})", ids.len(), ids.join(", "));
        }
    }
    Ok(())
}

/// The rule's own files, `rule.toml` and its check, each under a `--- <name>`
/// line. Fixtures and proof records stay in the directory.
fn print_rule_files(dir: &Path) -> Result<()> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .with_context(|| format!("reading {}", dir.display()))?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.is_file())
        .filter(|path| {
            !matches!(
                path.file_name().and_then(|name| name.to_str()),
                Some("proof.json" | "precision.json")
            )
        })
        .collect();
    files.sort();
    for file in files {
        let name = file.file_name().unwrap_or_default().to_string_lossy();
        println!("--- {name}");
        match std::fs::read_to_string(&file) {
            Ok(text) => print!("{}", text.trim_end().to_owned() + "\n"),
            Err(_) => println!("(not text)"),
        }
    }
    Ok(())
}

/// The counts a decision kept after deleting the cluster's events.
fn decided_line(decision: &Decision) -> String {
    let seen = |ts: Option<i64>| ts.map_or("-".to_owned(), |ts| ts.to_string());
    format!(
        "occurrences: {} in {} sessions, first seen {}, last seen {} (events deleted)",
        decision.occurrences,
        decision.sessions,
        seen(decision.first_seen),
        seen(decision.last_seen)
    )
}

/// The proposals notice for the gate. It never fails the gate and never
/// creates a store that does not exist yet. Claude Code heard of them at session start.
fn proposals_notice(inputs: &Inputs) -> Option<String> {
    if NOTICED_SHELL_VARS
        .iter()
        .any(|name| inputs.vars.contains_key(*name))
    {
        return None;
    }
    proposals::notice_line(proposals::unsnoozed_here(inputs).ok()?.len())
}

fn run_evidence(action: EvidenceAction) -> Result<()> {
    let inputs = Inputs::from_process()?;
    let store = Store::open(&store::events_db_path_for(
        &inputs.vars,
        Platform::current(),
    )?)?;
    match action {
        EvidenceAction::List { all } => {
            for cluster in evidence::load(&store)? {
                if all || cluster.is_candidate() {
                    println!("{}", cluster_line(&cluster));
                }
            }
        }
        EvidenceAction::Show { id } => {
            let clusters = evidence::load(&store)?;
            let cluster = evidence::find(&clusters, &id)?;
            println!("{}", cluster_line(cluster));
            println!("source: {}", cluster.source.as_str());
            println!("repos: {}", cluster.repos().join(", "));
            if let Some(rejection) = &cluster.rejection {
                println!("rejected: {}", rejection.reason);
            }
            if let Some(decision) = &cluster.decision {
                println!(
                    "{} {}: rule {}",
                    decision.outcome.as_str(),
                    decision.ts,
                    decision.rule.as_deref().unwrap_or("-")
                );
                println!("{}", decided_line(decision));
            }
            for occurrence in &cluster.occurrences {
                let event = &occurrence.event;
                println!(
                    "{}  {}  {}  {}  event {}  {}  {}  head {}",
                    event.ts,
                    event.host,
                    event.session_id,
                    event.repo.as_deref().unwrap_or("-"),
                    event.id,
                    occurrence.signals.join(","),
                    event.summary,
                    event.git_head.as_deref().unwrap_or("-")
                );
                if let Some(message) = store.agent_message(event.id)? {
                    println!("  the agent said before it:");
                    for line in approval::visible(&message).lines() {
                        println!("  | {line}");
                    }
                }
            }
        }
        EvidenceAction::Reject { id, reason } => {
            evidence::reject(&store, &id, now_millis()?, &reason)?;
            println!("rejected {id}");
        }
    }
    Ok(())
}

fn cluster_line(cluster: &Cluster) -> String {
    format!(
        "{}  {}  {}  sessions={}  occurrences={}  {}  {}",
        cluster.id,
        cluster.class,
        cluster.status(),
        cluster.sessions(),
        cluster.occurrences.len(),
        cluster.tool.as_deref().unwrap_or("-"),
        cluster.pattern
    )
}

fn run_corrections(
    pr: Option<u64>,
    range: Option<String>,
    history: Option<String>,
    dry_run: bool,
) -> Result<()> {
    let scope = match (pr, range, history) {
        (Some(pr), _, _) => CorrectionScope::Pr(pr),
        (_, Some(range), _) => CorrectionScope::Range(range),
        (_, _, Some(rev)) => CorrectionScope::History(rev),
        _ => anyhow::bail!("name a pull request, --range <base>..<head> or --history"),
    };
    let inputs = Inputs::from_process()?;
    let store = if dry_run {
        None
    } else {
        Some(open_store(&inputs)?)
    };
    let report = corrections::cli::run(&inputs, &scope, store.as_ref(), now_millis()?)?;
    print!("{}", corrections::cli::render(&report, dry_run));
    Ok(())
}

fn now_millis() -> Result<i64> {
    Ok(std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .context("system clock is before the unix epoch")?
        .as_millis() as i64)
}

fn run_rules(action: RulesAction) -> Result<()> {
    let inputs = Inputs::from_process()?;
    match action {
        RulesAction::Sync { frozen: true } => {
            if let Err(failure) = rules::sync_frozen(&inputs) {
                exit_with(failure);
            }
        }
        RulesAction::Sync { frozen: false } => rules::sync(&inputs)?,
        RulesAction::List { ci } => list_rules(&inputs, ci),
        RulesAction::Validate { ci } => {
            let loaded = match ci {
                true => rules::load(&inputs, true),
                false => rules::load_here(&inputs),
            };
            if let Err(failure) = loaded {
                exit_with(failure);
            }
        }
        RulesAction::Retire { id, reason } => {
            // `retire` refuses an empty reason, so nobody is asked about one.
            if !reason.trim().is_empty() {
                ask_before_off(&inputs, Off::Retire(Some(&reason)), &id);
            }
            match lifecycle::retire(&inputs, &id, &reason) {
                Ok(file) => println!("retired {id} in {}", file.display()),
                Err(failure) => exit_with(failure),
            }
        }
        RulesAction::Promote { id } => {
            use std::io::IsTerminal;
            let terminal = std::io::stdin().is_terminal();
            if let Err(error) = person_promotes(&inputs, &id, terminal) {
                exit_could_not_run(Failure::CouldNotRun(error));
            }
            match lifecycle::promote(&inputs, &id) {
                Ok(file) => println!("{id} now blocks, in {}", file.display()),
                Err(failure) => exit_with(failure),
            }
        }
        RulesAction::Rollback { id } => {
            ask_before_off(&inputs, Off::Rollback, &id);
            match lifecycle::rollback(&inputs, &id) {
                Ok(rolled) => {
                    println!(
                        "{id} is proposed again in {}; it no longer blocks",
                        rolled.file.display()
                    );
                    if !rolled.restore.is_empty() {
                        println!(
                            "to restore an earlier version of the rule, pick a commit and run:"
                        );
                        for command in &rolled.restore {
                            println!("  {command}");
                        }
                    }
                }
                Err(failure) => exit_with(failure),
            }
        }
    }
    Ok(())
}

/// `rules list`: the rules for every directory first; they hold when the repository's do not load.
fn list_rules(inputs: &Inputs, ci: bool) {
    let (everywhere, broken) = match ci {
        true => Default::default(),
        false => rules::everywhere(&inputs.vars),
    };
    everywhere.iter().for_each(print_rule);
    if everywhere.is_empty() || config::repo_root(&inputs.cwd).is_some() {
        match rules::load(inputs, ci) {
            Ok(own) => own.iter().for_each(print_rule),
            Err(failure) => exit_with(failure),
        }
    }
    if !broken.is_empty() {
        exit_with(Failure::Invalid(broken));
    }
    if !ci {
        suggest_promotions(inputs);
    }
}

fn print_rule(entry: &Resolved) {
    println!(
        "{}  {}  {}  {}  {}",
        entry.id,
        entry.rule.mode.as_str(),
        entry.rule.status.as_str(),
        entry.layer.label(),
        match entry.rule.status {
            Status::Active => entry.rule.effect().as_str(),
            _ => "off",
        }
    );
}

/// Exits 2 unless a person says yes to turning the active rule `id` off. What
/// is not on, or cannot be changed here, is left to the command itself.
fn ask_before_off(inputs: &Inputs, off: Off<'_>, id: &str) {
    if let Err(error) = person_turns_off(inputs, off, id) {
        exit_could_not_run(Failure::CouldNotRun(error));
    }
}

fn person_promotes(inputs: &Inputs, id: &str, terminal: bool) -> Result<()> {
    if let Some(rule) = lifecycle::promotable(inputs, id) {
        let change = Change::promote(&rule, id)?;
        return approval::require_change(inputs, &change, terminal, now_millis()?);
    }
    match approval::no_person(inputs, terminal) {
        Some(why) => anyhow::bail!("{why}. {}", approval::promote_refusal(id)),
        None => Ok(()),
    }
}

fn person_turns_off(inputs: &Inputs, off: Off<'_>, id: &str) -> Result<()> {
    let Some(rule) = lifecycle::turns_off(inputs, id) else {
        return Ok(());
    };
    person_agrees(inputs, &Change::off(off, &rule)?, "Turn it off?")
}

/// Fails unless a person says yes to `change`, here or at the host's prompt.
fn person_agrees(inputs: &Inputs, change: &Change, question: &str) -> Result<()> {
    use std::io::IsTerminal;

    let terminal = std::io::stdin().is_terminal();
    approval::require_change(inputs, change, terminal, now_millis()?)?;
    if approval::no_person(inputs, terminal).is_none() {
        println!("{}", change.shown);
        if !confirm(question)? {
            anyhow::bail!("nothing changed");
        }
    }
    Ok(())
}

/// Names the warn rules that fired often enough to judge. A failure to read the
/// counts goes to stderr, because the list itself is complete.
fn suggest_promotions(inputs: &Inputs) {
    match fires::promotable(inputs) {
        Ok(rules) => {
            for rule in rules {
                eprintln!(
                    "{} warned {} times; if it was right, make it block: oncebitten rules promote {}",
                    rule.id, rule.fires, rule.id
                );
            }
        }
        Err(error) => eprintln!("warning: no rule fires read: {error:#}"),
    }
}

/// Reads the funnel without creating the store: a missing store prints
/// `NO_DATA` (or an empty JSON report) and exits 0.
fn run_stats(since: Option<u32>, json: bool) -> Result<()> {
    let inputs = Inputs::from_process()?;
    let path = store::events_db_path_for(&inputs.vars, Platform::current())?;
    let report = match store::probe(&path)? {
        store::Probe::Missing if !json => {
            println!("{}", stats::NO_DATA);
            return Ok(());
        }
        store::Probe::Missing => stats::empty(since),
        store::Probe::Current => {
            let store = Store::open_read_only(&path)?;
            let mut report = stats::report(&store, since, now_millis()?)?;
            match fires::here(&store, &inputs, since) {
                Ok(rules) => report.rules = rules,
                Err(error) => eprintln!("warning: no rule fires shown: {error:#}"),
            }
            match fires::old_warnings(&store, &inputs, now_millis()?) {
                Ok(rules) => report.old_warnings = rules,
                Err(error) => eprintln!("warning: no old warnings shown: {error:#}"),
            }
            report
        }
        store::Probe::Older(_) | store::Probe::Newer(_) if json => {
            eprintln!("{}", stats::VERSION_DIFFERS);
            return Ok(());
        }
        store::Probe::Older(_) | store::Probe::Newer(_) => {
            println!("{}", stats::VERSION_DIFFERS);
            return Ok(());
        }
    };
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!("{}", stats::text(&report));
    }
    Ok(())
}

fn run_check(base: &str) -> Result<()> {
    let inputs = Inputs::from_process()?;
    let code = match check::run(&inputs, base) {
        Ok(ran) => {
            for warning in &ran.warnings {
                eprintln!("warning: {warning}");
            }
            let code = report_checks(&ran.checked, &ran.warn_only);
            report_ways_out(&inputs, None, &ran.checked, &ran.warn_only);
            report_excepted(ran.excepted);
            report_ignores(&ran.ignores);
            code
        }
        Err(Failure::Invalid(errors)) => {
            for error in errors {
                eprintln!("error: {error:#}");
            }
            2
        }
        Err(Failure::CouldNotRun(error)) => {
            eprintln!("error: {error:#}");
            2
        }
    };
    std::process::exit(code)
}

fn run_gate(stage: GateStage) -> Result<()> {
    let inputs = Inputs::from_process()?;
    let (stage, base, format) = match &stage {
        GateStage::PreCommit { base, format } => {
            let report = gate::staged_commit(&inputs).and_then(|staged| {
                // Git's hook sets these for this repository; a rule source is another one.
                for name in GIT_LOCATION {
                    std::env::remove_var(name);
                }
                gate::run_staged(&inputs, base, &staged)
            });
            std::process::exit(report_gate(&inputs, Stage::PreCommit, report, *format)?)
        }
        GateStage::PrePush {
            git_hook: Some(remote),
            format,
            ..
        } => std::process::exit(run_git_hook(&inputs, remote, *format)?),
        GateStage::PrePush { base, format, .. } => (Stage::PrePush, base.as_deref(), *format),
        GateStage::Pr { base, format } => (Stage::Pr, Some(base.as_str()), *format),
    };
    let report = gate::run(&inputs, stage, base);
    std::process::exit(report_gate(&inputs, stage, report, format)?)
}

/// Runs the gate on each ref git is about to push and returns the worst exit code.
fn run_git_hook(inputs: &Inputs, remote: &str, format: Format) -> Result<i32> {
    use std::io::Read;

    let mut updates = String::new();
    std::io::stdin().read_to_string(&mut updates)?;
    let repo = config::repo_root(&inputs.cwd).context("not inside a git repository")?;
    let (refs, warnings) = gate::pushed(inputs, &repo, remote, &updates)?;
    for warning in &warnings {
        eprintln!("warning: {}", check::terminal_safe(warning));
    }
    let mut worst = 0;
    for pushed in &refs {
        if refs.len() > 1 {
            eprintln!(
                "checking {} at {}",
                check::terminal_safe(&pushed.name),
                commit::short(&pushed.to)
            );
        }
        let report = gate::run_pushed(inputs, pushed);
        worst = worst.max(report_gate(inputs, Stage::PrePush, report, format)?);
    }
    Ok(worst)
}

fn report_gate(
    inputs: &Inputs,
    stage: Stage,
    report: Result<gate::Report, Failure>,
    format: Format,
) -> Result<i32> {
    let report = match report {
        Ok(report) => report,
        Err(failure) => {
            let errors: Vec<String> = match &failure {
                Failure::Invalid(errors) => errors.iter().map(|e| format!("{e:#}")).collect(),
                Failure::CouldNotRun(error) => vec![format!("{error:#}")],
            };
            match format {
                Format::Text => {}
                Format::Json => println!(
                    "{}",
                    serde_json::to_string_pretty(&gate_json::failure(stage, 2, &errors))?
                ),
                Format::Sarif => println!(
                    "{}",
                    serde_json::to_string_pretty(&gate_sarif::failure(stage, 2, &errors))?
                ),
            }
            let refused = match stage {
                Stage::PreCommit => Some("commit"),
                Stage::PrePush => Some("push"),
                Stage::Pr => None,
            };
            if let (Some(what), Format::Text) = (refused, format) {
                eprintln!("{what} refused: the gate could not run. Repair the error below; {} doctor lists every problem and its fix.", hooks::command_name());
            }
            exit_could_not_run(failure)
        }
    };
    for change in &report.changes {
        eprintln!("note: {}", gate::change_note(stage, change));
    }
    if stage == Stage::PrePush {
        let fired: Vec<&str> = report
            .checked
            .iter()
            .filter(|item| matches!(item.outcome, Outcome::Fired(_)))
            .map(|item| item.id.as_str())
            .collect();
        fires::record(&inputs.vars, &inputs.cwd, &fired);
    }
    for (id, validity) in &report.proofs {
        let level = report.proof_level(stage, id);
        eprintln!("{level}: {}", gate::describe(id, validity));
    }
    for (id, reason) in &report.skipped {
        eprintln!("warning: {}", gate::skip_warning(id, reason));
    }
    for warning in &report.warnings {
        eprintln!("warning: {warning}");
    }
    match format {
        Format::Text => {
            report_checks(&report.checked, &report.warn_only);
            let judge = Some((stage, &report));
            report_ways_out(inputs, judge, &report.checked, &report.warn_only);
        }
        Format::Json => println!(
            "{}",
            serde_json::to_string_pretty(&gate_json::report(&report, stage))?
        ),
        Format::Sarif => println!(
            "{}",
            serde_json::to_string_pretty(&gate_sarif::report(&report, stage))?
        ),
    }
    for hint in &report.hints {
        eprintln!("{hint}");
    }
    if report.known > 0 {
        eprintln!(
            "not counted, they were there before: {} known violation(s) matched {}",
            report.known,
            report.known_in.join(" and ")
        );
    }
    report_excepted(report.excepted);
    report_ignores(&report.ignores);
    for exception in &report.expired {
        eprintln!(
            "warning: expired exception: {}",
            exceptions::describe(exception)
        );
    }
    if let Some(notice) = proposals_notice(inputs) {
        eprintln!("{notice}");
    }
    Ok(report.exit_code(stage))
}

fn report_excepted(excepted: usize) {
    if excepted > 0 {
        eprintln!("{excepted} violation(s) excepted by .oncebitten/exceptions.toml");
    }
}

fn report_ignores(notes: &[ignores::Note]) {
    for warning in ignores::describe(notes) {
        eprintln!("warning: {warning}");
    }
}

fn run_exception(action: ExceptionAction) -> Result<()> {
    let inputs = Inputs::from_process()?;
    let Some(repo) = config::repo_root(&inputs.cwd) else {
        exit_could_not_run(Failure::CouldNotRun(anyhow::anyhow!(
            "not inside a git repository"
        )))
    };
    match action {
        ExceptionAction::Add {
            rule,
            paths,
            reason,
            expires,
        } => {
            if rule.starts_with(EVERYWHERE_PREFIX) {
                exit_could_not_run(Failure::CouldNotRun(anyhow::anyhow!(
                    "`{rule}` judges commands, not files, so an exception does not change it; change it with oncebitten draft command --everywhere --replaces, or turn it off with oncebitten rules retire"
                )));
            }
            let resolved = match rules::load(&inputs, false) {
                Ok(resolved) => resolved,
                Err(failure) => exit_could_not_run(failure),
            };
            let rule = match rules::named(&resolved, &rule) {
                Ok(found) => found,
                Err(failure) => exit_could_not_run(failure),
            };
            let exception = Exception::new(&rule.id, &paths, &reason, &expires)
                .unwrap_or_else(|error| exit_could_not_run(Failure::CouldNotRun(error)));
            // An unreadable file refuses the entry, so nobody is asked about one.
            exceptions::read(&repo)
                .and_then(|_| Change::exempt(&repo, rule, &exception))
                .and_then(|change| person_agrees(&inputs, &change, "Let them through?"))
                .unwrap_or_else(|error| exit_could_not_run(Failure::CouldNotRun(error)));
            let path = exceptions::add(&repo, &exception)
                .unwrap_or_else(|error| exit_could_not_run(Failure::CouldNotRun(error)));
            println!(
                "added {} to {}",
                exceptions::describe(&exception),
                path.display()
            );
        }
        ExceptionAction::List => {
            let found = match exceptions::read(&repo) {
                Ok(found) => found,
                Err(error) => exit_could_not_run(Failure::CouldNotRun(error)),
            };
            let today = exceptions::today();
            for exception in &found {
                let state = if exception.is_live(today) {
                    "live"
                } else {
                    "expired"
                };
                println!(
                    "{}  {}  {}  {state}  {}",
                    exception.rule,
                    exception.paths.join(","),
                    exception.expires,
                    exception.reason
                );
            }
        }
    }
    Ok(())
}

/// Fails unless a person, or a script with `--yes`, lets through what `current` adds to `known`.
fn agree_to_baseline(
    inputs: &Inputs,
    repo: &Path,
    known: &Baseline,
    current: &Baseline,
    yes: bool,
) -> Result<()> {
    let by_agent = approval::agent(inputs).is_some();
    if yes && !by_agent {
        return Ok(());
    }
    let Some(change) = Change::allow(repo, known, current)? else {
        return Ok(());
    };
    person_agrees(inputs, &change, "Let them through?").map_err(|error| match by_agent {
        true => error,
        false => error.context("nothing written (for a script or CI job, see --help)"),
    })
}

fn run_baseline_update(yes: bool) -> Result<()> {
    let inputs = Inputs::from_process()?;
    let (repo, current) = match gate::current_baseline(&inputs) {
        Ok(found) => found,
        Err(failure) => exit_could_not_run(failure),
    };
    // A file that does not parse knows nothing; the update replaces it.
    let known = baseline::read_all(&repo, false).unwrap_or_default();
    agree_to_baseline(&inputs, &repo, &known, &current, yes)
        .unwrap_or_else(|error| exit_could_not_run(Failure::CouldNotRun(error)));
    let (path, local) = match baseline::write_split(&repo, &current) {
        Ok(paths) => paths,
        Err(error) => exit_could_not_run(Failure::CouldNotRun(error)),
    };
    let local_count = current
        .entries
        .iter()
        .filter(|entry| entry.rule.starts_with(baseline::LOCAL_PREFIX))
        .count();
    println!(
        "wrote {} entries to {}",
        current.entries.len() - local_count,
        path.display()
    );
    if let Some(local) = local {
        println!("wrote {local_count} entries to {}", local.display());
    }
    print!("{}", baseline::allowed_text(&known, &current));
    Ok(())
}

fn run_replay(
    id: Option<&str>,
    stale: bool,
    checker: Option<PathBuf>,
    gateway: Option<String>,
    local: bool,
) -> Result<()> {
    let inputs = Inputs::from_process()?;
    let runtime = config::load(&inputs)?.config.sandbox.runtime;
    let run = ReplayRun {
        checker,
        gateway,
        report_only: local,
        runtime,
    };
    if stale {
        let rules = match rules::load_here(&inputs) {
            Ok(rules) => rules,
            Err(failure) => exit_could_not_run(failure),
        };
        let code = replay_stale(&rules, &run)?;
        std::process::exit(code)
    }
    let id = id.context("replay needs a rule id or --stale")?;
    let resolved = match rules::find(&inputs, id) {
        Ok(resolved) => resolved,
        Err(failure) => exit_could_not_run(failure),
    };
    if matches!(resolved.rule.check, Check::Steer(_)) && (local || run.gateway.is_some()) {
        eprintln!("{id}: steer rules replay with the matcher; ignoring --local and --gateway");
    }
    let (replayed, runner) = replay_resolved(&resolved.rule, &run)?;
    std::process::exit(report_replay(id, &replayed, runner))
}

/// How `oncebitten replay` runs a rule: its flags and `sandbox.runtime`.
struct ReplayRun {
    checker: Option<PathBuf>,
    gateway: Option<String>,
    /// `--local`: run on this machine and write no proof.
    report_only: bool,
    runtime: Runtime,
}

/// Replays one rule: a steer rule with the matcher, any other as `run` says.
fn replay_resolved(rule: &Rule, run: &ReplayRun) -> Result<(proof::Replayed, &'static str)> {
    if matches!(rule.check, Check::Steer(_)) {
        let exe = std::env::current_exe().context("locating the oncebitten binary")?;
        return Ok((proof::replay_steer(rule, &exe), proof::MATCHER));
    }
    let checker = match &run.checker {
        Some(path) => path.clone(),
        None => default_checker()?,
    };
    let (backend, kind) = match run.report_only {
        true => (backend_for(Runtime::Local, None).0, BackendKind::ReportOnly),
        false => backend_for(run.runtime, run.gateway.clone()),
    };
    Ok((
        proof::replay_rule(rule, &checker, backend.as_ref(), kind),
        kind.as_str(),
    ))
}

/// Exit code of `replay --stale`: 2 if any rule could not run, else 1 if any
/// was rejected, else 0.
fn replay_stale(rules: &[Resolved], run: &ReplayRun) -> Result<i32> {
    let mut code = 0;
    for resolved in proof::needing_replay(rules, run.runtime) {
        let (replayed, _) = replay_resolved(&resolved.rule, run)?;
        let id = &resolved.id;
        match &replayed.verdict {
            Verdict::Proven => println!("{id}: proven"),
            Verdict::Rejected(reason) => {
                println!("{id}: rejected: {reason}");
                code = code.max(1);
            }
            Verdict::CouldNotRun(reason) => {
                println!("{id}: could not run: {reason}");
                code = 2;
            }
        }
    }
    Ok(code)
}

fn report_replay(id: &str, replayed: &proof::Replayed, runner: &str) -> i32 {
    match &replayed.verdict {
        Verdict::Proven => {
            match &replayed.written {
                Some(path) => println!("{id}: proven; wrote {}", path.display()),
                None => println!("{id}: proven by the {runner} runner; no proof written"),
            }
            0
        }
        Verdict::Rejected(reason) => {
            println!("{id}: rejected: {reason}");
            1
        }
        Verdict::CouldNotRun(reason) => {
            eprintln!("{id}: could not run: {reason}");
            2
        }
    }
}

fn default_checker() -> Result<PathBuf> {
    let exe = std::env::current_exe().context("locating the oncebitten binary")?;
    Ok(exe.with_file_name(format!(
        "oncebitten-checker{}",
        std::env::consts::EXE_SUFFIX
    )))
}

fn exit_could_not_run(failure: Failure) -> ! {
    match failure {
        Failure::Invalid(errors) => {
            for error in errors {
                eprintln!("error: {error:#}");
            }
        }
        Failure::CouldNotRun(error) => eprintln!("error: {error:#}"),
    }
    std::process::exit(2)
}

fn report_checks(checked: &[Checked], warn_only: &BTreeSet<String>) -> i32 {
    for item in checked {
        let level = if warn_only.contains(&item.id) {
            "warning: "
        } else {
            ""
        };
        match &item.outcome {
            Outcome::Clean => {}
            Outcome::Fired(findings) => {
                for finding in findings {
                    println!("{level}{}", check::format_finding(&item.id, finding));
                }
            }
            Outcome::CouldNotRun(reason) => eprintln!(
                "{level}{}: could not run: {}",
                item.id,
                check::terminal_safe(reason)
            ),
        }
    }
    check::exit_code(checked, warn_only)
}

/// Says how to get past each block rule that stopped a push or a check. The
/// author of a pull request cannot turn its rules off, so `pr` names the repair only.
fn report_ways_out(
    inputs: &Inputs,
    judge: Option<(Stage, &gate::Report)>,
    checked: &[Checked],
    warn_only: &BTreeSet<String>,
) {
    let stopped =
        |item: &&Checked| !matches!(item.outcome, Outcome::Clean) && !warn_only.contains(&item.id);
    if checked.iter().filter(stopped).count() == 0 {
        return;
    }
    let Some(repo) = config::repo_root(&inputs.cwd) else {
        return;
    };
    let stage = judge.map(|(stage, _)| stage);
    let rules = match judge {
        Some((_, report)) => report.rules.clone(),
        None => match rules::load_skipping_broken(inputs) {
            Ok((rules, _)) => rules,
            Err(_) => return,
        },
    };
    for item in checked.iter().filter(stopped) {
        let Some(resolved) = rules.iter().find(|resolved| resolved.id == item.id) else {
            continue;
        };
        if let Outcome::Fired(findings) = &item.outcome {
            let sentence = resolved.rule.description.trim();
            if !findings.iter().any(|f| f.message.contains(sentence)) {
                eprintln!("{}: {}", item.id, check::terminal_safe(sentence));
            }
        }
        match (&item.outcome, stage) {
            (Outcome::CouldNotRun(_), Some(Stage::Pr | Stage::PreCommit)) => {
                eprintln!("to run {}: {}", item.id, check::repair(&repo, resolved))
            }
            (Outcome::CouldNotRun(_), _) => eprintln!(
                "to get past {}: {}",
                item.id,
                check::way_out(inputs, &repo, resolved)
            ),
            (Outcome::Fired(findings), Some(Stage::PrePush)) => {
                let path = findings
                    .iter()
                    .find_map(|finding| finding.path.as_deref())
                    .map_or("**".to_owned(), |path| path.display().to_string());
                // A person pastes this line into a shell.
                let plain = |c: char| c.is_ascii_alphanumeric() || "*/._-".contains(c);
                let path = match path.chars().all(plain) {
                    true => path.as_str(),
                    false => "<path>",
                };
                let expires =
                    exceptions::today().saturating_add(jiff::Span::new().days(EXCEPTION_DAYS));
                eprintln!(
                    "to get past {}: fix the code; or, if the rule is wrong here, a person may except it: {} exception add {} --paths '{}' --reason '<why>' --expires {expires}",
                    item.id,
                    hooks::command_name(),
                    item.id,
                    path
                );
                if matches!(resolved.rule.check, Check::AstGrep { .. }) {
                    eprintln!(
                        "to ignore {} at one place: a comment `{} {}: <why>` on that line or the line above; a check or push of that file then warns with the reason",
                        item.id,
                        ignores::MARKER,
                        item.id.strip_prefix(baseline::LOCAL_PREFIX).unwrap_or(&item.id)
                    );
                }
            }
            _ => {}
        }
    }
    let by_commit = matches!(judge, Some((Stage::PrePush, report)) if report.rules_from.is_some());
    if by_commit
        && checked
            .iter()
            .filter(stopped)
            .any(|item| !item.id.starts_with(baseline::LOCAL_PREFIX))
    {
        eprintln!(
            "a change to the shared rules, config or exceptions counts once you commit it and push that commit"
        );
    }
}

fn exit_with(failure: Failure) -> ! {
    match failure {
        Failure::Invalid(errors) => {
            for error in errors {
                eprintln!("error: {error:#}");
            }
            std::process::exit(1)
        }
        Failure::CouldNotRun(error) => {
            eprintln!("error: {error:#}");
            std::process::exit(2)
        }
    }
}

fn run_hooks(action: HooksAction) -> Result<()> {
    let inputs = Inputs::from_process()?;
    let (install, host, scope) = match action {
        HooksAction::Install { host, scope } => (true, host, scope),
        HooksAction::Uninstall { host, scope } => (false, host, scope),
    };
    let home = config::home_dir(&inputs.vars, Platform::current())
        .context("no absolute home directory in HOME, USERPROFILE or HOMEDRIVE+HOMEPATH")?;
    if host != ALL_HOSTS_ARG {
        return hooks_for(&inputs, &home, install, Host::parse(&host)?, scope);
    }
    let detected: Vec<Host> = ALL_HOSTS
        .into_iter()
        .filter(|host| setup::host_detected(*host, &home))
        .collect();
    if detected.is_empty() {
        println!("no agent host found");
    }
    for host in detected {
        println!("{}:", host.name());
        hooks_for(&inputs, &home, install, host, scope)?;
    }
    Ok(())
}

fn hooks_for(inputs: &Inputs, home: &Path, install: bool, host: Host, scope: Scope) -> Result<()> {
    let path = hooks::install_target(host, scope, home, &inputs.cwd, &inputs.vars)?;
    let steer_path = hooks::steer_target(host, scope, home, &inputs.cwd, &inputs.vars)?;
    let post_edit_path = hooks::post_edit_target(host, scope, home, &inputs.cwd, &inputs.vars)?;
    let exe = if install && scope != hooks::Scope::Project {
        Some(hooks::current_exe()?)
    } else {
        None
    };
    let platform = Platform::current();
    let exe = exe.as_deref();
    let (changed, steer_changed, post_edit_changed) = if install {
        (
            hooks::install_hook(HookKind::Capture, host, &path, exe, platform)?,
            hooks::install_hook(HookKind::Steer, host, &steer_path, exe, platform)?,
            match &post_edit_path {
                Some(target) => {
                    hooks::install_hook(HookKind::PostEdit, host, target, exe, platform)?
                }
                None => false,
            },
        )
    } else {
        (
            hooks::uninstall(host, &path)?,
            hooks::uninstall_steer(host, &steer_path)?,
            match &post_edit_path {
                Some(target) => hooks::uninstall_post_edit(host, target)?,
                None => false,
            },
        )
    };
    let mut states: Vec<(PathBuf, bool)> = Vec::new();
    for (target, target_changed) in [
        (Some(path), changed),
        (Some(steer_path), steer_changed),
        (post_edit_path, post_edit_changed),
    ] {
        let Some(target) = target else { continue };
        match states.iter_mut().find(|(seen, _)| *seen == target) {
            Some((_, seen_changed)) => *seen_changed |= target_changed,
            None => states.push((target, target_changed)),
        }
    }
    for (target, target_changed) in &states {
        let state = if *target_changed {
            "changed"
        } else {
            "unchanged"
        };
        println!("{state}  {}", target.display());
    }
    if let (true, Some(limits)) = (install, hooks::steer_limits(host)) {
        println!("note: {limits}");
    }
    if let (true, Some(limits)) = (install, hooks::post_edit_limits(host)) {
        println!("note: {limits}");
    }
    Ok(())
}

fn run_config(action: ConfigAction) -> Result<()> {
    let inputs = Inputs::from_process()?;
    match action {
        ConfigAction::Show { origin } => {
            let mut loaded = config::load(&inputs)?;
            for warning in &loaded.warnings {
                eprintln!("warning: {warning}");
            }
            let on = learning::allowed_at(&inputs, &loaded)?;
            if on && loaded.user_background.is_none() {
                let kept = config::Origin::Upgrade;
                loaded.origins.insert(learning::KEY.to_owned(), kept);
            }
            loaded.config.triage.background = on;
            print!("{}", config::render(&loaded, origin)?);
        }
        ConfigAction::Path => {
            let paths = config::config_paths(&inputs)?;
            let missing = if paths.user.is_file() {
                ""
            } else {
                " (missing)"
            };
            println!("user     {}{missing}", paths.user.display());
            match paths.project {
                Some(path) => println!("project  {}", path.display()),
                None => println!("project  none"),
            }
        }
    }
    Ok(())
}

/// What setup plans for the repository it runs in.
struct RepoPlan {
    root: PathBuf,
    preset_ids: Vec<&'static str>,
    config_path: PathBuf,
    config: Option<(String, Vec<String>)>,
    /// `None` keeps the gate out of the files the team shares.
    gate: Option<ConfigStep>,
    push: PushStep,
    /// Setup's own push scripts that the shared config replaces.
    replaced: Vec<PathBuf>,
    /// The new text of `info/exclude`, and whether it hides `.oncebitten/`.
    exclude: Option<(PathBuf, String, bool)>,
    review_agent: review_agent::Step,
    survey: Result<starter::Survey>,
    /// Presets that fit but would refuse pushes today.
    held: Vec<setup::Held>,
}

impl RepoPlan {
    fn changes(&self) -> bool {
        self.config.is_some()
            || matches!(self.gate, Some(ConfigStep::Write { .. }))
            || !self.replaced.is_empty()
            || self.exclude.is_some()
            || matches!(self.push, PushStep::Run(_) | PushStep::Write { .. })
            || self.review_agent.changes()
    }
}

/// Undoes setup after asking once. Returns the exit code: 0 done or declined,
/// 1 something is left to do by hand or failed, 2 refused.
fn run_setup_remove(yes: bool, dry_run: bool, purge: bool) -> Result<i32> {
    use std::io::IsTerminal;

    let inputs = Inputs::from_process()?;
    let home = config::home_dir(&inputs.vars, Platform::current())
        .context("no absolute home directory in HOME, USERPROFILE or HOMEDRIVE+HOMEPATH")?;
    let root = config::repo_root(&inputs.cwd);
    let mut plan = setup::remove::plan(&inputs, &home, root.as_deref())?;
    // Read before a purge deletes the store that names them.
    let others = setup::left::other_repos(&inputs, root.as_deref());
    if purge {
        let records = setup::left::records(&inputs)?.into_iter();
        plan.steps
            .extend(records.map(|(path, holds)| setup::remove::Step::Record { path, holds }));
    }
    let folder = setup::remove::data_folder(&inputs, &plan)?;
    plan.steps.extend(folder);
    match &root {
        Some(root) => println!("remove oncebitten from {} and your agents:", root.display()),
        None => println!("remove oncebitten from your agents (not inside a git repository):"),
    }
    for step in &plan.steps {
        println!("  {}", step.describe());
    }
    if plan.steps.is_empty() {
        println!("  nothing to remove");
    }
    let mut failed = false;
    if dry_run {
        println!("dry run: nothing written");
    } else if !plan.steps.is_empty() {
        if !yes {
            if !std::io::stdin().is_terminal() {
                eprintln!("oncebitten setup: stdin is not a terminal, so setup cannot ask before writing; rerun with --yes, or --dry-run to only print the plan");
                return Ok(2);
            }
            if !confirm("Remove these?")? {
                println!("nothing written");
                return Ok(0);
            }
        }
        for step in &plan.steps {
            if let Err(error) = step.apply() {
                eprintln!("oncebitten setup: {}: {error:#}", step.describe());
                failed = true;
                // A config removed under a hook that stayed would refuse every push.
                if matches!(
                    step,
                    setup::remove::Step::Push { .. }
                        | setup::remove::Step::Lines { .. }
                        | setup::remove::Step::Registered { .. }
                ) {
                    return Ok(1);
                }
            }
        }
        if let (Some(root), false) = (&root, failed) {
            setup::remove::forget_installed(root);
        }
        println!("done");
    }
    for kept in &plan.kept {
        println!("kept: {kept}");
    }
    for note in &plan.by_hand {
        println!("left for you: {note}");
    }
    let edited = |step: &setup::remove::Step| matches!(step, setup::remove::Step::Config { .. });
    if plan.steps.iter().any(edited) {
        println!("note: if you committed the gate entry, committing its removal turns the push check off for everybody");
    }
    if let Some(root) = &root {
        print_project_left(&inputs, root)?;
    }
    let config = config::config_paths(&inputs)?.user;
    if config.exists() {
        println!(
            "still there: {} (your settings, for every repository)",
            config.display()
        );
    }
    print_everywhere_left(&inputs)?;
    print_left(&inputs, others)?;
    Ok(i32::from(failed || !plan.by_hand.is_empty()))
}

/// How `.oncebitten/` goes, when removal left it.
fn print_project_left(inputs: &Inputs, root: &Path) -> Result<()> {
    let dir = root.join(init::PROJECT_DIR);
    if !dir.exists() {
        return Ok(());
    }
    println!("still there: {}", dir.display());
    if init::project_dir_tracked(inputs, root)? {
        println!("  it is committed, so it belongs to the team: delete it in a commit that they agree to");
    } else {
        let command = setup::left::delete(&[dir], true, Platform::current());
        println!("  your rules, drafts and baseline of this repository; to delete it: {command}");
    }
    Ok(())
}

/// The person's own rules for every directory: they belong to no repository, so they stay.
fn print_everywhere_left(inputs: &Inputs) -> Result<()> {
    let folder = Home::everywhere(&inputs.vars)?.rules_dir();
    if !folder.exists() {
        return Ok(());
    }
    println!(
        "still there: {} (your rules for every directory; they act through the agent hooks)",
        folder.display()
    );
    for entry in rules::everywhere(&inputs.vars).0 {
        println!("  {}: {}", entry.id, entry.rule.description);
    }
    Ok(())
}

/// What is left on the machine, in the order to remove it.
fn print_left(inputs: &Inputs, others: Result<Vec<PathBuf>>) -> Result<()> {
    let records = setup::left::records(inputs)?;
    for (path, holds) in &records {
        println!("still there: {} ({holds})", path.display());
    }
    let name = hooks::command_name();
    println!("to remove the rest, in this order:");
    match others {
        Ok(repos) => {
            for repo in repos {
                println!(
                    "  in {}, whose pushes still run oncebitten: {name} setup --remove",
                    repo.display()
                );
            }
        }
        Err(error) => eprintln!("cannot read which other repositories run oncebitten: {error:#}"),
    }
    println!("  in any other repository you set up: {name} setup --remove");
    if !records.is_empty() {
        println!("  the records, of every repository: {name} setup --remove --purge");
    }
    let platform = Platform::current();
    let config = config::config_paths(inputs)?.user;
    let everywhere = Home::everywhere(&inputs.vars)?;
    let rules = everywhere.rules_dir();
    let what = match rules.exists() {
        true => "your settings and your rules for every directory",
        false => "your settings",
    };
    let own: Vec<PathBuf> = [config, rules]
        .into_iter()
        .filter(|path| path.exists())
        .collect();
    if !own.is_empty() {
        let dir = everywhere.path();
        let alone = std::fs::read_dir(dir)
            .is_ok_and(|entries| entries.flatten().all(|entry| own.contains(&entry.path())));
        let command = match alone {
            true => setup::left::delete(&[dir.to_owned()], true, platform),
            false => {
                let tree = own.iter().any(|path| path.is_dir());
                setup::left::delete(&own, tree, platform)
            }
        };
        println!("  {what}: {command}");
    }
    for (count, command) in setup::left::run_folders(inputs, platform) {
        println!(
            "  what Claude Code kept of {count} background run{}: {command}",
            plural(count)
        );
    }
    let exe = hooks::current_exe()?;
    for command in setup::left::program_commands(inputs, &exe, platform) {
        println!("  the programs: {command}");
    }
    Ok(())
}

/// Plans hooks, presets and the gate, prints the plan, asks once and applies
/// it. Returns the exit code: 0 done or declined, 1 a host or the hook runner failed, 2 refused.
fn run_setup(
    yes: bool,
    dry_run: bool,
    names: &[String],
    review_agents: &[String],
    scope: Scope,
    share: bool,
    learn: Option<Switch>,
) -> Result<i32> {
    use std::io::IsTerminal;

    let inputs = Inputs::from_process()?;
    if let Some(learn) = learn {
        may_learn(&inputs, learn)?;
    }
    let platform = Platform::current();
    let home = config::home_dir(&inputs.vars, platform)
        .context("no absolute home directory in HOME, USERPROFILE or HOMEDRIVE+HOMEPATH")?;
    let root = config::repo_root(&inputs.cwd);
    let project = inputs.cwd.clone();
    let asked = names
        .iter()
        .map(|name| Host::parse(name))
        .collect::<Result<Vec<Host>>>()?;
    let exe = match scope {
        Scope::User => Some(hooks::current_exe()?),
        Scope::Project => None,
    };
    let target = setup::Target {
        scope,
        home: &home,
        project: &project,
        vars: &inputs.vars,
        exe: exe.as_deref(),
        platform,
    };
    let mut failed = false;
    let mut hosts = Vec::new();
    for host in ALL_HOSTS {
        let detected = setup::host_detected(host, &home);
        if (!asked.is_empty() && !asked.contains(&host)) || (asked.is_empty() && !detected) {
            continue;
        }
        hosts.push((host, setup::plan_host(host, detected, &target)));
    }
    let mut repo = root
        .map(|root| plan_repo(&inputs, root, review_agents, share))
        .transpose()?;
    let changes = hosts.iter().any(|(_, plan)| {
        plan.as_ref()
            .is_ok_and(|plan| plan.changes().next().is_some())
    }) || repo.as_ref().is_some_and(RepoPlan::changes);
    let scope_name = match scope {
        Scope::User => "user",
        Scope::Project => "project",
    };
    failed |= hosts.iter().any(|(_, plan)| plan.is_err());
    let no_agent = hosts.is_empty();
    let codex = hosts.iter().any(|(host, _)| *host == Host::Codex);
    let finish = |failed: bool, repo: Option<&RepoPlan>| {
        let skipped = match codex {
            true => setup::codex_skips(&home, &project, &inputs.vars),
            false => Vec::new(),
        };
        if !skipped.is_empty() {
            println!(
                "warning: no rule acts in Codex until you trust its hooks: {}",
                codex_trust::FIX
            );
        }
        if let Some(repo) = repo {
            let sentence = print_survey(repo);
            if no_agent {
                println!("next: install a coding agent (claude, codex, copilot, cursor, opencode or pi), then run setup again");
            } else {
                println!("next: tell your agent one rule in one sentence: {sentence}");
                if let Some(offer) = guidance_offer(&inputs, &repo.root) {
                    println!("{offer}");
                }
            }
        }
        match repo.map(|repo| &repo.push) {
            Some(PushStep::Manual(hook)) => println!(
                "warning: {}; {}",
                setup::PUSH_UNCHECKED,
                setup::push_by_hand(hook)
            ),
            Some(PushStep::Failed(command)) => {
                println!("warning: {}; run: {command}", setup::PUSH_UNCHECKED)
            }
            _ => {}
        }
        i32::from(failed)
    };
    let terminal = std::io::stdin().is_terminal();
    let ask = !yes && !dry_run && approval::no_person(&inputs, terminal).is_none();
    if !changes {
        print_setup(scope_name, &hosts, repo.as_ref(), false);
        println!("nothing to change: already set up");
        settle_learning(&inputs, ask, learn)?;
        offer_history(&inputs, ask, scope)?;
        return Ok(finish(failed, repo.as_ref()));
    }
    if dry_run || !yes {
        print_setup(scope_name, &hosts, repo.as_ref(), false);
    }
    if dry_run {
        settle_learning(&inputs, false, None)?;
        offer_history(&inputs, false, scope)?;
        println!("dry run: nothing written");
        return Ok(finish(failed, repo.as_ref()));
    }
    if !yes {
        if !terminal {
            settle_learning(&inputs, false, None)?;
            offer_history(&inputs, false, scope)?;
            eprintln!(
                "oncebitten setup: stdin is not a terminal, so setup cannot ask before writing; rerun with --yes to apply this plan, or --dry-run to only print it"
            );
            return Ok(2);
        }
        if !confirm("Apply this plan?")? {
            println!("nothing written");
            return Ok(0);
        }
    }
    for (host, plan) in &mut hosts {
        if let Ok(ready) = plan {
            if let Err(error) = setup::apply_host(ready, &target) {
                *plan = Err(error.context(format!("installing {} hooks", host.name())));
                failed = true;
            }
        }
    }
    if let Some(repo) = &mut repo {
        if let Some((path, text, _)) = &repo.exclude {
            init::write(path, text)?;
        }
        let created =
            !repo.config_path.exists() || setup::remove::created_by_setup(&inputs, &repo.root);
        if let Some((text, _)) = &repo.config {
            init::write(&repo.config_path, text)?;
        }
        repo.review_agent.apply(&repo.root)?;
        if created && repo.config_path.exists() {
            setup::remove::record_created(&repo.root)?;
        }
        if let Some(ConfigStep::Write { path, text, .. }) = &repo.gate {
            init::write(path, text)?;
        }
        if let PushStep::Run(command) = &repo.push {
            if let Err(error) = setup::run_push(command, &repo.root) {
                eprintln!("oncebitten setup: {error:#}");
                repo.push = PushStep::Failed(command.join(" "));
                failed = true;
            } else {
                setup::remove::record_installed(&repo.root)?;
            }
        }
        if let PushStep::Write { path, text } = &repo.push {
            if let Err(error) = setup::write_push(path, text) {
                eprintln!("oncebitten setup: {error:#}");
                repo.push = PushStep::Failed("oncebitten setup".to_owned());
                failed = true;
            }
        }
    }
    if let Some(repo) = repo
        .as_ref()
        .filter(|repo| !matches!(repo.push, PushStep::Failed(_)))
    {
        // Only now: installing the runner's hook moved setup's own script aside.
        for script in setup::replaced_by_config(&inputs, &repo.root, share)? {
            std::fs::remove_file(&script)
                .with_context(|| format!("cannot delete {}", script.display()))?;
        }
    }
    print_setup(scope_name, &hosts, repo.as_ref(), true);
    settle_learning(&inputs, ask, learn)?;
    offer_history(&inputs, ask, scope)?;
    Ok(finish(failed, repo.as_ref()))
}

fn print_setup(
    scope: &str,
    hosts: &[(Host, Result<setup::HostPlan>)],
    repo: Option<&RepoPlan>,
    applied: bool,
) {
    println!("agent hosts ({scope} scope):");
    if hosts.is_empty() {
        println!("  none found: install claude, codex, copilot, cursor, opencode or pi, or name one with --host");
    }
    for (host, plan) in hosts {
        match plan {
            Ok(plan) => print_host(plan, applied),
            Err(error) => println!("  {:<9} error: {error:#}", host.name()),
        }
    }
    match repo {
        Some(repo) => print_repo(repo, applied),
        None => println!(
            "repository: not inside a git repository; skipped presets and the pre-push gate"
        ),
    }
}

/// Refuses an agent that would say yes in the person's place.
fn may_learn(inputs: &Inputs, learn: Switch) -> Result<()> {
    if let (Switch::On, Some(why)) = (learn, approval::no_person(inputs, true)) {
        anyhow::bail!(
            "{why}. Background learning runs on a person's agent account, so only they can turn it on. Ask them to run this in their own terminal: {} setup --learn on",
            hooks::command_name()
        );
    }
    Ok(())
}

/// `setup --learn` without `--yes`: changes that one setting.
fn run_setup_learn(learn: Switch) -> Result<i32> {
    let inputs = Inputs::from_process()?;
    may_learn(&inputs, learn)?;
    settle_learning(&inputs, false, Some(learn))?;
    Ok(0)
}

/// Saves the person's answer about background learning, given as `learn` or,
/// with `ask` and none on record, at the terminal; then prints where it stands.
fn settle_learning(inputs: &Inputs, ask: bool, learn: Option<Switch>) -> Result<()> {
    let loaded = match config::load(inputs) {
        Ok(loaded) => loaded,
        Err(error) if learn.is_some() => return Err(error),
        Err(_) => {
            println!(
                "background learning: unknown; the config does not load, see {} doctor",
                hooks::command_name()
            );
            return Ok(());
        }
    };
    let answer = match learn {
        Some(learn) => Some(learn == Switch::On),
        None if ask
            && learning::state_at(inputs, &loaded)? == learning::State::NotAsked
            && learning::missing_program(&loaded.config).is_none() =>
        {
            Some(confirm(&learning::question(&loaded.config))?)
        }
        None => None,
    };
    let loaded = match answer {
        Some(on) => {
            learning::save(inputs, on)?;
            config::load(inputs)?
        }
        None => loaded,
    };
    let state = learning::state_at(inputs, &loaded)?;
    println!(
        "background learning: {}",
        learning::describe(inputs, &loaded, state)?
    );
    Ok(())
}

/// `setup`'s one question about past sessions. Asked of a person with background
/// learning on; everybody else is told the command.
fn offer_history(inputs: &Inputs, ask: bool, scope: Scope) -> Result<()> {
    let since = now_millis()? - history::RECENT_DAYS * capture::DAY_MS;
    let path = store::events_db_path_for(&inputs.vars, Platform::current())?;
    let answered = path.is_file() && Store::open_read_only(&path)?.history_answered()?;
    if answered || !history::any_since(inputs, since).unwrap_or(false) {
        return Ok(());
    }
    let command = format!("{} learn --history", hooks::command_name());
    let learns = config::load(inputs)
        .and_then(|loaded| learning::state_at(inputs, &loaded))
        .is_ok_and(|state| state == learning::State::On);
    if !ask || !learns {
        println!("past sessions: not read; to learn from them: {command}");
        return Ok(());
    }
    let mut choices = Vec::new();
    if let Some(here) = history::Scope::here(&inputs.cwd) {
        choices.push(("This project", Some(here)));
    }
    if scope == Scope::User {
        choices.push(("All projects", Some(history::Scope::All)));
    }
    if choices.is_empty() {
        return Ok(());
    }
    choices.push(("Not now", None));
    eprintln!("\nLearn from your past Claude Code sessions? It reads them on this machine and shows what it found first.");
    for (at, (name, _)) in choices.iter().enumerate() {
        eprintln!("  {}  {name}", at + 1);
    }
    eprint!("Choose a number [{}] ", choices.len());
    let mut answer = String::new();
    if std::io::stdin()
        .read_line(&mut answer)
        .context("reading the answer")?
        == 0
    {
        return Ok(());
    }
    let chosen = match answer.trim() {
        "" => choices.pop(),
        answer => answer
            .parse::<usize>()
            .ok()
            .and_then(|n| choices.into_iter().nth(n.checked_sub(1)?)),
    };
    match chosen {
        Some((_, Some(scope))) => {
            learn_history(inputs, &scope, history::DEFAULT_SINCE, false, false)
        }
        Some((_, None)) => {
            open_store(inputs)?.set_history_answered(now_millis()?)?;
            println!("past sessions: not read; to learn from them later: {command}");
            Ok(())
        }
        None => {
            println!("past sessions: not read, that was none of the choices; to learn from them: {command}");
            Ok(())
        }
    }
}

fn run_learn_history(since: &str, all: bool, dry_run: bool, yes: bool) -> Result<()> {
    let inputs = Inputs::from_process()?;
    if let (true, Some(why)) = (yes, approval::no_person(&inputs, true)) {
        anyhow::bail!(
            "{why}. Drafting runs on a person's agent account, so only they can say yes. Ask them to run this in their own terminal: {} learn --history",
            hooks::command_name()
        );
    }
    let scope = match (all, history::Scope::here(&inputs.cwd)) {
        (true, _) => history::Scope::All,
        (false, Some(here)) => here,
        (false, None) => anyhow::bail!(
            "not inside a git repository; run it inside one, or read every project's sessions with --all"
        ),
    };
    learn_history(&inputs, &scope, since, dry_run, yes)
}

/// Shows what past sessions hold, asks, then stores it and starts the first drafts.
fn learn_history(
    inputs: &Inputs,
    scope: &history::Scope,
    since: &str,
    dry_run: bool,
    yes: bool,
) -> Result<()> {
    use std::io::IsTerminal;

    let config = config::load(inputs)?.config;
    let now = now_millis()?;
    let days = i64::from(config.evidence.ttl_days);
    let asked = harvest::parse_since(since, now)?;
    let since = asked.max(now - days * capture::DAY_MS);
    if since > asked {
        println!(
            "reading {days} days only: oncebitten deletes older evidence, see evidence.ttl_days"
        );
    }
    let path = store::events_db_path_for(&inputs.vars, Platform::current())?;
    let known = match (path.is_file(), dry_run) {
        (false, _) => Store::open_in_memory()?,
        (true, true) => Store::open_copy(&path)?,
        (true, false) => Store::open(&path)?,
    };
    let person = approval::no_person(inputs, std::io::stdin().is_terminal()).is_none();
    eprintln!("reading past sessions...");
    let found = history::scan(inputs, &known, scope, since, now)?;
    println!("{}", history::preview(&found, person)?);
    if dry_run {
        println!("dry run: nothing stored, nothing sent");
        return Ok(());
    }
    let count = found.candidates.len();
    if count == 0 {
        return Ok(());
    }
    if let Some(program) = learning::missing_program(&config) {
        println!("nothing stored: {program} is not on PATH, so nothing can draft a rule");
        return Ok(());
    }
    if config.triage.max_per_day == 0 {
        println!("nothing stored: triage.max_per_day is 0 in the config, so nothing drafts a rule");
        return Ok(());
    }
    let command = format!(
        "{} learn --history{}",
        hooks::command_name(),
        if *scope == history::Scope::All {
            " --all"
        } else {
            ""
        }
    );
    if !yes {
        if !person {
            println!(
                "nothing stored, nothing sent; to go on, run this in your own terminal: {command}"
            );
            return Ok(());
        }
        let yes = confirm(&learning::history_question(&config, count))?;
        open_store(inputs)?.set_history_answered(now)?;
        if !yes {
            println!("nothing stored, nothing sent");
            return Ok(());
        }
    }
    let store = open_store(inputs)?;
    history::keep(&store, &found)?;
    let launched = capture::draft_history(&store, inputs, &found.candidates, now)?;
    match launched.started {
        0 => println!("stored; no draft started now"),
        started => println!(
            "stored; drafting from {started} now, in the background; see them in a few minutes: {} proposals list",
            hooks::command_name()
        ),
    }
    let next = match learning::allowed_at(inputs, &config::load(inputs)?)? {
        true => "they start as you work with your agent".to_owned(),
        false => format!("run {command} again then"),
    };
    if launched.waiting > 0 {
        println!(
            "{} more wait for the next day, at most {} runs a day; {next}",
            launched.waiting, config.triage.max_per_day
        );
    }
    if launched.limited > 0 {
        println!(
            "{} wait until the usage limit of your agent account ends; {next}",
            launched.limited
        );
    }
    if launched.off > 0 {
        println!(
            "{} not drafted: the project's config says triage.background = false",
            launched.off
        );
    }
    Ok(())
}

fn plan_repo(
    inputs: &Inputs,
    root: PathBuf,
    review_agents: &[String],
    share: bool,
) -> Result<RepoPlan> {
    let survey = starter::survey(inputs, &root, starter::TIME_LIMIT);
    let mut held = Vec::new();
    for preset in init::plan(&root).presets {
        let listed = setup::lists_preset(&root, preset.id);
        held.extend(setup::try_preset(inputs, &root, preset.id, listed)?);
    }
    let leave_off: Vec<&str> = held.iter().map(|preset| preset.id).collect();
    let (plan, config_path, config) = setup::plan_presets(&root, &leave_off)?;
    let rev = format!("v{}", env!("CARGO_PKG_VERSION"));
    let gate = setup::plan_config(&root, setup::gate_hook_id(), &rev)?;
    let shared = share || matches!(gate, ConfigStep::Present { .. });
    let push = setup::plan_push(inputs, &root, share)?;
    let replaced = setup::replaced_by_config(inputs, &root, share)?;
    let path = init::exclude_path(inputs, &root)?;
    let current = std::fs::read_to_string(&path).unwrap_or_default();
    let exclude = if share || init::project_dir_tracked(inputs, &root)? {
        init::unexcluded(&current).map(|text| (path, text, false))
    } else if shared {
        None
    } else {
        init::excluded_by_setup(&current).map(|text| (path, text, true))
    };
    let review_agent = review_agent::plan(inputs, &root, review_agents)?;
    Ok(RepoPlan {
        preset_ids: plan.presets.iter().map(|preset| preset.id).collect(),
        root,
        config_path,
        config,
        gate: shared.then_some(gate),
        push,
        replaced,
        exclude,
        review_agent,
        survey,
        held,
    })
}

/// How to draft rules from the repository's guidance file and what it costs,
/// when it has one and the agent `suggest` calls is on `PATH`.
fn guidance_offer(inputs: &Inputs, root: &Path) -> Option<String> {
    let config = config::load(inputs).ok()?.config;
    let file = suggest::guidance_files(root, &config.suggest.guidance)
        .into_iter()
        .find(|file| !file.text.trim().is_empty())?;
    let host = suggest_target(&config, None).ok()?.0.as_str();
    oncebitten::engine::native::find_on_path(host)?;
    Some(format!(
        "or draft rules from {}: {} suggest --focus guidance (runs {host} once, on your account; no draft blocks anything until you accept it)",
        check::terminal_safe(&file.path),
        hooks::command_name()
    ))
}

/// Prints what the starter rules found; returns an example sentence for the next step.
fn print_survey(repo: &RepoPlan) -> String {
    let survey = match &repo.survey {
        Ok(survey) => survey,
        Err(error) => {
            println!("starter rules: not run: {error:#}");
            return ANY_SENTENCE.to_owned();
        }
    };
    if survey.found.is_empty() {
        println!("starter rules: none fit; they cover Python, JavaScript, TypeScript and Rust");
    } else {
        let read = match survey.read < survey.files {
            true => format!("the first {} of {}", survey.read, survey.files),
            false => survey.files.to_string(),
        };
        println!("starter rules, run on {read} tracked file(s):");
    }
    for found in &survey.found {
        if found.hits.count == 0 {
            println!("  {:<14} finds nothing", found.id);
            continue;
        }
        println!("  {:<14} {}", found.id, hits::summary_text(&found.hits));
        for sample in &found.hits.samples {
            println!("  {:<14}   {}", "", check::terminal_safe(sample));
        }
    }
    survey
        .found
        .iter()
        .filter(|found| found.hits.count > 0)
        .find_map(|found| found.sentence)
        .map_or(ANY_SENTENCE.to_owned(), |sentence| {
            format!("\"{sentence}\"")
        })
}

/// One line per host: the hooks setup installs, finds present, leaves to the
/// plugin, or the host lacks; then the files written and any notes.
fn print_host(plan: &setup::HostPlan, applied: bool) {
    let install = if applied {
        "installed"
    } else {
        "would install"
    };
    let mut groups: Vec<String> = Vec::new();
    for (label, wanted) in [
        (install, 0),
        ("already present", 1),
        ("plugin covers", 2),
        ("unsupported", 3),
    ] {
        let kinds: Vec<&str> = plan
            .hooks
            .iter()
            .filter(|(_, state)| {
                let rank = match state {
                    HookState::Install(_) => 0,
                    HookState::Present(_) => 1,
                    HookState::Plugin => 2,
                    HookState::Unsupported => 3,
                };
                rank == wanted
            })
            .map(|(kind, _)| kind.name())
            .collect();
        if !kinds.is_empty() {
            groups.push(format!("{label} {}", kinds.join(", ")));
        }
    }
    let found = if plan.detected {
        ""
    } else {
        " (not found; named with --host)"
    };
    println!("  {:<9} {}{found}", plan.host.name(), groups.join("; "));
    let mut files: Vec<&Path> = Vec::new();
    for (_, path) in plan.changes() {
        if !files.contains(&path) {
            files.push(path);
        }
    }
    for path in files {
        println!("            {}", path.display());
    }
    for (kind, path) in &plan.duplicates {
        println!(
            "            note: {} holds oncebitten's {} hook and the plugin runs it too, so it runs twice; remove that entry (docs/install.md)",
            path.display(),
            kind.name()
        );
    }
    let unsupported = plan
        .hooks
        .iter()
        .any(|(_, state)| *state == HookState::Unsupported);
    if let (true, Some(limits)) = (unsupported, hooks::post_edit_limits(plan.host)) {
        println!("            note: {limits}");
    }
}

fn print_repo(repo: &RepoPlan, applied: bool) {
    println!("repository {}:", repo.root.display());
    let (enable, add, run) = match applied {
        true => ("enabled", "added", "ran"),
        false => ("would enable", "would add", "would run"),
    };
    match (&repo.config, repo.preset_ids.is_empty()) {
        (Some((_, added)), _) => println!(
            "  presets        {enable} {} in {}",
            added.join(", "),
            repo.config_path.display()
        ),
        (None, true) if !repo.held.is_empty() => {}
        (None, true) => {
            println!("  presets        no preset for a linter or tool fits this repository")
        }
        (None, false) => println!(
            "  presets        already enabled: {}",
            repo.preset_ids.join(", ")
        ),
    }
    for setup::Held { id, why, next } in &repo.held {
        let why = check::terminal_safe(why);
        match repo.preset_ids.contains(id) {
            true => println!("  presets        {id} is on and refuses pushes today: {why}; {next}, or turn it off: delete \"{id}\" from use_examples in {}", repo.config_path.display()),
            false => println!("  presets        left {id} off: {why}; to turn it on, {next}"),
        }
    }
    match &repo.exclude {
        Some((path, _, true)) => println!(
            "  git status     {} .oncebitten/ in {}; oncebitten setup --share shows it again",
            if applied { "hid" } else { "would hide" },
            path.display()
        ),
        Some((path, _, false)) => println!(
            "  git status     {} .oncebitten/ again: its line in {} goes",
            if applied { "shows" } else { "would show" },
            path.display()
        ),
        None => {}
    }
    match repo.gate.as_ref() {
        None => println!("  gate hook      stays out of the shared files; to add it for the whole team: oncebitten setup --share"),
        Some(ConfigStep::Present { path, id }) => {
            println!("  gate hook      already present: {id} in {}", path.display())
        }
        Some(ConfigStep::Write { path, id, .. }) => {
            println!("  gate hook      {add} {id} to {}", path.display())
        }
        Some(ConfigStep::Manual { path, id }) => println!(
            "  gate hook      add to {} by hand:\n                 [[repos]]\n                 repo = \"https://github.com/bcmyguest/oncebitten\"\n                 rev = \"v{}\"\n                 hooks = [{{ id = \"{id}\" }}]",
            path.display(),
            env!("CARGO_PKG_VERSION")
        ),
    }
    for script in &repo.replaced {
        println!(
            "  pre-push hook  {} setup's own {}: the shared config runs the gate",
            if applied { "removed" } else { "would remove" },
            script.display()
        );
    }
    match &repo.push {
        PushStep::Present(path) => {
            println!("  pre-push hook  already installed: {}", path.display())
        }
        PushStep::Run(command) => println!("  pre-push hook  {run} {}", command.join(" ")),
        PushStep::Write { path, .. } => println!(
            "  pre-push hook  {} {}",
            if applied { "wrote" } else { "would write" },
            path.display()
        ),
        PushStep::Manual(hook) => {
            println!("  pre-push hook  left alone: {}", hook.display())
        }
        PushStep::Failed(command) => {
            println!("  pre-push hook  failed: {command}; fix the error above and run it again")
        }
    }
    if let Err(error) = repo.review_agent.print(&repo.root, applied) {
        println!("  review agent   {error:#}");
    }
}
