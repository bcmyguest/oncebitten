//! The file-size convention `suggest` infers without a model: the line cap
//! most source files already meet, as a native rule that runs
//! `oncebitten file-lines` and lets today's larger files keep their size.

use std::path::Path;

use super::digest::{extension, Digest, Source};
use super::{Candidate, Category, Kind, Severity};
use crate::rule::Mode;
use crate::triage::draft::{Draft, DraftFile, Engine};

/// Fewer source files than this show no size convention.
pub const MIN_FILES: usize = 30;
/// The share of source files, in percent, the cap must cover.
pub const COVERAGE_PERCENT: usize = 95;
/// The cap is a multiple of this many lines.
pub const STEP: usize = 100;
pub const RULE_ID: &str = "file-size-cap";
pub const SUBCOMMAND: &str = "file-lines";
/// Files cited as following the convention.
const FOLLOWS: usize = 3;

/// The cap and the files over it today.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SizeCap {
    pub cap: usize,
    pub sources: usize,
    pub under: Vec<String>,
    pub over: Vec<(String, usize)>,
    pub extensions: Vec<String>,
}

/// The smallest multiple of `STEP` lines that `COVERAGE_PERCENT` of the
/// repository's own source files meet; `None` below `MIN_FILES` files.
pub fn infer(digest: &Digest) -> Option<SizeCap> {
    let mut own: Vec<&Source> = digest.own_sources().collect();
    if own.len() < MIN_FILES {
        return None;
    }
    own.sort_by_key(|source| source.lines);
    let covered = (own.len() * COVERAGE_PERCENT).div_ceil(100);
    let at = own[covered.saturating_sub(1)].lines;
    let cap = at.div_ceil(STEP).max(1) * STEP;
    let mut extensions: Vec<String> = own
        .iter()
        .filter_map(|source| extension(&source.path).map(str::to_owned))
        .collect();
    extensions.sort();
    extensions.dedup();
    let under: Vec<String> = own
        .iter()
        .rev()
        .filter(|source| source.lines <= cap)
        .map(|source| source.path.clone())
        .collect();
    let over: Vec<(String, usize)> = digest
        .sources
        .iter()
        .filter(|source| source.lines > cap)
        .map(|source| (source.path.clone(), source.lines))
        .collect();
    Some(SizeCap {
        cap,
        sources: own.len(),
        under,
        over,
        extensions,
    })
}

impl SizeCap {
    /// The native rule as a suggest candidate, cited by file.
    pub fn candidate(&self) -> Candidate {
        let ext = self
            .extensions
            .first()
            .cloned()
            .unwrap_or_else(|| "txt".to_owned());
        let mut command = vec![
            "oncebitten".to_owned(),
            SUBCOMMAND.to_owned(),
            "--max".to_owned(),
            self.cap.to_string(),
        ];
        for (path, lines) in &self.over {
            command.extend(["--allow".to_owned(), format!("{path}={lines}")]);
        }
        command.push(crate::engine::native::FILES_PLACEHOLDER.to_owned());
        let evidence = format!(
            "{} of {} source files have at most {} lines; {} files are over it today",
            self.under.len(),
            self.sources,
            self.cap,
            self.over.len()
        );
        let draft = Draft {
            id: RULE_ID.to_owned(),
            description: format!(
                "Keep source files at most {} lines; a file over it today may not grow",
                self.cap
            ),
            mode: Mode::Block,
            engine: Engine::Native,
            language: None,
            check: None,
            command: Some(command),
            fired_exit_codes: Some(vec![1]),
            fired_output_contains: None,
            when_changed: None,
            require_changed: None,
            prompt: None,
            rubric: None,
            trigger: None,
            files: Some(
                self.extensions
                    .iter()
                    .map(|e| format!("**/*.{e}"))
                    .collect(),
            ),
            bad: lines_file(&format!("bad.{ext}"), self.cap + 1),
            fixed: lines_file(&format!("fixed.{ext}"), self.cap),
            corpus: Some(vec![lines_file(&format!("small.{ext}"), 1)]),
            rationale: crate::triage::prompt::bound(
                &format!("structural digest: {evidence}. Split a file before it passes the cap."),
                900,
            ),
        };
        Candidate {
            source: "structural digest".to_owned(),
            evidence,
            severity: Severity::Medium,
            kind: Kind::Convention,
            category: Category::CodeOrganization,
            follows: self.under.iter().take(FOLLOWS).cloned().collect(),
            violations: self
                .over
                .iter()
                .map(|(path, lines)| format!("{path}: {lines} lines, allowed at its current size"))
                .collect(),
            support: self.under.len(),
            draft,
        }
    }
}

fn lines_file(name: &str, lines: usize) -> DraftFile {
    DraftFile {
        name: name.to_owned(),
        content: "x\n".repeat(lines),
    }
}

/// One line per file in `files` over its cap: `max`, or for an allowed file
/// the line count it was allowed at. Missing files are skipped.
pub fn over_cap(
    cwd: &Path,
    max: usize,
    allow: &[(String, usize)],
    files: &[String],
) -> Vec<String> {
    files
        .iter()
        .filter_map(|file| {
            let path = file.strip_prefix("./").unwrap_or(file);
            let text = std::fs::read_to_string(cwd.join(path)).ok()?;
            let lines = text.lines().count();
            let cap = allow
                .iter()
                .find(|(allowed, _)| allowed == path)
                .map_or(max, |(_, lines)| *lines);
            (lines > cap).then(|| format!("{path}: {lines} lines, cap {cap}"))
        })
        .collect()
}

/// `path=lines` as given to `--allow`.
pub fn parse_allow(text: &str) -> Result<(String, usize), String> {
    let (path, lines) = text
        .rsplit_once('=')
        .ok_or_else(|| format!("`{text}` is not <path>=<lines>"))?;
    let lines = lines
        .parse()
        .map_err(|_| format!("`{lines}` in `{text}` is not a line count"))?;
    Ok((path.to_owned(), lines))
}
