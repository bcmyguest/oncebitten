//! `oncebitten corrections <pr> | --range <a..b> | --history [<rev>]`: the
//! entry point a harvest calls once per pull request or range.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::Command;

use anyhow::{Context as _, Result};

use super::learn::{self, Learned, Theme};
use super::{commits, scan, Kind, Scan, ScanContext, Scope};
use crate::config::{self, Inputs};
use crate::proof::Replayed;
use crate::proposals::Recorded;
use crate::reviews;
use crate::rule::Rule;
use crate::store::Store;

const DAY_MS: i64 = 86_400_000;

/// What one run read and recorded. `learned` is empty in a dry run.
#[derive(Debug, Clone, Default)]
pub struct Report {
    pub scan: Scan,
    pub themes: Vec<Theme>,
    pub learned: Vec<Learned>,
}

/// Reads `scope`, records its themes in `store` (none in a dry run) and
/// queues proposals. A history run without `..` starts after the stored
/// cursor and moves it to the newest commit read.
pub fn run(
    inputs: &Inputs,
    scope: &Scope,
    store: Option<&Store>,
    prove: &dyn Fn(&Rule) -> Replayed,
    now: i64,
) -> Result<Report> {
    let repo = config::repo_root(&inputs.cwd).context("not inside a git repository")?;
    let loaded = config::load(inputs)?;
    let settings = &loaded.config.corrections;
    let source = reviews::source(&repo)?;
    let cursor = match (scope, store) {
        (Scope::History(_), Some(store)) => store.correction_cursor(&source)?,
        _ => None,
    };
    let commits = commits(&repo, scope, cursor.as_deref())?;
    let labels = RefCell::new(BTreeMap::new());
    let is_bug = |n: u64| {
        *labels
            .borrow_mut()
            .entry(n)
            .or_insert_with(|| bug_label(&repo, n))
    };
    let ctx = ScanContext {
        settings,
        is_bug: &is_bug,
    };
    let scan = scan(&repo, scope, &commits, &ctx)?;
    let ignored = super::globs(&settings.ignore)?;
    let themes = learn::themes(
        &repo,
        &scan,
        &reviews::tracked_paths(&repo)?,
        &ignored,
        settings.min_co_change_percent,
    )?;
    let mut report = Report {
        themes,
        ..Report::default()
    };
    if let Some(store) = store {
        store.expire(now - i64::from(loaded.config.evidence.ttl_days) * DAY_MS)?;
        let root = commits.first().map(|c| c.sha.as_str());
        report.learned = learn::learn(
            store,
            inputs,
            &repo,
            scope,
            root,
            &report.themes,
            prove,
            now,
        )?;
        if let (Scope::History(_), Some(head)) = (scope, &scan.head) {
            store.set_correction_cursor(&source, head)?;
        }
    }
    report.scan = scan;
    Ok(report)
}

/// Whether issue `#n` carries a label containing "bug", through `gh`.
/// False when `gh` cannot say.
fn bug_label(repo: &Path, n: u64) -> bool {
    let Ok(output) = Command::new("gh")
        .args([
            "api",
            &format!("repos/{{owner}}/{{repo}}/issues/{n}"),
            "--jq",
            "[.labels[].name] | join(\",\")",
        ])
        .current_dir(repo)
        .output()
    else {
        return false;
    };
    output.status.success()
        && String::from_utf8_lossy(&output.stdout)
            .to_ascii_lowercase()
            .contains("bug")
}

/// The run as text: counts, each correction pair, then each theme.
pub fn render(report: &Report, dry_run: bool) -> String {
    let scan = &report.scan;
    let mut out = String::new();
    let dropped: Vec<String> = scan
        .dropped
        .iter()
        .map(|(reason, n)| format!("{reason} {n}"))
        .collect();
    out.push_str(&format!(
        "{} commits, {} candidate hunks; dropped: {}; kept: {} commit-correction, {} embedded-fix, {} refactor-pattern; {} marked commits without a line pair\n",
        scan.commits,
        scan.candidates,
        if dropped.is_empty() { "none".to_owned() } else { dropped.join(", ") },
        scan.count(Kind::Correction),
        scan.count(Kind::EmbeddedFix),
        scan.count(Kind::RefactorPattern),
        scan.marked.len(),
    ));
    let short = |sha: &str| sha[..7.min(sha.len())].to_owned();
    for found in &scan.found {
        let mut why = found.why.clone();
        if found.tested {
            why.push("tested".into());
        }
        out.push_str(&format!(
            "{:<17} {:<8} {}->{} {} [{}] {}\n",
            found.kind.signal(),
            found.edit.as_str(),
            short(&found.introduced),
            short(&found.commit.sha),
            found.path,
            why.join(","),
            found.commit.subject,
        ));
        for line in found.before.iter().take(3) {
            out.push_str(&format!("    - {}\n", line.trim()));
        }
        for line in found.after.iter().take(3) {
            out.push_str(&format!("    + {}\n", line.trim()));
        }
    }
    for marked in &scan.marked {
        out.push_str(&format!(
            "marked            {} [{}] {}\n",
            short(&marked.commit.sha),
            marked.why.join(","),
            marked.commit.subject
        ));
    }
    out.push_str(&render_themes(report, dry_run));
    out
}

/// The run's themes: in a dry run each theme with the commits that raised
/// it, otherwise each recorded theme's cluster and what was queued.
pub fn render_themes(report: &Report, dry_run: bool) -> String {
    let mut out = String::new();
    let short = |sha: &str| sha[..7.min(sha.len())].to_owned();
    if dry_run {
        let mut grouped: Vec<(&Theme, BTreeSet<String>)> = Vec::new();
        for theme in &report.themes {
            match grouped
                .iter_mut()
                .find(|(t, _)| t.kind == theme.kind && t.key == theme.key)
            {
                Some((_, commits)) => {
                    commits.insert(short(&theme.commit));
                }
                None => grouped.push((theme, BTreeSet::from([short(&theme.commit)]))),
            }
        }
        grouped.sort_by_key(|g| std::cmp::Reverse(g.1.len()));
        for (theme, commits) in grouped {
            let examples: Vec<&str> = commits.iter().take(4).map(String::as_str).collect();
            out.push_str(&format!(
                "theme {:<17} {:<10} {:>2} commits ({}) {}\n",
                theme.kind.signal(),
                theme.tool(),
                commits.len(),
                examples.join(","),
                theme.text
            ));
        }
        return out;
    }
    for item in &report.learned {
        out.push_str(&format!(
            "{:<17} {:<10} {:<2} {:<12} {:<15} {}\n",
            item.theme.kind.signal(),
            item.theme.tool(),
            item.sessions,
            item.cluster,
            item.status,
            item.theme.text
        ));
    }
    for item in &report.learned {
        let id = &item.cluster;
        match &item.queued {
            None => {}
            Some(Ok(Recorded::Proposed { proven })) => out.push_str(&format!(
                "queued {} proposal: oncebitten proposals show {id}\n",
                if *proven { "proven" } else { "unproven" }
            )),
            Some(Ok(Recorded::Finding)) => out.push_str(&format!(
                "queued finding (no fixtures to draft from): oncebitten proposals show {id}\n"
            )),
            Some(Ok(other)) => out.push_str(&format!("{id}: not queued ({other:?})\n")),
            Some(Err(error)) => out.push_str(&format!("warning: {id} not queued: {error}\n")),
        }
    }
    out
}
