//! Runs one rule on one fixture file and reports the result as JSON. The
//! `oncebitten-checker` binary prints it for a replay; `gate pr` calls it in
//! process to rerun the fixtures. It parses and matches text and starts no process.

use std::path::Path;

use ast_grep_core::tree_sitter::LanguageExt;
use ast_grep_core::Language;
use ast_grep_language::SupportLang;
use serde_json::{json, Value};

use crate::engine::{astgrep, diff, Outcome};
use crate::replay::CheckKind;
use crate::rule::read_diff_rule;

/// Checks `file` and reports it as `shown`, the path the rule's globs match.
/// An error becomes a report with `"status": "error"`.
pub fn report(kind: CheckKind, rule: &Path, file: &Path, shown: &str) -> Value {
    let checked = match kind {
        CheckKind::AstGrep => check(rule, file, shown),
        CheckKind::Diff => check_diff(rule, file, shown),
    };
    checked.unwrap_or_else(|reason| error(shown, &reason))
}

pub fn error(shown: &str, reason: &str) -> Value {
    json!({"status": "error", "file": shown, "reason": reason})
}

fn check(rule_path: &Path, file: &Path, target: &str) -> Result<Value, String> {
    let shown = rule_path.display().to_string();
    let yaml =
        std::fs::read_to_string(rule_path).map_err(|error| format!("rule {shown}: {error}"))?;
    let rules = astgrep::parse_rules(&yaml, &shown)?;
    let lang = SupportLang::from_path(Path::new(target))
        .ok_or_else(|| format!("{target}: no language for this file extension"))?;
    if !rules.iter().any(|rule| rule.language == lang) {
        return Err(format!("no rule in the file applies to {lang}"));
    }
    let collection = astgrep::collection(rules, &shown)?;
    let applicable = astgrep::select(&collection, &astgrep::slashed(target));
    let source =
        std::fs::read_to_string(file).map_err(|error| format!("input {target}: {error}"))?;
    let grep = lang.ast_grep(&source);
    let mut matches = Vec::new();
    for rule in applicable {
        for found in grep.root().find_all(&rule.matcher) {
            matches.push(json!({
                "rule": rule.id,
                "line": found.start_pos().line() + 1,
                "text": found.text(),
            }));
        }
    }
    let status = if matches.is_empty() { "clean" } else { "fired" };
    Ok(json!({"status": status, "file": target, "matches": matches}))
}

/// `file` lists changed paths, one per line.
fn check_diff(rule_path: &Path, file: &Path, target: &str) -> Result<Value, String> {
    let shown = rule_path.display().to_string();
    let rule = read_diff_rule(rule_path)
        .map_err(|error| format!("{error:#}"))?
        .ok_or_else(|| format!("rule {shown} is not engine = \"diff\""))?;
    let text = std::fs::read_to_string(file).map_err(|error| format!("input {target}: {error}"))?;
    let changed: Vec<String> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect();
    match diff::run(&rule.when_changed, &rule.require_changed, &changed) {
        Outcome::Clean => Ok(json!({"status": "clean", "file": target, "matches": []})),
        Outcome::Fired(findings) => {
            let matches: Vec<Value> = findings
                .iter()
                .map(|finding| {
                    json!({
                        "rule": rule.id,
                        "path": finding.path.as_ref().map(|path| path.display().to_string()),
                        "message": finding.message,
                    })
                })
                .collect();
            Ok(json!({"status": "fired", "file": target, "matches": matches}))
        }
        Outcome::CouldNotRun(reason) => Err(reason),
    }
}
