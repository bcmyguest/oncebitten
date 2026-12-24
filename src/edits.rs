//! Which match of a changed file is an old match, edited. A match keeps its
//! place when git-style line matching puts it there, and half of its code must
//! be the old one's; anything less clear is no edit. docs/gate.md, "Baseline".

use std::ops::Range;
use std::time::{Duration, Instant};

use regex::Regex;
use similar::{capture_diff_slices_deadline, Algorithm, DiffOp};

use crate::engine::Finding;

/// The part of an old match's code that must survive.
const KEPT: f64 = 0.5;
/// A comparison that takes longer finds fewer edits, so more is refused.
const TIME: Duration = Duration::from_secs(1);

/// A match of a rule in one version of a file.
#[derive(Clone)]
pub struct Match {
    /// From 1.
    pub line: usize,
    pub text: String,
}

impl Match {
    pub fn of(finding: &Finding) -> Self {
        Self {
            line: finding.line.unwrap_or_default(),
            text: finding.text.clone().unwrap_or_default(),
        }
    }

    /// The indexes of the lines it stands on.
    fn lines(&self) -> Range<usize> {
        let start = self.line.saturating_sub(1);
        start..start + self.text.lines().count().max(1)
    }
}

/// Where a line of the old file is in the new one.
enum Place {
    /// The same line, at this index.
    Line(usize),
    /// Somewhere in the lines that replaced it.
    Block(Range<usize>),
}

/// The line changes between two versions of a file.
pub struct Edits<'a> {
    old: Vec<&'a str>,
    new: Vec<&'a str>,
    ops: Vec<DiffOp>,
    end: Instant,
    token: Regex,
}

impl<'a> Edits<'a> {
    pub fn new(old: &'a str, new: &'a str) -> Self {
        let lines = |text: &'a str| text.lines().map(str::trim).collect::<Vec<_>>();
        let (old, new) = (lines(old), lines(new));
        let end = Instant::now() + TIME;
        Self {
            ops: capture_diff_slices_deadline(Algorithm::Myers, &old, &new, Some(end)),
            old,
            new,
            end,
            token: Regex::new(r"\w+|[^\w\s]").expect("the pattern is a constant"),
        }
    }

    fn place(&self, line: usize) -> Option<Place> {
        self.ops.iter().find_map(|op| {
            let before = op.old_range();
            if !before.contains(&line) {
                return None;
            }
            match op {
                DiffOp::Equal { new_index, .. } => {
                    Some(Place::Line(new_index + line - before.start))
                }
                _ => Some(Place::Block(op.new_range())),
            }
        })
    }

    /// How much of `old`'s code is in `new`, if `new` stands in its place.
    fn kept(&self, old: &Match, new: &Match) -> Option<f64> {
        let (was, is) = (old.lines(), new.lines());
        let place = self.place(was.start)?;
        match &place {
            Place::Line(line) if *line != is.start => return None,
            Place::Block(block) if !block.contains(&is.start) => return None,
            _ => {}
        }
        let tokens = |lines: &[&'a str], range: Range<usize>| -> Vec<&'a str> {
            let end = range.end.min(lines.len());
            lines[range.start.min(end)..end]
                .iter()
                .flat_map(|line| self.token.find_iter(line).map(|found| found.as_str()))
                .collect()
        };
        let (was, is) = (tokens(&self.old, was), tokens(&self.new, is));
        let same: usize = capture_diff_slices_deadline(Algorithm::Myers, &was, &is, Some(self.end))
            .iter()
            .filter(|op| matches!(op, DiffOp::Equal { .. }))
            .map(|op| op.old_range().len())
            .sum();
        // Code may grow behind an unchanged first line, but not behind a changed one.
        let whole = match place {
            Place::Line(_) => was.len(),
            Place::Block(_) => was.len().max(is.len()),
        };
        let kept = same as f64 / whole.max(1) as f64;
        (kept >= KEPT).then_some(kept)
    }
}

/// Pairs of an old and a new match that may be one, by index: each match in
/// one pair at most, the closest first.
pub fn pairs(
    edits: &Edits,
    old: &[Match],
    new: &[Match],
    may: impl Fn(usize, usize) -> bool,
) -> Vec<(usize, usize)> {
    let mut found: Vec<(f64, usize, usize)> = Vec::new();
    for (was, old) in old.iter().enumerate() {
        for (is, new) in new.iter().enumerate() {
            if may(was, is) {
                found.extend(edits.kept(old, new).map(|kept| (kept, was, is)));
            }
        }
    }
    found.sort_by(|a, b| b.0.total_cmp(&a.0).then((a.1, a.2).cmp(&(b.1, b.2))));
    let mut pairs: Vec<(usize, usize)> = Vec::new();
    for (_, was, is) in found {
        if pairs.iter().all(|pair| pair.0 != was && pair.1 != is) {
            pairs.push((was, is));
        }
    }
    pairs
}
