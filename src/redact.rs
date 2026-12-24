use std::sync::LazyLock;

use regex::{Captures, Regex};

pub const REDACTED: &str = "[redacted]";
/// Secrets their own format gives away; the whole match goes.
const TOKENS: &[&str] = &[
    // Private key block, also one cut off before its end line.
    r"(?s)-----BEGIN [A-Z ]*PRIVATE KEY(?: BLOCK)?-----.*?(?:-----END [A-Z ]*PRIVATE KEY(?: BLOCK)?-----|\z)",
    // GitHub, GitLab
    r"\bgh[pousr]_[A-Za-z0-9]{30,}",
    r"\bgithub_pat_[A-Za-z0-9_]{22,}",
    r"\bgl(?:pat|rt|dt|ptt|cbt|ft|soat|agent|oas|imt|ffct)-[A-Za-z0-9_-]{20,}",
    // AWS access key id, Google
    r"\b(?:AKIA|ASIA)[A-Z0-9]{16}\b",
    r"\bAIza[A-Za-z0-9_-]{35}",
    r"\bya29\.[A-Za-z0-9_-]{20,}",
    // Slack
    r"\bxox[abeoprs]-[A-Za-z0-9-]{10,}",
    r"\bhooks\.slack\.com/services/[A-Za-z0-9/]+",
    // OpenAI and Anthropic, Stripe, Hugging Face
    r"\bsk-[A-Za-z0-9_-]{20,}",
    r"\b[rs]k_(?:live|test)_[A-Za-z0-9]{10,}",
    r"\bhf_[A-Za-z0-9]{30,}",
    // npm, PyPI, crates.io
    r"\bnpm_[A-Za-z0-9]{36}",
    r"\bpypi-[A-Za-z0-9_-]{50,}",
    r"\bcio[A-Za-z0-9]{32}\b",
    // JSON Web Token
    r"\beyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]*",
];
/// Lowercase text one of which every pattern needs. Capture runs on each tool
/// call, so text without any of them skips compiling the patterns.
const HINTS: &[&str] = &[
    "token",
    "secret",
    "passw",
    "passphrase",
    "key",
    "authorization",
    "bearer",
    "cookie",
    "://",
    "curl",
    "ghp_",
    "gho_",
    "ghu_",
    "ghs_",
    "ghr_",
    "github_pat_",
    "glpat-",
    "glrt-",
    "gldt-",
    "glptt-",
    "glcbt-",
    "glft-",
    "glsoat-",
    "glagent-",
    "gloas-",
    "glimt-",
    "glffct-",
    "akia",
    "asia",
    "aiza",
    "ya29.",
    "xox",
    "hooks.slack.com",
    "sk-",
    "k_live_",
    "k_test_",
    "hf_",
    "npm_",
    "pypi-",
    "cio",
    "eyj",
];
const NAME: &str =
    r"(?:token|secret|password|passwd|passphrase|(?:api|access|private|secret)[_-]?key)";
const VALUE: &str = r#"(?P<value>"[^"]*"?|'[^']*'?|[^\s"'`;|&=\\][^\s"'`;|&\\]*)"#;
/// `VALUE` after a flag, where a leading dash starts the next flag.
const FLAG_VALUE: &str = r#"(?P<value>"[^"]*"?|'[^']*'?|[^\s"'`;|&=\\-][^\s"'`;|&\\]*)"#;
const QUOTED: &str = r#"(?P<value>"[^"]*"?|'[^']*'?)"#;

static TOKEN: LazyLock<Regex> = LazyLock::new(|| compile(&TOKENS.join("|")));
/// Secrets the text before them gives away; only the `value` group goes.
static LABELLED: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        r#"(?i)\bauthorization["'\\]*\s*[:=]\s*["'\\]*(?:(?:bearer|basic|token|digest)\s+)?(?P<value>[^\s"'\\]+)"#.to_string(),
        r"(?i)\bbearer\s+(?P<value>[A-Za-z0-9._~+/=-]{16,})".to_string(),
        r#"(?i)\bcookie:[ \t]*(?P<value>[^"'\n&|]+)"#.to_string(),
        r#"://[^\s/:@"']*:(?P<value>[^\s/@"']+)@"#.to_string(),
        r#"\bcurl\b[^|;&\n]*?\s(?:-u|--user)[\s=]*["']?[^\s:"']+:(?P<value>[^\s"']+)"#.to_string(),
        format!(r"(?i)--[a-z0-9-]*{NAME}\s+{FLAG_VALUE}"),
        format!(r#"(?i){NAME}(?:\\?["'])?\s*=\s*(?:\\["'])?{VALUE}"#),
        // A colon without a space is a path (`token::parse`), not an assignment.
        format!(r#"(?i){NAME}(?:\\?["'])?\s*:\s+(?:\\["'])?{VALUE}"#),
        format!(r#"(?i){NAME}(?:\\?["'])?\s*:{QUOTED}"#),
        format!(r#"(?i){NAME}\\["']\s*:\s*\\["'](?P<value>[^"'\\]+)"#),
    ]
    .iter()
    .map(|pattern| compile(pattern))
    .collect()
});

/// `text` with every known secret format replaced by `[redacted]`. Running it
/// twice changes nothing more. docs/capture.md lists what it finds.
pub fn redact(text: &str) -> String {
    if !hinted(text) {
        return text.to_string();
    }
    let mut out = TOKEN.replace_all(text, REDACTED).into_owned();
    for pattern in LABELLED.iter() {
        out = pattern.replace_all(&out, hide_value).into_owned();
    }
    out
}

/// `text` without the secrets their own format gives away. It keeps the line
/// count, and code such as `token = next()`, which `redact` would hide.
pub fn tokens(text: &str) -> String {
    if !hinted(text) {
        return text.to_string();
    }
    TOKEN
        .replace_all(text, |found: &Captures| {
            format!("{REDACTED}{}", "\n".repeat(found[0].matches('\n').count()))
        })
        .into_owned()
}

/// The 1-based line where `redact` first finds something to hide.
pub fn first_line(text: &str) -> Option<usize> {
    let hidden = redact(text);
    if hidden == text {
        return None;
    }
    let same = text
        .bytes()
        .zip(hidden.bytes())
        .take_while(|(a, b)| a == b)
        .count();
    let before = &text.as_bytes()[..same];
    Some(before.iter().filter(|byte| **byte == b'\n').count() + 1)
}

fn hinted(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    HINTS.iter().any(|hint| lower.contains(hint))
}

fn compile(pattern: &str) -> Regex {
    Regex::new(pattern).expect("a static regex compiles")
}

/// The match with its `value` group hidden. A reference such as `$TOKEN` or
/// `<token>` names a secret without holding it, so it stays.
fn hide_value(found: &Captures) -> String {
    let whole = found.get(0).expect("group 0 is the match");
    let value = found.name("value").expect("every pattern has a value");
    let bare = value.as_str().trim_start_matches(['"', '\'']);
    if bare.is_empty() || bare.starts_with(['$', '<']) || bare.starts_with(REDACTED) {
        return whole.as_str().to_string();
    }
    let start = value.start() - whole.start();
    let end = value.end() - whole.start();
    let text = whole.as_str();
    format!("{}{REDACTED}{}", &text[..start], &text[end..])
}
