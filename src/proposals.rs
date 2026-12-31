use std::cmp::Reverse;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};

use crate::baseline::LOCAL_PREFIX;
use crate::config::{self, Inputs, Runtime, SessionTrigger, Triggers, GIT_MARKER};
use crate::doctor;
use crate::drafting;
use crate::duplicates::{first_match, Candidate, Mark};
use crate::evidence::{self, Cluster};
use crate::held;
use crate::hits;
use crate::hooks;
use crate::pipes::Pipe;
use crate::proof::{self, Replayed, Validity};
use crate::redact::redact;
use crate::registry::EVERYWHERE_PREFIX;
use crate::replay::Verdict;
use crate::rule::{self, Check, Mode, Rule, Status, Trigger};
use crate::rules::{self, Failure, Home};
use crate::signal;
use crate::stated;
use crate::steer::{self, SteerEvent};
pub use crate::store::{Kind, ProposalMarks, ProposalRow, State};
use crate::store::{Outcome, Store, ANSWER_NOT_QUEUED};
use crate::triage::draft::{
    default_trigger, recorded_trigger, CommandTrigger, Draft, Engine, RECORDED_PREFIX,
};
use crate::triage::flow::corrected_turns;
use crate::triage::prompt::{bound, classes_block, context_block, KnownClass};
use crate::triage::shape::{Mistake, Spares};
use crate::triage::verdict::Answer;

pub const LIST_HINT: &str = "oncebitten proposals list";
const PROPOSED_LINE: &str = "status = \"proposed\"";
const ACTIVE_LINE: &str = "status = \"active\"";
const DENY_ACTION: &str = "action = \"deny\"";
const INFORM_ACTION: &str = "action = \"inform\"";
const WARN_LINE: &str = "mode = \"warn\"";
/// Most clean commands a steer draft takes from the store as its corpus.
const STEER_CORPUS: usize = 5;
/// Recorded commands a trigger is tried on before the corpus is taken from them.
const STEER_LOOKBACK: usize = 50;
const SHARED_CONTEXT: &str = "\nThis mistake happened in several projects, so its rule applies in every project. Only a rule on a shell command can do that: draft one, or no rule.\n";
const MAX_SHOWN_COMMAND: usize = 200;
/// A triage lock older than this is taken over. It outlasts two host calls
/// at the triage timeout plus a sandbox replay.
pub const TRIAGE_LOCK_STALE_MS: i64 = 30 * 60 * 1000;

/// A cluster due for background triage, and the repo it is proposed in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Due {
    pub cluster: String,
    pub repo: PathBuf,
    /// The host that captured the event, as the store names it.
    pub host: String,
    /// Times a usage limit refused the cluster.
    pub limited: i64,
}

/// What `triage_queued` did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ran {
    Recorded(Recorded),
    /// Another triage of the cluster holds the lock.
    Locked,
    /// The cluster is already queued or rejected; the host was not asked.
    Skipped,
}

/// What `record` did with one triage answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Recorded {
    /// The draft was written as a proposed rule; `proven` when replay proved it.
    Proposed { proven: bool },
    /// The verdict drafted no rule; it waits in the queue as a finding.
    Finding,
    /// A manual triage drafted no rule either; the queued finding stays.
    FindingKept,
    /// The cluster already has a queued result; nothing was written.
    AlreadyQueued,
    /// The cluster was rejected; nothing was written.
    Rejected,
}

/// Clusters that event `event_id` brought to their threshold, not yet queued
/// or rejected, whose event ran inside a git repository.
pub fn due(store: &Store, event_id: i64) -> Result<Vec<Due>> {
    due_gated(store, event_id, &Triggers::default())
}

/// The session trigger that starts a cluster of this class, or `None` when
/// the class starts from a gate or a correction and never waits on a session
/// trigger. Failure clusters come from tool-failure and repeat-failure, so
/// both map to the repeat-failure trigger.
fn session_trigger_for(class: &str) -> Option<SessionTrigger> {
    match class {
        evidence::CLASS_FAILURE => Some(SessionTrigger::RepeatFailure),
        signal::USER_CORRECTION => Some(SessionTrigger::UserCorrection),
        signal::TEST_FAIL_THEN_PASS => Some(SessionTrigger::TestFailThenPass),
        signal::REVERT => Some(SessionTrigger::Revert),
        _ => None,
    }
}

pub(crate) fn session_trigger_on(class: &str, triggers: &Triggers) -> bool {
    match session_trigger_for(class) {
        Some(trigger) => triggers.session.contains(&trigger),
        None => true,
    }
}

/// The repository a background run for evidence captured in `path` belongs to:
/// a linked worktree's main checkout, also after the worktree is deleted.
pub(crate) fn home_repo(path: &Path, worktrees: &HashMap<String, String>) -> Option<PathBuf> {
    path.ancestors().find_map(|dir| {
        if dir.join(GIT_MARKER).exists() {
            return Some(config::main_repo(dir));
        }
        // A Windows child cannot start in a stored verbatim path such as `\\?\C:\x`.
        let main = dunce::simplified(Path::new(worktrees.get(&*dir.to_string_lossy())?)).to_owned();
        main.join(GIT_MARKER).exists().then_some(main)
    })
}

/// Clusters that still wait for a background run, in every repository, oldest
/// first. A cluster with a proposal or rejection does not qualify. `triggers`
/// gives a repository's own setting, or `None` when it starts nothing. Each
/// due item carries the host of the cluster's last run.
pub fn pickup(
    store: &Store,
    clusters: &[Cluster],
    triggers: &dyn Fn(&Path) -> Option<Triggers>,
) -> Result<Vec<Due>> {
    let worktrees = store.worktrees()?;
    let queued: HashSet<String> = store.proposals()?.into_iter().map(|p| p.cluster).collect();
    let by_id: HashMap<&str, &Cluster> = clusters.iter().map(|c| (c.id.as_str(), c)).collect();
    let filed = store.filed_history()?;
    let mut homes = HashMap::<&Path, Option<PathBuf>>::new();
    let mut out = Vec::new();
    for run in store.budget_skipped()? {
        let Some(cluster) = by_id.get(run.cluster.as_str()) else {
            continue;
        };
        if cluster.rejection.is_some() || queued.contains(&cluster.id) {
            continue;
        }
        let Some(event) = cluster.occurrences.last().map(|o| &o.event) else {
            continue;
        };
        let home = filed
            .get(&cluster.id)
            .and_then(|filed| filed.repo.as_deref());
        let repo = home
            .or(event.repo.as_deref())
            .map(Path::new)
            .filter(|r| r.is_absolute())
            .and_then(|path| {
                homes
                    .entry(path)
                    .or_insert_with(|| home_repo(path, &worktrees))
                    .clone()
            });
        let Some(repo) = repo else {
            continue;
        };
        if !triggers(&repo).is_some_and(|on| session_trigger_on(cluster.class, &on)) {
            continue;
        }
        out.push(Due {
            cluster: cluster.id.clone(),
            repo,
            host: run.host.unwrap_or_default(),
            limited: run.limited,
        });
    }
    Ok(out)
}

/// `due`, but a cluster whose class has its `triggers.session` entry off
/// starts nothing. The cluster stays captured.
pub fn due_gated(store: &Store, event_id: i64, triggers: &Triggers) -> Result<Vec<Due>> {
    due_in(store, &evidence::load(store)?, event_id, triggers)
}

/// `due_gated` over clusters already loaded.
pub fn due_in(
    store: &Store,
    clusters: &[Cluster],
    event_id: i64,
    triggers: &Triggers,
) -> Result<Vec<Due>> {
    let worktrees = store.worktrees()?;
    let mut out = Vec::new();
    for cluster in evidence::reached_threshold(clusters, event_id) {
        if cluster.rejection.is_some() || store.proposal(&cluster.id)?.is_some() {
            continue;
        }
        if !session_trigger_on(cluster.class, triggers) {
            continue;
        }
        let Some(event) = cluster
            .occurrences
            .iter()
            .find(|o| o.event.id == event_id)
            .map(|o| &o.event)
        else {
            continue;
        };
        let repo = event
            .repo
            .as_deref()
            .map(Path::new)
            .filter(|repo| repo.is_absolute())
            .and_then(|path| home_repo(path, &worktrees));
        if let Some(repo) = repo {
            out.push(Due {
                cluster: cluster.id.clone(),
                repo,
                host: event.host.clone(),
                limited: 0,
            });
        }
    }
    Ok(out)
}

/// Runs started at or after `since` (ms) in each repository, by `repo_key`.
pub fn runs_by_repo(
    store: &Store,
    clusters: &[Cluster],
    since: i64,
) -> Result<HashMap<String, i64>> {
    let worktrees = store.worktrees()?;
    let mut runs = HashMap::new();
    for (id, count) in store.triage_attempts(since)? {
        let repo = clusters
            .iter()
            .find(|c| c.id == id)
            .and_then(|c| c.occurrences.last()?.event.repo.as_deref())
            .and_then(|path| home_repo(Path::new(path), &worktrees));
        if let Some(repo) = repo {
            *runs.entry(repo_key(&repo)).or_default() += count;
        }
    }
    Ok(runs)
}

/// Triages one cluster under its lock and queues the answer. `ask` runs the
/// host; the lock is released whether or not it succeeds.
pub fn triage_queued(
    store: &Store,
    inputs: &Inputs,
    id: &str,
    ask: &dyn Fn(&Cluster) -> Result<Answer>,
    prove: &dyn Fn(&Rule) -> Replayed,
    now: i64,
) -> Result<Ran> {
    if !store.try_lock_triage(id, now, TRIAGE_LOCK_STALE_MS)? {
        return Ok(Ran::Locked);
    }
    let ran = triage_locked(store, inputs, id, ask, prove, now);
    let unlocked = store.unlock_triage(id);
    let ran = ran?;
    unlocked?;
    Ok(ran)
}

fn triage_locked(
    store: &Store,
    inputs: &Inputs,
    id: &str,
    ask: &dyn Fn(&Cluster) -> Result<Answer>,
    prove: &dyn Fn(&Rule) -> Replayed,
    now: i64,
) -> Result<Ran> {
    let clusters = evidence::load(store)?;
    let cluster = evidence::find(&clusters, id)?;
    if cluster.rejection.is_some() || store.proposal(id)?.is_some() {
        return Ok(Ran::Skipped);
    }
    let answer = match stated::answer(store, inputs, cluster)? {
        Some(stated) => {
            let repo = config::repo_root(&inputs.cwd).context("not inside a git repository")?;
            if let Some(draft) = &stated.draft {
                if drafting::is_known(store, inputs, &repo, draft)? {
                    return Ok(Ran::Recorded(Recorded::AlreadyQueued));
                }
            }
            stated
        }
        None => ask(cluster)?,
    };
    record(store, inputs, cluster, &answer, prove, now)
        .context(ANSWER_NOT_QUEUED)
        .map(Ran::Recorded)
}

/// Queues one triage answer for `cluster`. A draft becomes a rule directory
/// with `status = "proposed"` under the repo's gitignored `.oncebitten/rules.local/`, then
/// `prove` replays it. A cluster is queued at most once.
pub fn record(
    store: &Store,
    inputs: &Inputs,
    cluster: &Cluster,
    answer: &Answer,
    prove: &dyn Fn(&Rule) -> Replayed,
    ts: i64,
) -> Result<Recorded> {
    record_answer(store, inputs, cluster, answer, prove, ts, Queue::Once)
}

/// `record` for a triage the user ran by hand: a cluster queued only as a
/// waiting finding takes the answer's draft as its proposal, replacing the
/// finding. Without a draft the finding stays.
pub fn record_upgrading(
    store: &Store,
    inputs: &Inputs,
    cluster: &Cluster,
    answer: &Answer,
    prove: &dyn Fn(&Rule) -> Replayed,
    ts: i64,
) -> Result<Recorded> {
    record_answer(store, inputs, cluster, answer, prove, ts, Queue::Upgrading)
}

/// `record` for a rule that applies everywhere: its draft lands in the person's config folder.
pub(crate) fn record_everywhere(
    store: &Store,
    inputs: &Inputs,
    cluster: &Cluster,
    answer: &Answer,
    prove: &dyn Fn(&Rule) -> Replayed,
    ts: i64,
) -> Result<Recorded> {
    record_answer(store, inputs, cluster, answer, prove, ts, Queue::Everywhere)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Queue {
    Once,
    Upgrading,
    Everywhere,
}

fn record_answer(
    store: &Store,
    inputs: &Inputs,
    cluster: &Cluster,
    answer: &Answer,
    prove: &dyn Fn(&Rule) -> Replayed,
    ts: i64,
    queue: Queue,
) -> Result<Recorded> {
    if cluster.rejection.is_some() {
        return Ok(Recorded::Rejected);
    }
    let replaces = match store.proposal(&cluster.id)? {
        None => false,
        Some(queued)
            if queue == Queue::Upgrading
                && queued.kind == Kind::Finding
                && queued.state == State::Waiting =>
        {
            if answer.draft.is_none() {
                return Ok(Recorded::FindingKept);
            }
            true
        }
        Some(_) => return Ok(Recorded::AlreadyQueued),
    };
    let shared = is_shared(store, &cluster.id)?;
    let home = Home::of_draft(inputs, shared || queue == Queue::Everywhere)?;
    // Only a rule on a command can apply in every project.
    let drafted = answer
        .draft
        .as_ref()
        .filter(|draft| !shared || (draft.engine == Engine::Steer && draft.prompt.is_none()));
    let mut row = ProposalRow {
        cluster: cluster.id.clone(),
        ts,
        repo: home_key(&home),
        kind: Kind::Finding,
        state: State::Waiting,
        rule: None,
        dir: None,
        proven: false,
        note: None,
        verdict: serde_json::to_string(&answer.verdict)?,
        rationale: None,
        occurrences: cluster.occurrences.iter().map(|o| o.event.id).collect(),
        target: None,
        commit: None,
        pr_url: None,
        hits: None,
    };
    let class = answer.verdict.mistake_class.as_deref();
    let text = drafted.map_or(answer.verdict.root_cause.as_str(), |draft| {
        draft.rationale.as_str()
    });
    let mark = match possible_duplicate(store, &cluster.id, class, Some(text))? {
        Some(mark) => Some(mark),
        None => same_evidence(store, cluster)?,
    }
    .map(|m| m.to_string());
    let Some(answered) = drafted else {
        store.insert_proposal(&row)?;
        store.set_proposal_marks(&cluster.id, class, mark.as_deref())?;
        return Ok(Recorded::Finding);
    };
    let mut steered = answered.clone();
    let mut left_out = None;
    let cause = &answer.verdict.root_cause;
    // A drafted trigger has its own fixtures. A suggestion has no recorded command; its fixtures are the agent's own.
    if steered.engine == Engine::Steer
        && steered.prompt.is_none()
        && !steered.trigger.as_ref().is_some_and(|t| t.own_examples)
        && cluster.class != signal::SUGGESTION
    {
        let ran_in = match &home {
            Home::Repo(repo) => vec![repo_key(repo)],
            Home::Everywhere(_) => cluster.repos().into_iter().map(str::to_owned).collect(),
        };
        left_out = steer_fixtures(store, &ran_in, cluster, &mut steered, cause)?;
    }
    // A rule learned from a session has no track record, so it starts as a warning.
    if steered.mode == Mode::Block
        && steered.engine != Engine::Judge
        && cluster.class != signal::SUGGESTION
    {
        steered.mode = Mode::Warn;
    }
    row.note = left_out;
    let draft = &steered;
    let existing = home
        .load(inputs)
        .map_err(failure_error)
        .context("the current rules do not load")?;
    if existing.iter().any(|resolved| resolved.rule.id == draft.id) {
        bail!("a rule named `{}` already exists", draft.id);
    }
    if let Home::Repo(repo) = &home {
        rules::ensure_local_ignored(repo)?;
    }
    let dir = draft.write(&home.rules_dir())?;
    let queued = home
        .load(inputs)
        .map_err(failure_error)
        .with_context(|| format!("proposal `{}` breaks the rule set", draft.id))
        .and_then(|_| queue_written(store, inputs, draft, &dir, row, prove, replaces));
    if !matches!(queued, Ok(Recorded::Proposed { .. })) {
        let _ = std::fs::remove_dir_all(&dir);
    } else {
        store.set_proposal_marks(&cluster.id, class, mark.as_deref())?;
    }
    queued
}

/// The first queued or rejected proposal that `class` or `text` matches, other
/// than `id` itself. Matching is advisory: the user decides what to merge.
pub fn possible_duplicate(
    store: &Store,
    id: &str,
    class: Option<&str>,
    text: Option<&str>,
) -> Result<Option<Mark>> {
    let rows = store.mark_candidates()?;
    let others: Vec<Candidate> = rows
        .iter()
        .filter(|row| row.cluster != id)
        .map(|row| Candidate {
            id: &row.cluster,
            class: row.mistake_class.as_deref(),
            text: row.rationale.as_deref(),
        })
        .collect();
    Ok(first_match(&Candidate { id, class, text }, &others))
}

/// The first waiting row whose evidence text reads as `cluster`'s: one message
/// delivered to several sessions, whatever class triage gave each. Deciding a row
/// deletes its events, and SQLite gives their ids to new ones.
fn same_evidence(store: &Store, cluster: &Cluster) -> Result<Option<Mark>> {
    let texts: Vec<&str> = cluster
        .occurrences
        .iter()
        .map(|o| o.event.summary.as_str())
        .filter(|text| !text.starts_with(crate::store::PROMPT_DIGEST_PREFIX))
        .collect();
    if texts.is_empty() {
        return Ok(None);
    }
    for row in store.proposals()? {
        if row.cluster == cluster.id || row.state != State::Waiting {
            continue;
        }
        let theirs = store.event_summaries(&row.occurrences)?;
        let score = crate::duplicates::evidence_similarity(&texts, &theirs);
        if score >= crate::duplicates::EVIDENCE_THRESHOLD {
            return Ok(Some(Mark {
                of: row.cluster,
                reason: format!("same evidence {score:.2}"),
            }));
        }
    }
    Ok(None)
}

/// The context block for the triage prompt: loaded rule ids with descriptions,
/// and past rejection reasons. Both lists are bounded by `context_block`. A rule
/// that fails to load is left out, so a broken rule never blocks triage.
pub fn triage_context(store: &Store, inputs: &Inputs) -> Result<String> {
    let rules: Vec<(String, String)> = rules::known_here(inputs)
        .into_iter()
        .map(|entry| (entry.id, entry.rule.description))
        .collect();
    let rejections: Vec<String> = store
        .rejections()?
        .into_iter()
        .map(|rejection| rejection.reason)
        .collect();
    Ok(context_block(&rules, &rejections))
}

/// `triage_context` for one cluster, followed by the mistake classes triage
/// named on other clusters, so the same mistake phrased differently reuses a
/// class and counts as recurring.
pub fn triage_context_for(store: &Store, inputs: &Inputs, cluster: &str) -> Result<String> {
    let shared = is_shared(store, cluster)?;
    let here = config::repo_root(&inputs.cwd)
        .filter(|_| !shared)
        .map(|root| repo_key(&config::main_repo(&root)));
    let classes: Vec<KnownClass> = store
        .mistake_classes(cluster, here.as_deref())?
        .into_iter()
        .map(|(class, clusters, verdict)| KnownClass {
            class,
            clusters,
            root_cause: serde_json::from_str::<serde_json::Value>(&verdict)
                .ok()
                .and_then(|verdict| verdict["root_cause"].as_str().map(str::to_owned))
                .unwrap_or_default(),
        })
        .collect();
    Ok(format!(
        "{}{}{}",
        triage_context(store, inputs)?,
        classes_block(&classes),
        if shared { SHARED_CONTEXT } else { "" }
    ))
}

/// Whether `learn --history` found the cluster in several projects.
fn is_shared(store: &Store, cluster: &str) -> Result<bool> {
    let filed = store.filed_history()?;
    Ok(filed.get(cluster).is_some_and(|filed| filed.repo.is_none()))
}

/// Hides every other project's evidence and rejections from `store`, so neither the
/// model nor a file in this repository sees them. A mistake of several projects keeps them.
pub fn confine(store: &Store, inputs: &Inputs, id: &str) -> Result<()> {
    let Some(root) = config::repo_root(&inputs.cwd) else {
        return Ok(());
    };
    if is_shared(store, id)? {
        return Ok(());
    }
    let here = repo_key(&config::main_repo(&root));
    let worktrees = store.worktrees()?;
    let is_here = |repo: &str| {
        home_repo(Path::new(repo), &worktrees).is_some_and(|home| repo_key(&home) == here)
    };
    let mut repos = store.event_repos()?;
    repos.retain(|repo| is_here(repo));
    let clusters = evidence::load(store)?;
    let only_here = |cluster: &Cluster| {
        let ran_in = cluster.repos();
        !ran_in.is_empty() && ran_in.iter().all(|repo| is_here(repo))
    };
    let mut rejections = vec![id.to_owned()];
    rejections.extend(
        clusters
            .iter()
            .filter(|c| only_here(c))
            .map(|c| c.id.clone()),
    );
    let queued = store.proposals()?.into_iter();
    rejections.extend(
        queued
            .filter(|row| is_here(&row.repo))
            .map(|row| row.cluster),
    );
    // A person may triage by hand what happened only elsewhere.
    if let Some(cluster) = clusters.iter().find(|cluster| cluster.id == id) {
        let ran_in = cluster.repos();
        if !ran_in.iter().any(|repo| is_here(repo)) {
            repos.extend(ran_in.into_iter().map(str::to_owned));
        }
    }
    store.confine(&repos, &rejections)
}

/// Lines that show a proposal's duplicate marks in `list`, `show` and PR bodies.
pub fn mark_lines(marks: &ProposalMarks) -> Vec<String> {
    let mut lines = Vec::new();
    if let Some(possible) = &marks.possible_duplicate {
        lines.push(possible.clone());
    }
    if let Some(of) = &marks.duplicate_of {
        lines.push(format!("confirmed duplicate of {of}"));
    }
    lines
}

/// Fills a command steer draft's fixtures from a recorded command, which
/// becomes `bad`, and from the repo's other successful commands, which become
/// the corpus. Fails when the evidence holds no such command. A trigger the
/// model wrote stays only when it finds that command and not `fixed`. Returns
/// what to tell the person about commands left out of the corpus.
fn steer_fixtures(
    store: &Store,
    repos: &[String],
    cluster: &Cluster,
    draft: &mut Draft,
    cause: &str,
) -> Result<Option<String>> {
    let fixed = draft.fixed_command();
    draft.trigger = draft
        .trigger
        .take()
        .filter(|trigger| !fixed.as_deref().is_some_and(|fixed| trigger.finds(fixed)));
    let (tool, command) = if cluster.class == signal::USER_CORRECTION {
        corrected_command(store, cluster, draft)?
    } else {
        let latest = cluster
            .occurrences
            .iter()
            .map(|occurrence| &occurrence.event)
            .filter(|event| {
                event
                    .tool
                    .as_deref()
                    .is_some_and(crate::host::is_command_tool)
            })
            .max_by_key(|event| (event.ts, event.id))
            .context("a steer draft needs a cluster whose evidence is a command")?;
        (
            latest.tool.clone().unwrap_or_default(),
            latest.summary.clone(),
        )
    };
    draft.trigger = draft
        .trigger
        .take()
        .filter(|trigger| trigger.finds(&command));
    let mut ran = Vec::new();
    for repo in repos {
        ran.extend(store.successful_commands(repo, &command, usize::MAX)?);
    }
    ran.sort_by_key(|event| Reverse((event.ts, event.id)));
    let mut ran: Vec<String> = ran.into_iter().map(|event| event.summary).collect();
    draft.with_recorded_command(&tool, &command, &[])?;
    let corrected: Vec<String> = corrected_turns(store, cluster)?
        .into_iter()
        .flat_map(|turn| turn.actions)
        .map(|(_, summary)| summary)
        .collect();
    let harmless: Vec<String> = ran
        .iter()
        .filter(|ran| !corrected.contains(ran))
        .cloned()
        .collect();
    let about = about(cause, &draft.description, &draft.rationale);
    let mistake = Mistake {
        about: &about,
        bad: &command,
        fixed: fixed.as_deref(),
    };
    draft.trigger = draft
        .trigger
        .take()
        .filter(|trigger| mistake.fits(trigger, &harmless));
    let mut narrow = None;
    let piped = recorded_trigger(draft).is_some_and(|trigger| trigger.piped_into.is_some());
    if draft.trigger.is_none() && !piped {
        let shape = mistake.shape(&harmless)?;
        draft.trigger = shape.look.map(|look| look.trigger(&tool));
        narrow = shape.harmless;
    }
    ran.truncate(STEER_LOOKBACK);
    // The text or pipe is the mistake, so an earlier command with it is the same mistake.
    let precise = draft
        .trigger
        .as_ref()
        .filter(|trigger| trigger.is_precise());
    let (same, mut corpus): (Vec<String>, Vec<String>) = ran
        .into_iter()
        .partition(|ran| precise.is_some_and(|trigger| trigger.finds(ran)));
    // Another form of the mistake in a corrected turn is no clean example.
    corpus.retain(|ran| {
        let blocked = |trigger: &CommandTrigger| trigger.finds(ran);
        !(corrected.contains(ran) && draft.trigger.as_ref().is_some_and(blocked))
    });
    if let Some(harmless) = narrow {
        corpus.retain(|ran| *ran != harmless);
        corpus.insert(0, harmless);
    }
    corpus.truncate(STEER_CORPUS);
    draft.with_recorded_command(&tool, &command, &corpus)?;
    Ok(same.first().map(|first| {
        let shown = first.split_whitespace().collect::<Vec<_>>().join(" ");
        format!(
            "it also blocks {} of the last {STEER_LOOKBACK} commands that succeeded here, such as `{}`",
            same.len(),
            bound(&redact(&shown), MAX_SHOWN_COMMAND)
        )
    }))
}

/// What a verdict and its draft say about the mistake.
fn about(cause: &str, description: &str, rationale: &str) -> String {
    [cause, description, rationale].join("\n")
}

/// Why the waiting rule in `dir` blocks only the form with a flag nobody named.
pub fn narrow_note(row: &ProposalRow, rule: &Rule, dir: &Path) -> Option<String> {
    let Check::Steer(steer) = &rule.check else {
        return None;
    };
    let Trigger::Tool {
        name,
        command: Some(command),
        contains: None,
        piped_into: None,
        ..
    } = &steer.trigger
    else {
        return None;
    };
    let read = |path: &Path| match steer::read_event(path).ok()? {
        SteerEvent::Tool { command, .. } => command,
        SteerEvent::Prompt { .. } => None,
    };
    let bad = read(&rule::fixture(dir, "bad").ok()?)?;
    let fixed = rule::fixture(dir, "fixed")
        .ok()
        .and_then(|path| read(&path));
    let recorded = |path: &PathBuf| {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        name.starts_with(RECORDED_PREFIX)
    };
    let corpus = steer::corpus(&dir.join("corpus")).unwrap_or_default();
    let ran: Vec<String> = corpus
        .iter()
        .filter(|path| recorded(path))
        .filter_map(|path| read(path))
        .collect();
    let verdict: serde_json::Value = serde_json::from_str(&row.verdict).ok()?;
    let about = about(
        verdict["root_cause"].as_str()?,
        &rule.description,
        &steer.message,
    );
    let mistake = Mistake {
        about: &about,
        bad: &bad,
        fixed: fixed.as_deref(),
    };
    let trigger = CommandTrigger {
        tool: name.clone(),
        command: command.clone(),
        contains: None,
        piped_into: None,
        own_examples: false,
    };
    let narrow = mistake.narrowed_by(&trigger, &ran)?;
    let (said, flag) = (narrow.said, narrow.flag);
    let shown = |command| bound(&redact(command), MAX_SHOWN_COMMAND);
    let spares = match narrow.spares {
        Spares::Program => format!("block every `{said}`"),
        Spares::Allowed(command) => {
            format!(
                "also block `{}`, which is the allowed example",
                shown(command)
            )
        }
        Spares::Ran(command) => format!("also block `{}`, which succeeded here", shown(command)),
    };
    Some(format!(
        "it blocks `{said}` only with `{flag}`: without `{flag}` it would {spares}"
    ))
}

/// Proves and queues the rule directory `dir`. The caller removes `dir`
/// unless this returns `Proposed`.
/// The dropped draft as a command the person can edit and run.
fn by_hand(draft: &Draft, bad: &str) -> String {
    let Some(fixed) = draft.fixed_command() else {
        return String::new();
    };
    let words = [
        "oncebitten",
        "draft",
        "command",
        draft.description.trim(),
        "--bad",
        bad,
        "--fixed",
        &fixed,
    ];
    match shlex::try_join(words) {
        Ok(command) => format!("\nto write the rule yourself: {}", redact(&command)),
        Err(_) => String::new(),
    }
}

/// The recorded command a correction's steer draft is about: the latest
/// command of the corrected turns that the draft's own `bad` command, turned
/// into a trigger, matches. The model picks the command; the store supplies it.
fn corrected_command(store: &Store, cluster: &Cluster, draft: &Draft) -> Result<(String, String)> {
    let named = draft
        .bad_command()
        .context("a steer draft's bad fixture needs a command")?;
    let trigger = regex::Regex::new(&default_trigger(&named, &[]))
        .context("the drafted bad command gives no trigger")?;
    let piped = recorded_trigger(draft).and_then(|trigger| {
        Some(Pipe {
            command: trigger.command,
            piped_into: trigger.piped_into?,
        })
    });
    let matches = |summary: &str| match &piped {
        Some(pipe) => pipe.hits(summary),
        None => trigger.is_match(summary),
    };
    let ran: Vec<(String, String)> = corrected_turns(store, cluster)?
        .into_iter()
        .flat_map(|turn| turn.actions)
        .filter(|(tool, _)| crate::host::is_command_tool(tool))
        .collect();
    let written = draft.trigger.as_ref();
    let found = ran
        .iter()
        .rfind(|(_, summary)| written.is_some_and(|trigger| trigger.finds(summary)))
        .or_else(|| ran.iter().rfind(|(_, summary)| matches(summary)));
    found.cloned().with_context(|| {
        format!(
            "a steer draft for a correction needs a recorded command in a corrected turn that its \
             bad fixture matches{}",
            by_hand(draft, &named)
        )
    })
}

fn queue_written(
    store: &Store,
    inputs: &Inputs,
    draft: &Draft,
    dir: &Path,
    mut row: ProposalRow,
    prove: &dyn Fn(&Rule) -> Replayed,
    replaces: bool,
) -> Result<Recorded> {
    let rule = rule::load_rule(dir)?;
    let (proven, note) = proven(&rule, &prove(&rule));
    row.kind = Kind::Proposal;
    row.rule = Some(draft.id.clone());
    row.dir = Some(dir.to_path_buf());
    row.proven = proven;
    row.note = note.or(row.note);
    row.rationale = Some(draft.rationale.trim().to_owned());
    // A rule whose hits fail to count stays unmeasured; it never blocks a proposal.
    row.hits = config::repo_root(&inputs.cwd)
        .and_then(|repo| hits::measure(inputs, &repo, dir).ok().flatten());
    let queued = if replaces {
        store.replace_finding(&row)?
    } else {
        store.insert_proposal(&row)?
    };
    if !queued {
        return Ok(Recorded::AlreadyQueued);
    }
    Ok(Recorded::Proposed { proven })
}

/// The one next step for a draft without a proof that counts here.
pub fn proof_fix(rule: &Rule, dir: &Path, runtime: Runtime) -> String {
    let folder = |up: usize| dir.ancestors().nth(up).and_then(Path::file_name);
    // `replay` looks rules up by qualified id.
    let layer = match (
        folder(2).and_then(|n| n.to_str()),
        folder(1).and_then(|n| n.to_str()),
    ) {
        (_, Some("rules.local")) => LOCAL_PREFIX,
        (Some("oncebitten"), Some("rules")) => EVERYWHERE_PREFIX,
        _ => "",
    };
    let replay = format!("oncebitten replay {layer}{}", rule.id);
    let sandboxed = runtime == Runtime::Openshell && !matches!(rule.check, Check::Steer(_));
    if sandboxed && !doctor::openshell_on_path() {
        return format!(
            "this project proves rules in OpenShell (sandbox.runtime = \"openshell\"), which is \
             not installed; install it with {}, then run {replay}",
            doctor::OPENSHELL_INSTALL
        );
    }
    format!("replay it first: {replay}")
}

/// Flips a waiting proposal to `status = "active"` when its proof stands, or
/// when its engine is exempt from replay proofs.
/// Returns the rule directory.
pub fn accept(store: &Store, id: &str) -> Result<PathBuf> {
    accept_under(store, id, Runtime::default())
}

/// `accept`, under a `sandbox.runtime`: `openshell` refuses local proofs.
pub fn accept_under(store: &Store, id: &str, runtime: Runtime) -> Result<PathBuf> {
    let dir = waiting_dir(store, id)?;
    let row = find(store, id)?;
    let rule = rule::load_rule(&dir)?;
    if rule.status != Status::Proposed {
        bail!(
            "rule `{}` is {}, not proposed",
            rule.id,
            rule.status.as_str()
        );
    }
    if matches!(rule.check, Check::Judge { .. }) {
        bail!(
            "rule `{}` is a judge rule; it stays proposed until its precision gate passes (roadmap step 16)",
            rule.id
        );
    }
    let needs_proof = crate::gate::needs_proof(&rule.check);
    match proof::validity_under(&rule, runtime) {
        _ if !needs_proof => {}
        Validity::Valid => {}
        Validity::Missing => bail!(
            "rule `{}` has no proof; {}",
            rule.id,
            proof_fix(&rule, &dir, runtime)
        ),
        Validity::Stale(reason) => bail!("rule `{}` has a stale proof: {reason}", rule.id),
        Validity::NotProven(reason) => bail!(
            "rule `{}` has no valid proof: {reason}; {}",
            rule.id,
            proof_fix(&rule, &dir, runtime)
        ),
    }
    let original = std::fs::read_to_string(&rule.file)
        .with_context(|| format!("reading {}", rule.file.display()))?;
    let flipped = activate(&original)
        .with_context(|| format!("{} has no `{PROPOSED_LINE}` line", rule.file.display()))?;
    std::fs::write(&rule.file, &flipped)
        .with_context(|| format!("writing {}", rule.file.display()))?;
    let check = rule::load_rule(&dir).map(|active| {
        let proven = !needs_proof || proof::validity_under(&active, runtime) == Validity::Valid;
        (active.status, proven)
    });
    if !matches!(check, Ok((Status::Active, true))) {
        std::fs::write(&rule.file, original)
            .with_context(|| format!("restoring {}", rule.file.display()))?;
        bail!("activating `{}` did not keep its proof valid", rule.id);
    }
    record_accepted(store, id, &row, &rule.id)?;
    Ok(dir)
}

/// Accepts a queued steer proposal with `action = "deny"`. Denying needs a tool trigger.
pub fn accept_deny<F>(store: &Store, id: &str, prove: F) -> Result<PathBuf>
where
    F: Fn(&Rule) -> Replayed,
{
    let rule = rule::load_rule(&waiting_dir(store, id)?)?;
    let Check::Steer(steer) = &rule.check else {
        bail!("`{id}` is not a steer rule; --deny applies only to steer proposals");
    };
    if matches!(steer.trigger, Trigger::Prompt { .. }) {
        bail!("`{id}` is a prompt steer rule; --deny needs a tool trigger, and a prompt rule can only inform");
    }
    accept_changed(store, id, |text| steer_action(text, DENY_ACTION), prove)
}

/// Accepts a queued proposal as a rule that blocks nothing: a steer rule
/// reminds, any other warns.
pub fn accept_remind<F>(store: &Store, id: &str, runtime: Runtime, prove: F) -> Result<PathBuf>
where
    F: Fn(&Rule) -> Replayed,
{
    let rule = rule::load_rule(&waiting_dir(store, id)?)?;
    if matches!(rule.check, Check::Steer(_)) {
        return accept_changed(store, id, |text| steer_action(text, INFORM_ACTION), prove);
    }
    // `warn` keeps the proof of `block`, so the draft's own proof decides.
    let original = std::fs::read_to_string(&rule.file)
        .with_context(|| format!("reading {}", rule.file.display()))?;
    let warned = warn_mode(&original)
        .with_context(|| format!("{} has no `mode` line", rule.file.display()))?;
    std::fs::write(&rule.file, warned)
        .with_context(|| format!("writing {}", rule.file.display()))?;
    accept_under(store, id, runtime).or_else(|error| {
        std::fs::write(&rule.file, &original)
            .with_context(|| format!("restoring {} after: {error:#}", rule.file.display()))?;
        Err(error)
    })
}

/// The rule directory of the waiting proposal `id`.
fn waiting_dir(store: &Store, id: &str) -> Result<PathBuf> {
    let row = find(store, id)?;
    if row.kind == Kind::Finding {
        bail!("`{id}` is a finding; it has no rule to accept");
    }
    if row.state != State::Waiting {
        bail!("proposal `{id}` is already {}", row.state.as_str());
    }
    row.dir.context("the proposal names no rule directory")
}

/// Accepts a queued proposal with its rule file as `change` writes it. The rewritten rule
/// must load, activate and prove under `prove`; otherwise the file is restored
/// and the proposal stays waiting.
fn accept_changed<F>(
    store: &Store,
    id: &str,
    change: impl Fn(&str) -> Option<String>,
    prove: F,
) -> Result<PathBuf>
where
    F: Fn(&Rule) -> Replayed,
{
    let dir = waiting_dir(store, id)?;
    let row = find(store, id)?;
    let rule = rule::load_rule(&dir)?;
    if rule.status != Status::Proposed {
        bail!(
            "rule `{}` is {}, not proposed",
            rule.id,
            rule.status.as_str()
        );
    }
    let original = std::fs::read_to_string(&rule.file)
        .with_context(|| format!("reading {}", rule.file.display()))?;
    let changed = change(&original)
        .with_context(|| format!("{} has no line for its effect", rule.file.display()))?;
    let flipped = activate(&changed)
        .with_context(|| format!("{} has no `{PROPOSED_LINE}` line", rule.file.display()))?;
    let restore = |error: anyhow::Error| -> anyhow::Error {
        match std::fs::write(&rule.file, &original) {
            Ok(()) => error,
            Err(write) => error.context(format!("restoring {}: {write}", rule.file.display())),
        }
    };
    std::fs::write(&rule.file, &flipped)
        .with_context(|| format!("writing {}", rule.file.display()))?;
    let active = match rule::load_rule(&dir) {
        Ok(active) => active,
        Err(error) => return Err(restore(error)),
    };
    let (proven_now, note) = proven(&active, &prove(&active));
    if !proven_now {
        let reason = note.unwrap_or_else(|| "no valid proof".to_owned());
        return Err(restore(anyhow::anyhow!(
            "rule `{}` did not prove: {reason}",
            active.id
        )));
    }
    record_accepted(store, id, &row, &active.id)?;
    Ok(dir)
}

/// Marks an accepted proposal in the store and writes its decision record.
fn record_accepted(store: &Store, id: &str, row: &ProposalRow, rule_id: &str) -> Result<()> {
    store.set_proposal_state(id, State::Accepted)?;
    evidence::decide(
        store,
        id,
        Outcome::Accepted,
        Some(rule_id),
        None,
        now_millis()?,
        row.occurrences.len(),
    )
}

/// Rejects a queued result. The cluster is rejected in the evidence store, so
/// triage does not propose it again, and a still-proposed rule is removed.
/// The cluster's events are deleted; its decision record keeps the counts.
pub fn reject(store: &Store, id: &str, reason: &str, ts: i64) -> Result<()> {
    reject_with_reason(store, id, reason, ts)
}

/// Rejects `id` as a duplicate of `other`, which must be a queued or rejected
/// proposal. The link is kept for the user; nothing merges automatically.
pub fn reject_duplicate(store: &Store, id: &str, other: &str, ts: i64) -> Result<()> {
    if id == other {
        bail!("proposal `{id}` cannot be a duplicate of itself");
    }
    match store.proposal(other)? {
        None => bail!("no proposal `{other}`; see {LIST_HINT}"),
        Some(row) if row.kind == Kind::Finding => {
            bail!("`{other}` is a finding; --duplicate-of needs a queued or rejected proposal")
        }
        Some(_) => {}
    }
    reject_with_reason(store, id, &format!("duplicate of {other}"), ts)?;
    store.set_duplicate_of(id, other)
}

fn reject_with_reason(store: &Store, id: &str, reason: &str, ts: i64) -> Result<()> {
    if reason.trim().is_empty() {
        bail!("a rejection needs a non-empty reason");
    }
    let row = find(store, id)?;
    if let Some(dir) = &row.dir {
        let still_proposed =
            matches!(rule::load_rule(dir), Ok(rule) if rule.status == Status::Proposed);
        if still_proposed {
            std::fs::remove_dir_all(dir).with_context(|| format!("removing {}", dir.display()))?;
        }
    }
    store.reject(id, ts, reason.trim())?;
    store.set_proposal_state(id, State::Rejected)?;
    evidence::decide(
        store,
        id,
        Outcome::Rejected,
        row.rule.as_deref(),
        Some(reason.trim()),
        ts,
        row.occurrences.len(),
    )
}

/// Whether the row key `key` names `repo` or the main checkout of the worktree `repo`.
pub fn queued_in(key: &str, repo: &Path) -> bool {
    key == repo_key(repo) || key == repo_key(&config::main_repo(repo))
}

/// The rule proposals waiting for a person in `repo`, oldest first. Findings and
/// held drafts do not count.
pub fn waiting(store: &Store, repo: &Path) -> Result<Vec<ProposalRow>> {
    waiting_where(store, |row| queued_in(&row.repo, repo))
}

fn waiting_where(store: &Store, here: impl Fn(&ProposalRow) -> bool) -> Result<Vec<ProposalRow>> {
    let mut out = Vec::new();
    for row in store.proposals()? {
        let waits = row.kind == Kind::Proposal && row.state == State::Waiting;
        if waits && here(&row) && held::reason(store, &row)?.is_none() {
            out.push(row);
        }
    }
    Ok(out)
}

/// Whether `row` drafts a rule that applies everywhere, or is a finding of several projects.
pub fn is_everywhere(row: &ProposalRow, inputs: &Inputs) -> bool {
    match row.dir.as_deref() {
        Some(dir) => rules::is_everywhere(&inputs.vars, dir),
        None => Home::everywhere(&inputs.vars).is_ok_and(|home| home_key(&home) == row.repo),
    }
}

/// `waiting` for the repository holding `inputs.cwd`, if any, and for the rules
/// that would apply everywhere. Empty when no store exists yet; it never creates one.
pub fn waiting_here(inputs: &Inputs) -> Result<Vec<ProposalRow>> {
    let path = crate::store::events_db_path_for(&inputs.vars, config::Platform::current())?;
    if !path.is_file() {
        return Ok(Vec::new());
    }
    let repo = config::repo_root(&inputs.cwd);
    let here = |row: &ProposalRow| {
        repo.as_deref()
            .is_some_and(|repo| queued_in(&row.repo, repo))
    };
    waiting_where(&Store::open(&path)?, |row| {
        here(row) || is_everywhere(row, inputs)
    })
}

/// The waiting proposals `session` has not heard of and no person said to leave. The
/// session counts as told from here on; without a session every call names them.
pub fn to_mention(inputs: &Inputs, session: Option<&str>) -> Result<Vec<ProposalRow>> {
    let waiting = unsnoozed_here(inputs)?;
    let Some(session) = session.filter(|_| !waiting.is_empty()) else {
        return Ok(waiting);
    };
    let path = crate::store::events_db_path_for(&inputs.vars, config::Platform::current())?;
    let store = Store::open(&path)?;
    let now = now_millis()?;
    let mut out = Vec::new();
    for row in waiting {
        if store.mention(session, &row.cluster, now)? {
            out.push(row);
        }
    }
    Ok(out)
}

/// `waiting_here` without the proposals a person said to leave.
pub fn unsnoozed_here(inputs: &Inputs) -> Result<Vec<ProposalRow>> {
    let waiting = waiting_here(inputs)?;
    if waiting.is_empty() {
        return Ok(waiting);
    }
    let path = crate::store::events_db_path_for(&inputs.vars, config::Platform::current())?;
    let store = Store::open(&path)?;
    let mut out = Vec::new();
    for row in waiting {
        if !store.is_snoozed(&row.cluster)? {
            out.push(row);
        }
    }
    Ok(out)
}

/// Leaves a waiting proposal in the list and keeps every agent and gate quiet about it.
pub fn snooze(store: &Store, id: &str) -> Result<()> {
    let row = find(store, id)?;
    if row.state != State::Waiting {
        bail!("proposal `{id}` is already {}", row.state.as_str());
    }
    store.snooze(&row.cluster)
}

/// The non-blocking line the gate prints when proposals wait in `repo`.
pub fn notice(store: &Store, repo: &Path) -> Result<Option<String>> {
    Ok(notice_line(waiting(store, repo)?.len()))
}

pub fn notice_line(waiting: usize) -> Option<String> {
    let name = hooks::command_name();
    match waiting {
        0 => None,
        1 => Some(format!("1 rule proposal waiting: {name} proposals list")),
        n => Some(format!("{n} rule proposals waiting: {name} proposals list")),
    }
}

/// The project that evidence captured in `path` belongs to, in one form however
/// the path was written: through a link, a worktree or the checkout itself.
pub(crate) fn project_of(path: &Path, worktrees: &HashMap<String, String>) -> Option<PathBuf> {
    home_repo(path, worktrees).map(|home| resolved(&home))
}

/// `path` without links, and without the Windows prefix `\\?\`.
pub(crate) fn resolved(path: &Path) -> PathBuf {
    dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// The projects the surviving evidence of `row` comes from.
pub fn learned_in(store: &Store, row: &ProposalRow) -> Result<BTreeSet<PathBuf>> {
    let worktrees = store.worktrees()?;
    let ran_in = store.repos_of(&row.occurrences)?;
    let project = |repo: String| {
        let repo = PathBuf::from(repo);
        project_of(&repo, &worktrees).unwrap_or(repo)
    };
    Ok(ran_in.into_iter().map(project).collect())
}

/// The key a repo is queued under: its canonical path when it resolves.
pub fn repo_key(repo: &Path) -> String {
    std::fs::canonicalize(repo)
        .unwrap_or_else(|_| repo.to_path_buf())
        .to_string_lossy()
        .into_owned()
}

/// The key a drafted rule is queued under.
pub(crate) fn home_key(home: &Home) -> String {
    match home {
        Home::Repo(repo) => repo_key(repo),
        // The folder may not exist yet, so its key is the path as it is written.
        Home::Everywhere(dir) => dir.to_string_lossy().into_owned(),
    }
}

pub fn find(store: &Store, id: &str) -> Result<ProposalRow> {
    match store.proposal(id)? {
        Some(row) => Ok(row),
        None => bail!("no proposal `{id}`; see {LIST_HINT}"),
    }
}

pub(crate) fn load_rules(inputs: &Inputs) -> Result<Vec<crate::registry::Resolved>> {
    rules::load(inputs, false).map_err(failure_error)
}

pub(crate) fn failure_error(failure: Failure) -> anyhow::Error {
    match failure {
        Failure::CouldNotRun(error) => error,
        Failure::Invalid(errors) => anyhow::anyhow!(errors
            .iter()
            .map(|error| format!("{error:#}"))
            .collect::<Vec<_>>()
            .join("; ")),
    }
}

fn now_millis() -> Result<i64> {
    Ok(std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .context("system clock is before the unix epoch")?
        .as_millis() as i64)
}

/// Whether the replay left a valid proof, and why not when it did not.
pub fn proven(rule: &Rule, replayed: &Replayed) -> (bool, Option<String>) {
    match &replayed.verdict {
        Verdict::Proven if proof::validity(rule) == Validity::Valid => (true, None),
        Verdict::Proven => (false, Some("replay passed but wrote no proof".to_owned())),
        Verdict::Rejected(reason) => (false, Some(format!("replay rejected it: {reason}"))),
        Verdict::CouldNotRun(reason) => (false, Some(format!("replay could not run: {reason}"))),
    }
}

/// `text` with its `status = "proposed"` line set to active, line ending kept.
fn activate(text: &str) -> Option<String> {
    let mut found = false;
    let out = text
        .split_inclusive('\n')
        .map(|line| {
            let body = line.trim_end_matches(['\r', '\n']);
            if !found && body.trim() == PROPOSED_LINE {
                found = true;
                format!("{ACTIVE_LINE}{}", &line[body.len()..])
            } else {
                line.to_owned()
            }
        })
        .collect::<String>();
    found.then_some(out)
}

/// `text` with its `[steer]` table's action set to `action`, replacing any action
/// line there. `None` when the file has no `[steer]` table.
fn steer_action(text: &str, action: &str) -> Option<String> {
    let mut out = String::with_capacity(text.len() + action.len() + 2);
    let mut in_steer = false;
    let mut found = false;
    for line in text.split_inclusive('\n') {
        let body = line.trim_end_matches(['\r', '\n']);
        let trimmed = body.trim();
        if trimmed.starts_with('[') {
            in_steer = trimmed == "[steer]";
            out.push_str(line);
            if in_steer {
                found = true;
                if !line.ends_with('\n') {
                    out.push('\n');
                }
                out.push_str(action);
                out.push('\n');
            }
        } else if in_steer && trimmed.starts_with("action") && trimmed.contains('=') {
            continue;
        } else {
            out.push_str(line);
        }
    }
    found.then_some(out)
}

/// `text` with its top `mode` line set to warn. `None` when it has no such line.
fn warn_mode(text: &str) -> Option<String> {
    let mut found = false;
    let mut top = true;
    let out = text
        .split_inclusive('\n')
        .map(|line| {
            let body = line.trim_end_matches(['\r', '\n']);
            top &= !body.trim().starts_with('[');
            let key = body.split_once('=').map(|(key, _)| key.trim());
            if top && key == Some("mode") {
                found = true;
                format!("{WARN_LINE}{}", &line[body.len()..])
            } else {
                line.to_owned()
            }
        })
        .collect::<String>();
    found.then_some(out)
}
