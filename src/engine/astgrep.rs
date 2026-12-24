use std::ops::Range;
use std::path::{Path, PathBuf};

use ast_grep_config::{from_yaml_string, GlobalRules, RuleCollection, RuleConfig};
use ast_grep_core::tree_sitter::LanguageExt;
use ast_grep_core::Language;
use ast_grep_language::SupportLang;

use super::{Finding, Outcome};

pub type Rule = RuleConfig<SupportLang>;

/// A finding with the byte span of its match in the scanned source.
pub struct Located {
    pub finding: Finding,
    pub span: Range<usize>,
    /// The ast-grep rule's `note`, a fix hint.
    pub note: Option<String>,
}

/// Runs the check file's rules on `files`, matching `files:` and `ignores:`
/// against each path as given. Gate code passes `run_in` instead.
pub fn run(check_file: &Path, files: &[PathBuf]) -> Outcome {
    let paths: Vec<(PathBuf, String)> = files
        .iter()
        .map(|file| (file.clone(), slashed(&file.display().to_string())))
        .collect();
    scan(check_file, &paths)
}

/// Runs the check file's rules on repo-relative `/`-separated paths read from `repo`.
pub fn run_in(check_file: &Path, repo: &Path, rel_paths: &[String]) -> Outcome {
    let paths: Vec<(PathBuf, String)> = rel_paths
        .iter()
        .map(|rel| (repo.join(rel.split('/').collect::<PathBuf>()), rel.clone()))
        .collect();
    // Report the repo-relative path, so output reads the same on every OS.
    match scan(check_file, &paths) {
        Outcome::Fired(findings) => Outcome::Fired(
            findings
                .into_iter()
                .map(|mut finding| {
                    finding.path = finding.path.map(|path| {
                        paths
                            .iter()
                            .find(|(file, _)| *file == path)
                            .map_or(path, |(_, rel)| PathBuf::from(rel))
                    });
                    finding
                })
                .collect(),
        ),
        other => other,
    }
}

/// Parses a check file. An empty file is an error: it defines no rule to run.
pub fn parse_rules(text: &str, shown: &str) -> Result<Vec<Rule>, String> {
    let rules: Vec<Rule> = from_yaml_string(text, &GlobalRules::default())
        .map_err(|error| format!("{shown}: {error}"))?;
    if rules.is_empty() {
        return Err(format!("{shown}: defines no rules"));
    }
    Ok(rules)
}

/// Builds the rule set that runs. Rules with `severity: off` are dropped here.
pub fn collection(rules: Vec<Rule>, shown: &str) -> Result<RuleCollection<SupportLang>, String> {
    RuleCollection::try_new(rules).map_err(|error| format!("{shown}: {error}"))
}

/// The rules that apply to a repo-relative `/`-separated path: the language
/// matches and the `files:` and `ignores:` globs admit the path.
pub fn select<'a>(collection: &'a RuleCollection<SupportLang>, rel_path: &str) -> Vec<&'a Rule> {
    collection.for_path(rel_path)
}

/// Converts path separators to `/` so globs match on every platform.
pub fn slashed(path: &str) -> String {
    path.replace('\\', "/")
}

fn scan(check_file: &Path, files: &[(PathBuf, String)]) -> Outcome {
    match scan_checked(check_file, files) {
        Ok(outcome) => outcome,
        Err(reason) => Outcome::CouldNotRun(reason),
    }
}

fn scan_checked(check_file: &Path, files: &[(PathBuf, String)]) -> Result<Outcome, String> {
    let collection = load(check_file)?;
    let mut findings = Vec::new();
    for (file, rel) in files {
        if SupportLang::from_path(rel).is_none() || select(&collection, rel).is_empty() {
            continue;
        }
        let source = std::fs::read_to_string(file)
            .map_err(|error| format!("{}: {error}", file.display()))?;
        findings.extend(
            matches(&collection, file, rel, &source)
                .into_iter()
                .map(|located| located.finding),
        );
    }
    Ok(if findings.is_empty() {
        Outcome::Clean
    } else {
        Outcome::Fired(findings)
    })
}

/// Runs the check file's rules on `source`, the text at the repo-relative
/// `/`-separated path `rel`. Findings carry `rel` as their path, as `run_in` reports.
pub fn scan_source(check_file: &Path, rel: &str, source: &str) -> Result<Vec<Located>, String> {
    let collection = load(check_file)?;
    Ok(matches(&collection, Path::new(rel), rel, source))
}

/// A check parsed once, for scanning many files.
pub struct Scanner(RuleCollection<SupportLang>);

impl Scanner {
    /// `shown` names the check in errors.
    pub fn new(text: &str, shown: &str) -> Result<Self, String> {
        collection(parse_rules(text, shown)?, shown).map(Self)
    }

    pub fn applies(&self, rel: &str) -> bool {
        SupportLang::from_path(rel).is_some() && !select(&self.0, rel).is_empty()
    }

    pub fn scan(&self, rel: &str, source: &str) -> Vec<Finding> {
        matches(&self.0, Path::new(rel), rel, source)
            .into_iter()
            .map(|located| located.finding)
            .collect()
    }
}

/// Whether any of the check file's rules selects `rel`; `false` when the file does not load.
pub fn applies(check_file: &Path, rel: &str) -> bool {
    SupportLang::from_path(rel).is_some()
        && load(check_file).is_ok_and(|collection| !select(&collection, rel).is_empty())
}

fn load(check_file: &Path) -> Result<RuleCollection<SupportLang>, String> {
    let shown = check_file.display().to_string();
    let text = std::fs::read_to_string(check_file).map_err(|error| format!("{shown}: {error}"))?;
    collection(parse_rules(&text, &shown)?, &shown)
}

fn matches(
    collection: &RuleCollection<SupportLang>,
    file: &Path,
    rel: &str,
    source: &str,
) -> Vec<Located> {
    let Some(lang) = SupportLang::from_path(rel) else {
        return Vec::new();
    };
    let grep = lang.ast_grep(source);
    let root = grep.root();
    let mut located = Vec::new();
    for rule in select(collection, rel) {
        for found in root.find_all(&rule.matcher) {
            located.push(Located {
                finding: Finding {
                    path: Some(file.to_path_buf()),
                    line: Some(found.start_pos().line() + 1),
                    message: rule.get_message(&found),
                    text: Some(found.text().to_string()),
                },
                span: found.range(),
                note: rule.note.clone(),
            });
        }
    }
    located
}
