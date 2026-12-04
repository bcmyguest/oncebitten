//! `review-comments` without a PR number: which closed pull requests a harvest
//! reads, in which order. Pure; the CLI feeds it the forge list and the cursor.

use anyhow::{bail, Context, Result};
use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::Timestamp;

use crate::forge::ClosedPr;

const DAY_MS: i64 = 86_400_000;
/// The window of a first harvest without `--since`, as Kody's first backfill.
pub const FIRST_RUN_DAYS: i64 = 90;
const SINCE_HELP: &str = "expected <N>d, <N>w, YYYY-MM-DD or an RFC 3339 timestamp";

/// A position in close order: a pull request's close time and number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Cursor {
    pub closed_ms: i64,
    pub pr: u64,
}

impl From<ClosedPr> for Cursor {
    fn from(pr: ClosedPr) -> Self {
        Cursor {
            closed_ms: pr.closed_ms,
            pr: pr.number,
        }
    }
}

/// What one harvest reads: closed pull requests from `from_ms` on, after
/// `after` when set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Window {
    pub from_ms: i64,
    pub after: Option<Cursor>,
}

/// `--since` as unix ms: `<N>d` and `<N>w` count back from `now_ms`; a date
/// is its UTC midnight.
pub fn parse_since(text: &str, now_ms: i64) -> Result<i64> {
    let text = text.trim();
    for (suffix, days) in [("d", 1), ("w", 7)] {
        if let Some(count) = text.strip_suffix(suffix) {
            let count: i64 = count
                .parse()
                .with_context(|| format!("--since `{text}`: {SINCE_HELP}"))?;
            return Ok(now_ms - count * days * DAY_MS);
        }
    }
    if let Ok(timestamp) = text.parse::<Timestamp>() {
        return Ok(timestamp.as_millisecond());
    }
    match text.parse::<Date>() {
        Ok(date) => Ok(date.to_zoned(TimeZone::UTC)?.timestamp().as_millisecond()),
        Err(_) => bail!("--since `{text}`: {SINCE_HELP}"),
    }
}

/// `--since` wins and rereads its whole window; otherwise the harvest goes
/// on after the cursor; a first harvest reads `FIRST_RUN_DAYS`.
pub fn window(since_ms: Option<i64>, cursor: Option<Cursor>, now_ms: i64) -> Window {
    match (since_ms, cursor) {
        (Some(from_ms), _) => Window {
            from_ms,
            after: None,
        },
        (None, Some(cursor)) => Window {
            from_ms: cursor.closed_ms,
            after: Some(cursor),
        },
        (None, None) => Window {
            from_ms: now_ms - FIRST_RUN_DAYS * DAY_MS,
            after: None,
        },
    }
}

/// `from_ms` as the forge search bound: RFC 3339 UTC, floored to the second.
pub fn search_bound(from_ms: i64) -> Result<String> {
    let seconds = from_ms.div_euclid(1000);
    let timestamp = Timestamp::from_second(seconds).context("--since is out of range")?;
    Ok(timestamp.strftime("%Y-%m-%dT%H:%M:%SZ").to_string())
}

/// The pull requests in `window`, oldest close first, the first `limit` of them.
pub fn pending(prs: &[ClosedPr], window: Window, limit: Option<usize>) -> Vec<ClosedPr> {
    let mut out: Vec<ClosedPr> = prs
        .iter()
        .copied()
        .filter(|pr| pr.closed_ms >= window.from_ms)
        .filter(|pr| window.after.is_none_or(|after| Cursor::from(*pr) > after))
        .collect();
    out.sort_by_key(|pr| Cursor::from(*pr));
    out.dedup();
    out.truncate(limit.unwrap_or(usize::MAX));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000_000;

    fn pr(number: u64, closed_ms: i64) -> ClosedPr {
        ClosedPr { number, closed_ms }
    }

    #[test]
    fn since_takes_days_weeks_dates_and_timestamps() {
        assert_eq!(parse_since("7d", NOW).unwrap(), NOW - 7 * DAY_MS);
        assert_eq!(parse_since("2w", NOW).unwrap(), NOW - 14 * DAY_MS);
        assert_eq!(
            parse_since("2026-11-01", NOW).unwrap(),
            parse_since("2026-11-01T00:00:00Z", NOW).unwrap()
        );
        assert!(parse_since("soon", NOW).is_err());
        assert!(parse_since("xd", NOW).is_err());
    }

    #[test]
    fn the_cursor_resumes_and_since_rereads() {
        let cursor = Cursor {
            closed_ms: 5_000,
            pr: 3,
        };
        assert_eq!(
            window(None, None, NOW).from_ms,
            NOW - FIRST_RUN_DAYS * DAY_MS
        );
        assert_eq!(window(None, Some(cursor), NOW).after, Some(cursor));
        assert_eq!(window(Some(10), Some(cursor), NOW).after, None);
    }

    #[test]
    fn pending_orders_by_close_then_number_and_skips_up_to_the_cursor() {
        let prs = [pr(9, 7_000), pr(4, 5_000), pr(3, 5_000), pr(2, 4_000)];
        let after = window(
            None,
            Some(Cursor {
                closed_ms: 5_000,
                pr: 3,
            }),
            NOW,
        );
        let numbers = |list: Vec<ClosedPr>| list.iter().map(|p| p.number).collect::<Vec<_>>();
        assert_eq!(numbers(pending(&prs, after, None)), [4, 9]);
        assert_eq!(
            numbers(pending(&prs, window(Some(0), None, NOW), Some(3))),
            [2, 3, 4]
        );
    }

    #[test]
    fn search_bound_is_utc_seconds() {
        assert_eq!(
            search_bound(1_764_547_200_999).unwrap(),
            "2025-12-01T00:00:00Z"
        );
    }
}
