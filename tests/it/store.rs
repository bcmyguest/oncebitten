use std::collections::BTreeMap;
use std::path::PathBuf;

use oncebitten::config::Platform;
use oncebitten::signal::{Signal, KIND_PROMPT, USER_CORRECTION};
use oncebitten::store::{events_db_path_for, Capture, NewEvent, Store, SUMMARY_LIMIT};
use tempfile::TempDir;

fn vars(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

fn event(session: &str, summary: &str, ts: i64) -> NewEvent {
    NewEvent {
        ts,
        host: "claude".into(),
        session_id: session.into(),
        repo: Some("/repo".into()),
        kind: "tool-error".into(),
        tool: Some("Bash".into()),
        summary: summary.into(),
    }
}

fn prompt(session: &str, summary: &str, ts: i64) -> NewEvent {
    NewEvent {
        kind: KIND_PROMPT.into(),
        tool: None,
        ..event(session, summary, ts)
    }
}

fn correction() -> Vec<Signal> {
    vec![Signal {
        kind: USER_CORRECTION,
        detail: "no,".into(),
    }]
}

#[test]
fn xdg_data_home_wins_when_absolute() {
    let path = events_db_path_for(
        &vars(&[("XDG_DATA_HOME", "/data"), ("HOME", "/home/u")]),
        Platform::Unix,
    )
    .unwrap();
    assert_eq!(path, PathBuf::from("/data/oncebitten/events.db"));
}

#[test]
fn relative_xdg_data_home_falls_back_to_local_share() {
    let path = events_db_path_for(
        &vars(&[("XDG_DATA_HOME", "relative"), ("HOME", "/home/u")]),
        Platform::Unix,
    )
    .unwrap();
    assert_eq!(
        path,
        PathBuf::from("/home/u/.local/share/oncebitten/events.db")
    );
}

#[test]
fn unix_without_absolute_home_is_an_error() {
    assert!(events_db_path_for(&vars(&[("HOME", "relative")]), Platform::Unix).is_err());
    assert!(events_db_path_for(&vars(&[]), Platform::Unix).is_err());
}

#[test]
fn windows_uses_local_appdata_and_ignores_home() {
    let path = events_db_path_for(
        &vars(&[
            ("LOCALAPPDATA", r"C:\Users\u\AppData\Local"),
            ("HOME", "/h"),
        ]),
        Platform::Windows,
    )
    .unwrap();
    assert_eq!(
        path,
        PathBuf::from(r"C:\Users\u\AppData\Local")
            .join("oncebitten")
            .join("events.db")
    );
}

#[test]
fn windows_without_absolute_local_appdata_is_an_error() {
    assert!(events_db_path_for(&vars(&[("LOCALAPPDATA", "rel")]), Platform::Windows).is_err());
}

fn raw(path: &std::path::Path) -> rusqlite::Connection {
    rusqlite::Connection::open(path).unwrap()
}

#[test]
fn open_creates_schema_and_wal_mode() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("nested").join("events.db");
    let _store = Store::open(&path).unwrap();
    let conn = raw(&path);
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    let mode: String = conn
        .query_row("PRAGMA journal_mode", [], |r| r.get(0))
        .unwrap();
    assert_eq!(version, 4);
    assert_eq!(mode, "wal");
}

#[test]
fn record_then_history_returns_the_event() {
    let store = Store::open_in_memory().unwrap();
    let id = store.record(&event("s1", "cargo test", 1), &[]).unwrap();
    assert!(id.is_some());
    let history = store.session_history("claude", "s1", 10).unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].summary, "cargo test");
    assert_eq!(history[0].repo.as_deref(), Some("/repo"));
}

#[test]
fn identical_event_is_deduplicated() {
    let store = Store::open_in_memory().unwrap();
    assert!(store.record(&event("s1", "x", 1), &[]).unwrap().is_some());
    assert!(store.record(&event("s1", "x", 1), &[]).unwrap().is_none());
    assert_eq!(store.session_history("claude", "s1", 10).unwrap().len(), 1);
}

#[test]
fn same_command_at_a_later_time_is_kept() {
    let store = Store::open_in_memory().unwrap();
    store.record(&event("s1", "x", 1), &[]).unwrap();
    assert!(store.record(&event("s1", "x", 2), &[]).unwrap().is_some());
    assert_eq!(store.session_history("claude", "s1", 10).unwrap().len(), 2);
}

#[test]
fn duplicate_event_does_not_store_its_signals() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("events.db");
    let store = Store::open(&path).unwrap();
    let signal = Signal {
        kind: "tool-failure",
        detail: "boom".into(),
    };
    store
        .record(&event("s1", "x", 1), std::slice::from_ref(&signal))
        .unwrap();
    store
        .record(&event("s1", "x", 1), std::slice::from_ref(&signal))
        .unwrap();
    let count: i64 = raw(&path)
        .query_row("SELECT COUNT(*) FROM signals", [], |r| r.get(0))
        .unwrap();
    assert_eq!(count, 1);
}

#[test]
fn prompt_from_two_hook_scopes_is_stored_once() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("events.db");
    let store = Store::open(&path).unwrap();
    let signals = correction();
    assert!(store
        .record(&prompt("s1", "No, stop", 1), &signals)
        .unwrap()
        .is_some());
    assert!(store
        .record(&prompt("s1", "No, stop", 2), &signals)
        .unwrap()
        .is_none());
    assert_eq!(store.session_history("claude", "s1", 10).unwrap().len(), 1);
    let count: i64 = raw(&path)
        .query_row("SELECT COUNT(*) FROM signals", [], |r| r.get(0))
        .unwrap();
    assert_eq!(count, 1);
}

#[test]
fn prompt_repeated_after_the_window_is_kept() {
    let store = Store::open_in_memory().unwrap();
    let signals = correction();
    store
        .record(&prompt("s1", "No, stop", 1), &signals)
        .unwrap();
    assert!(store
        .record(&prompt("s1", "No, stop", 2002), &signals)
        .unwrap()
        .is_some());
    assert_eq!(store.session_history("claude", "s1", 10).unwrap().len(), 2);
}

#[test]
fn same_prompt_in_another_session_is_kept() {
    let store = Store::open_in_memory().unwrap();
    let signals = correction();
    store
        .record(&prompt("s1", "No, stop", 1), &signals)
        .unwrap();
    assert!(store
        .record(&prompt("s2", "No, stop", 2), &signals)
        .unwrap()
        .is_some());
}

#[test]
fn different_prompt_text_a_millisecond_apart_is_kept() {
    let store = Store::open_in_memory().unwrap();
    let signals = correction();
    store
        .record(&prompt("s1", "No, stop", 1), &signals)
        .unwrap();
    assert!(store
        .record(&prompt("s1", "No, wait", 2), &signals)
        .unwrap()
        .is_some());
    assert_eq!(store.session_history("claude", "s1", 10).unwrap().len(), 2);
}

#[test]
fn tool_event_repeated_a_millisecond_apart_is_kept() {
    let store = Store::open_in_memory().unwrap();
    store.record(&event("s1", "x", 1), &[]).unwrap();
    assert!(store.record(&event("s1", "x", 2), &[]).unwrap().is_some());
    assert_eq!(store.session_history("claude", "s1", 10).unwrap().len(), 2);
}

#[test]
fn summary_is_truncated_to_the_limit() {
    let store = Store::open_in_memory().unwrap();
    let long = "é".repeat(SUMMARY_LIMIT + 50);
    store.record(&event("s1", &long, 1), &[]).unwrap();
    let history = store.session_history("claude", "s1", 10).unwrap();
    assert_eq!(history[0].summary.chars().count(), SUMMARY_LIMIT);
}

#[test]
fn history_is_scoped_to_host_and_session() {
    let store = Store::open_in_memory().unwrap();
    store.record(&event("s1", "a", 1), &[]).unwrap();
    store.record(&event("s2", "b", 2), &[]).unwrap();
    let mut other_host = event("s1", "c", 3);
    other_host.host = "codex".into();
    store.record(&other_host, &[]).unwrap();
    let history = store.session_history("claude", "s1", 10).unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].summary, "a");
}

#[test]
fn history_returns_the_most_recent_events_oldest_first() {
    let store = Store::open_in_memory().unwrap();
    for ts in 1..=5 {
        store
            .record(&event("s1", &format!("e{ts}"), ts), &[])
            .unwrap();
    }
    let summaries: Vec<String> = store
        .session_history("claude", "s1", 2)
        .unwrap()
        .into_iter()
        .map(|e| e.summary)
        .collect();
    assert_eq!(summaries, vec!["e4", "e5"]);
}

#[test]
fn reopening_keeps_data() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("events.db");
    Store::open(&path)
        .unwrap()
        .record(&event("s1", "kept", 1), &[])
        .unwrap();
    let reopened = Store::open(&path).unwrap();
    assert_eq!(
        reopened.session_history("claude", "s1", 10).unwrap().len(),
        1
    );
}

#[test]
fn unknown_future_schema_version_is_an_error() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("events.db");
    {
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.pragma_update(None, "user_version", 99).unwrap();
    }
    assert!(Store::open(&path).is_err());
}

fn prompt_event(session: &str, text: &str, ts: i64) -> NewEvent {
    NewEvent {
        kind: "prompt".into(),
        tool: None,
        ..event(session, text, ts)
    }
}

fn digest(text: &str) -> String {
    use sha2::{Digest, Sha256};
    let hex: String = Sha256::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    format!("sha256:{hex}")
}

#[test]
fn correction_prompt_text_is_stored() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("events.db");
    let store = Store::open(&path).unwrap();
    let signal = Signal {
        kind: "user-correction",
        detail: "no,".into(),
    };
    store
        .record(&prompt_event("s", "No, my secret plan", 1), &[signal])
        .unwrap();
    let conn = raw(&path);
    let summary: String = conn
        .query_row("SELECT summary FROM events", [], |r| r.get(0))
        .unwrap();
    let detail: String = conn
        .query_row("SELECT detail FROM signals", [], |r| r.get(0))
        .unwrap();
    assert_eq!(summary, "No, my secret plan");
    assert_eq!(detail, "no,");
}

#[test]
fn prompt_without_a_correction_is_stored_as_a_digest() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("events.db");
    let store = Store::open(&path).unwrap();
    store
        .record(&prompt_event("s", "add a login page", 1), &[])
        .unwrap();
    let summary: String = raw(&path)
        .query_row("SELECT summary FROM events", [], |r| r.get(0))
        .unwrap();
    assert_eq!(summary, digest("add a login page"));
}

#[test]
fn correction_prompt_text_is_cut_to_the_summary_limit() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("events.db");
    let store = Store::open(&path).unwrap();
    let signal = Signal {
        kind: "user-correction",
        detail: "never".into(),
    };
    let long = format!("never {}", "x".repeat(5000));
    store
        .record(&prompt_event("s", &long, 1), &[signal])
        .unwrap();
    let summary: String = raw(&path)
        .query_row("SELECT summary FROM events", [], |r| r.get(0))
        .unwrap();
    assert!(summary.starts_with("never x"));
    assert!(summary.chars().count() <= 2000);
}

#[test]
fn migration_blanks_prompt_text_from_schema_one() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("events.db");
    {
        let conn = raw(&path);
        conn.execute_batch(
            "CREATE TABLE events (id INTEGER PRIMARY KEY, ts INTEGER NOT NULL, host TEXT NOT NULL,
             session_id TEXT NOT NULL, repo TEXT, kind TEXT NOT NULL, tool TEXT,
             summary TEXT NOT NULL, payload_hash TEXT NOT NULL UNIQUE);
             CREATE TABLE signals (id INTEGER PRIMARY KEY, event_id INTEGER NOT NULL,
             ts INTEGER NOT NULL, host TEXT NOT NULL, session_id TEXT NOT NULL,
             kind TEXT NOT NULL, detail TEXT NOT NULL);
             INSERT INTO events VALUES (1, 1, 'claude', 's', NULL, 'prompt', NULL,
             'Please never touch my keys', 'h1');
             INSERT INTO events VALUES (2, 2, 'claude', 's', NULL, 'tool-ok', 'Bash',
             'cargo test', 'h2');
             INSERT INTO signals VALUES (1, 1, 1, 'claude', 's', 'user-correction',
             'Please never touch my keys');",
        )
        .unwrap();
        conn.pragma_update(None, "user_version", 1).unwrap();
    }
    let _store = Store::open(&path).unwrap();
    let conn = raw(&path);
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    let prompt: String = conn
        .query_row("SELECT summary FROM events WHERE id = 1", [], |r| r.get(0))
        .unwrap();
    let detail: String = conn
        .query_row("SELECT detail FROM signals WHERE id = 1", [], |r| r.get(0))
        .unwrap();
    let tool: String = conn
        .query_row("SELECT summary FROM events WHERE id = 2", [], |r| r.get(0))
        .unwrap();
    assert_eq!(version, 4);
    assert_eq!(prompt, digest("Please never touch my keys"));
    assert_eq!(detail, "never");
    assert_eq!(tool, "cargo test");
}

const SCHEMA_ONE: &str = "CREATE TABLE events (id INTEGER PRIMARY KEY, ts INTEGER NOT NULL,
    host TEXT NOT NULL, session_id TEXT NOT NULL, repo TEXT, kind TEXT NOT NULL, tool TEXT,
    summary TEXT NOT NULL, payload_hash TEXT NOT NULL UNIQUE);
    CREATE TABLE signals (id INTEGER PRIMARY KEY, event_id INTEGER NOT NULL,
    ts INTEGER NOT NULL, host TEXT NOT NULL, session_id TEXT NOT NULL,
    kind TEXT NOT NULL, detail TEXT NOT NULL);";

fn file_bytes(path: &std::path::Path) -> Vec<u8> {
    std::fs::read(path).unwrap_or_default()
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

#[test]
fn migration_leaves_no_prompt_text_in_the_file_or_wal() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("events.db");
    let secret = "UNIQUE-SECRET-PROMPT-TEXT never share this";
    {
        let conn = raw(&path);
        conn.pragma_update(None, "journal_mode", "WAL").unwrap();
        conn.execute_batch(SCHEMA_ONE).unwrap();
        for id in 1..=200 {
            conn.execute(
                "INSERT INTO events VALUES (?1, ?1, 'claude', 's', NULL, 'prompt', NULL, ?2, ?3)",
                rusqlite::params![id, format!("{secret} {id}"), format!("h{id}")],
            )
            .unwrap();
        }
        conn.pragma_update(None, "user_version", 1).unwrap();
    }
    let _store = Store::open(&path).unwrap();
    let wal = dir.path().join("events.db-wal");
    let needle = b"UNIQUE-SECRET-PROMPT-TEXT";
    assert!(
        !contains(&file_bytes(&path), needle),
        "text left in the db file"
    );
    assert!(!contains(&file_bytes(&wal), needle), "text left in the WAL");
}

#[test]
fn rerunning_the_migration_keeps_digested_rows() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("events.db");
    let digested = digest("Please never touch my keys");
    {
        let conn = raw(&path);
        conn.execute_batch(SCHEMA_ONE).unwrap();
        conn.execute(
            "INSERT INTO events VALUES (1, 1, 'claude', 's', NULL, 'prompt', NULL, ?1, 'h1')",
            [&digested],
        )
        .unwrap();
        conn.execute_batch(
            "INSERT INTO signals VALUES (1, 1, 1, 'claude', 's', 'user-correction', 'never');",
        )
        .unwrap();
        conn.pragma_update(None, "user_version", 1).unwrap();
    }
    let _store = Store::open(&path).unwrap();
    let conn = raw(&path);
    let prompt: String = conn
        .query_row("SELECT summary FROM events WHERE id = 1", [], |r| r.get(0))
        .unwrap();
    let detail: String = conn
        .query_row("SELECT detail FROM signals WHERE id = 1", [], |r| r.get(0))
        .unwrap();
    assert_eq!(prompt, digested);
    assert_eq!(detail, "never");
}

fn column_names(path: &std::path::Path, table: &str) -> Vec<String> {
    let conn = raw(path);
    let mut stmt = conn
        .prepare(&format!("PRAGMA table_info({table})"))
        .unwrap();
    stmt.query_map([], |row| row.get::<_, String>(1))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap()
}

#[test]
fn recorded_event_stores_its_git_head() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("events.db");
    let store = Store::open(&path).unwrap();
    store
        .record_captured(
            &event("s1", "x", 1),
            &[],
            &Capture {
                git_head: Some("abc123".into()),
                ..Capture::default()
            },
        )
        .unwrap();
    let head: Option<String> = raw(&path)
        .query_row("SELECT git_head FROM events", [], |r| r.get(0))
        .unwrap();
    assert_eq!(head.as_deref(), Some("abc123"));
}

#[test]
fn record_without_a_head_stores_null() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("events.db");
    let store = Store::open(&path).unwrap();
    store.record(&event("s1", "x", 1), &[]).unwrap();
    let head: Option<String> = raw(&path)
        .query_row("SELECT git_head FROM events", [], |r| r.get(0))
        .unwrap();
    assert_eq!(head, None);
}

#[test]
fn migration_from_schema_two_adds_rejections_and_keeps_rows() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("events.db");
    {
        let conn = raw(&path);
        conn.execute_batch(SCHEMA_ONE).unwrap();
        conn.execute_batch(
            "INSERT INTO events VALUES (1, 1, 'claude', 's', NULL, 'tool-ok', 'Bash', 'ls', 'h1');",
        )
        .unwrap();
        conn.pragma_update(None, "user_version", 2).unwrap();
    }
    let store = Store::open(&path).unwrap();
    store.reject("abc", 1, "one-off").unwrap();
    assert_eq!(store.rejections().unwrap()[0].reason, "one-off");
    assert_eq!(store.session_history("claude", "s", 10).unwrap().len(), 1);
    let version: i64 = raw(&path)
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(version, 4);
}

#[test]
fn schema_two_database_gains_git_head_column_on_open() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("events.db");
    {
        let conn = raw(&path);
        conn.execute_batch(SCHEMA_ONE).unwrap();
        conn.pragma_update(None, "user_version", 2).unwrap();
    }
    let store = Store::open(&path).unwrap();
    store
        .record_captured(
            &event("s1", "x", 1),
            &[],
            &Capture {
                git_head: Some("def456".into()),
                ..Capture::default()
            },
        )
        .unwrap();
    assert!(column_names(&path, "events").contains(&"git_head".to_string()));
    let version: i64 = raw(&path)
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(version, 4);
}

#[test]
fn reopening_does_not_fail_on_existing_git_head_column() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("events.db");
    drop(Store::open(&path).unwrap());
    assert!(Store::open(&path).is_ok());
}

fn tool_use(session: &str, ts: i64, id: &str) -> (NewEvent, Capture) {
    (
        event(session, "x", ts),
        Capture {
            tool_use_id: Some(id.into()),
            ..Capture::default()
        },
    )
}

#[test]
fn redelivered_tool_use_is_stored_once_even_at_a_later_time() {
    let store = Store::open_in_memory().unwrap();
    let (first, capture) = tool_use("s1", 1, "toolu_1");
    assert!(store
        .record_captured(&first, &[], &capture)
        .unwrap()
        .is_some());
    let (again, capture) = tool_use("s1", 5, "toolu_1");
    assert!(store
        .record_captured(&again, &[], &capture)
        .unwrap()
        .is_none());
    assert_eq!(store.session_history("claude", "s1", 10).unwrap().len(), 1);
}

#[test]
fn distinct_tool_use_ids_are_both_kept() {
    let store = Store::open_in_memory().unwrap();
    let (first, capture) = tool_use("s1", 1, "toolu_1");
    store.record_captured(&first, &[], &capture).unwrap();
    let (second, capture) = tool_use("s1", 1, "toolu_2");
    assert!(store
        .record_captured(&second, &[], &capture)
        .unwrap()
        .is_some());
    assert_eq!(store.session_history("claude", "s1", 10).unwrap().len(), 2);
}

#[test]
fn same_tool_use_id_in_another_session_is_kept() {
    let store = Store::open_in_memory().unwrap();
    let (first, capture) = tool_use("s1", 1, "toolu_1");
    store.record_captured(&first, &[], &capture).unwrap();
    let (other, capture) = tool_use("s2", 1, "toolu_1");
    assert!(store
        .record_captured(&other, &[], &capture)
        .unwrap()
        .is_some());
}

#[test]
fn git_head_is_not_part_of_the_dedupe_key() {
    let store = Store::open_in_memory().unwrap();
    let before = Capture {
        git_head: Some("aaa".into()),
        ..Capture::default()
    };
    let after = Capture {
        git_head: Some("bbb".into()),
        ..Capture::default()
    };
    store
        .record_captured(&event("s1", "x", 1), &[], &before)
        .unwrap();
    assert!(store
        .record_captured(&event("s1", "x", 1), &[], &after)
        .unwrap()
        .is_none());
}

#[test]
fn same_event_in_another_repo_is_kept() {
    let store = Store::open_in_memory().unwrap();
    store.record(&event("s1", "x", 1), &[]).unwrap();
    let mut other = event("s1", "x", 1);
    other.repo = Some("/other".into());
    assert!(store.record(&other, &[]).unwrap().is_some());
}

#[test]
fn triage_runs_count_only_started_rows_since_the_day_start() {
    use oncebitten::store::TriageOutcome;
    let store = Store::open_in_memory().unwrap();
    store
        .record_triage("c1", Some("claude"), 100, TriageOutcome::Started)
        .unwrap();
    store
        .record_triage("c2", Some("claude"), 200, TriageOutcome::SkippedBudget)
        .unwrap();
    store
        .record_triage("c3", None, 300, TriageOutcome::Started)
        .unwrap();
    assert_eq!(store.triage_runs_since(0).unwrap(), 2);
    assert_eq!(store.triage_runs_since(250).unwrap(), 1);
}

#[test]
fn day_start_is_local_midnight_in_the_given_zone() {
    use jiff::tz::TimeZone;
    use oncebitten::store::day_start_ms;
    let zone = TimeZone::fixed(jiff::tz::offset(-5));
    let now: jiff::Timestamp = "2026-11-15T01:30:00-05:00".parse().unwrap();
    let start: jiff::Timestamp = "2026-11-15T00:00:00-05:00".parse().unwrap();
    assert_eq!(
        day_start_ms(now.as_millisecond(), &zone).unwrap(),
        start.as_millisecond()
    );
}

#[test]
fn within_budget_allows_runs_below_the_daily_max() {
    use oncebitten::store::within_budget;
    assert!(within_budget(0, 1));
    assert!(within_budget(9, 10));
    assert!(!within_budget(10, 10));
    assert!(!within_budget(11, 10));
}

#[test]
fn budget_skipped_lists_clusters_whose_latest_run_was_skipped_oldest_first() {
    use oncebitten::store::TriageOutcome;
    let store = Store::open_in_memory().unwrap();
    store
        .record_triage("c1", Some("claude"), 200, TriageOutcome::SkippedBudget)
        .unwrap();
    store
        .record_triage("c2", Some("claude"), 100, TriageOutcome::SkippedBudget)
        .unwrap();
    store
        .record_triage("c2", Some("claude"), 300, TriageOutcome::Started)
        .unwrap();
    store
        .record_triage("c3", Some("codex"), 50, TriageOutcome::SkippedBudget)
        .unwrap();
    let skipped = store.budget_skipped().unwrap();
    let names: Vec<(&str, Option<&str>)> = skipped
        .iter()
        .map(|run| (run.cluster.as_str(), run.host.as_deref()))
        .collect();
    assert_eq!(names, [("c3", Some("codex")), ("c1", Some("claude"))]);
}

#[test]
fn spawn_failed_runs_do_not_count_against_the_budget() {
    use oncebitten::store::TriageOutcome;
    let store = Store::open_in_memory().unwrap();
    store
        .record_triage("c1", Some("claude"), 100, TriageOutcome::SpawnFailed)
        .unwrap();
    assert_eq!(store.triage_runs_since(0).unwrap(), 0);
}

#[test]
fn event_repo_returns_the_repo_an_event_was_captured_in() {
    let store = Store::open_in_memory().unwrap();
    let event = NewEvent {
        ts: 1,
        host: "codex".into(),
        session_id: "s1".into(),
        repo: Some("/work/app".into()),
        kind: "user-correction".into(),
        tool: None,
        summary: "no".into(),
    };
    let id = store.record(&event, &[]).unwrap().unwrap();
    assert_eq!(store.event_repo(id).unwrap().as_deref(), Some("/work/app"));
    assert_eq!(store.event_repo(id + 1).unwrap(), None);
}

#[test]
fn spawn_failed_outcome_is_spelled_with_a_hyphen() {
    use oncebitten::store::TriageOutcome;
    assert_eq!(TriageOutcome::SpawnFailed.as_str(), "spawn-failed");
}

#[test]
fn concurrent_budget_claims_never_exceed_the_daily_cap() {
    use std::sync::{Arc, Barrier};
    const MAX: u32 = 3;
    const RACERS: usize = 12;
    let dir = TempDir::new().unwrap();
    let db = dir.path().join("events.db");
    Store::open(&db).unwrap();
    let barrier = Arc::new(Barrier::new(RACERS));
    let handles: Vec<_> = (0..RACERS)
        .map(|n| {
            let db = db.clone();
            let barrier = Arc::clone(&barrier);
            std::thread::spawn(move || {
                let store = Store::open(&db).unwrap();
                barrier.wait();
                store
                    .claim_triage_run(&format!("c{n}"), Some("claude"), 100, 0, MAX)
                    .unwrap()
            })
        })
        .collect();
    let claimed = handles
        .into_iter()
        .filter_map(|handle| handle.join().unwrap())
        .count();
    assert_eq!(claimed, MAX as usize);
    assert_eq!(Store::open(&db).unwrap().triage_runs_since(0).unwrap(), 3);
}

#[test]
fn a_claimed_run_that_fails_to_spawn_gives_its_budget_back() {
    use oncebitten::store::TriageOutcome;
    let store = Store::open_in_memory().unwrap();
    let id = store
        .claim_triage_run("c1", Some("claude"), 100, 0, 1)
        .unwrap()
        .unwrap();
    assert_eq!(store.claim_triage_run("c2", None, 100, 0, 1).unwrap(), None);
    store
        .set_triage_outcome(id, TriageOutcome::SpawnFailed)
        .unwrap();
    assert_eq!(store.triage_runs_since(0).unwrap(), 0);
    assert!(store
        .claim_triage_run("c2", None, 100, 0, 1)
        .unwrap()
        .is_some());
}

#[test]
fn a_failed_run_gives_its_budget_back_and_is_listed_until_a_later_run() {
    let store = Store::open_in_memory().unwrap();
    store
        .claim_triage_run("c1", Some("claude"), 100, 0, 1)
        .unwrap()
        .unwrap();
    store
        .record_triage_failure("c1", Some("codex"), 200, "could not run:\n  host said no")
        .unwrap();

    assert_eq!(store.triage_runs_since(0).unwrap(), 0);
    let failures = store.triage_failures().unwrap();
    assert_eq!(failures.len(), 1);
    assert_eq!(failures[0].cluster, "c1");
    assert_eq!(failures[0].host.as_deref(), Some("codex"));
    assert_eq!(failures[0].error, "could not run: host said no");

    store
        .claim_triage_run("c1", Some("claude"), 300, 0, 5)
        .unwrap()
        .unwrap();
    assert!(store.triage_failures().unwrap().is_empty());
}

#[test]
fn a_stored_triage_error_is_cut_to_300_characters() {
    let store = Store::open_in_memory().unwrap();
    store
        .record_triage_failure("c1", None, 100, &"é".repeat(400))
        .unwrap();
    let failures = store.triage_failures().unwrap();
    assert_eq!(failures[0].error.chars().count(), 300);
}

#[test]
fn a_failed_background_run_rewrites_its_started_row_and_frees_the_slot() {
    let store = Store::open_in_memory().unwrap();
    store
        .claim_triage_run("c1", Some("claude"), 100, 0, 1)
        .unwrap()
        .unwrap();
    assert_eq!(store.claim_triage_run("c2", None, 100, 0, 1).unwrap(), None);
    store
        .record_triage_failure("c1", Some("claude"), 200, "host said no")
        .unwrap();
    let failures = store.triage_failures().unwrap();
    assert_eq!(failures.len(), 1);
    assert_eq!(failures[0].ts, 100);
    assert!(store
        .claim_triage_run("c2", None, 300, 0, 1)
        .unwrap()
        .is_some());
}

#[test]
fn a_failure_without_a_started_row_adds_a_row_and_keeps_earlier_runs() {
    use oncebitten::store::TriageOutcome;
    let store = Store::open_in_memory().unwrap();
    store
        .record_triage("c1", Some("claude"), 100, TriageOutcome::Started)
        .unwrap();
    store
        .record_triage("c1", Some("claude"), 150, TriageOutcome::SkippedBudget)
        .unwrap();
    store
        .record_triage_failure("c1", Some("claude"), 200, "host said no")
        .unwrap();
    assert_eq!(store.triage_runs_since(0).unwrap(), 1);
    assert_eq!(store.triage_failures().unwrap()[0].ts, 200);
}

#[test]
fn failures_past_the_free_allowance_spend_the_budget_again() {
    use oncebitten::store::TRIAGE_FREE_FAILURES;
    const MAX: u32 = 2;
    let store = Store::open_in_memory().unwrap();
    let mut started = 0;
    for n in 0..20 {
        let cluster = format!("c{n}");
        if store
            .claim_triage_run(&cluster, Some("claude"), 100, 0, MAX)
            .unwrap()
            .is_none()
        {
            break;
        }
        started += 1;
        store
            .record_triage_failure(&cluster, Some("claude"), 100, "host said no")
            .unwrap();
    }
    assert_eq!(started, i64::from(MAX) + TRIAGE_FREE_FAILURES);
    assert_eq!(store.triage_runs_since(0).unwrap(), i64::from(MAX));
    assert_eq!(store.triage_runs_since(101).unwrap(), 0);
}

#[test]
fn failed_runs_are_the_ones_no_later_run_made_good() {
    use oncebitten::store::TriageOutcome;
    let store = Store::open_in_memory().unwrap();
    let fail = |cluster: &str, host: &str, ts: i64, error: &str| {
        store
            .record_triage_failure(cluster, Some(host), ts, error)
            .unwrap();
    };
    let shown = || {
        let runs = store.failed_triage_runs().unwrap();
        runs.into_iter().map(|run| run.cluster).collect::<Vec<_>>()
    };
    for (index, cluster) in ["c1", "c2", "c3", "c4"].iter().enumerate() {
        fail(cluster, "claude", index as i64, "host said no");
    }
    assert_eq!(shown(), ["c4", "c3", "c2", "c1"]);

    // A skip is no answer; a new run of the same cluster replaces the failure.
    store
        .record_triage("c4", Some("claude"), 10, TriageOutcome::SkippedBudget)
        .unwrap();
    store
        .record_triage("c3", Some("claude"), 11, TriageOutcome::Started)
        .unwrap();
    assert_eq!(shown(), ["c4", "c2", "c1"]);
    fail("c5", "claude", 12, "You've hit your weekly limit");
    assert_eq!(shown(), ["c5", "c4", "c2", "c1"]);
}
