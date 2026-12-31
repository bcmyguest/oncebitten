use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{bail, Context, Result};
use jiff::tz::TimeZone;
use jiff::Timestamp;
use rusqlite::backup::Backup;
use rusqlite::{
    params, Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior,
};
use sha2::{Digest, Sha256};

use crate::config::{home_dir, windows_app_dir, Platform};
use crate::redact::redact;
use crate::signal::{self, Signal, DEFAULT_CORRECTION_LEXICON, KIND_PROMPT, USER_CORRECTION};
use crate::triage::host::CLAUDE_ERROR;
use crate::triage::prompt::ends;

/// In every store created since `setup` asks before learning in the background.
/// A store without it is from a version that learned unasked, and keeps doing so.
const ASKS_TO_LEARN: &str = "CREATE TABLE IF NOT EXISTS asks_to_learn (since INTEGER);";

const APP_DIR: &str = "oncebitten";
const DB_FILE: &str = "events.db";
/// Characters kept of a command; a commit message's last line must survive.
pub const SUMMARY_LIMIT: usize = 8000;
/// Characters kept of a prompt that corrects the agent, and of a refused call.
pub const TEXT_LIMIT: usize = 2000;
/// The end of a failed call's error output that is kept.
pub const ERROR_OUTPUT_LINES: usize = 20;
pub const ERROR_OUTPUT_BYTES: usize = 2048;
/// The start and end of the agent's message before a correction that are kept, together.
pub const AGENT_MESSAGE_BYTES: usize = 2000;
const SCHEMA_VERSION: i64 = 4;
pub const PROMPT_DIGEST_PREFIX: &str = "sha256:";
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);
/// Two hook scopes deliver one prompt milliseconds apart; a person cannot submit the same prompt twice in one session this fast.
const PROMPT_REDELIVERY_WINDOW_MS: i64 = 2000;
/// A transcript and the hook may date one prompt apart by the time it was queued.
const PROMPT_HISTORY_WINDOW_MS: i64 = 60_000;
const CORRECTION_CURSORS: &str =
    "CREATE TABLE IF NOT EXISTS correction_cursors (source TEXT PRIMARY KEY, sha TEXT NOT NULL);";
/// Mode of the store file: its owner reads and writes, nobody else.
#[cfg(unix)]
const PRIVATE_MODE: u32 = 0o600;
const FIX_RUNS: &str = "CREATE TABLE IF NOT EXISTS fix_runs \
    (source TEXT PRIMARY KEY, ts INTEGER NOT NULL, merged_ms INTEGER NOT NULL, pr INTEGER NOT NULL);";
const REPLACEMENTS: &str = "CREATE TABLE IF NOT EXISTS replacements \
    (cluster TEXT PRIMARY KEY, rule TEXT NOT NULL);";
/// Waiting proposals an agent was told about, by session, and those a person said to leave.
const MENTIONS: &str = "CREATE TABLE IF NOT EXISTS mentions \
    (session TEXT NOT NULL, cluster TEXT NOT NULL, ts INTEGER NOT NULL, PRIMARY KEY (session, cluster)); \
    CREATE TABLE IF NOT EXISTS snoozed (cluster TEXT PRIMARY KEY);";
const SCHEMA: &str = "
CREATE TABLE events (
    id INTEGER PRIMARY KEY,
    ts INTEGER NOT NULL,
    host TEXT NOT NULL,
    session_id TEXT NOT NULL,
    repo TEXT,
    kind TEXT NOT NULL,
    tool TEXT,
    summary TEXT NOT NULL,
    payload_hash TEXT NOT NULL UNIQUE,
    git_head TEXT
);
CREATE INDEX events_session ON events (host, session_id, id);
CREATE TABLE signals (
    id INTEGER PRIMARY KEY,
    event_id INTEGER NOT NULL REFERENCES events (id),
    ts INTEGER NOT NULL,
    host TEXT NOT NULL,
    session_id TEXT NOT NULL,
    kind TEXT NOT NULL,
    detail TEXT NOT NULL
);
";
const REJECTIONS: &str = "
CREATE TABLE IF NOT EXISTS rejections (
    cluster TEXT PRIMARY KEY,
    ts INTEGER NOT NULL,
    reason TEXT NOT NULL
);
";

/// The proposal queue and the triage locks. Created on every open with
/// IF NOT EXISTS, so they need no schema version bump.
const QUEUE: &str = "
CREATE TABLE IF NOT EXISTS proposals (
    cluster TEXT PRIMARY KEY,
    ts INTEGER NOT NULL,
    repo TEXT NOT NULL,
    kind TEXT NOT NULL,
    state TEXT NOT NULL,
    rule TEXT,
    dir TEXT,
    proven INTEGER NOT NULL,
    note TEXT,
    verdict TEXT NOT NULL,
    rationale TEXT,
    occurrences TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS triage_locks (
    cluster TEXT PRIMARY KEY,
    ts INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS decisions (
    cluster TEXT PRIMARY KEY,
    ts INTEGER NOT NULL,
    outcome TEXT NOT NULL,
    rule TEXT,
    reason TEXT,
    occurrences INTEGER NOT NULL,
    sessions INTEGER NOT NULL,
    first_seen INTEGER,
    last_seen INTEGER,
    class TEXT,
    source TEXT,
    tool TEXT,
    pattern TEXT
);
CREATE TABLE IF NOT EXISTS triage_runs (
    id INTEGER PRIMARY KEY,
    ts INTEGER NOT NULL,
    cluster TEXT NOT NULL,
    host TEXT,
    outcome TEXT NOT NULL
);
";
/// Columns `proposals deliver` fills. Databases created before delivery lack
/// them; `add_delivery_columns` adds each missing one on open.
/// Messages of `at = "stop"` steer rules held until the session's next stop.
const STEER_PENDING: &str = "
CREATE TABLE IF NOT EXISTS steer_pending (
    session TEXT NOT NULL,
    rule TEXT NOT NULL,
    ts INTEGER NOT NULL,
    PRIMARY KEY (session, rule)
);
";
/// The last pull request a `review-comments` harvest read, per repo source:
/// its close time and number. Never expires; it holds no comment text.
const REVIEW_CURSORS: &str = "
CREATE TABLE IF NOT EXISTS review_cursors (
    repo TEXT PRIMARY KEY,
    closed_ms INTEGER NOT NULL,
    pr INTEGER NOT NULL
);
";
/// How often each rule fired per repository. It holds no prompt or command text.
const RULE_FIRES: &str = "
CREATE TABLE IF NOT EXISTS rule_fires (
    repo TEXT NOT NULL,
    rule TEXT NOT NULL,
    fires INTEGER NOT NULL,
    last_ts INTEGER NOT NULL,
    PRIMARY KEY (repo, rule)
);
";
/// The calls steer rules refused. Claude Code sends `capture` no event for a
/// refused call, so the hook that refuses it records it.
const REFUSED_CALLS: &str = "
CREATE TABLE IF NOT EXISTS refused_calls (
    id INTEGER PRIMARY KEY,
    ts INTEGER NOT NULL,
    repo TEXT NOT NULL,
    rule TEXT NOT NULL,
    session TEXT,
    call TEXT NOT NULL
);
";
/// Main checkout of each linked worktree a capture ran in, so its evidence
/// still has a repository once the worktree is deleted.
const WORKTREES: &str = "
CREATE TABLE IF NOT EXISTS worktrees (
    path TEXT PRIMARY KEY,
    main TEXT NOT NULL
);
";
/// The clusters `learn --history` found, the project each is drafted for (none:
/// every project) and its place, strongest first; and that a person answered `setup` about it.
const HISTORY: &str = "
CREATE TABLE IF NOT EXISTS history_clusters (
    cluster TEXT PRIMARY KEY,
    repo TEXT,
    place INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS history_answered (ts INTEGER NOT NULL);
";
const DELIVERY_COLUMNS: [&str; 3] = ["target", "commit_sha", "pr_url"];
/// Columns `proposals list` and `show` read the baseline hits from. Databases
/// created before they existed get each one on open, as `add_hits_columns`.
const HITS_COLUMNS: [(&str, &str); 3] = [
    ("hits_count", "INTEGER"),
    ("hits_files", "INTEGER"),
    ("hits_samples", "TEXT"),
];
/// Columns of `events` that hold what an event carried besides its summary.
const TEXT_COLUMNS: [&str; 2] = ["error_output", "agent_message"];
/// Duplicate marks on `proposals`: the verdict's class, the record-time
/// possible-duplicate note, and the link a user confirmed with `reject`.
/// `add_mark_columns` adds each missing one on open.
const MARK_COLUMNS: [&str; 3] = ["mistake_class", "possible_duplicate", "duplicate_of"];
/// Indexes for expiry. Created by `Store::expire`, never by `open`, so the
/// gate's open builds no index on a large store.
const EXPIRY_INDEXES: &str = "
CREATE INDEX IF NOT EXISTS events_ts ON events (ts);
CREATE INDEX IF NOT EXISTS signals_event ON signals (event_id);
CREATE INDEX IF NOT EXISTS events_session_ts ON events (host, session_id, ts, id);
";
/// Event ids a waiting proposal names; expiry keeps them until the decision.
const WAITING_EVENTS: &str = "SELECT j.value FROM proposals p, json_each(p.occurrences) j \
     WHERE p.state = 'waiting'";
const PROPOSAL_COLUMNS: &str =
    "cluster, ts, repo, kind, state, rule, dir, proven, note, verdict, rationale, occurrences";
const DECISION_COLUMNS: &str = "cluster, ts, outcome, rule, reason, occurrences, sessions, \
     first_seen, last_seen, class, source, tool, pattern";

/// Provenance the host payload supplies beside the event itself.
/// `tool_use_id` is the host's id for one tool call; redelivery repeats it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Capture {
    pub git_head: Option<String>,
    pub tool_use_id: Option<String>,
}

/// One event read from a past session, as `record_past` stores it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PastEvent {
    pub event: NewEvent,
    pub signals: Vec<Signal>,
    pub tool_use_id: Option<String>,
    pub error_output: Option<String>,
    /// What the agent last said before a prompt; stored for a correction only.
    pub agent_message: Option<String>,
}

/// Where `learn --history` filed a cluster.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Filed {
    /// The key of the one project it is drafted for, or `None` for every project.
    pub repo: Option<String>,
    pub place: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewEvent {
    pub ts: i64,
    pub host: String,
    pub session_id: String,
    pub repo: Option<String>,
    pub kind: String,
    pub tool: Option<String>,
    pub summary: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredEvent {
    pub id: i64,
    pub ts: i64,
    pub host: String,
    pub session_id: String,
    pub repo: Option<String>,
    pub kind: String,
    pub tool: Option<String>,
    pub summary: String,
    pub git_head: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignalRow {
    pub kind: String,
    pub detail: String,
    pub event: StoredEvent,
}

/// A tool call one rule refused: the command, or the tool and its files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefusedCall {
    pub ts: i64,
    pub rule: String,
    pub session: Option<String>,
    pub call: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rejection {
    pub cluster: String,
    pub ts: i64,
    pub reason: String,
}

/// What a `triage_runs` row records. `Started` spends one run of the daily
/// budget; `SkippedBudget` marks a capture that spawned nothing; `SpawnFailed`
/// marks a run that never started and so spends nothing. A failed run's row
/// holds [`TRIAGE_FAILED_PREFIX`] and its error instead.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TriageOutcome {
    Started,
    SkippedBudget,
    SkippedLimit,
    /// The cluster's prompts are no corrections under today's settings; each
    /// pickup judges it again.
    SkippedNotCorrection,
    SpawnFailed,
}

impl TriageOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            TriageOutcome::Started => "started",
            TriageOutcome::SkippedBudget => "skipped: budget",
            TriageOutcome::SkippedLimit => "skipped: usage limit",
            TriageOutcome::SkippedNotCorrection => "skipped: not a correction",
            TriageOutcome::SpawnFailed => "spawn-failed",
        }
    }
}

/// Prefix of the `triage_runs.outcome` a failed background run writes; the
/// error text follows it.
pub const TRIAGE_FAILED_PREFIX: &str = "failed: ";
/// Prefix of the outcome of a run the host refused for a usage limit. Such a run
/// costs no budget and is tried again.
pub const TRIAGE_LIMITED_PREFIX: &str = "limited: ";
/// What claude's error text says when the account is out of usage.
pub const USAGE_LIMIT_PHRASES: &[&str] = &[
    "hit your weekly limit",
    "hit your 5-hour limit",
    "hit your monthly spend limit",
    "usage limit reached",
];
/// Error context of a run whose answer arrived but could not be queued.
pub const ANSWER_NOT_QUEUED: &str = "the answer was not queued";
/// Parts of a failed run's error that show the host was asked and replied.
const HOST_REPLIED: [&str; 5] = [
    "claude reported an error: ",
    "claude result has no structured_output",
    "host output is not a verdict: verdict ",
    "the drafted bad fixture quotes no changed lines",
    ANSWER_NOT_QUEUED,
];
/// Outcome of a run from before claude's error text was kept. Its cause is
/// unknown, so it is tried once more.
const UNEXPLAINED_FAILURE: &str =
    "failed: could not run: host output is not a verdict: claude reported an error";
/// While a host is out of usage, one run this often checks whether it is back.
pub const LIMIT_PROBE_MS: i64 = 60 * 60 * 1000;
/// A cluster refused over a longer span than this is not waiting for a weekly
/// limit, so its next refusal counts as a failure.
const LIMIT_SPAN_MS: i64 = 8 * 24 * 60 * 60 * 1000;
/// Failed runs a day that give their budget slot back; each later failure
/// counts, so a host that always fails starts at most `max_per_day` plus this
/// many background runs a day.
pub const TRIAGE_FREE_FAILURES: i64 = 3;
/// Longest error text stored with a failed run, in characters.
const TRIAGE_ERROR_MAX_CHARS: usize = 300;

/// A background triage run that failed, and the error it ended with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TriageFailure {
    pub cluster: String,
    pub ts: i64,
    pub host: Option<String>,
    pub error: String,
}

/// When `suggest --fixes` last ran for a repository, and where it stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FixRun {
    pub ts: i64,
    pub merged_ms: i64,
    pub pr: u64,
}

/// A `triage_runs` row, as read back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TriageRun {
    pub cluster: String,
    pub ts: i64,
    pub host: Option<String>,
    /// Times a usage limit refused the cluster.
    pub limited: i64,
    /// The last pickup judged the cluster no correction.
    pub not_correction: bool,
}

/// What a queue row holds: a drafted rule, or a triage finding without one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Proposal,
    Finding,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Proposal => "proposal",
            Kind::Finding => "finding",
        }
    }

    fn parse(text: &str) -> Option<Kind> {
        match text {
            "proposal" => Some(Kind::Proposal),
            "finding" => Some(Kind::Finding),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Waiting,
    Accepted,
    Rejected,
}

impl State {
    pub fn as_str(self) -> &'static str {
        match self {
            State::Waiting => "waiting",
            State::Accepted => "accepted",
            State::Rejected => "rejected",
        }
    }

    fn parse(text: &str) -> Option<State> {
        match text {
            "waiting" => Some(State::Waiting),
            "accepted" => Some(State::Accepted),
            "rejected" => Some(State::Rejected),
            _ => None,
        }
    }
}

/// How a proposal was decided.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Accepted,
    Rejected,
}

impl Outcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Outcome::Accepted => "accepted",
            Outcome::Rejected => "rejected",
        }
    }

    fn parse(text: &str) -> Option<Outcome> {
        match text {
            "accepted" => Some(Outcome::Accepted),
            "rejected" => Some(Outcome::Rejected),
            _ => None,
        }
    }
}

/// What stays of a cluster once a decision deletes its events: the counts,
/// the time span and enough of the cluster key to list it. `class`, `source`
/// and `pattern` are `None` when the events were gone before the decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decision {
    pub cluster: String,
    pub ts: i64,
    pub outcome: Outcome,
    pub rule: Option<String>,
    pub reason: Option<String>,
    pub occurrences: i64,
    pub sessions: i64,
    pub first_seen: Option<i64>,
    pub last_seen: Option<i64>,
    pub class: Option<String>,
    pub source: Option<String>,
    pub tool: Option<String>,
    pub pattern: Option<String>,
}

/// One queued triage result. `cluster` is the evidence cluster that produced
/// it and doubles as the proposal id; `occurrences` lists its event ids.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProposalRow {
    pub cluster: String,
    pub ts: i64,
    pub repo: String,
    pub kind: Kind,
    pub state: State,
    pub rule: Option<String>,
    pub dir: Option<PathBuf>,
    pub proven: bool,
    pub note: Option<String>,
    pub verdict: String,
    pub rationale: Option<String>,
    pub occurrences: Vec<i64>,
    /// Where `proposals deliver` last sent the rule: `pr` or `rules-repo`.
    pub target: Option<String>,
    /// The commit that delivery made.
    pub commit: Option<String>,
    pub pr_url: Option<String>,
    /// How often the rule fires on the repo at HEAD. `None` until measured.
    pub hits: Option<HitsRow>,
}

/// The duplicate marks a proposal row holds.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProposalMarks {
    pub mistake_class: Option<String>,
    pub possible_duplicate: Option<String>,
    pub duplicate_of: Option<String>,
}

/// The fields of a queued row that the duplicate check reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarkCandidate {
    pub cluster: String,
    pub mistake_class: Option<String>,
    pub rationale: Option<String>,
}

/// What `proposals deliver` did, as the store keeps it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeliveryRow {
    pub target: String,
    pub commit: String,
    pub pr_url: Option<String>,
}

/// How often a proposed rule fires on the repo at HEAD: `count` hits in
/// `files` files, with up to three `path:line: text` samples.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HitsRow {
    pub count: i64,
    pub files: i64,
    pub samples: Vec<String>,
}

pub struct Store {
    conn: Connection,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        Self::open_within(path, BUSY_TIMEOUT)
    }

    /// `open`, giving up on a locked store after `wait`.
    pub fn open_within(path: &Path, wait: Duration) -> Result<Self> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
        }
        make_private(path);
        let conn =
            Connection::open(path).with_context(|| format!("cannot open {}", path.display()))?;
        Self::setup(conn, wait)
    }

    /// Opens an existing store for reads. Runs no migration and no DDL; the
    /// caller checks the schema version first with `probe`.
    pub fn open_read_only(path: &Path) -> Result<Self> {
        let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .with_context(|| format!("cannot open {}", path.display()))?;
        conn.busy_timeout(BUSY_TIMEOUT)?;
        Ok(Store { conn })
    }

    /// A copy in memory of the store at `path`, migrated there: the file keeps its schema.
    pub fn open_copy(path: &Path) -> Result<Self> {
        let source = Self::open_read_only(path)?.conn;
        let mut conn = Connection::open_in_memory()?;
        Backup::new(&source, &mut conn)?
            .run_to_completion(i32::MAX, Duration::from_millis(10), None)
            .with_context(|| format!("cannot read {}", path.display()))?;
        Self::setup(conn, BUSY_TIMEOUT)
    }

    /// Whether this store is from a version that learned without asking.
    pub fn learned_unasked(&self) -> Result<bool> {
        Ok(self.conn.query_row(
            "SELECT NOT EXISTS (SELECT 1 FROM sqlite_master WHERE name = 'asks_to_learn')",
            [],
            |row| row.get(0),
        )?)
    }

    pub fn open_in_memory() -> Result<Self> {
        Self::setup(Connection::open_in_memory()?, BUSY_TIMEOUT)
    }

    fn setup(conn: Connection, wait: Duration) -> Result<Self> {
        conn.busy_timeout(wait)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        migrate(&conn)?;
        conn.execute_batch(QUEUE)?;
        conn.execute_batch(STEER_PENDING)?;
        conn.execute_batch(REVIEW_CURSORS)?;
        conn.execute_batch(WORKTREES)?;
        conn.execute_batch(RULE_FIRES)?;
        conn.execute_batch(REFUSED_CALLS)?;
        conn.execute_batch(HISTORY)?;
        add_text_columns(&conn)?;
        add_delivery_columns(&conn)?;
        add_hits_columns(&conn)?;
        add_mark_columns(&conn)?;
        Ok(Store { conn })
    }

    pub fn record(&self, event: &NewEvent, signals: &[Signal]) -> Result<Option<i64>> {
        self.record_captured(event, signals, &Capture::default())
    }

    /// Stores the event and its signals. A duplicate event (same dedupe key,
    /// see `dedupe_key`) stores nothing and returns `None`.
    pub fn record_captured(
        &self,
        event: &NewEvent,
        signals: &[Signal],
        capture: &Capture,
    ) -> Result<Option<i64>> {
        let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        if event.kind == KIND_PROMPT
            && capture.tool_use_id.is_none()
            && held_prompt(&tx, event, PROMPT_REDELIVERY_WINDOW_MS)?.is_some()
        {
            return Ok(None);
        }
        let id = insert_event(&tx, event, signals, capture)?;
        tx.commit()?;
        Ok(id)
    }

    /// The stored event `past` is, when the store holds it already: from a hook or an earlier read.
    pub fn held(&self, past: &PastEvent) -> Result<Option<i64>> {
        if past.event.kind == KIND_PROMPT {
            return held_prompt(&self.conn, &past.event, PROMPT_HISTORY_WINDOW_MS);
        }
        let key = dedupe_key(&past.event, past.tool_use_id.as_deref());
        Ok(self
            .conn
            .query_row(
                "SELECT id FROM events WHERE payload_hash = ?1",
                [key],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// Stores one past session, all of it or nothing, without what the store holds.
    pub fn record_past(&self, session: &[PastEvent]) -> Result<()> {
        let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        let mut said = Vec::new();
        for past in session {
            if self.held(past)?.is_some() {
                continue;
            }
            let capture = Capture {
                git_head: None,
                tool_use_id: past.tool_use_id.clone(),
            };
            let id = insert_event(&tx, &past.event, &past.signals, &capture)?;
            if let (Some(id), Some(output)) = (id, &past.error_output) {
                self.set_error_output(id, output)?;
            }
            said.extend(id.zip(past.agent_message.clone()));
        }
        self.fill_agent_messages(&tx, &said)?;
        tx.commit()?;
        Ok(())
    }

    /// Files each cluster of `learn --history` with the project it is drafted for.
    pub fn file_history(&self, clusters: &[(String, Filed)]) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        for (cluster, filed) in clusters {
            tx.execute(
                "INSERT OR REPLACE INTO history_clusters (cluster, repo, place) VALUES (?1, ?2, ?3)",
                params![cluster, filed.repo, filed.place],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn filed_history(&self) -> Result<HashMap<String, Filed>> {
        let mut stmt = self
            .conn
            .prepare("SELECT cluster, repo, place FROM history_clusters")?;
        let rows = stmt.query_map([], |row| {
            let filed = Filed {
                repo: row.get(1)?,
                place: row.get(2)?,
            };
            Ok((row.get(0)?, filed))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Whether a person answered the question about past sessions, with yes or no.
    pub fn history_answered(&self) -> Result<bool> {
        // A store opened read-only may predate the table.
        let table = "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE name = 'history_answered')";
        if !self.conn.query_row(table, [], |row| row.get(0))? {
            return Ok(false);
        }
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM history_answered)",
            [],
            |row| row.get(0),
        )?)
    }

    pub fn set_history_answered(&self, ts: i64) -> Result<()> {
        self.conn
            .execute("INSERT INTO history_answered (ts) VALUES (?1)", [ts])?;
        Ok(())
    }

    /// Hides, for this connection, every event of a repository not in `repos` and
    /// every rejection not in `rejections`. Events without a repository stay.
    pub fn confine(&self, repos: &[String], rejections: &[String]) -> Result<()> {
        self.conn.execute_batch(
            "CREATE TEMP TABLE here_repos (repo TEXT PRIMARY KEY); \
             CREATE TEMP TABLE here_rejections (cluster TEXT PRIMARY KEY);",
        )?;
        for repo in repos {
            self.conn
                .execute("INSERT OR IGNORE INTO here_repos VALUES (?1)", [repo])?;
        }
        for cluster in rejections {
            self.conn.execute(
                "INSERT OR IGNORE INTO here_rejections VALUES (?1)",
                [cluster],
            )?;
        }
        self.conn.execute_batch(
            "CREATE TEMP VIEW events AS SELECT * FROM main.events \
             WHERE repo IS NULL OR repo IN (SELECT repo FROM here_repos); \
             CREATE TEMP VIEW rejections AS SELECT * FROM main.rejections \
             WHERE cluster IN (SELECT cluster FROM here_rejections);",
        )?;
        Ok(())
    }

    /// The repository each event ran in, as stored.
    pub fn event_repos(&self) -> Result<Vec<String>> {
        let mut stmt = self
            .conn
            .prepare("SELECT DISTINCT repo FROM events WHERE repo IS NOT NULL")?;
        let rows = stmt.query_map([], |row| row.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Keeps the end of a failed call's `output` with its event, without known
    /// secrets. It leaves the store when the event expires.
    pub fn set_error_output(&self, event_id: i64, output: &str) -> Result<()> {
        // Redacted before the cut, which could take away the text that marks a secret.
        let kept = last_lines(&redact(output));
        self.conn.execute(
            "UPDATE events SET error_output = ?1 WHERE id = ?2",
            params![kept, event_id],
        )?;
        Ok(())
    }

    pub fn error_output(&self, event_id: i64) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row(
                "SELECT error_output FROM events WHERE id = ?1",
                [event_id],
                |row| row.get(0),
            )
            .optional()?
            .flatten())
    }

    /// Keeps what the agent last said before the correction `event_id`, without
    /// known secrets. It leaves the store when the event expires.
    pub fn set_agent_message(&self, event_id: i64, message: &str) -> Result<()> {
        // Redacted before the cut, which could take away the text that marks a secret.
        let kept = ends(&redact(message), AGENT_MESSAGE_BYTES);
        self.conn.execute(
            "UPDATE events SET agent_message = ?1 WHERE id = ?2",
            params![kept, event_id],
        )?;
        Ok(())
    }

    pub fn add_agent_messages(&self, said: &[(i64, String)]) -> Result<()> {
        let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        self.fill_agent_messages(&tx, said)?;
        tx.commit()?;
        Ok(())
    }

    /// `set_agent_message` for each event stored as a correction that has none.
    fn fill_agent_messages(&self, tx: &Transaction, said: &[(i64, String)]) -> Result<()> {
        for (event_id, message) in said {
            let wanted: bool = tx.query_row(
                "SELECT EXISTS (SELECT 1 FROM events JOIN signals ON signals.event_id = events.id \
                 WHERE events.id = ?1 AND signals.kind = ?2 AND agent_message IS NULL)",
                params![event_id, USER_CORRECTION],
                |row| row.get(0),
            )?;
            if wanted {
                self.set_agent_message(*event_id, message)?;
            }
        }
        Ok(())
    }

    pub fn agent_message(&self, event_id: i64) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row(
                "SELECT agent_message FROM events WHERE id = ?1",
                [event_id],
                |row| row.get(0),
            )
            .optional()?
            .flatten())
    }

    /// The commands `event`'s tool ran with success later in its session, oldest first.
    pub fn later_successes(&self, event: &StoredEvent, limit: usize) -> Result<Vec<String>> {
        let mut stmt = self.conn.prepare(
            "SELECT summary FROM events WHERE host = ?1 AND session_id = ?2 \
             AND (ts, id) > (?3, ?4) AND kind = ?5 AND tool = ?6 ORDER BY ts, id LIMIT ?7",
        )?;
        let rows = stmt.query_map(
            params![
                event.host,
                event.session_id,
                event.ts,
                event.id,
                signal::KIND_TOOL_OK,
                event.tool,
                limit as i64
            ],
            |row| row.get(0),
        )?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn session_history(
        &self,
        host: &str,
        session_id: &str,
        limit: usize,
    ) -> Result<Vec<StoredEvent>> {
        self.history_before(host, session_id, i64::MAX, limit)
    }

    /// The session's last `limit` events older than event `before`, oldest first.
    pub fn history_before(
        &self,
        host: &str,
        session_id: &str,
        before: i64,
        limit: usize,
    ) -> Result<Vec<StoredEvent>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, ts, host, session_id, repo, kind, tool, summary, git_head FROM \
             (SELECT * FROM events WHERE host = ?1 AND session_id = ?2 \
              AND (ts, id) < (COALESCE((SELECT ts FROM events WHERE id = ?3), ?5), ?3) \
              ORDER BY ts DESC, id DESC LIMIT ?4) ORDER BY ts, id",
        )?;
        let rows = stmt.query_map(
            params![host, session_id, before, limit as i64, i64::MAX],
            |row| stored_event(row, 0),
        )?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Whether the session has a stored prompt, however far back.
    pub fn has_prompt(&self, host: &str, session_id: &str) -> Result<bool> {
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM events WHERE host = ?1 AND session_id = ?2 AND kind = ?3)",
            params![host, session_id, signal::KIND_PROMPT],
            |row| row.get(0),
        )?)
    }

    /// The tool calls of the turn that ended at prompt `before`: the session's
    /// events after its previous prompt, oldest first. Keeps the last `limit`.
    pub fn turn_before(
        &self,
        host: &str,
        session_id: &str,
        before: i64,
        limit: usize,
    ) -> Result<Vec<StoredEvent>> {
        let mut turn = self.history_before(host, session_id, before, limit)?;
        let start = turn.iter().rposition(|event| event.kind == KIND_PROMPT);
        Ok(turn.split_off(start.map_or(0, |at| at + 1)))
    }

    /// The paths the session's edit tools named, as the hook payloads gave them.
    /// A patch tool's summary lists one path per line.
    pub fn session_edit_paths(&self, host: &str, session_id: &str) -> Result<Vec<String>> {
        let mut stmt = self.conn.prepare(
            "SELECT DISTINCT tool, summary FROM events \
             WHERE host = ?1 AND session_id = ?2 AND tool IS NOT NULL",
        )?;
        let rows = stmt.query_map(params![host, session_id], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        let mut paths = Vec::new();
        for row in rows {
            let (tool, summary) = row?;
            if crate::host::is_edit_tool(&tool) {
                paths.push(summary);
            } else if crate::host::is_patch_tool(&tool) {
                paths.extend(
                    summary
                        .lines()
                        .filter(|line| *line != tool)
                        .map(str::to_string),
                );
            }
        }
        Ok(paths)
    }

    /// Successful shell calls recorded in `repo`, newest first, without the
    /// command `exclude`. A steer draft takes its corpus from these.
    pub fn successful_commands(
        &self,
        repo: &str,
        exclude: &str,
        limit: usize,
    ) -> Result<Vec<StoredEvent>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, ts, host, session_id, repo, kind, tool, summary, git_head FROM events \
             WHERE repo IS NOT NULL AND kind = ?1 AND summary != ?2 ORDER BY ts DESC, id DESC",
        )?;
        let rows = stmt.query_map(params![signal::KIND_TOOL_OK, exclude], |row| {
            stored_event(row, 0)
        })?;
        let wanted = normalised_repo(repo);
        let mut same: HashMap<String, bool> = HashMap::new();
        let mut found = Vec::new();
        for row in rows {
            let event = row?;
            let Some(event_repo) = event.repo.as_deref() else {
                continue;
            };
            let in_repo = *same
                .entry(event_repo.to_owned())
                .or_insert_with(|| normalised_repo(event_repo) == wanted);
            if in_repo
                && event
                    .tool
                    .as_deref()
                    .is_some_and(crate::host::is_command_tool)
            {
                found.push(event);
                if found.len() == limit {
                    break;
                }
            }
        }
        Ok(found)
    }

    pub fn signals(&self) -> Result<Vec<SignalRow>> {
        let mut stmt = self.conn.prepare(
            "SELECT s.kind, s.detail, e.id, e.ts, e.host, e.session_id, e.repo, e.kind, \
             e.tool, e.summary, e.git_head FROM signals s JOIN events e ON e.id = s.event_id \
             ORDER BY e.ts, e.id, s.id",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(SignalRow {
                kind: row.get(0)?,
                detail: row.get(1)?,
                event: stored_event(row, 2)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn reject(&self, cluster: &str, ts: i64, reason: &str) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO rejections (cluster, ts, reason) VALUES (?1, ?2, ?3)",
            params![cluster, ts, reason],
        )?;
        Ok(())
    }

    pub fn rejections(&self) -> Result<Vec<Rejection>> {
        let mut stmt = self
            .conn
            .prepare("SELECT cluster, ts, reason FROM rejections ORDER BY cluster")?;
        let rows = stmt.query_map([], |row| {
            Ok(Rejection {
                cluster: row.get(0)?,
                ts: row.get(1)?,
                reason: row.get(2)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Records `decision` and deletes the evidence behind it. `occurrences`
    /// pairs each event id with the signal kinds the cluster holds on it;
    /// those signals go, and so does any event left without a signal. A
    /// cluster decided again adds the new counts to its record. The record has no
    /// expiry, so secrets from events older than redaction are hidden here.
    pub fn decide(&self, decision: &Decision, occurrences: &[(i64, Vec<String>)]) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        for (event, kinds) in occurrences {
            for kind in kinds {
                tx.execute(
                    "DELETE FROM signals WHERE event_id = ?1 AND kind = ?2",
                    params![event, kind],
                )?;
            }
            tx.execute(
                "DELETE FROM events WHERE id = ?1 \
                 AND NOT EXISTS (SELECT 1 FROM signals WHERE event_id = ?1)",
                [event],
            )?;
        }
        tx.execute(
            &format!(
                "INSERT INTO decisions ({DECISION_COLUMNS}) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13) \
                 ON CONFLICT (cluster) DO UPDATE SET ts = excluded.ts, \
                 outcome = excluded.outcome, rule = coalesce(excluded.rule, rule), \
                 reason = excluded.reason, occurrences = occurrences + excluded.occurrences, \
                 sessions = sessions + excluded.sessions, \
                 first_seen = coalesce(min(first_seen, excluded.first_seen), first_seen, \
                 excluded.first_seen), \
                 last_seen = coalesce(max(last_seen, excluded.last_seen), last_seen, \
                 excluded.last_seen), \
                 class = coalesce(class, excluded.class), \
                 source = coalesce(source, excluded.source), \
                 tool = coalesce(tool, excluded.tool), \
                 pattern = coalesce(pattern, excluded.pattern)"
            ),
            params![
                decision.cluster,
                decision.ts,
                decision.outcome.as_str(),
                decision.rule,
                decision.reason.as_deref().map(redact),
                decision.occurrences,
                decision.sessions,
                decision.first_seen,
                decision.last_seen,
                decision.class,
                decision.source,
                decision.tool,
                decision.pattern.as_deref().map(redact),
            ],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn decision(&self, cluster: &str) -> Result<Option<Decision>> {
        Ok(self
            .query_decisions("WHERE cluster = ?1", &[&cluster])?
            .into_iter()
            .next())
    }

    /// Every decision, by cluster id.
    pub fn decisions(&self) -> Result<Vec<Decision>> {
        self.query_decisions("", &[])
    }

    /// The last main-line commit `corrections --history` read for `source`.
    /// Created on first use; it holds a SHA and no commit text.
    pub fn correction_cursor(&self, source: &str) -> Result<Option<String>> {
        self.conn.execute_batch(CORRECTION_CURSORS)?;
        Ok(self
            .conn
            .query_row(
                "SELECT sha FROM correction_cursors WHERE source = ?1",
                [source],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub fn set_correction_cursor(&self, source: &str, sha: &str) -> Result<()> {
        self.conn.execute_batch(CORRECTION_CURSORS)?;
        self.conn.execute(
            "INSERT INTO correction_cursors (source, sha) VALUES (?1, ?2) \
             ON CONFLICT(source) DO UPDATE SET sha = excluded.sha",
            params![source, sha],
        )?;
        Ok(())
    }

    /// The last `suggest --fixes` run for `source`, and the last pull request it read.
    pub fn fix_run(&self, source: &str) -> Result<Option<FixRun>> {
        let exists: bool = self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'fix_runs')",
            [],
            |row| row.get(0),
        )?;
        if !exists {
            return Ok(None);
        }
        Ok(self
            .conn
            .query_row(
                "SELECT ts, merged_ms, pr FROM fix_runs WHERE source = ?1",
                [source],
                |row| {
                    Ok(FixRun {
                        ts: row.get(0)?,
                        merged_ms: row.get(1)?,
                        pr: row.get::<_, i64>(2)?.unsigned_abs(),
                    })
                },
            )
            .optional()?)
    }

    pub fn set_fix_run(&self, source: &str, run: &FixRun) -> Result<()> {
        self.conn.execute_batch(FIX_RUNS)?;
        self.conn.execute(
            "INSERT INTO fix_runs (source, ts, merged_ms, pr) VALUES (?1, ?2, ?3, ?4) \
             ON CONFLICT(source) DO UPDATE SET \
             ts = excluded.ts, merged_ms = excluded.merged_ms, pr = excluded.pr",
            params![source, run.ts, run.merged_ms, i64::try_from(run.pr)?],
        )?;
        Ok(())
    }

    /// The id of the rule that the proposal `cluster` retires when a person accepts it.
    pub fn replaces(&self, cluster: &str) -> Result<Option<String>> {
        let exists: bool = self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'replacements')",
            [],
            |row| row.get(0),
        )?;
        if !exists {
            return Ok(None);
        }
        Ok(self
            .conn
            .query_row(
                "SELECT rule FROM replacements WHERE cluster = ?1",
                [cluster],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// Records that `session` hears of the proposal `cluster`; false when it already did.
    pub fn mention(&self, session: &str, cluster: &str, ts: i64) -> Result<bool> {
        self.conn.execute_batch(MENTIONS)?;
        let added = self.conn.execute(
            "INSERT OR IGNORE INTO mentions (session, cluster, ts) VALUES (?1, ?2, ?3)",
            params![session, cluster, ts],
        )?;
        Ok(added == 1)
    }

    pub fn snooze(&self, cluster: &str) -> Result<()> {
        self.conn.execute_batch(MENTIONS)?;
        self.conn.execute(
            "INSERT OR IGNORE INTO snoozed (cluster) VALUES (?1)",
            [cluster],
        )?;
        Ok(())
    }

    /// Whether a person said to leave the proposal `cluster`.
    pub fn is_snoozed(&self, cluster: &str) -> Result<bool> {
        let exists: bool = self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'snoozed')",
            [],
            |row| row.get(0),
        )?;
        if !exists {
            return Ok(false);
        }
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM snoozed WHERE cluster = ?1)",
            [cluster],
            |row| row.get(0),
        )?)
    }

    pub fn set_replaces(&self, cluster: &str, rule: Option<&str>) -> Result<()> {
        self.conn.execute_batch(REPLACEMENTS)?;
        self.conn
            .execute("DELETE FROM replacements WHERE cluster = ?1", [cluster])?;
        if let Some(rule) = rule {
            self.conn.execute(
                "INSERT INTO replacements (cluster, rule) VALUES (?1, ?2)",
                [cluster, rule],
            )?;
        }
        Ok(())
    }

    /// Deletes events captured before `before` (ms) and their signals, except
    /// those a waiting proposal names. Returns the number of events deleted.
    pub fn expire(&self, before: i64) -> Result<usize> {
        self.conn.execute_batch(EXPIRY_INDEXES)?;
        self.conn.execute_batch(MENTIONS)?;
        let tx = self.conn.unchecked_transaction()?;
        let expired =
            format!("SELECT id FROM events WHERE ts < ?1 AND id NOT IN ({WAITING_EVENTS})");
        tx.execute(
            &format!("DELETE FROM signals WHERE event_id IN ({expired})"),
            [before],
        )?;
        let deleted = tx.execute(
            &format!("DELETE FROM events WHERE id IN ({expired})"),
            [before],
        )?;
        tx.execute("DELETE FROM steer_pending WHERE ts < ?1", [before])?;
        tx.execute("DELETE FROM mentions WHERE ts < ?1", [before])?;
        tx.execute("DELETE FROM refused_calls WHERE ts < ?1", [before])?;
        tx.commit()?;
        Ok(deleted)
    }

    /// Adds one fire at `ts` for each rule in `repo`.
    pub fn count_fires(&self, repo: &str, rules: &[&str], ts: i64) -> Result<()> {
        let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        for rule in rules {
            tx.execute(
                "INSERT INTO rule_fires (repo, rule, fires, last_ts) VALUES (?1, ?2, 1, ?3) \
                 ON CONFLICT (repo, rule) DO UPDATE \
                 SET fires = fires + 1, last_ts = max(last_ts, excluded.last_ts)",
                params![repo, rule, ts],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// The fire count and last fire of each rule in `repo`. Empty for a store
    /// no write has opened since the table was added.
    pub fn fires(&self, repo: &str) -> Result<HashMap<String, (i64, i64)>> {
        if !self.conn.table_exists(None, "rule_fires")? {
            return Ok(HashMap::new());
        }
        let mut stmt = self
            .conn
            .prepare("SELECT rule, fires, last_ts FROM rule_fires WHERE repo = ?1")?;
        let rows = stmt.query_map([repo], |row| Ok((row.get(0)?, (row.get(1)?, row.get(2)?))))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Stores `call`, without known secrets, once for each of the `rules` that
    /// refused it, and deletes the refusals older than `before`.
    pub fn record_refused(
        &self,
        repo: &str,
        rules: &[&str],
        session: Option<&str>,
        call: &str,
        ts: i64,
        before: i64,
    ) -> Result<()> {
        let call = truncate_chars(&redact(call), TEXT_LIMIT);
        let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        tx.execute("DELETE FROM refused_calls WHERE ts < ?1", [before])?;
        for rule in rules {
            tx.execute(
                "INSERT INTO refused_calls (ts, repo, rule, session, call) \
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![ts, repo, rule, session, call],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// The calls refused in `repo` since `since` (ms), newest first. Empty for a
    /// store no write has opened since the table was added.
    pub fn refused_calls(&self, repo: &str, since: i64) -> Result<Vec<RefusedCall>> {
        if !self.conn.table_exists(None, "refused_calls")? {
            return Ok(Vec::new());
        }
        let mut stmt = self.conn.prepare(
            "SELECT ts, rule, session, call FROM refused_calls \
             WHERE repo = ?1 AND ts >= ?2 ORDER BY ts DESC, id DESC",
        )?;
        let rows = stmt.query_map(params![repo, since], |row| {
            Ok(RefusedCall {
                ts: row.get(0)?,
                rule: row.get(1)?,
                session: row.get(2)?,
                call: row.get(3)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Holds each rule's message for `session` until its next stop. A rule
    /// already held stays as it is.
    pub fn hold_steer(&self, session: &str, rules: &[&str], ts: i64) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        for rule in rules {
            tx.execute(
                "INSERT OR IGNORE INTO steer_pending (session, rule, ts) VALUES (?1, ?2, ?3)",
                params![session, rule, ts],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Removes and returns the rule ids held for `session`, oldest first.
    pub fn take_held_steer(&self, session: &str) -> Result<Vec<String>> {
        let tx = self.conn.unchecked_transaction()?;
        let rules = tx
            .prepare("SELECT rule FROM steer_pending WHERE session = ?1 ORDER BY ts, rule")?
            .query_map([session], |row| row.get(0))?
            .collect::<rusqlite::Result<Vec<String>>>()?;
        tx.execute("DELETE FROM steer_pending WHERE session = ?1", [session])?;
        tx.commit()?;
        Ok(rules)
    }

    /// The harvest cursor of `repo`: close time (unix ms) and number of the
    /// last pull request harvested. None before the first harvest, and in a
    /// read-only store written before the table existed.
    pub fn review_cursor(&self, repo: &str) -> Result<Option<(i64, u64)>> {
        let exists: bool = self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'review_cursors')",
            [],
            |row| row.get(0),
        )?;
        if !exists {
            return Ok(None);
        }
        let row: Option<(i64, i64)> = self
            .conn
            .query_row(
                "SELECT closed_ms, pr FROM review_cursors WHERE repo = ?1",
                [repo],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        Ok(row.map(|(closed_ms, pr)| (closed_ms, pr.unsigned_abs())))
    }

    /// Moves `repo`'s harvest cursor to (`closed_ms`, `pr`) when that is later
    /// than the stored one; an earlier position leaves it as it is.
    pub fn advance_review_cursor(&self, repo: &str, closed_ms: i64, pr: u64) -> Result<()> {
        self.conn.execute(
            "INSERT INTO review_cursors (repo, closed_ms, pr) VALUES (?1, ?2, ?3) \
             ON CONFLICT(repo) DO UPDATE SET closed_ms = excluded.closed_ms, pr = excluded.pr \
             WHERE (excluded.closed_ms, excluded.pr) > (review_cursors.closed_ms, review_cursors.pr)",
            params![repo, closed_ms, i64::try_from(pr)?],
        )?;
        Ok(())
    }

    /// Queues a triage result. Returns false when the cluster already has one.
    pub fn insert_proposal(&self, row: &ProposalRow) -> Result<bool> {
        Ok(insert_proposal_row(&self.conn, row)? == 1)
    }

    /// Replaces the cluster's waiting finding with `row`. Returns false, and
    /// changes nothing, when the cluster's row is anything else.
    pub fn replace_finding(&self, row: &ProposalRow) -> Result<bool> {
        let tx = self.conn.unchecked_transaction()?;
        let removed = tx.execute(
            "DELETE FROM proposals WHERE cluster = ?1 AND kind = ?2 AND state = ?3",
            params![row.cluster, Kind::Finding.as_str(), State::Waiting.as_str()],
        )?;
        if removed == 0 || insert_proposal_row(&tx, row)? == 0 {
            return Ok(false);
        }
        tx.commit()?;
        Ok(true)
    }

    /// 128 random bits as hex, from SQLite's generator.
    pub fn random_hex(&self) -> Result<String> {
        Ok(self
            .conn
            .query_row("SELECT lower(hex(randomblob(16)))", [], |row| row.get(0))?)
    }

    /// Deletes a proposal nobody has answered, so a corrected draft can take its id.
    pub fn remove_waiting_proposal(&self, cluster: &str) -> Result<()> {
        self.conn.execute(
            "DELETE FROM proposals WHERE cluster = ?1 AND state = ?2",
            params![cluster, State::Waiting.as_str()],
        )?;
        self.conn.execute_batch(MENTIONS)?;
        self.conn
            .execute("DELETE FROM snoozed WHERE cluster = ?1", [cluster])?;
        Ok(())
    }

    pub fn proposal(&self, cluster: &str) -> Result<Option<ProposalRow>> {
        Ok(self
            .query_proposals("WHERE cluster = ?1", &[&cluster])?
            .into_iter()
            .next())
    }

    /// Every repository an event or a proposal names.
    pub fn repos(&self) -> Result<Vec<PathBuf>> {
        let mut statement = self.conn.prepare(
            "SELECT repo FROM events WHERE repo IS NOT NULL UNION SELECT repo FROM proposals",
        )?;
        let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
        let repos: BTreeSet<PathBuf> = rows
            .map(|repo| Ok(normalised_repo(&repo?)))
            .collect::<Result<_>>()?;
        Ok(repos.into_iter().collect())
    }

    /// Every queued row, oldest first.
    pub fn proposals(&self) -> Result<Vec<ProposalRow>> {
        self.query_proposals("", &[])
    }

    /// Stores the class and the record-time mark. `None` clears a field.
    pub fn set_proposal_marks(
        &self,
        cluster: &str,
        mistake_class: Option<&str>,
        possible_duplicate: Option<&str>,
    ) -> Result<()> {
        let changed = self.conn.execute(
            "UPDATE proposals SET mistake_class = ?2, possible_duplicate = ?3 WHERE cluster = ?1",
            params![cluster, mistake_class, possible_duplicate],
        )?;
        if changed == 0 {
            bail!("no proposal `{cluster}`");
        }
        Ok(())
    }

    /// Records the duplicate link a user confirmed.
    pub fn set_duplicate_of(&self, cluster: &str, other: &str) -> Result<()> {
        let changed = self.conn.execute(
            "UPDATE proposals SET duplicate_of = ?2 WHERE cluster = ?1",
            params![cluster, other],
        )?;
        if changed == 0 {
            bail!("no proposal `{cluster}`");
        }
        Ok(())
    }

    pub fn proposal_marks(&self, cluster: &str) -> Result<Option<ProposalMarks>> {
        let mut stmt = self.conn.prepare(
            "SELECT mistake_class, possible_duplicate, duplicate_of FROM proposals WHERE cluster = ?1",
        )?;
        let mut rows = stmt.query_map(params![cluster], |row| {
            Ok(ProposalMarks {
                mistake_class: row.get(0)?,
                possible_duplicate: row.get(1)?,
                duplicate_of: row.get(2)?,
            })
        })?;
        Ok(rows.next().transpose()?)
    }

    /// Each mistake class triage has named on a cluster other than `except`,
    /// with its cluster count and latest verdict JSON; most clusters first. With
    /// `repo`, only from the rows queued for that repository.
    pub fn mistake_classes(
        &self,
        except: &str,
        repo: Option<&str>,
    ) -> Result<Vec<(String, usize, String)>> {
        let mut stmt = self.conn.prepare(
            "SELECT mistake_class, COUNT(*), \
             (SELECT verdict FROM proposals AS latest WHERE latest.mistake_class = p.mistake_class \
              AND latest.cluster != ?1 AND latest.repo = COALESCE(?2, latest.repo) ORDER BY ts DESC, cluster LIMIT 1) \
             FROM proposals AS p WHERE mistake_class IS NOT NULL AND cluster != ?1 \
             AND repo = COALESCE(?2, repo) GROUP BY mistake_class ORDER BY COUNT(*) DESC, MAX(ts) DESC, mistake_class",
        )?;
        let rows = stmt.query_map(params![except, repo], |row| {
            Ok((row.get(0)?, row.get::<_, i64>(1)? as usize, row.get(2)?))
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Every queued row's class and rationale, oldest first. The duplicate
    /// check compares a new proposal against these.
    /// The stored summaries of the events `ids` name that still exist,
    /// prompt digests left out.
    pub fn event_summaries(&self, ids: &[i64]) -> Result<Vec<String>> {
        let mut stmt = self
            .conn
            .prepare("SELECT summary FROM events WHERE id = ?1")?;
        let mut out = Vec::new();
        for id in ids {
            let summary: Option<String> = stmt.query_row([id], |row| row.get(0)).optional()?;
            if let Some(summary) = summary.filter(|s| !s.starts_with(PROMPT_DIGEST_PREFIX)) {
                out.push(summary);
            }
        }
        Ok(out)
    }

    /// The repositories the events in `ids` that still exist ran in.
    pub fn repos_of(&self, ids: &[i64]) -> Result<BTreeSet<String>> {
        let mut stmt = self.conn.prepare("SELECT repo FROM events WHERE id = ?1")?;
        let mut out = BTreeSet::new();
        for id in ids {
            let repo: Option<Option<String>> = stmt.query_row([id], |row| row.get(0)).optional()?;
            out.extend(repo.flatten());
        }
        Ok(out)
    }

    /// The host and commit of each event in `ids` that still exists.
    pub fn event_origins(&self, ids: &[i64]) -> Result<Vec<(String, Option<String>)>> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT host, git_head FROM events WHERE id = ?1")?;
        let mut out = Vec::new();
        for id in ids {
            let origin = stmt.query_row([id], |row| Ok((row.get(0)?, row.get(1)?)));
            out.extend(origin.optional()?);
        }
        Ok(out)
    }

    pub fn mark_candidates(&self) -> Result<Vec<MarkCandidate>> {
        let mut stmt = self.conn.prepare(
            "SELECT cluster, mistake_class, rationale FROM proposals ORDER BY ts, cluster",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(MarkCandidate {
                cluster: row.get(0)?,
                mistake_class: row.get(1)?,
                rationale: row.get(2)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn set_proposal_state(&self, cluster: &str, state: State) -> Result<()> {
        let changed = self.conn.execute(
            "UPDATE proposals SET state = ?2 WHERE cluster = ?1",
            params![cluster, state.as_str()],
        )?;
        if changed == 0 {
            bail!("no proposal `{cluster}`");
        }
        Ok(())
    }

    /// Points a proposal at its rule directory's new location.
    pub fn set_proposal_dir(&self, cluster: &str, dir: &Path) -> Result<()> {
        let changed = self.conn.execute(
            "UPDATE proposals SET dir = ?2 WHERE cluster = ?1",
            params![cluster, dir.to_string_lossy()],
        )?;
        if changed == 0 {
            bail!("no proposal `{cluster}`");
        }
        Ok(())
    }

    /// Records the proof state a delivery replay left.
    pub fn set_proposal_proof(
        &self,
        cluster: &str,
        proven: bool,
        note: Option<&str>,
    ) -> Result<()> {
        let changed = self.conn.execute(
            "UPDATE proposals SET proven = ?2, note = ?3 WHERE cluster = ?1",
            params![cluster, proven, note],
        )?;
        if changed == 0 {
            bail!("no proposal `{cluster}`");
        }
        Ok(())
    }

    /// Records how often the proposed rule fires on the repo at HEAD.
    pub fn set_proposal_hits(&self, cluster: &str, hits: &HitsRow) -> Result<()> {
        let samples = serde_json::to_string(&hits.samples)?;
        let changed = self.conn.execute(
            "UPDATE proposals SET hits_count = ?2, hits_files = ?3, hits_samples = ?4 WHERE cluster = ?1",
            params![cluster, hits.count, hits.files, samples],
        )?;
        if changed == 0 {
            bail!("no proposal `{cluster}`");
        }
        Ok(())
    }

    /// Records where `proposals deliver` sent the rule.
    pub fn set_proposal_delivery(&self, cluster: &str, delivery: &DeliveryRow) -> Result<()> {
        let changed = self.conn.execute(
            "UPDATE proposals SET target = ?2, commit_sha = ?3, pr_url = ?4 WHERE cluster = ?1",
            params![cluster, delivery.target, delivery.commit, delivery.pr_url],
        )?;
        if changed == 0 {
            bail!("no proposal `{cluster}`");
        }
        Ok(())
    }

    /// Takes the triage lock for `cluster`. A lock older than `stale_ms` is
    /// taken over: its holder crashed or outlived any triage timeout.
    pub fn try_lock_triage(&self, cluster: &str, now: i64, stale_ms: i64) -> Result<bool> {
        let tx = self.conn.unchecked_transaction()?;
        let taken = tx.execute(
            "INSERT OR IGNORE INTO triage_locks (cluster, ts) VALUES (?1, ?2)",
            params![cluster, now],
        )? == 1
            || tx.execute(
                "UPDATE triage_locks SET ts = ?2 WHERE cluster = ?1 AND ts <= ?3",
                params![cluster, now, now - stale_ms],
            )? == 1;
        tx.commit()?;
        Ok(taken)
    }

    pub fn unlock_triage(&self, cluster: &str) -> Result<()> {
        self.conn
            .execute("DELETE FROM triage_locks WHERE cluster = ?1", [cluster])?;
        Ok(())
    }

    pub fn record_triage(
        &self,
        cluster: &str,
        host: Option<&str>,
        ts: i64,
        outcome: TriageOutcome,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT INTO triage_runs (ts, cluster, host, outcome) VALUES (?1, ?2, ?3, ?4)",
            params![ts, cluster, host, outcome.as_str()],
        )?;
        Ok(())
    }

    /// Records that a triage run of `cluster` failed with `error`, or that a
    /// usage limit refused it, on one line
    /// cut to [`TRIAGE_ERROR_MAX_CHARS`]. When the cluster's latest row is the
    /// run's `started` row, the failure rewrites it in place and keeps its `ts`,
    /// so the run gives its budget slot back; otherwise it adds a row.
    pub fn record_triage_failure(
        &self,
        cluster: &str,
        host: Option<&str>,
        ts: i64,
        error: &str,
    ) -> Result<()> {
        let line = error.split_whitespace().collect::<Vec<_>>().join(" ");
        let text: String = line.chars().take(TRIAGE_ERROR_MAX_CHARS).collect();
        let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        let first_limited: Option<i64> = tx.query_row(
            "SELECT MIN(ts) FROM triage_runs WHERE cluster = ?1 AND substr(outcome, 1, ?2) = ?3",
            params![
                cluster,
                TRIAGE_LIMITED_PREFIX.len() as i64,
                TRIAGE_LIMITED_PREFIX
            ],
            |row| row.get(0),
        )?;
        let waiting = first_limited.is_none_or(|first| ts - first <= LIMIT_SPAN_MS);
        let prefix = if waiting && names_usage_limit(&line) {
            TRIAGE_LIMITED_PREFIX
        } else {
            TRIAGE_FAILED_PREFIX
        };
        let outcome = format!("{prefix}{text}");
        let latest: Option<(i64, String)> = tx
            .query_row(
                "SELECT id, outcome FROM triage_runs WHERE cluster = ?1 ORDER BY id DESC LIMIT 1",
                [cluster],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        match latest {
            Some((id, started)) if started == TriageOutcome::Started.as_str() => tx.execute(
                "UPDATE triage_runs SET host = ?2, outcome = ?3 WHERE id = ?1",
                params![id, host, outcome],
            )?,
            _ => tx.execute(
                "INSERT INTO triage_runs (ts, cluster, host, outcome) VALUES (?1, ?2, ?3, ?4)",
                params![ts, cluster, host, outcome],
            )?,
        };
        tx.commit()?;
        Ok(())
    }

    /// Clusters whose latest `triage_runs` row is a failure and that have no
    /// queued proposal, oldest first. Any later run of the cluster drops it.
    pub fn triage_failures(&self) -> Result<Vec<TriageFailure>> {
        let mut stmt = self.conn.prepare(
            "SELECT t.cluster, t.ts, t.host, t.outcome FROM triage_runs t \
             WHERE substr(t.outcome, 1, ?1) = ?2 AND t.id = (\
               SELECT MAX(id) FROM triage_runs WHERE cluster = t.cluster) \
             AND NOT EXISTS (SELECT 1 FROM proposals p WHERE p.cluster = t.cluster) \
             ORDER BY t.ts, t.id",
        )?;
        let prefix = TRIAGE_FAILED_PREFIX.len();
        let rows = stmt.query_map(params![prefix as i64, TRIAGE_FAILED_PREFIX], |row| {
            let outcome: String = row.get(3)?;
            Ok(TriageFailure {
                cluster: row.get(0)?,
                ts: row.get(1)?,
                host: row.get(2)?,
                error: outcome[prefix..].to_string(),
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// The background runs that failed or met a usage limit, newest first. A
    /// cluster with a later run or a proposal is out, and so is every failure before a run of
    /// the same host that gave a proposal. Empty for a store from before runs were recorded.
    pub fn failed_triage_runs(&self) -> Result<Vec<TriageFailure>> {
        if self.triage_outcomes()?.is_empty() {
            return Ok(Vec::new());
        }
        let mut stmt = self.conn.prepare(
            "SELECT t.cluster, t.ts, t.host, t.outcome FROM triage_runs t \
             WHERE (instr(t.outcome, ?1) = 1 OR instr(t.outcome, ?2) = 1) \
             AND NOT EXISTS (SELECT 1 FROM proposals p WHERE p.cluster = t.cluster) \
             AND NOT EXISTS (SELECT 1 FROM triage_runs l WHERE l.id > t.id \
               AND instr(l.outcome, 'skipped') <> 1 \
               AND (l.cluster = t.cluster OR (l.host IS t.host AND EXISTS (\
                 SELECT 1 FROM proposals p WHERE p.cluster = l.cluster)))) \
             ORDER BY t.ts DESC, t.id DESC",
        )?;
        let args = params![TRIAGE_FAILED_PREFIX, TRIAGE_LIMITED_PREFIX];
        let rows = stmt.query_map(args, |row| {
            let outcome: String = row.get(3)?;
            let error = outcome
                .strip_prefix(TRIAGE_FAILED_PREFIX)
                .or_else(|| outcome.strip_prefix(TRIAGE_LIMITED_PREFIX));
            Ok(TriageFailure {
                cluster: row.get(0)?,
                ts: row.get(1)?,
                host: row.get(2)?,
                error: error.unwrap_or(&outcome).to_owned(),
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Records a `Started` run for `cluster` when fewer than `max` runs started at
    /// or after `since` (ms), counting and inserting in one IMMEDIATE transaction
    /// so concurrent captures cannot overspend. Returns the row id, or `None`
    /// when the budget is spent or the cluster's latest run is already `started`.
    pub fn claim_triage_run(
        &self,
        cluster: &str,
        host: Option<&str>,
        ts: i64,
        since: i64,
        max: u32,
    ) -> Result<Option<i64>> {
        let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        let spent = triage_spent(&tx, since)?;
        if !within_budget(spent, max) || latest_run_started(&tx, cluster)? {
            return Ok(None);
        }
        tx.execute(
            "INSERT INTO triage_runs (ts, cluster, host, outcome) VALUES (?1, ?2, ?3, ?4)",
            params![ts, cluster, host, TriageOutcome::Started.as_str()],
        )?;
        let id = tx.last_insert_rowid();
        tx.commit()?;
        Ok(Some(id))
    }

    /// Rewrites the outcome of the `triage_runs` row `id`.
    pub fn set_triage_outcome(&self, id: i64, outcome: TriageOutcome) -> Result<()> {
        self.conn.execute(
            "UPDATE triage_runs SET outcome = ?2 WHERE id = ?1",
            params![id, outcome.as_str()],
        )?;
        Ok(())
    }

    /// Budget spent at or after `since` (ms): `started` rows, plus failed rows
    /// past the first [`TRIAGE_FREE_FAILURES`]. Skipped rows do not count.
    pub fn triage_runs_since(&self, since: i64) -> Result<i64> {
        triage_spent(&self.conn, since)
    }

    /// The repo an event was captured in, or `None` for an unknown id or an
    /// event captured outside a repo.
    pub fn event_repo(&self, id: i64) -> Result<Option<String>> {
        let repo = self
            .conn
            .query_row(
                "SELECT repo FROM events WHERE id = ?1",
                params![id],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()?;
        Ok(repo.flatten())
    }

    /// Every `triage_runs` row as (cluster, ts, outcome), oldest first. Empty for
    /// a store from before runs were recorded, which a read-only open can meet.
    pub fn triage_outcomes(&self) -> Result<Vec<(String, i64, String)>> {
        let recorded: bool = self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE name = 'triage_runs')",
            [],
            |row| row.get(0),
        )?;
        if !recorded {
            return Ok(Vec::new());
        }
        let mut stmt = self
            .conn
            .prepare("SELECT cluster, ts, outcome FROM triage_runs ORDER BY id")?;
        let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Whether `cluster`'s latest `triage_runs` row is `started`.
    pub fn triage_started(&self, cluster: &str) -> Result<bool> {
        latest_run_started(&self.conn, cluster)
    }

    /// Runs charged or refunded at or after `since` (ms), per cluster. Skips
    /// started nothing, so they do not count.
    pub fn triage_attempts(&self, since: i64) -> Result<Vec<(String, i64)>> {
        let mut stmt = self.conn.prepare(
            "SELECT cluster, COUNT(*) FROM triage_runs \
             WHERE ts >= ?1 AND substr(outcome, 1, 8) != 'skipped:' GROUP BY cluster",
        )?;
        let rows = stmt.query_map([since], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Hosts out of usage: the latest `limited: ` run of each host that has
    /// replied to no later run, with a queued answer or an ordinary error.
    pub fn usage_limits(&self) -> Result<Vec<TriageFailure>> {
        let mut stmt = self.conn.prepare(
            "SELECT t.cluster, t.ts, t.host, t.outcome FROM triage_runs t \
             WHERE t.id IN (SELECT MAX(id) FROM triage_runs \
               WHERE substr(outcome, 1, ?1) = ?2 GROUP BY host) \
             AND NOT EXISTS (SELECT 1 FROM triage_runs r \
               JOIN proposals p ON p.cluster = r.cluster AND p.ts >= r.ts \
               WHERE r.host IS t.host AND r.id > t.id AND r.outcome = ?3)",
        )?;
        let prefix = TRIAGE_LIMITED_PREFIX.len();
        let rows = stmt.query_map(
            params![
                prefix as i64,
                TRIAGE_LIMITED_PREFIX,
                TriageOutcome::Started.as_str()
            ],
            |row| {
                let outcome: String = row.get(3)?;
                Ok(TriageFailure {
                    cluster: row.get(0)?,
                    ts: row.get(1)?,
                    host: row.get(2)?,
                    error: outcome[prefix..].to_string(),
                })
            },
        )?;
        let mut limits = Vec::new();
        for limit in rows {
            let limit = limit?;
            if !self.replied_since(&limit)? {
                limits.push(limit);
            }
        }
        Ok(limits)
    }

    /// Whether a later run on the limited host failed with a reply that names no limit.
    fn replied_since(&self, limit: &TriageFailure) -> Result<bool> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT outcome FROM triage_runs WHERE host IS ?1 AND substr(outcome, 1, ?3) = ?4 \
             AND id > (SELECT MAX(id) FROM triage_runs WHERE host IS ?1 \
               AND cluster = ?2 AND substr(outcome, 1, ?5) = ?6)",
        )?;
        let failed = stmt.query_map(
            params![
                limit.host,
                limit.cluster,
                TRIAGE_FAILED_PREFIX.len() as i64,
                TRIAGE_FAILED_PREFIX,
                TRIAGE_LIMITED_PREFIX.len() as i64,
                TRIAGE_LIMITED_PREFIX,
            ],
            |row| row.get::<_, String>(0),
        )?;
        for outcome in failed {
            let outcome = outcome?;
            if HOST_REPLIED.iter().any(|part| outcome.contains(part))
                && !names_usage_limit(&outcome)
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Marks each (cluster, host) as no correction; its events stay.
    pub fn record_not_corrections(&self, clusters: &[(&str, &str)], ts: i64) -> Result<()> {
        if clusters.is_empty() {
            return Ok(());
        }
        let tx = self.conn.unchecked_transaction()?;
        for (cluster, host) in clusters {
            self.record_triage(cluster, Some(host), ts, TriageOutcome::SkippedNotCorrection)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Whether the store holds nothing of the event's session from before it.
    pub fn opens_session(&self, event: &StoredEvent) -> Result<bool> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT NOT EXISTS (SELECT 1 FROM events \
             WHERE host = ?1 AND session_id = ?2 AND (ts, id) < (?3, ?4))",
        )?;
        let args = params![event.host, event.session_id, event.ts, event.id];
        Ok(stmt.query_row(args, |row| row.get(0))?)
    }

    /// Whether `host` is out of usage and a run in the last `LIMIT_PROBE_MS`
    /// already checked.
    pub fn usage_paused(&self, host: &str, now: i64) -> Result<bool> {
        if !self
            .usage_limits()?
            .iter()
            .any(|limit| limit.host.as_deref() == Some(host))
        {
            return Ok(false);
        }
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM triage_runs \
             WHERE host = ?1 AND ts > ?2 AND substr(outcome, 1, 8) != 'skipped:')",
            params![host, now - LIMIT_PROBE_MS],
            |row| row.get(0),
        )?)
    }

    /// Records that `path` is a linked worktree of the checkout at `main`.
    pub fn remember_worktree(&self, path: &str, main: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO worktrees (path, main) VALUES (?1, ?2) \
             ON CONFLICT (path) DO UPDATE SET main = excluded.main WHERE main != excluded.main",
            params![path, main],
        )?;
        Ok(())
    }

    /// Main checkout of each remembered worktree, by the worktree's path.
    pub fn worktrees(&self) -> Result<HashMap<String, String>> {
        let mut stmt = self.conn.prepare("SELECT path, main FROM worktrees")?;
        let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Clusters waiting for another try, oldest first: the latest `triage_runs`
    /// row is a skip, a usage limit, or a failure from before claude's error
    /// text was kept. Any later run of the cluster drops it from this list.
    pub fn budget_skipped(&self) -> Result<Vec<TriageRun>> {
        let mut stmt = self.conn.prepare(
            "SELECT t.cluster, t.ts, t.host, l.limited, t.outcome = ?6 FROM triage_runs t \
             JOIN (SELECT cluster, MAX(id) AS latest, \
                 SUM(substr(outcome, 1, ?4) = ?5) AS limited \
               FROM triage_runs GROUP BY cluster) l ON l.latest = t.id \
             WHERE t.outcome IN (?1, ?2, ?3, ?6) OR substr(t.outcome, 1, ?4) = ?5 \
             ORDER BY t.ts, t.id",
        )?;
        let rows = stmt.query_map(
            params![
                TriageOutcome::SkippedBudget.as_str(),
                TriageOutcome::SkippedLimit.as_str(),
                UNEXPLAINED_FAILURE,
                TRIAGE_LIMITED_PREFIX.len() as i64,
                TRIAGE_LIMITED_PREFIX,
                TriageOutcome::SkippedNotCorrection.as_str(),
            ],
            |row| {
                Ok(TriageRun {
                    cluster: row.get(0)?,
                    ts: row.get(1)?,
                    host: row.get(2)?,
                    limited: row.get(3)?,
                    not_correction: row.get(4)?,
                })
            },
        )?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    fn query_decisions(
        &self,
        filter: &str,
        args: &[&dyn rusqlite::ToSql],
    ) -> Result<Vec<Decision>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {DECISION_COLUMNS} FROM decisions {filter} ORDER BY cluster"
        ))?;
        let rows = stmt.query_map(args, |row| {
            Ok((
                row.get::<_, String>(2)?,
                Decision {
                    cluster: row.get(0)?,
                    ts: row.get(1)?,
                    outcome: Outcome::Accepted,
                    rule: row.get(3)?,
                    reason: row.get(4)?,
                    occurrences: row.get(5)?,
                    sessions: row.get(6)?,
                    first_seen: row.get(7)?,
                    last_seen: row.get(8)?,
                    class: row.get(9)?,
                    source: row.get(10)?,
                    tool: row.get(11)?,
                    pattern: row.get(12)?,
                },
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (outcome, mut decision) = row?;
            decision.outcome = Outcome::parse(&outcome).with_context(|| {
                format!(
                    "decision `{}` has unknown outcome `{outcome}`",
                    decision.cluster
                )
            })?;
            out.push(decision);
        }
        Ok(out)
    }

    fn query_proposals(
        &self,
        filter: &str,
        args: &[&dyn rusqlite::ToSql],
    ) -> Result<Vec<ProposalRow>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {PROPOSAL_COLUMNS}, target, commit_sha, pr_url, hits_count, hits_files, hits_samples FROM proposals {filter} ORDER BY ts, cluster"
        ))?;
        let rows = stmt.query_map(args, |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, Option<String>>(5)?,
                row.get::<_, Option<String>>(6)?,
                row.get::<_, bool>(7)?,
                row.get::<_, Option<String>>(8)?,
                row.get::<_, String>(9)?,
                row.get::<_, Option<String>>(10)?,
                row.get::<_, String>(11)?,
                row.get::<_, Option<String>>(12)?,
                row.get::<_, Option<String>>(13)?,
                row.get::<_, Option<String>>(14)?,
                row.get::<_, Option<i64>>(15)?,
                row.get::<_, Option<i64>>(16)?,
                row.get::<_, Option<String>>(17)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (
                cluster,
                ts,
                repo,
                kind,
                state,
                rule,
                dir,
                proven,
                note,
                verdict,
                rationale,
                occ,
                target,
                commit,
                pr_url,
                hits_count,
                hits_files,
                hits_samples,
            ) = row?;
            let hits = match (hits_count, hits_samples) {
                (Some(count), Some(samples)) => Some(HitsRow {
                    count,
                    files: hits_files.unwrap_or(0),
                    samples: serde_json::from_str(&samples)
                        .with_context(|| format!("proposal `{cluster}` has unreadable hits"))?,
                }),
                _ => None,
            };
            out.push(ProposalRow {
                kind: Kind::parse(&kind)
                    .with_context(|| format!("proposal `{cluster}` has unknown kind `{kind}`"))?,
                state: State::parse(&state)
                    .with_context(|| format!("proposal `{cluster}` has unknown state `{state}`"))?,
                occurrences: serde_json::from_str(&occ)
                    .with_context(|| format!("proposal `{cluster}` has unreadable occurrences"))?,
                hits,
                cluster,
                ts,
                repo,
                rule,
                dir: dir.map(PathBuf::from),
                proven,
                note,
                verdict,
                rationale,
                target,
                commit,
                pr_url,
            });
        }
        Ok(out)
    }
}

/// The store at `path` as doctor sees it, read without migrating.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Probe {
    Missing,
    Current,
    /// An older schema; the next capture migrates it.
    Older(i64),
    /// A schema this build does not know: a newer oncebitten wrote it.
    Newer(i64),
}

/// Opens the store read-only and reads its schema version. Never creates or
/// migrates it.
pub fn probe(path: &Path) -> Result<Probe> {
    if !path.exists() {
        return Ok(Probe::Missing);
    }
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .with_context(|| format!("cannot open {}", path.display()))?;
    conn.busy_timeout(BUSY_TIMEOUT)?;
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .with_context(|| format!("cannot read {}", path.display()))?;
    Ok(match version {
        SCHEMA_VERSION => Probe::Current,
        older if older < SCHEMA_VERSION => Probe::Older(older),
        newer => Probe::Newer(newer),
    })
}

/// The start of the calendar day holding `now_ms`, in `zone`, as unix ms.
pub fn day_start_ms(now_ms: i64, zone: &TimeZone) -> Result<i64> {
    let now = Timestamp::from_millisecond(now_ms).context("timestamp out of range")?;
    let date = now.to_zoned(zone.clone()).date();
    let midnight = date.at(0, 0, 0, 0).to_zoned(zone.clone())?;
    Ok(midnight.timestamp().as_millisecond())
}

/// The budget `triage_runs_since` reports, on `conn` so a claim counts inside
/// its own transaction.
fn triage_spent(conn: &Connection, since: i64) -> Result<i64> {
    Ok(conn.query_row(
        "SELECT COALESCE(SUM(outcome = ?1), 0) \
           + MAX(0, COALESCE(SUM(substr(outcome, 1, ?3) = ?4), 0) - ?5) \
         FROM triage_runs WHERE ts >= ?2",
        params![
            TriageOutcome::Started.as_str(),
            since,
            TRIAGE_FAILED_PREFIX.len() as i64,
            TRIAGE_FAILED_PREFIX,
            TRIAGE_FREE_FAILURES,
        ],
        |row| row.get(0),
    )?)
}

fn latest_run_started(conn: &Connection, cluster: &str) -> Result<bool> {
    let latest: Option<String> = conn
        .query_row(
            "SELECT outcome FROM triage_runs WHERE cluster = ?1 ORDER BY id DESC LIMIT 1",
            [cluster],
            |row| row.get(0),
        )
        .optional()?;
    Ok(latest.as_deref() == Some(TriageOutcome::Started.as_str()))
}

/// Whether a failed run's error is claude saying the account is out of usage.
fn names_usage_limit(error: &str) -> bool {
    error
        .split_once(&format!("{CLAUDE_ERROR}: "))
        .is_some_and(|(_, text)| {
            let text = text.to_lowercase();
            USAGE_LIMIT_PHRASES.iter().any(|p| text.contains(p))
        })
}

/// Whether `spent` triage runs leave room under the daily `max`.
pub fn within_budget(spent: i64, max: u32) -> bool {
    spent < i64::from(max)
}

/// `day_start_ms` in the system's local zone.
pub fn local_day_start_ms(now_ms: i64) -> Result<i64> {
    day_start_ms(now_ms, &TimeZone::system())
}

pub fn events_db_path_for(vars: &BTreeMap<String, String>, platform: Platform) -> Result<PathBuf> {
    let base = match vars
        .get("XDG_DATA_HOME")
        .filter(|dir| platform.is_absolute(dir))
    {
        Some(dir) => PathBuf::from(dir),
        None => match platform {
            Platform::Windows => windows_app_dir(vars, "LOCALAPPDATA", "Local").context(
                "none of XDG_DATA_HOME, LOCALAPPDATA or a home directory is an absolute path",
            )?,
            Platform::Unix => home_dir(vars, platform)
                .context("neither XDG_DATA_HOME nor HOME is an absolute path")?
                .join(".local")
                .join("share"),
        },
    };
    Ok(base.join(APP_DIR).join(DB_FILE))
}

pub fn events_db_path() -> Result<PathBuf> {
    let vars = [
        "XDG_DATA_HOME",
        "HOME",
        "LOCALAPPDATA",
        "USERPROFILE",
        "HOMEDRIVE",
        "HOMEPATH",
    ]
    .into_iter()
    .filter_map(|key| {
        std::env::var(key)
            .ok()
            .map(|value| (key.to_string(), value))
    })
    .collect();
    events_db_path_for(&vars, Platform::current())
}

/// `repo` in one comparable form: canonical when the path exists, which
/// resolves symlinks such as macOS `/var` -> `/private/var`, and without the
/// Windows verbatim `\\?\` prefix either way.
fn normalised_repo(repo: &str) -> PathBuf {
    let path = Path::new(repo);
    match dunce::canonicalize(path) {
        Ok(canonical) => canonical,
        Err(_) => PathBuf::from(strip_verbatim(repo)),
    }
}

/// Inserts `row` unless its cluster is queued; the number of rows inserted.
fn insert_proposal_row(conn: &Connection, row: &ProposalRow) -> Result<usize> {
    Ok(conn.execute(
        &format!(
            "INSERT OR IGNORE INTO proposals ({PROPOSAL_COLUMNS}, hits_count, hits_files, hits_samples) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)"
        ),
        params![
            row.cluster,
            row.ts,
            row.repo,
            row.kind.as_str(),
            row.state.as_str(),
            row.rule,
            row.dir
                .as_ref()
                .map(|dir| dir.to_string_lossy().into_owned()),
            row.proven,
            row.note,
            row.verdict,
            row.rationale,
            serde_json::to_string(&row.occurrences)?,
            row.hits.as_ref().map(|hits| hits.count),
            row.hits.as_ref().map(|hits| hits.files),
            row.hits
                .as_ref()
                .map(|hits| serde_json::to_string(&hits.samples))
                .transpose()?,
        ],
    )?)
}

/// Drops a Windows verbatim prefix: `\\?\UNC\server` -> `\\server` and
/// `\\?\C:\dir` -> `C:\dir`.
fn strip_verbatim(repo: &str) -> String {
    if let Some(rest) = repo.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else {
        repo.strip_prefix(r"\\?\").unwrap_or(repo).to_owned()
    }
}

/// The store at `path` and the WAL files SQLite keeps beside it.
#[cfg(unix)]
fn store_files(path: &Path) -> [PathBuf; 3] {
    ["", "-wal", "-shm"].map(|suffix| {
        let mut name = path.as_os_str().to_owned();
        name.push(suffix);
        PathBuf::from(name)
    })
}

/// Creates the store readable by its owner alone and tightens an existing one.
/// SQLite gives new WAL files the store's mode. Best effort: a filesystem
/// without modes must not stop capture, and `doctor` names a store left open.
#[cfg(unix)]
fn make_private(path: &Path) {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    // `create_new` never opens an existing store: closing it would drop SQLite's locks.
    let _ = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(PRIVATE_MODE)
        .open(path);
    if readable_by_others(path) {
        for file in store_files(path) {
            let _ = fs::set_permissions(file, fs::Permissions::from_mode(PRIVATE_MODE));
        }
    }
}

#[cfg(not(unix))]
fn make_private(_: &Path) {}

/// Whether the mode of the store or a WAL file lets another account in. Always
/// false on Windows, where the user profile's access list guards the store.
#[cfg(unix)]
pub fn readable_by_others(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    store_files(path)
        .iter()
        .filter_map(|file| fs::metadata(file).ok())
        .any(|meta| meta.is_file() && meta.permissions().mode() & 0o077 != 0)
}

#[cfg(not(unix))]
pub fn readable_by_others(_: &Path) -> bool {
    false
}

fn stored_event(row: &rusqlite::Row, start: usize) -> rusqlite::Result<StoredEvent> {
    Ok(StoredEvent {
        id: row.get(start)?,
        ts: row.get(start + 1)?,
        host: row.get(start + 2)?,
        session_id: row.get(start + 3)?,
        repo: row.get(start + 4)?,
        kind: row.get(start + 5)?,
        tool: row.get(start + 6)?,
        summary: row.get(start + 7)?,
        git_head: row.get(start + 8)?,
    })
}

/// Adds `events.git_head` to schema 1 to 3 databases. Skips the `ALTER` when
/// the column exists, so a retried migration does not fail.
fn add_git_head_column(conn: &Connection) -> Result<()> {
    let mut stmt = conn.prepare("PRAGMA table_info(events)")?;
    let columns: Vec<String> = stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<rusqlite::Result<_>>()?;
    if !columns.iter().any(|name| name == "git_head") {
        conn.execute_batch("ALTER TABLE events ADD COLUMN git_head TEXT")?;
    }
    Ok(())
}

/// Adds each of `TEXT_COLUMNS` to databases made before it existed. The schema
/// version stays, so an older oncebitten still opens the store.
fn add_text_columns(conn: &Connection) -> Result<()> {
    let mut stmt = conn.prepare("PRAGMA table_info(events)")?;
    let columns: Vec<String> = stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<rusqlite::Result<_>>()?;
    for name in TEXT_COLUMNS {
        if !columns.iter().any(|column| column == name) {
            conn.execute_batch(&format!("ALTER TABLE events ADD COLUMN {name} TEXT"))?;
        }
    }
    Ok(())
}

/// The last `ERROR_OUTPUT_LINES` lines of `text`, at most `ERROR_OUTPUT_BYTES`.
fn last_lines(text: &str) -> String {
    let lines: Vec<&str> = text.trim_end().lines().collect();
    let kept = lines[lines.len().saturating_sub(ERROR_OUTPUT_LINES)..].join("\n");
    let mut start = kept.len().saturating_sub(ERROR_OUTPUT_BYTES);
    while !kept.is_char_boundary(start) {
        start += 1;
    }
    kept[start..].to_string()
}

fn add_mark_columns(conn: &Connection) -> Result<()> {
    let mut stmt = conn.prepare("PRAGMA table_info(proposals)")?;
    let columns: Vec<String> = stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<rusqlite::Result<_>>()?;
    for name in MARK_COLUMNS {
        if !columns.iter().any(|column| column == name) {
            conn.execute_batch(&format!("ALTER TABLE proposals ADD COLUMN {name} TEXT"))?;
        }
    }
    Ok(())
}

fn add_delivery_columns(conn: &Connection) -> Result<()> {
    let mut stmt = conn.prepare("PRAGMA table_info(proposals)")?;
    let columns: Vec<String> = stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<rusqlite::Result<_>>()?;
    for name in DELIVERY_COLUMNS {
        if !columns.iter().any(|column| column == name) {
            conn.execute_batch(&format!("ALTER TABLE proposals ADD COLUMN {name} TEXT"))?;
        }
    }
    Ok(())
}

fn add_hits_columns(conn: &Connection) -> Result<()> {
    let mut stmt = conn.prepare("PRAGMA table_info(proposals)")?;
    let columns: Vec<String> = stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<rusqlite::Result<_>>()?;
    for (name, kind) in HITS_COLUMNS {
        if !columns.iter().any(|column| column == name) {
            conn.execute_batch(&format!("ALTER TABLE proposals ADD COLUMN {name} {kind}"))?;
        }
    }
    Ok(())
}

fn migrate(conn: &Connection) -> Result<()> {
    let version: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    match version {
        0 => {
            conn.execute_batch(SCHEMA)?;
            conn.execute_batch(REJECTIONS)?;
            conn.execute_batch(ASKS_TO_LEARN)?;
            conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
            Ok(())
        }
        1 => {
            redact_prompts(conn)?;
            purge_freed_pages(conn)?;
            conn.execute_batch(REJECTIONS)?;
            add_git_head_column(conn)?;
            // Set last: if the purge fails, the next open redoes both steps,
            // and `redact_prompts` skips rows it already digested.
            conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
            Ok(())
        }
        2 => {
            conn.execute_batch(REJECTIONS)?;
            add_git_head_column(conn)?;
            conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
            Ok(())
        }
        3 => {
            add_git_head_column(conn)?;
            conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
            Ok(())
        }
        SCHEMA_VERSION => Ok(()),
        other => bail!(
            "events database schema version {other} is newer than supported version {SCHEMA_VERSION}"
        ),
    }
}

/// A prompt with a `user-correction` signal keeps its text, cut to
/// `TEXT_LIMIT`, because triage drafts the rule from what the user said.
/// Any other prompt keeps only a SHA-256 digest. Tool summaries keep their
/// command or path, cut to `SUMMARY_LIMIT`. Kept text loses known secrets first.
pub(crate) fn stored_summary(event: &NewEvent, signals: &[Signal]) -> String {
    let correction = signals.iter().any(|s| s.kind == USER_CORRECTION);
    if event.kind == KIND_PROMPT && !correction {
        prompt_digest(&event.summary)
    } else {
        let limit = match event.kind.as_str() {
            KIND_PROMPT => TEXT_LIMIT,
            _ => SUMMARY_LIMIT,
        };
        truncate_chars(&redact(&event.summary), limit)
    }
}

fn prompt_digest(prompt: &str) -> String {
    format!("{PROMPT_DIGEST_PREFIX}{}", hex_sha256(prompt.as_bytes()))
}

pub(crate) fn hex_sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Schema 1 stored prompt text in `events.summary` and in the detail of
/// `user-correction` signals. This replaces both: the summary becomes a digest,
/// and the detail becomes the lexicon phrases the default list matches.
fn redact_prompts(conn: &Connection) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    let prompts: Vec<(i64, String)> = {
        let mut stmt = tx.prepare("SELECT id, summary FROM events WHERE kind = ?1")?;
        let rows = stmt.query_map([KIND_PROMPT], |row| Ok((row.get(0)?, row.get(1)?)))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    for (id, prompt) in prompts {
        if prompt.starts_with(PROMPT_DIGEST_PREFIX) {
            continue;
        }
        let phrases = signal::matched_phrases(&prompt, DEFAULT_CORRECTION_LEXICON);
        tx.execute(
            "UPDATE events SET summary = ?1 WHERE id = ?2",
            params![prompt_digest(&prompt), id],
        )?;
        tx.execute(
            "UPDATE signals SET detail = ?1 WHERE event_id = ?2 AND kind = ?3",
            params![phrases.join(", "), id, USER_CORRECTION],
        )?;
    }
    tx.commit()?;
    Ok(())
}

/// After `redact_prompts`, the old prompt text still sits in SQLite's freed
/// pages and in the WAL. VACUUM rewrites the file without them, and the
/// TRUNCATE checkpoint empties the WAL.
fn purge_freed_pages(conn: &Connection) -> Result<()> {
    conn.execute_batch("VACUUM")
        .context("cannot VACUUM the events database after redacting prompts")?;
    conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| {
        row.get::<_, i64>(0)
    })
    .context("cannot checkpoint the events database WAL")
    .and_then(|busy| match busy {
        0 => Ok(()),
        _ => bail!("cannot truncate the events database WAL: another connection holds it"),
    })
}

/// The dedupe key, stored in `events.payload_hash` under a UNIQUE constraint.
///
/// - A host tool-use id keys the event by (host, session, kind, tool use id).
///   A redelivered hook carries the same id, whatever its capture time.
/// - Otherwise the key hashes the whole event: ts, host, session, repo, kind,
///   tool and summary. Two prompts or commands at different times differ by ts.
///
/// `git_head` is not part of either key.
fn dedupe_key(event: &NewEvent, tool_use_id: Option<&str>) -> String {
    match tool_use_id {
        Some(id) => {
            let canonical = serde_json::json!({
                "host": event.host,
                "session_id": event.session_id,
                "kind": event.kind,
                "tool_use_id": id,
            })
            .to_string();
            format!("tool-use:{}", hex_sha256(canonical.as_bytes()))
        }
        None => payload_hash(event),
    }
}

/// Matches both forms `stored_summary` writes: the first delivery of a session's
/// first prompt is no correction, but its redelivery follows a stored prompt.
fn held_prompt(conn: &Connection, event: &NewEvent, window_ms: i64) -> Result<Option<i64>> {
    Ok(conn
        .query_row(
            "SELECT id FROM events \
             WHERE host = ?1 AND session_id = ?2 AND kind = ?3 AND summary IN (?4, ?5) \
             AND ts BETWEEN ?6 - ?7 AND ?6 + ?7 ORDER BY abs(ts - ?6) LIMIT 1",
            params![
                event.host,
                event.session_id,
                event.kind,
                prompt_digest(&event.summary),
                truncate_chars(&redact(&event.summary), TEXT_LIMIT),
                event.ts,
                window_ms
            ],
            |row| row.get(0),
        )
        .optional()?)
}

/// Inserts `event` and its signals; `None` for one the store holds under the same key.
fn insert_event(
    conn: &Connection,
    event: &NewEvent,
    signals: &[Signal],
    capture: &Capture,
) -> Result<Option<i64>> {
    let event = NewEvent {
        summary: stored_summary(event, signals),
        ..event.clone()
    };
    let inserted = conn.execute(
        "INSERT OR IGNORE INTO events \
         (ts, host, session_id, repo, kind, tool, summary, payload_hash, git_head) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            event.ts,
            event.host,
            event.session_id,
            event.repo,
            event.kind,
            event.tool,
            event.summary,
            dedupe_key(&event, capture.tool_use_id.as_deref()),
            capture.git_head
        ],
    )?;
    if inserted == 0 {
        return Ok(None);
    }
    let id = conn.last_insert_rowid();
    for signal in signals {
        conn.execute(
            "INSERT INTO signals (event_id, ts, host, session_id, kind, detail) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                id,
                event.ts,
                event.host,
                event.session_id,
                signal.kind,
                redact(&signal.detail)
            ],
        )?;
    }
    Ok(Some(id))
}

fn payload_hash(event: &NewEvent) -> String {
    let canonical = serde_json::json!({
        "ts": event.ts,
        "host": event.host,
        "session_id": event.session_id,
        "repo": event.repo,
        "kind": event.kind,
        "tool": event.tool,
        "summary": event.summary,
    })
    .to_string();
    hex_sha256(canonical.as_bytes())
}

fn truncate_chars(text: &str, limit: usize) -> String {
    text.chars().take(limit).collect()
}
