//! Judge precision: run a judge rule's fixtures and corpus through a model
//! backend, score the answers, and keep the scores in `precision.json`.
//! `gate pr` runs a judge rule only while that record matches the rule
//! directory and its precision reaches `judge.min_precision_percent`.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

use crate::config;
use crate::engine::judge::{self, NewLine, Source};
use crate::engine::Outcome;
use crate::proof::{dir_hash, rule_dir};
use crate::rule::{example_name, is_fixture_named, Rule};

pub const PRECISION_FILE: &str = "precision.json";
const FIXTURES_DIR: &str = "fixtures";
const CORPUS_DIR: &str = "corpus";

/// One file the rule is scored on, and what it should report there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Case {
    /// Path relative to the rule directory, `/`-separated.
    pub path: String,
    pub should_fire: bool,
    /// Lines that break the rubric; empty when not labelled.
    pub expected_lines: Vec<usize>,
}

/// What the backend reported for one case.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answered {
    pub case: Case,
    pub fired_lines: Vec<usize>,
}

/// Case-level precision and recall, and the share of findings on labelled
/// lines. `None` when its denominator is zero.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scores {
    pub cases: usize,
    pub true_positives: usize,
    pub false_positives: usize,
    pub false_negatives: usize,
    pub precision: Option<f64>,
    pub recall: Option<f64>,
    pub line_accuracy: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    /// The `id` in `rule.toml`, without a source prefix.
    pub rule: String,
    pub backend: String,
    pub dir_sha256: String,
    pub scores: Scores,
    /// Seconds since the Unix epoch.
    pub timestamp: u64,
}

/// The files a judge rule is scored on: `fixtures/bad.*` should fire on
/// `bad_lines`; `fixtures/fixed.*` and every `corpus/` file should not.
pub fn cases(rule: &Rule) -> Result<Vec<Case>> {
    let dir = rule_dir(rule);
    let mut cases = Vec::new();
    for name in sorted_names(&dir.join(FIXTURES_DIR))? {
        let path = format!("{FIXTURES_DIR}/{name}");
        if is_fixture_named(&name, "bad") {
            cases.push(Case {
                path,
                should_fire: true,
                expected_lines: rule.bad_lines.clone(),
            });
        } else if is_fixture_named(&name, "fixed") {
            cases.push(clean_case(path));
        }
    }
    let corpus = dir.join(CORPUS_DIR);
    if corpus.is_dir() {
        for name in sorted_names(&corpus)? {
            cases.push(clean_case(format!("{CORPUS_DIR}/{name}")));
        }
    }
    Ok(cases)
}

/// Runs every case through `backend` and scores the answers. A case the
/// backend could not answer fails the whole evaluation.
pub fn evaluate(rule: &Rule, backend: &str, settings: &config::Judge) -> Result<Vec<Answered>> {
    let dir = rule_dir(rule);
    let mut answered = Vec::new();
    for case in cases(rule)? {
        let source = whole_file(dir, &case.path)?;
        let judged = judge::judge_sources(rule, backend, &[source], settings);
        let fired_lines = match judged.outcome {
            Outcome::Fired(findings) => findings.iter().filter_map(|f| f.line).collect(),
            Outcome::Clean => Vec::new(),
            Outcome::CouldNotRun(reason) => bail!("{}: {reason}", case.path),
        };
        answered.push(Answered { case, fired_lines });
    }
    Ok(answered)
}

pub fn score(answered: &[Answered]) -> Scores {
    let fired = |a: &&Answered| !a.fired_lines.is_empty();
    let true_positives = answered
        .iter()
        .filter(|a| a.case.should_fire)
        .filter(fired)
        .count();
    let false_positives = answered
        .iter()
        .filter(|a| !a.case.should_fire)
        .filter(fired)
        .count();
    let false_negatives = answered
        .iter()
        .filter(|a| a.case.should_fire && a.fired_lines.is_empty())
        .count();
    let labelled = answered
        .iter()
        .filter(|a| a.case.should_fire && !a.case.expected_lines.is_empty());
    let (on_label, reported) = labelled.fold((0, 0), |(hit, total), a| {
        let hits = a
            .fired_lines
            .iter()
            .filter(|line| a.case.expected_lines.contains(line))
            .count();
        (hit + hits, total + a.fired_lines.len())
    });
    Scores {
        cases: answered.len(),
        true_positives,
        false_positives,
        false_negatives,
        precision: ratio(true_positives, true_positives + false_positives),
        recall: ratio(true_positives, true_positives + false_negatives),
        line_accuracy: ratio(on_label, reported),
    }
}

/// Whether `scores` clear `min_percent`. A rule that never fired has no
/// precision and does not clear it.
pub fn passes(scores: &Scores, min_percent: u8) -> bool {
    scores
        .precision
        .is_some_and(|precision| precision * 100.0 >= f64::from(min_percent))
}

pub fn record_path(rule: &Rule) -> PathBuf {
    rule_dir(rule).join(PRECISION_FILE)
}

pub fn read(rule: &Rule) -> Result<Option<Record>> {
    let path = record_path(rule);
    match std::fs::read_to_string(&path) {
        Ok(text) => serde_json::from_str(&text)
            .map(Some)
            .with_context(|| format!("parsing {}", path.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("reading {}", path.display())),
    }
}

/// Writes the record of `scores` for `rule` on `backend`.
pub fn write(rule: &Rule, backend: &str, scores: Scores) -> Result<PathBuf> {
    let record = Record {
        rule: rule.id.clone(),
        backend: backend.to_owned(),
        dir_sha256: dir_hash(rule_dir(rule))?,
        scores,
        timestamp: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|elapsed| elapsed.as_secs())
            .unwrap_or_default(),
    };
    let path = record_path(rule);
    let text = serde_json::to_string_pretty(&record)? + "\n";
    std::fs::write(&path, text).with_context(|| format!("writing {}", path.display()))?;
    Ok(path)
}

/// Why `gate pr` must not run the judge rule `rule` yet, or `None` when its
/// precision gate passes.
pub fn inactive_reason(rule: &Rule, settings: &config::Judge) -> Option<String> {
    let hint = format!("run `oncebitten judge eval {}`", rule_dir(rule).display());
    let record = match read(rule) {
        Ok(Some(record)) => record,
        Ok(None) => return Some(format!("precision gate: no {PRECISION_FILE}; {hint}")),
        Err(error) => return Some(format!("precision gate: {error:#}")),
    };
    let model = rule.needs.model.as_deref().unwrap_or_default();
    if record.rule != rule.id || record.backend != model {
        return Some(format!(
            "precision gate: {PRECISION_FILE} measures `{}` on {}, not `{}` on {model}; {hint}",
            record.rule, record.backend, rule.id
        ));
    }
    match dir_hash(rule_dir(rule)) {
        Ok(hash) if hash == record.dir_sha256 => {}
        Ok(_) => {
            return Some(format!(
                "precision gate: the rule changed since {PRECISION_FILE}; {hint}"
            ))
        }
        Err(error) => return Some(format!("precision gate: {error:#}")),
    }
    if passes(&record.scores, settings.min_precision_percent) {
        return None;
    }
    Some(format!(
        "precision gate: precision {} is below judge.min_precision_percent {}%",
        percent(record.scores.precision),
        settings.min_precision_percent
    ))
}

/// `83%`, or `n/a` for a ratio with no denominator.
pub fn percent(value: Option<f64>) -> String {
    value.map_or_else(|| "n/a".to_owned(), |v| format!("{:.0}%", v * 100.0))
}

fn clean_case(path: String) -> Case {
    Case {
        path,
        should_fire: false,
        expected_lines: Vec::new(),
    }
}

fn ratio(part: usize, whole: usize) -> Option<f64> {
    (whole > 0).then_some(part as f64 / whole as f64)
}

/// Every line of a case file, as added lines, so the backend reads it as a new file.
fn whole_file(dir: &Path, relative: &str) -> Result<Source> {
    let path = dir.join(relative);
    let bytes = std::fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
    let text = String::from_utf8_lossy(&bytes);
    let lines = text
        .lines()
        .enumerate()
        .map(|(index, line)| NewLine {
            number: index + 1,
            text: line.trim_end_matches('\r').to_owned(),
            added: true,
        })
        .collect();
    Ok(Source {
        path: example_name(relative).to_owned(),
        lines,
    })
}

fn sorted_names(dir: &Path) -> Result<Vec<String>> {
    let mut names = Vec::new();
    for entry in std::fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))? {
        let entry = entry.with_context(|| format!("reading {}", dir.display()))?;
        if entry.file_type()?.is_file() {
            names.push(entry.file_name().to_string_lossy().into_owned());
        }
    }
    names.sort();
    Ok(names)
}
