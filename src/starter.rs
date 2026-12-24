//! What the shipped starter rules find in a repository, so `setup` can end
//! with a real finding. Reads tracked files in process and runs no project code.

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{anyhow, Result};

use crate::check;
use crate::config::Inputs;
use crate::engine::astgrep::Scanner;
use crate::hits;
use crate::rules;
use crate::store::HitsRow;

/// Setup waits at most this long; the report says how many files it read.
pub const TIME_LIMIT: Duration = Duration::from_secs(3);
/// Larger tracked files are generated or data, and slow to parse.
const FILE_LIMIT: u64 = 1024 * 1024;
/// What `rust-no-unwrap` looks for, without the clippy build that rule runs.
/// Clippy skips test code there, so this does too.
const UNWRAP_CHECK: &str = r#"
id: rust-no-unwrap
language: rust
severity: error
message: do not call unwrap
ignores: ["**/tests/**", "**/benches/**", "**/examples/**", "**/tests.rs", "**/test.rs"]
rule:
  pattern: $X.unwrap()
  not:
    inside:
      stopBy: end
      follows:
        kind: attribute_item
        regex: '^#\[(cfg\(.*\btest\b|([\w:]+::)?test\b)'
        not: { regex: 'not\(\s*test' }
        stopBy: { not: { kind: attribute_item } }
"#;

/// A shipped rule this scan can run on any repository.
struct Starter {
    id: &'static str,
    /// Text every hit contains; a file without it is not parsed.
    needle: &'static str,
    /// The rule as a person would say it; `None` when hits are often on purpose.
    sentence: Option<&'static str>,
    /// `None` reads the example's own `check.yml`.
    check: Option<&'static str>,
}

/// In the order the example sentence is picked.
const STARTERS: [Starter; 5] = [
    Starter {
        id: "py-utcnow",
        needle: "utcnow",
        sentence: Some("Never use datetime.utcnow(), use datetime.now(UTC)"),
        check: None,
    },
    Starter {
        id: "js-moment",
        needle: "moment",
        sentence: Some("Never import moment, use date-fns"),
        check: None,
    },
    Starter {
        id: "ts-no-as-any",
        needle: "any",
        sentence: Some("Never cast to any, use the real type"),
        check: None,
    },
    Starter {
        id: "rust-no-unwrap",
        needle: "unwrap",
        sentence: Some("Never call unwrap(), return the error with ?"),
        check: Some(UNWRAP_CHECK),
    },
    Starter {
        id: "py-no-print",
        needle: "print",
        sentence: None,
        check: None,
    },
];

/// One starter rule whose language the repository uses, and what it found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub id: &'static str,
    pub sentence: Option<&'static str>,
    pub hits: HitsRow,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Survey {
    pub found: Vec<Found>,
    /// Files in a starter rule's language, and how many the scan reached.
    pub files: usize,
    pub read: usize,
}

impl Survey {
    pub fn hits(&self, id: &str) -> Option<&HitsRow> {
        self.found
            .iter()
            .find(|found| found.id == id && found.hits.count > 0)
            .map(|found| &found.hits)
    }
}

/// Runs the starter rules that fit on the tracked files of `root`, for at most `limit`.
pub fn survey(inputs: &Inputs, root: &Path, limit: Duration) -> Result<Survey> {
    let start = Instant::now();
    let mut rules = Vec::new();
    for starter in &STARTERS {
        let text = match starter.check {
            Some(text) => text,
            None => rules::example_text(starter.id, "check.yml")
                .ok_or_else(|| anyhow!("example {} has no check file", starter.id))?,
        };
        let scanner = Scanner::new(text, starter.id).map_err(|error| anyhow!(error))?;
        rules.push((starter, scanner, Vec::new()));
    }
    let mut paths = check::without_rule_dirs(check::git_names(inputs, root, &["ls-files", "-z"])?);
    paths.retain(|path| rules.iter().any(|(_, scanner, _)| scanner.applies(path)));
    rules.retain(|(_, scanner, _)| paths.iter().any(|path| scanner.applies(path)));
    let mut read = 0;
    for path in &paths {
        if start.elapsed() >= limit {
            break;
        }
        read += 1;
        let file = root.join(path);
        // A tracked symlink may point outside the repository.
        let small = fs::symlink_metadata(&file)
            .is_ok_and(|meta| meta.is_file() && meta.len() <= FILE_LIMIT);
        let Some(source) = small.then(|| fs::read_to_string(&file).ok()).flatten() else {
            continue;
        };
        for (starter, scanner, findings) in &mut rules {
            if source.contains(starter.needle) && scanner.applies(path) {
                findings.extend(scanner.scan(path, &source));
            }
        }
    }
    Ok(Survey {
        found: rules
            .into_iter()
            .map(|(starter, _, findings)| Found {
                id: starter.id,
                sentence: starter.sentence,
                hits: hits::summarize(&findings),
            })
            .collect(),
        files: paths.len(),
        read,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unwraps_in_test_code_do_not_count() {
        let scanner = Scanner::new(UNWRAP_CHECK, "rust-no-unwrap").unwrap();
        let lines = |source: &str| -> Vec<_> {
            let found = scanner.scan("src/lib.rs", source);
            found
                .into_iter()
                .map(|finding| finding.line.unwrap())
                .collect()
        };
        assert_eq!(
            lines("fn a() {\n    b().unwrap();\n}\n\n#[cfg(test)]\nmod tests {\n    fn c() {\n        d().unwrap();\n    }\n}\n"),
            [2]
        );
        assert!(lines("#[tokio::test]\n#[ignore]\nasync fn c() { d().unwrap(); }\n").is_empty());
        assert_eq!(lines("#[test]\nfn c() {}\nfn a() { b().unwrap(); }\n"), [3]);
        for path in [
            "tests/it.rs",
            "crates/x/tests/a.rs",
            "src/parse/tests.rs",
            "benches/b.rs",
        ] {
            assert!(!scanner.applies(path), "{path}");
        }
        assert!(scanner.applies("src/main.rs"));
    }
}
