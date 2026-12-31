//! `oncebitten-ignore <rule>: <reason>`: a comment that ignores one rule at one
//! place in the code. It counts at once and always leaves a warning.
//! docs/lifecycle.md, "Ignore a rule at one place".

use std::collections::{BTreeMap, BTreeSet};
use std::ops::{Range, RangeInclusive};
use std::path::{Path, PathBuf};

use ast_grep_core::tree_sitter::LanguageExt;
use ast_grep_core::Language;
use ast_grep_language::SupportLang;

use crate::baseline::LOCAL_PREFIX;
use crate::check::{self, Checked};
use crate::engine::{astgrep, Finding, Outcome};
use crate::registry::{Resolved, EVERYWHERE_PREFIX};
use crate::rule::{is_kebab_case, Check, Status};
use crate::rules;
use crate::shell::Origin;

pub const MARKER: &str = "oncebitten-ignore";
const FORM: &str = "write `oncebitten-ignore <rule>: <reason>`";
const COMMENT_KINDS: [&str; 3] = ["comment", "line_comment", "block_comment"];

/// One ignore comment as written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Comment {
    pub line: usize,
    /// The 1-based lines on which it hides a finding that starts there.
    pub covers: RangeInclusive<usize>,
    /// The rule and the reason, or why it does not count.
    pub written: Result<(String, String), String>,
}

/// The ignore comments of each repo-relative `/`-separated path.
pub type Comments = BTreeMap<String, Vec<Comment>>;

/// What to say about one comment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    pub path: String,
    pub line: usize,
    pub about: About,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum About {
    Ignored {
        rule: String,
        reason: String,
        findings: usize,
    },
    /// The rule ran and finds nothing there.
    Idle { rule: String },
    /// It does not count, with the reason.
    Refused(String),
}

struct Place {
    path: String,
    line: usize,
    covers: RangeInclusive<usize>,
    rule: String,
    reason: String,
    /// A judge may find something on the next run, so its silence proves nothing.
    repeatable: bool,
    /// What the rule finds there; `None` when it did not run.
    findings: Option<usize>,
}

pub struct Ignores {
    places: Vec<Place>,
    refused: Vec<Note>,
}

impl Ignores {
    /// `rules` judge the code. `known_elsewhere` says whether a name they lack is a
    /// rule all the same, such as one that the pull request adds.
    pub fn new(
        comments: Comments,
        rules: &[Resolved],
        known_elsewhere: impl Fn(&str) -> bool,
    ) -> Self {
        let mut ignores = Ignores {
            places: Vec::new(),
            refused: Vec::new(),
        };
        for (path, comments) in comments {
            for comment in comments {
                let judged = comment.written.and_then(|(name, reason)| {
                    match rules::named(rules, &name) {
                        Ok(resolved) => ignorable(resolved).map(|()| Some((resolved, reason))),
                        Err(_) if known_elsewhere(&name) => Ok(None),
                        Err(_) if name.starts_with(EVERYWHERE_PREFIX) => Err(for_commands(&name)),
                        Err(_) => Err(format!(
                            "no rule here is named {name}; correct the name or remove the comment (a local rule exists on one machine only)"
                        )),
                    }
                });
                match judged {
                    Ok(Some((resolved, reason))) => ignores.places.push(Place {
                        path: path.clone(),
                        line: comment.line,
                        covers: comment.covers,
                        rule: resolved.id.clone(),
                        reason,
                        repeatable: matches!(resolved.rule.check, Check::AstGrep { .. }),
                        findings: None,
                    }),
                    Ok(None) => {}
                    Err(why) => ignores.refused.push(Note {
                        path: path.clone(),
                        line: comment.line,
                        about: About::Refused(why),
                    }),
                }
            }
        }
        ignores
    }

    /// Notes what each rule found at each place, before the baseline and the exceptions.
    pub fn count(&mut self, checked: &[Checked]) {
        for item in checked {
            let findings: &[Finding] = match &item.outcome {
                Outcome::Fired(findings) => findings,
                Outcome::Clean => &[],
                Outcome::CouldNotRun(_) => continue,
            };
            for place in self.places.iter_mut().filter(|place| place.rule == item.id) {
                let hidden = findings.iter().filter(|finding| place.hides(finding));
                place.findings = Some(hidden.count());
            }
        }
    }

    pub fn hide(&self, rule: &str, finding: &Finding) -> bool {
        let mut places = self.places.iter();
        places.any(|place| place.rule == rule && place.hides(finding))
    }

    /// `checked` without the ignored findings.
    pub fn apply(&self, checked: Vec<Checked>) -> Vec<Checked> {
        checked
            .into_iter()
            .map(|mut item| {
                if let Outcome::Fired(findings) = &mut item.outcome {
                    findings.retain(|finding| !self.hide(&item.id, finding));
                    if findings.is_empty() {
                        item.outcome = Outcome::Clean;
                    }
                }
                item
            })
            .collect()
    }

    pub fn notes(self) -> Vec<Note> {
        let places = self.places.into_iter().filter_map(|place| {
            let about = match place.findings {
                Some(0) if place.repeatable => About::Idle { rule: place.rule },
                None | Some(0) => return None,
                Some(findings) => About::Ignored {
                    rule: place.rule,
                    reason: place.reason,
                    findings,
                },
            };
            Some(Note {
                path: place.path,
                line: place.line,
                about,
            })
        });
        places.chain(self.refused).collect()
    }
}

impl Place {
    fn hides(&self, finding: &Finding) -> bool {
        let path = finding.path.as_ref();
        path.is_some_and(|path| astgrep::slashed(&path.to_string_lossy()) == self.path)
            && finding.line.is_some_and(|line| self.covers.contains(&line))
    }
}

/// Whether a comment can ignore the rule: it runs, and its findings name a line.
fn ignorable(resolved: &Resolved) -> Result<(), String> {
    let id = &resolved.id;
    match (&resolved.rule.check, resolved.rule.status) {
        (Check::Steer(_), _) => Err(for_commands(id)),
        (_, Status::Proposed) => Err(format!(
            "{id} is only proposed and finds nothing yet; remove the comment"
        )),
        (_, Status::Retired) => Err(format!("{id} is retired; remove the comment")),
        (Check::Native { .. }, _) => Err(format!(
            "{id} runs another tool and names no line; use that tool's own ignore comment"
        )),
        (Check::Diff { .. }, _) => Err(format!(
            "{id} judges which files change together, not a line; use oncebitten exception add"
        )),
        (Check::AstGrep { .. } | Check::Judge { .. }, Status::Active) => Ok(()),
    }
}

fn for_commands(id: &str) -> String {
    format!("{id} judges what the agent does, not code; remove the comment")
}

/// Whether ignore comments in the file at `rel` can be read: the languages of the code rules.
pub fn readable(rel: &str) -> bool {
    SupportLang::from_path(rel).is_some()
}

/// The ignore comments in `source`, the text at the repo-relative path `rel`.
pub fn read(rel: &str, source: &str) -> Vec<Comment> {
    if !source.contains(MARKER) {
        return Vec::new();
    }
    let Some(lang) = SupportLang::from_path(rel) else {
        return Vec::new();
    };
    let grep = lang.ast_grep(source);
    let spans = grep
        .root()
        .dfs()
        .filter(|node| COMMENT_KINDS.contains(&node.kind().as_ref()))
        .map(|node| {
            let span = node.range();
            span.start..span.start + source[span].trim_end().len()
        })
        .collect();
    among(source, spans)
}

/// The ignore comments among the comments of `source`, given as byte ranges.
pub(crate) fn among(source: &str, spans: Vec<Range<usize>>) -> Vec<Comment> {
    let line_of = |offset: usize| source[..offset].matches('\n').count() + 1;
    let mut code = source.as_bytes().to_vec();
    let mut commented = BTreeSet::new();
    for span in &spans {
        commented.extend(line_of(span.start)..=line_of(span.end));
        for byte in &mut code[span.clone()] {
            if *byte != b'\n' {
                *byte = b' ';
            }
        }
    }
    let code: Vec<Vec<u8>> = code
        .split(|byte| *byte == b'\n')
        .map(|line| {
            let mut line = line.to_vec();
            line.retain(|byte| !byte.is_ascii_whitespace());
            line
        })
        .collect();
    // JSX wraps a comment in braces: `{/* ... */}`.
    let only_comment = |line: usize| {
        commented.contains(&line)
            && code
                .get(line - 1)
                .is_some_and(|code| code.is_empty() || code == b"{}")
    };
    spans
        .into_iter()
        .filter_map(|span| {
            let (first, last) = (line_of(span.start), line_of(span.end));
            let covers = if !only_comment(first) {
                first..=first
            } else if !only_comment(last) {
                last..=last
            } else {
                let mut end = last + 1;
                while only_comment(end) {
                    end += 1;
                }
                last + 1..=end
            };
            Some(Comment {
                line: first,
                covers,
                written: written(&source[span])?,
            })
        })
        .collect()
}

/// `read` for the files among `paths` in the folder `repo`.
pub fn read_files(repo: &Path, paths: &[String]) -> Comments {
    let paths = paths.iter().filter(|path| readable(path));
    paths
        .filter_map(|path| {
            let file = repo.join(path.split('/').collect::<PathBuf>());
            let found = read(path, &std::fs::read_to_string(file).ok()?);
            (!found.is_empty()).then(|| (path.clone(), found))
        })
        .collect()
}

/// Whether one of `comments` ignores the rule `id` for a finding on `line`.
pub fn covered(comments: &[Comment], id: &str, line: usize) -> bool {
    comments.iter().any(|comment| {
        comment.covers.contains(&line)
            && comment
                .written
                .as_ref()
                .is_ok_and(|(name, _)| names(name, id))
    })
}

fn names(name: &str, id: &str) -> bool {
    name == id || id.strip_prefix(LOCAL_PREFIX) == Some(name)
}

/// Whether one of `comments`, those of the script at `at`, ignores the rule `id`
/// for the command there. Adds what it says, or why one there does not count.
pub(crate) fn at(comments: &[Comment], id: &str, at: &Origin, notes: &mut Vec<Note>) -> bool {
    let mut held = false;
    for comment in comments.iter().filter(|c| c.covers.contains(&at.line)) {
        let about = match &comment.written {
            Ok((name, reason)) if names(name, id) => {
                held = true;
                About::Ignored {
                    rule: id.to_owned(),
                    reason: reason.clone(),
                    findings: 1,
                }
            }
            Ok(_) => continue,
            Err(why) => About::Refused(why.clone()),
        };
        let note = Note {
            path: at.file.to_string(),
            line: comment.line,
            about,
        };
        if !notes.contains(&note) {
            notes.push(note);
        }
    }
    held
}

/// What a comment that starts with the marker says; `None` for any other, doc comments included.
fn written(comment: &str) -> Option<Result<(String, String), String>> {
    let body = comment
        .strip_prefix("//")
        .or_else(|| comment.strip_prefix('#'))
        .or_else(|| comment.strip_prefix("/*")?.strip_suffix("*/"))?;
    let rest = body.trim_start().strip_prefix(MARKER)?;
    if !rest.is_empty() && !rest.starts_with([' ', '\t', '\r', '\n', ':']) {
        return None;
    }
    let (rule, reason) = rest.split_once(':').unwrap_or((rest, ""));
    let rule = rule.trim();
    let reason = reason
        .lines()
        .map(|line| line.trim().trim_start_matches('*').trim_start())
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let one = rule.split('/').count() <= 2 && rule.split('/').all(is_kebab_case);
    Some(if !one {
        Err(format!("it does not name one rule; {FORM}"))
    } else if !reason.contains(char::is_alphanumeric) {
        Err(format!("it gives no reason; {FORM}"))
    } else {
        Ok((rule.to_owned(), reason))
    })
}

/// How many findings the comments hide.
pub fn hidden(notes: &[Note]) -> usize {
    let counts = notes.iter().map(|note| match note.about {
        About::Ignored { findings, .. } => findings,
        _ => 0,
    });
    counts.sum()
}

/// The warnings: one per rule for the places it is ignored at, one per rule for
/// the comments it no longer needs, and one per comment that does not count.
pub fn describe(notes: &[Note]) -> Vec<String> {
    let mut ignored: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    let mut idle: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    let mut refused = Vec::new();
    for note in notes {
        let at = format!("{}:{}", note.path, note.line);
        match &note.about {
            About::Ignored {
                rule,
                reason,
                findings,
            } => {
                let more = match findings {
                    1 => String::new(),
                    more => format!(" ({more} findings)"),
                };
                let places = ignored.entry(rule).or_default();
                places.push(format!("{at}: {reason}{more}"));
            }
            About::Idle { rule } => idle.entry(rule).or_default().push(at),
            About::Refused(why) => {
                refused.push(format!("{at}: this {MARKER} does not count: {why}"));
            }
        }
    }
    let count = |places: &[String]| match places.len() {
        1 => "1 place".to_owned(),
        more => format!("{more} places"),
    };
    let ignored = ignored.into_iter().map(|(rule, places)| {
        format!(
            "{rule} is ignored in code at {}, so what it finds there does not count:\n{}",
            count(&places),
            places.join("\n")
        )
    });
    let idle = idle.into_iter().map(|(rule, places)| {
        format!(
            "{rule} finds nothing at {} where a comment ignores it; remove the comment:\n{}",
            count(&places),
            places.join("\n")
        )
    });
    ignored
        .chain(idle)
        .chain(refused)
        .map(|text| check::terminal_safe(&text))
        .collect()
}
