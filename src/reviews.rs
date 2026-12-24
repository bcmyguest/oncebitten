//! `oncebitten review-comments`: themes from one pull request's review
//! comments, recorded as evidence and drafted as proposals once they recur.
//! Comment bodies stay in memory; the store keeps one theme sentence each.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::Command;
use std::sync::LazyLock;

use anyhow::{bail, Context, Result};
use ast_grep_core::Language;
use ast_grep_language::SupportLang;
use regex::Regex;

use crate::config::Inputs;
use crate::duplicates::{jaccard, SIMILARITY_THRESHOLD};
use crate::engine::{astgrep, Outcome};
use crate::evidence::{self, Cluster};
use crate::forge::{self, ReviewComment};
use crate::proof::Replayed;
use crate::proposals::{self, Recorded};
use crate::replay::Verdict;
use crate::review_agent::{self, Agent};
use crate::rule::{Check, Mode, Rule};
use crate::signal::{Signal, REVIEW_COMMENT};
use crate::store::{hex_sha256, Capture, NewEvent, Store};
use crate::triage::draft::{Draft, DraftFile, Engine};
use crate::triage::verdict::{Answer, FixKind, Generality, Verdict as TriageVerdict};

/// The `events.host` of every review theme; a pull request is its session.
pub const HOST: &str = "review";
pub const SHAPE_CO_CHANGE: &str = "co-change";
pub const SHAPE_BANNED: &str = "banned-api";
pub const SHAPE_JUDGE: &str = "judge";
pub const JUDGE_WAITS: &str = "judge drafts wait for the step 16 precision gate";
const MIN_THEME_CHARS: usize = 12;
const MAX_THEME_CHARS: usize = 300;
const MAX_THEMES_PER_COMMENT: usize = 3;
const KEY_LEN: usize = 16;
const ID_WORDS: usize = 5;
const ID_SLUG_CHARS: usize = 40;
const ID_HASH_CHARS: usize = 6;
const MAX_CODE_CHARS: usize = 60;
/// The footer babysit-pr puts on its replies: agent text, not a reviewer's.
const AGENT_REPLY_MARK: &str = "Thumbs-down this reply";
const BOT_SUFFIX: &str = "[bot]";

static RULE_LIKE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b(never|always|don't|do not|avoid|prefer|instead of|must|should|make sure|remember to|also update|in (step|sync) with)\b",
    )
    .expect("rule-like regex compiles")
});
static CO_CHANGE_VERB: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(update|keep|bump|change|edit|touch|document|sync)\w*\b")
        .expect("co-change regex compiles")
});
static BANNED: LazyLock<[Regex; 3]> = LazyLock::new(|| {
    [
        r"(?i)\b(?:don't|do not|never|avoid|stop|no)\s+(?:use\s+|using\s+|call\s+|calling\s+|add\s+|adding\s+)?`([^`]+)`",
        r"(?i)\binstead of\s+`([^`]+)`",
        r"(?i)\bprefer\s+`[^`]+`\s+(?:over|to)\s+`([^`]+)`",
    ]
    .map(|pattern| Regex::new(pattern).expect("banned regex compiles"))
});
static CODE_SPAN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"`([^`]+)`").expect("code span regex compiles"));
static BARE_PATH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[A-Za-z0-9_][A-Za-z0-9_./-]*\.[A-Za-z0-9]+").expect("path regex compiles")
});
static BULLET: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:[-*+]|\d+[.)])\s+").expect("bullet regex compiles"));
static LINE_SUFFIX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r":\d+(?:-\d+)?$").expect("line suffix regex compiles"));

/// What a theme can become: a diff rule, an ast-grep rule, or a judge rubric.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Shape {
    /// Changing `when` must also change `require`.
    CoChange {
        when: String,
        require: String,
    },
    /// `code` must not appear in files of `language`.
    Banned {
        language: SupportLang,
        code: String,
    },
    Judge,
}

/// One rule-like sentence of one comment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Theme {
    pub shape: Shape,
    pub text: String,
    /// Index of the comment in the list `themes` read.
    pub comment: usize,
    /// Position of the sentence among the comment's themes.
    pub position: usize,
}

impl Theme {
    pub fn tool(&self) -> &'static str {
        match self.shape {
            Shape::CoChange { .. } => SHAPE_CO_CHANGE,
            Shape::Banned { .. } => SHAPE_BANNED,
            Shape::Judge => SHAPE_JUDGE,
        }
    }

    /// The key of a deterministic theme. A judge theme's key depends on the
    /// themes already stored; see `judge_key`.
    fn fixed_key(&self) -> Option<String> {
        let raw = match &self.shape {
            Shape::CoChange { when, require } => format!("{SHAPE_CO_CHANGE}\0{when}\0{require}"),
            Shape::Banned { language, code } => format!("{SHAPE_BANNED}\0{language}\0{code}"),
            Shape::Judge => return None,
        };
        Some(short_hash(&raw))
    }
}

/// What `learn` did with one theme.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Learned {
    pub theme: Theme,
    pub cluster: String,
    /// Distinct pull requests that raised the theme.
    pub prs: usize,
    pub status: &'static str,
    /// The queue result when this run brought the theme to its threshold.
    pub queued: Option<std::result::Result<Recorded, String>>,
}

/// Whether a comment is a reviewer's: not a bot and not an agent's reply.
pub fn is_reviewer(comment: &ReviewComment) -> bool {
    !comment.bot
        && !comment.author.ends_with(BOT_SUFFIX)
        && !comment.body.contains(AGENT_REPLY_MARK)
}

/// The rule-like sentences of every reviewer comment, each with its shape.
/// `tracked` holds the repo's tracked paths, `/`-separated.
pub fn themes(comments: &[ReviewComment], tracked: &BTreeSet<String>) -> Vec<Theme> {
    themes_with(comments, tracked, &[])
}

/// Whether the harvest reads `comment`: a reviewer's, or a finding of a chosen agent.
pub fn reads(comment: &ReviewComment, agents: &[Agent]) -> bool {
    is_reviewer(comment) || agents.iter().any(|agent| agent.wrote(comment))
}

/// `themes`, with the findings of the chosen review `agents` read too.
pub fn themes_with(
    comments: &[ReviewComment],
    tracked: &BTreeSet<String>,
    agents: &[Agent],
) -> Vec<Theme> {
    let mut out = Vec::new();
    for (index, comment) in comments.iter().enumerate() {
        if !reads(comment, agents) {
            continue;
        }
        let body = if comment.bot {
            Cow::Owned(review_agent::prose(&comment.body))
        } else {
            Cow::Borrowed(comment.body.as_str())
        };
        let sentences = sentences(&body)
            .into_iter()
            .filter(|s| is_rule_like(s))
            .take(MAX_THEMES_PER_COMMENT);
        for (position, text) in sentences.enumerate() {
            out.push(Theme {
                shape: shape(&text, comment, tracked),
                text,
                comment: index,
                position,
            });
        }
    }
    out
}

/// A theme that two or more pull requests raised.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Repeat {
    pub text: String,
    pub prs: usize,
}

/// The themes `learn` would draft from if it read `comments`, most pull
/// requests first. `comments` are newest first; nothing is stored.
pub fn repeats(comments: &[ReviewComment], themes: &[Theme]) -> Vec<Repeat> {
    let mut judged = Vec::new();
    let mut seen: BTreeMap<String, (String, BTreeSet<u64>)> = BTreeMap::new();
    for theme in themes.iter().rev() {
        let key = theme.fixed_key().unwrap_or_else(|| {
            let key = judge_key(&theme.text, &judged);
            judged.push((key.clone(), theme.text.clone()));
            key
        });
        let entry = seen.entry(key).or_default();
        entry.0.clone_from(&theme.text);
        entry.1.insert(comments[theme.comment].pr);
    }
    let mut out: Vec<Repeat> = seen
        .into_values()
        .filter(|(_, prs)| prs.len() > 1)
        .map(|(text, prs)| Repeat {
            text,
            prs: prs.len(),
        })
        .collect();
    out.sort_by_key(|repeat| std::cmp::Reverse(repeat.prs));
    out
}

/// Records each theme as a `review-comment` event of pull request `pr`, then
/// queues a proposal for every theme this run brought to two pull requests.
/// A comment seen before stores nothing new.
#[allow(clippy::too_many_arguments)]
pub fn learn(
    store: &Store,
    inputs: &Inputs,
    repo: &Path,
    pr: u64,
    comments: &[ReviewComment],
    themes: &[Theme],
    prove: &dyn Fn(&Rule) -> Replayed,
    now: i64,
) -> Result<Vec<Learned>> {
    let repo_key = proposals::repo_key(repo);
    let session = format!("{}#{pr}", source(repo)?);
    let mut judged = stored_judge_themes(store)?;
    let mut keyed = Vec::with_capacity(themes.len());
    for theme in themes {
        let key = match theme.fixed_key() {
            Some(key) => key,
            None => judge_key(&theme.text, &judged),
        };
        let event = NewEvent {
            ts: now,
            host: HOST.to_owned(),
            session_id: session.clone(),
            repo: Some(repo_key.clone()),
            kind: REVIEW_COMMENT.to_owned(),
            tool: Some(theme.tool().to_owned()),
            summary: theme.text.clone(),
        };
        let capture = Capture {
            git_head: None,
            tool_use_id: Some(format!("{}/{}", comments[theme.comment].id, theme.position)),
        };
        let signal = Signal {
            kind: REVIEW_COMMENT,
            detail: key.clone(),
        };
        store.record_captured(&event, &[signal], &capture)?;
        if theme.shape == Shape::Judge {
            judged.push((key.clone(), theme.text.clone()));
        }
        keyed.push((
            theme,
            evidence::cluster_id(REVIEW_COMMENT, theme.tool(), &key),
        ));
    }
    let mut out = Vec::with_capacity(keyed.len());
    let mut done = BTreeSet::new();
    for (theme, id) in keyed {
        let clusters = evidence::load(store)?;
        let cluster = evidence::find(&clusters, &id)?;
        let fresh = cluster.is_candidate() && done.insert(id.clone());
        let queued = if fresh && store.proposal(&id)?.is_none() {
            let comment = &comments[theme.comment];
            Some(
                queue(store, inputs, repo, cluster, theme, comment, prove, now)
                    .map_err(|error| format!("{error:#}")),
            )
        } else {
            None
        };
        out.push(Learned {
            theme: theme.clone(),
            cluster: id,
            prs: cluster.sessions(),
            status: cluster.status(),
            queued,
        });
    }
    Ok(out)
}

/// A judge proposal is never proven: the precision gate of step 16 decides
/// it. Every other rule goes to `prove`.
pub fn prove_or_wait(rule: &Rule, prove: &dyn Fn(&Rule) -> Replayed) -> Replayed {
    match rule.check {
        Check::Judge { .. } => Replayed {
            verdict: Verdict::CouldNotRun(JUDGE_WAITS.to_owned()),
            written: None,
        },
        _ => prove(rule),
    }
}

/// The repo's tracked paths, `/`-separated, from `git ls-files`.
pub fn tracked_paths(repo: &Path) -> Result<BTreeSet<String>> {
    let output = Command::new("git")
        .args(["ls-files", "-z"])
        .current_dir(repo)
        .output()
        .context("running git ls-files")?;
    if !output.status.success() {
        bail!(
            "git ls-files failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&output.stdout)
        .split('\0')
        .filter(|path| !path.is_empty())
        .map(str::to_owned)
        .collect())
}

/// The draft for `theme`, or `None` when its comment holds too little to
/// write fixtures from: the theme then queues as a finding.
pub fn draft(theme: &Theme, comment: &ReviewComment, cluster: &str) -> Option<Draft> {
    let id = rule_id(&theme.text, cluster);
    let drafted = match &theme.shape {
        Shape::CoChange { when, require } => Some(co_change_draft(&id, &theme.text, when, require)),
        Shape::Banned { language, code } => {
            banned_draft(&id, &theme.text, *language, code, comment)
        }
        Shape::Judge => None,
    };
    drafted
        .filter(|draft| draft.validate().is_ok())
        .or_else(|| judge_draft(&id, &theme.text, comment).filter(|d| d.validate().is_ok()))
}

#[allow(clippy::too_many_arguments)]
fn queue(
    store: &Store,
    inputs: &Inputs,
    repo: &Path,
    cluster: &Cluster,
    theme: &Theme,
    comment: &ReviewComment,
    prove: &dyn Fn(&Rule) -> Replayed,
    now: i64,
) -> Result<Recorded> {
    let answer = Answer {
        verdict: TriageVerdict {
            repeatable: true,
            user_correction: false,
            root_cause: theme.text.clone(),
            proposed_fix_kind: FixKind::Lint,
            generality: Generality::Project,
            mistake_class: None,
        },
        draft: draft(theme, comment, &cluster.id),
    };
    let in_repo = Inputs {
        cwd: repo.to_path_buf(),
        vars: inputs.vars.clone(),
    };
    let prove = |rule: &Rule| prove_or_wait(rule, prove);
    proposals::record(store, &in_repo, cluster, &answer, &prove, now)
}

fn stored_judge_themes(store: &Store) -> Result<Vec<(String, String)>> {
    Ok(store
        .signals()?
        .into_iter()
        .filter(|row| row.kind == REVIEW_COMMENT && row.event.tool.as_deref() == Some(SHAPE_JUDGE))
        .map(|row| (row.detail, row.event.summary))
        .collect())
}

/// The key of a stored judge theme worded like `text`, else a new key from
/// its words: reworded comments of one theme join one cluster.
fn judge_key(text: &str, judged: &[(String, String)]) -> String {
    judged
        .iter()
        .find(|(_, stored)| jaccard(text, stored) >= SIMILARITY_THRESHOLD)
        .map(|(key, _)| key.clone())
        .unwrap_or_else(|| {
            let words: Vec<String> = crate::duplicates::tokens(text).into_iter().collect();
            short_hash(&format!("{SHAPE_JUDGE}\0{}", words.join(" ")))
        })
}

/// Where `repo`'s pull requests live: the `origin` URL without credentials,
/// else the repo path. Keys review sessions and the harvest cursor.
pub fn source(repo: &Path) -> Result<String> {
    Ok(match forge::origin_url(repo)? {
        Some(url) => without_credentials(&url),
        None => proposals::repo_key(repo),
    })
}

/// `url` without the `user:token@` of an https remote: the store keeps no
/// secrets. Worktrees of one clone share the remote, so a PR counts once.
fn without_credentials(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.to_owned();
    };
    let authority = &rest[..rest.find('/').unwrap_or(rest.len())];
    match authority.rfind('@') {
        Some(at) => format!("{scheme}://{}", &rest[at + 1..]),
        None => url.to_owned(),
    }
}

fn short_hash(text: &str) -> String {
    hex_sha256(text.as_bytes())[..KEY_LEN].to_owned()
}

/// Whether `text` states a rule. A hyphenated word ("should-fix") is a
/// label, not a rule.
fn is_rule_like(text: &str) -> bool {
    RULE_LIKE
        .find_iter(text)
        .any(|found| !text[found.end()..].starts_with('-'))
}

/// Sentences of the prose in `body`: code blocks, quotes and HTML lines
/// dropped, list markers stripped.
fn sentences(body: &str) -> Vec<String> {
    let body = body.replace(['\u{2019}', '\u{2018}'], "'");
    let mut out = Vec::new();
    let mut fenced = false;
    for line in body.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") {
            fenced = !fenced;
            continue;
        }
        if fenced || trimmed.starts_with('>') || trimmed.starts_with('<') {
            continue;
        }
        let item = BULLET.replace(trimmed, "");
        let mut start = 0;
        let chars: Vec<(usize, char)> = item.char_indices().collect();
        for (pos, &(at, c)) in chars.iter().enumerate() {
            let ends = matches!(c, '.' | '!' | '?')
                && chars
                    .get(pos + 1)
                    .is_none_or(|(_, next)| next.is_whitespace());
            if ends {
                push_sentence(&mut out, &item[start..at + c.len_utf8()]);
                start = at + c.len_utf8();
            }
        }
        push_sentence(&mut out, &item[start..]);
    }
    out
}

fn push_sentence(out: &mut Vec<String>, text: &str) {
    let text = text.trim();
    let count = text.chars().count();
    if (MIN_THEME_CHARS..=MAX_THEME_CHARS).contains(&count) {
        out.push(text.to_owned());
    }
}

fn shape(text: &str, comment: &ReviewComment, tracked: &BTreeSet<String>) -> Shape {
    if let Some(shape) = co_change(text, comment, tracked) {
        return shape;
    }
    if let Some(shape) = banned(text, comment) {
        return shape;
    }
    Shape::Judge
}

fn co_change(text: &str, comment: &ReviewComment, tracked: &BTreeSet<String>) -> Option<Shape> {
    if !CO_CHANGE_VERB.is_match(text) {
        return None;
    }
    let mut named: Vec<String> = Vec::new();
    let spans = CODE_SPAN.captures_iter(text).map(|c| c[1].to_owned());
    let bare = BARE_PATH.find_iter(text).map(|m| m.as_str().to_owned());
    for candidate in spans.chain(bare) {
        let path = LINE_SUFFIX
            .replace(candidate.trim().trim_start_matches("./"), "")
            .into_owned();
        if tracked.contains(&path) && !named.contains(&path) {
            named.push(path);
        }
    }
    let when = comment
        .path
        .clone()
        .or_else(|| (named.len() >= 2).then(|| named[0].clone()))?;
    let require = named.into_iter().find(|path| *path != when)?;
    Some(Shape::CoChange { when, require })
}

fn banned(text: &str, comment: &ReviewComment) -> Option<Shape> {
    let language = SupportLang::from_path(comment.path.as_deref()?)?;
    let code = BANNED
        .iter()
        .find_map(|regex| regex.captures(text).map(|c| c[1].trim().to_owned()))?;
    if code.is_empty() || code.chars().count() > MAX_CODE_CHARS || code.contains('\n') {
        return None;
    }
    Some(Shape::Banned { language, code })
}

/// `review-` plus the theme's first words and the cluster id's start.
fn rule_id(text: &str, cluster: &str) -> String {
    let words: Vec<String> = text
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .take(ID_WORDS)
        .map(str::to_ascii_lowercase)
        .collect();
    let mut slug = words.join("-");
    if slug.len() > ID_SLUG_CHARS {
        slug.truncate(ID_SLUG_CHARS);
        slug = slug.trim_end_matches('-').to_owned();
    }
    let hash = &cluster[..ID_HASH_CHARS.min(cluster.len())];
    if slug.is_empty() {
        format!("review-{hash}")
    } else {
        format!("review-{slug}-{hash}")
    }
}

fn base_draft(id: &str, text: &str, engine: Engine, bad: DraftFile, fixed: DraftFile) -> Draft {
    Draft {
        id: id.to_owned(),
        description: text.to_owned(),
        mode: Mode::Block,
        engine,
        language: None,
        check: None,
        command: None,
        fired_exit_codes: None,
        fired_output_contains: None,
        when_changed: None,
        require_changed: None,
        prompt: None,
        rubric: None,
        trigger: None,
        files: None,
        bad,
        fixed,
        corpus: None,
        rationale: text.to_owned(),
    }
}

fn file(name: String, content: String) -> DraftFile {
    DraftFile { name, content }
}

fn co_change_draft(id: &str, text: &str, when: &str, require: &str) -> Draft {
    let mut draft = base_draft(
        id,
        text,
        Engine::Diff,
        file("bad.diff".into(), format!("{when}\n")),
        file("fixed.diff".into(), format!("{when}\n{require}\n")),
    );
    draft.when_changed = Some(vec![globset::escape(when)]);
    draft.require_changed = Some(vec![globset::escape(require)]);
    draft.corpus = Some(vec![file(
        "only-required.diff".into(),
        format!("{require}\n"),
    )]);
    draft
}

/// An ast-grep draft whose pattern fires on the commented hunk and not on
/// that hunk without the lines naming `code`. `None` when either fails.
fn banned_draft(
    id: &str,
    text: &str,
    language: SupportLang,
    code: &str,
    comment: &ReviewComment,
) -> Option<Draft> {
    let ext = extension(comment.path.as_deref()?)?;
    let (pre, post) = hunk_sides(comment.hunk.as_deref()?);
    let needle = code
        .trim()
        .trim_end_matches(';')
        .trim_start_matches('.')
        .trim_end_matches("()")
        .trim_end_matches('!');
    if needle.is_empty() || !post.contains(needle) {
        return None;
    }
    let fixed: String = post
        .lines()
        .filter(|line| !line.contains(needle))
        .map(|line| format!("{line}\n"))
        .collect();
    let check = format!(
        "id: {id}\nlanguage: {language}\nseverity: error\nmessage: {}\nrule:\n  pattern: {}\n",
        serde_json::to_string(text).ok()?,
        serde_json::to_string(&pattern(code)).ok()?,
    );
    let corpus = if pre.trim().is_empty() || pre.contains(needle) {
        fixed.clone()
    } else {
        pre
    };
    if !fires(&check, &ext, &post, true)
        || ![&fixed, &corpus]
            .iter()
            .all(|c| fires(&check, &ext, c, false))
    {
        return None;
    }
    let mut draft = base_draft(
        id,
        text,
        Engine::AstGrep,
        file(format!("bad.{ext}"), post),
        file(format!("fixed.{ext}"), fixed),
    );
    draft.language = Some(language.to_string().to_ascii_lowercase());
    draft.check = Some(check);
    draft.corpus = Some(vec![file(format!("clean.{ext}"), corpus)]);
    Some(draft)
}

/// The ast-grep pattern for a code span a reviewer banned: `.name()` matches
/// any receiver and `name()` or `name!` any arguments.
fn pattern(code: &str) -> String {
    let code = code.trim().trim_end_matches(';');
    let code = match code.strip_prefix('.') {
        Some(rest) => format!("$RECV.{rest}"),
        None => code.to_owned(),
    };
    if let Some(head) = code.strip_suffix("()") {
        format!("{head}($$$ARGS)")
    } else if code.ends_with('!') {
        format!("{code}($$$ARGS)")
    } else {
        code
    }
}

/// Whether `check` fires (`expect = true`) or stays clean on `source`.
fn fires(check: &str, ext: &str, source: &str, expect: bool) -> bool {
    let Ok(dir) = tempfile::tempdir() else {
        return false;
    };
    let check_file = dir.path().join("check.yml");
    let source_file = dir.path().join(format!("sample.{ext}"));
    if std::fs::write(&check_file, check).is_err() || std::fs::write(&source_file, source).is_err()
    {
        return false;
    }
    match astgrep::run(&check_file, &[source_file]) {
        Outcome::Fired(_) => expect,
        Outcome::Clean => !expect,
        Outcome::CouldNotRun(_) => false,
    }
}

/// A judge draft: the theme is the rubric, the commented hunk after the
/// change is `bad` and before it is `fixed`. `None` without a hunk.
fn judge_draft(id: &str, text: &str, comment: &ReviewComment) -> Option<Draft> {
    let ext = extension(comment.path.as_deref()?)?;
    let (pre, post) = hunk_sides(comment.hunk.as_deref()?);
    if post.trim().is_empty() {
        return None;
    }
    let mut draft = base_draft(
        id,
        text,
        Engine::Judge,
        file(format!("bad.{ext}"), post),
        file(format!("fixed.{ext}"), pre),
    );
    draft.rubric = Some(text.to_owned());
    draft.files = Some(vec![format!("**/*.{ext}")]);
    Some(draft)
}

fn extension(path: &str) -> Option<String> {
    Path::new(path)
        .extension()
        .and_then(|ext| ext.to_str())
        .filter(|ext| ext.chars().all(|c| c.is_ascii_alphanumeric()))
        .map(str::to_owned)
}

/// The hunk's text before and after the change: context lines in both,
/// removed lines in the first, added lines in the second.
fn hunk_sides(hunk: &str) -> (String, String) {
    let (mut pre, mut post) = (String::new(), String::new());
    for line in hunk.lines() {
        if line.starts_with("@@") {
            continue;
        }
        let mut chars = line.chars();
        match chars.next() {
            Some('+') => post.push_str(&format!("{}\n", chars.as_str())),
            Some('-') => pre.push_str(&format!("{}\n", chars.as_str())),
            Some(' ') => {
                pre.push_str(&format!("{}\n", chars.as_str()));
                post.push_str(&format!("{}\n", chars.as_str()));
            }
            None => {
                pre.push('\n');
                post.push('\n');
            }
            _ => {}
        }
    }
    (pre, post)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sentences_skip_code_quotes_and_html() {
        let body = "Never call `unwrap` here. Fine otherwise!\n```rust\nlet x = y.unwrap();\n```\n> quoted text that is long\n<sub>footer text here</sub>\n- Always run the tests first";
        assert_eq!(
            sentences(body),
            vec![
                "Never call `unwrap` here.",
                "Fine otherwise!",
                "Always run the tests first"
            ]
        );
    }

    #[test]
    fn hyphenated_labels_are_not_rules() {
        assert!(!is_rule_like("Open, should-fix: the range is too wide."));
        assert!(is_rule_like("You should fix the range."));
    }

    #[test]
    fn remotes_lose_their_credentials() {
        assert_eq!(
            without_credentials("https://me:tok@github.com/o/r.git"),
            "https://github.com/o/r.git"
        );
        assert_eq!(
            without_credentials("https://github.com/o/r@x.git"),
            "https://github.com/o/r@x.git"
        );
        assert_eq!(
            without_credentials("git@github.com:o/r.git"),
            "git@github.com:o/r.git"
        );
    }

    #[test]
    fn patterns_take_any_receiver_and_arguments() {
        assert_eq!(pattern(".unwrap()"), "$RECV.unwrap($$$ARGS)");
        assert_eq!(pattern("print()"), "print($$$ARGS)");
        assert_eq!(pattern("dbg!"), "dbg!($$$ARGS)");
        assert_eq!(pattern("datetime.utcnow"), "datetime.utcnow");
    }

    #[test]
    fn hunk_sides_split_removed_and_added_lines() {
        let (pre, post) = hunk_sides("@@ -1,2 +1,2 @@\n a\n-b\n+c");
        assert_eq!(pre, "a\nb\n");
        assert_eq!(post, "a\nc\n");
    }

    #[test]
    fn rule_ids_are_kebab_case_and_bounded() {
        assert_eq!(
            rule_id("Never call `unwrap` in library code.", "abcdef123456"),
            "review-never-call-unwrap-in-library-abcdef"
        );
        assert_eq!(rule_id("???", "abcdef123456"), "review-abcdef");
    }
}
