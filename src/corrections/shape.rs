//! Token-level reading of a hunk pair: what kind of edit it is (move,
//! format, rename, extraction, rewrite) and its normalised before => after
//! shape, so one rewrite applied in many places has one key.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use regex::Regex;

/// Shorter lines repeat by chance (`}`, `Ok(())`), so they never prove a move.
const MIN_MOVED_CHARS: usize = 10;
/// Fewer tokens than this match other hunks by chance.
const MIN_EXTRACT_TOKENS: usize = 8;
const MOVE_SIMILARITY: f64 = 0.8;
/// Identifiers left unmasked so a shape keeps its structure readable.
const KEYWORDS: &[&str] = &[
    "let", "mut", "fn", "pub", "if", "else", "match", "for", "while", "in", "return", "use",
    "Some", "None", "Ok", "Err", "self", "Self", "true", "false", "def", "const", "var",
    "function", "import", "from", "await", "async", "new", "class", "impl", "struct",
];
/// Call names that carry no API choice of their own.
const NOT_APIS: &[&str] = &[
    "if",
    "while",
    "for",
    "match",
    "switch",
    "return",
    "fn",
    "function",
    "def",
    "Some",
    "Ok",
    "Err",
    "Box",
    "Vec",
    "vec!",
    "format!",
    "println!",
    "eprintln!",
    "assert!",
    "assert_eq!",
    "assert_ne!",
    "matches!",
    "write!",
    "writeln!",
    "print",
    "len",
    "new",
    "bail!",
    "anyhow!",
    "ensure!",
    "debug_assert!",
];
/// Methods so common that dropping one in a rewrite names no API choice.
const COMMON_METHODS: &[&str] = &[
    "clone",
    "map",
    "collect",
    "iter",
    "into_iter",
    "iter_mut",
    "to_string",
    "to_owned",
    "as_str",
    "as_ref",
    "as_deref",
    "as_bytes",
    "get",
    "push",
    "insert",
    "contains",
    "filter",
    "join",
    "is_empty",
    "len",
    "trim",
    "split",
    "split_once",
    "lines",
    "chars",
    "ok",
    "ok_or",
    "ok_or_else",
    "and_then",
    "map_err",
    "unwrap_or",
    "unwrap_or_default",
    "unwrap_or_else",
    "context",
    "with_context",
    "display",
    "push_str",
    "extend",
    "find",
    "any",
    "all",
    "starts_with",
    "ends_with",
    "strip_prefix",
    "strip_suffix",
    "replace",
    "to_lowercase",
    "first",
    "last",
    "keys",
    "values",
    "entry",
    "or_default",
    "or_insert",
    "then",
    "rev",
    "sort",
    "retain",
];

static TOKEN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"[A-Za-z_][A-Za-z0-9_]*!?|\d[\w.]*|"(?:[^"\\]|\\.)*"|'(?:[^'\\]|\\.)*'|\S"#)
        .expect("token regex compiles")
});
static CALL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(\.)?([A-Za-z_][A-Za-z0-9_]*(?:::[A-Za-z_][A-Za-z0-9_]*)*)(!)?\s*\(")
        .expect("call regex compiles")
});

/// What one hunk pair is, read from its tokens and the rest of its commit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Edit {
    /// The removed lines reappear unchanged elsewhere in the commit and the
    /// hunk adds nothing: no transformation, no rule.
    Move,
    /// Only line breaks or spacing differ: no rule.
    Format,
    /// Identifiers renamed consistently, everything else equal.
    Rename,
    /// The removed tokens reappear in lines the commit added elsewhere, as
    /// when code moves into a new function and a call takes its place.
    Extract,
    /// Every removed token is still there and more were added: the earlier
    /// line was extended (an import, an argument), not undone.
    Extend,
    Rewrite,
}

impl Edit {
    pub fn as_str(self) -> &'static str {
        match self {
            Edit::Move => "move",
            Edit::Format => "format",
            Edit::Rename => "rename",
            Edit::Extract => "extract",
            Edit::Extend => "extend",
            Edit::Rewrite => "rewrite",
        }
    }

    /// Whether the edit carries no rule at all.
    pub fn is_noise(self) -> bool {
        matches!(self, Edit::Move | Edit::Format)
    }
}

pub fn tokens(lines: &[String]) -> Vec<String> {
    lines
        .iter()
        .flat_map(|line| TOKEN.find_iter(line).map(|m| m.as_str().to_owned()))
        .collect()
}

fn is_word(token: &str) -> bool {
    token
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
}

fn is_literal(token: &str) -> bool {
    token
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_digit() || c == '"' || c == '\'')
}

/// Classifies `before` (lines the hunk removed) against `after` (lines it
/// added), given every other hunk's added lines in the same commit and the
/// commit's removed and added tokens.
pub fn classify(
    before: &[String],
    after: &[String],
    elsewhere_added: &[String],
    commit_removed: &[String],
    commit_added: &[String],
) -> Edit {
    let squash = |lines: &[String]| -> String {
        lines
            .iter()
            .flat_map(|l| l.chars())
            .filter(|c| !c.is_whitespace())
            .collect()
    };
    if !after.is_empty() && squash(before) == squash(after) {
        return Edit::Format;
    }
    let elsewhere: BTreeSet<&str> = elsewhere_added.iter().map(|l| l.trim()).collect();
    let substantive: Vec<&str> = before
        .iter()
        .map(|l| l.trim())
        .filter(|l| l.chars().filter(|c| !c.is_whitespace()).count() >= MIN_MOVED_CHARS)
        .collect();
    let before_tokens = tokens(before);
    let all_moved =
        !substantive.is_empty() && substantive.iter().all(|line| elsewhere.contains(line));
    if after.is_empty() && all_moved {
        return Edit::Move;
    }
    if after.is_empty()
        && before_tokens.len() >= MIN_EXTRACT_TOKENS
        && jaccard(&before_tokens, &tokens(elsewhere_added)) >= MOVE_SIMILARITY
    {
        return Edit::Move;
    }
    if is_rename(before, after, commit_removed, commit_added) {
        return Edit::Rename;
    }
    let after_tokens = tokens(after);
    if after_tokens.len() > before_tokens.len() && contains_all(&after_tokens, &before_tokens) {
        return Edit::Extend;
    }
    if before_tokens.len() >= MIN_EXTRACT_TOKENS
        && contains_all(&tokens(elsewhere_added), &before_tokens)
    {
        return Edit::Extract;
    }
    Edit::Rewrite
}

fn jaccard(a: &[String], b: &[String]) -> f64 {
    let a: BTreeSet<&String> = a.iter().collect();
    let b: BTreeSet<&String> = b.iter().collect();
    if a.is_empty() {
        return 0.0;
    }
    a.intersection(&b).count() as f64 / a.len() as f64
}

fn counts(tokens: &[String]) -> BTreeMap<&str, usize> {
    let mut out = BTreeMap::new();
    for token in tokens {
        *out.entry(token.as_str()).or_insert(0) += 1;
    }
    out
}

/// Whether the multiset `needle` fits inside `haystack`.
fn contains_all(haystack: &[String], needle: &[String]) -> bool {
    let have = counts(haystack);
    counts(needle)
        .into_iter()
        .all(|(token, n)| have.get(token).copied().unwrap_or(0) >= n)
}

/// A rename maps each old identifier to one new one and back, changes
/// nothing else, and removes every old name from the commit's code: one
/// call swapped in one place is a rewrite, not a rename.
fn is_rename(
    before: &[String],
    after: &[String],
    commit_removed: &[String],
    commit_added: &[String],
) -> bool {
    let (b, a) = (tokens(before), tokens(after));
    if b.len() != a.len() || b == a {
        return false;
    }
    let mut forward: BTreeMap<&str, &str> = BTreeMap::new();
    let mut backward: BTreeMap<&str, &str> = BTreeMap::new();
    for (old, new) in b.iter().zip(&a) {
        if old == new {
            continue;
        }
        if !is_word(old) || !is_word(new) {
            return false;
        }
        if *forward.entry(old).or_insert(new) != new || *backward.entry(new).or_insert(old) != old {
            return false;
        }
    }
    let removed = counts(commit_removed);
    let added: BTreeSet<&str> = commit_added.iter().map(String::as_str).collect();
    forward
        .keys()
        .all(|old| !added.contains(old) && removed.get(old).copied().unwrap_or(0) >= 2)
}

/// The identifiers renamed in a rename, old to new, in order of appearance.
pub fn renamed(before: &[String], after: &[String]) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for (old, new) in tokens(before).into_iter().zip(tokens(after)) {
        if old != new && !out.iter().any(|(o, _)| *o == old) {
            out.push((old, new));
        }
    }
    out
}

/// The before => after shape: literals become `L`, identifiers on both
/// sides become `I`, so the same rewrite of different names shares a shape.
/// The identifiers only one side has are the transformation and stay.
pub fn normalise(before: &[String], after: &[String]) -> (String, String) {
    let (b, a) = (tokens(before), tokens(after));
    let shared: BTreeSet<&String> = b
        .iter()
        .filter(|t| is_word(t))
        .collect::<BTreeSet<_>>()
        .intersection(&a.iter().filter(|t| is_word(t)).collect())
        .copied()
        .collect();
    let mask = |tokens: &[String]| -> String {
        tokens
            .iter()
            .map(|t| {
                if is_literal(t) {
                    "L"
                } else if shared.contains(t) && !KEYWORDS.contains(&t.as_str()) {
                    "I"
                } else {
                    t.as_str()
                }
            })
            .collect::<Vec<_>>()
            .join(" ")
    };
    (mask(&b), mask(&a))
}

/// Calls in `before` whose name `after` no longer has, as `.name()`,
/// `name!` or `name()`: the API a correction or rewrite moved away from.
/// A function whose definition `removed` holds was renamed or deleted, not
/// avoided, so its calls do not count.
pub fn dropped_calls(before: &[String], after: &[String], removed: &[String]) -> Vec<String> {
    let after_text = after.join("\n");
    let removed_text = removed.join("\n");
    let mut out = Vec::new();
    for line in before {
        let trimmed = line.trim_start();
        if ["//", "#", "/*", "*", "--"]
            .iter()
            .any(|p| trimmed.starts_with(p))
        {
            continue;
        }
        for caps in CALL.captures_iter(line) {
            let name = &caps[2];
            let bang = caps.get(3).is_some();
            let method = caps.get(1).is_some();
            let shown = if bang {
                format!("{name}!")
            } else {
                name.to_owned()
            };
            let leaf = name.rsplit("::").next().unwrap_or(name);
            let defined = ["fn ", "def ", "function "]
                .iter()
                .any(|kw| removed_text.contains(&format!("{kw}{leaf}")));
            if NOT_APIS.contains(&shown.as_str())
                || (method && COMMON_METHODS.contains(&name))
                || defined
                || after_text.contains(name)
            {
                continue;
            }
            let code = if bang {
                format!("{name}!")
            } else if caps.get(1).is_some() {
                format!(".{name}()")
            } else {
                format!("{name}()")
            };
            if !out.contains(&code) {
                out.push(code);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &str) -> Vec<String> {
        text.lines().map(str::to_owned).collect()
    }

    #[test]
    fn one_call_swap_is_a_rewrite_and_masks_shared_names() {
        let before = lines("let text = read(path).unwrap();");
        let after = lines("let text = read(path)?;");
        let edit = classify(&before, &after, &[], &tokens(&before), &tokens(&after));
        assert_eq!(edit, Edit::Rewrite);
        let (b, a) = normalise(&before, &after);
        assert_eq!(b, "let I = I ( I ) . unwrap ( ) ;");
        assert_eq!(a, "let I = I ( I ) ? ;");
        assert_eq!(dropped_calls(&before, &after, &[]), vec![".unwrap()"]);
    }

    #[test]
    fn a_name_changed_everywhere_is_a_rename() {
        let before = lines("let total = count(items);");
        let after = lines("let sum = count(items);");
        let removed = tokens(&lines("let total = count(items);\nuse(total);"));
        let added = tokens(&lines("let sum = count(items);\nuse(sum);"));
        assert_eq!(
            classify(&before, &after, &[], &removed, &added),
            Edit::Rename
        );
        assert_eq!(
            renamed(&before, &after),
            vec![("total".to_owned(), "sum".to_owned())]
        );
    }

    #[test]
    fn moved_and_rewrapped_lines_carry_no_rule() {
        let before = lines("    let config = load_config(&path)?;");
        let elsewhere = lines("let config = load_config(&path)?;");
        assert_eq!(classify(&before, &[], &elsewhere, &[], &[]), Edit::Move);
        let wrapped = lines("let config =\n    load_config(&path)?;");
        assert_eq!(classify(&before, &wrapped, &[], &[], &[]), Edit::Format);
    }

    #[test]
    fn a_line_that_only_gains_tokens_is_an_extension() {
        let before = lines("use anyhow::{Context, Result};");
        let after = lines("use anyhow::{bail, Context, Result};");
        assert_eq!(classify(&before, &after, &[], &[], &[]), Edit::Extend);
    }

    #[test]
    fn code_moved_into_a_new_function_is_an_extraction() {
        let before = lines("let out = Command::new(\"git\").args(args).output()?;");
        let after = lines("let out = git(args)?;");
        let elsewhere = lines(
            "fn git(args: &[&str]) -> Result<Output> {\n    let out = Command::new(\"git\").args(args).output()?;\n    Ok(out)\n}",
        );
        assert_eq!(
            classify(&before, &after, &elsewhere, &[], &[]),
            Edit::Extract
        );
    }
}
