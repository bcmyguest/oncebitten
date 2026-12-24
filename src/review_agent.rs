//! The review agents oncebitten can learn from, their comments as GitHub
//! returns them, and `oncebitten review-agent`, which picks one and shows what
//! its past comments hold. Nothing here calls a model.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::sync::LazyLock;

use anyhow::{anyhow, Context, Result};
use regex::{Captures, Regex};
use serde::{Deserialize, Serialize};
use toml_edit::{Array, DocumentMut, Item, Table};

use crate::config::{self, Inputs};
use crate::forge::{self, ReviewComment};
use crate::init;
use crate::reviews::{self, Repeat};

pub const ALL: [Agent; 5] = [
    Agent::Coderabbit,
    Agent::Claude,
    Agent::Codex,
    Agent::Bugbot,
    Agent::Copilot,
];
/// The name that turns the setting off.
const NONE: &str = "none";
const REPEATS_SHOWN: usize = 5;
const SHOWN_CHARS: usize = 110;
const NOT_ON_GITHUB: &str =
    "nothing to do: setup looks for one on GitHub only, and does not know this repository's remote as GitHub";
pub const VERSION_NOTE: &str = "note: an oncebitten older than this one stops on the `[reviews]` setting. Update teammates and the version pinned in .pre-commit-config.yaml.";

static CODE_OR_MARKUP: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)`[^`\n]*`|!\[[^\]\n]*\]\([^)\n]*\)|\[([^\]\n]*)\]\([^)\n]*\)|\*\*|</?(?:sub|sup|div|span|p|br|img|picture|source|a|b|i|em|strong|kbd|h[1-6])\b[^>\n]*>",
    )
    .expect("markup regex compiles")
});
static HEADING: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)^\s*#{1,6}\s+").expect("heading regex compiles"));

/// A review agent whose GitHub account and comments were checked in public
/// pull requests; docs/review-comments.md has the table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Agent {
    Coderabbit,
    Claude,
    Codex,
    #[serde(alias = "cursor")]
    Bugbot,
    Copilot,
}

impl Agent {
    pub fn name(self) -> &'static str {
        match self {
            Agent::Coderabbit => "coderabbit",
            Agent::Claude => "claude",
            Agent::Codex => "codex",
            Agent::Bugbot => "bugbot",
            Agent::Copilot => "copilot",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Agent::Coderabbit => "CodeRabbit",
            Agent::Claude => "Claude review",
            Agent::Codex => "Codex review",
            Agent::Bugbot => "Cursor Bugbot",
            Agent::Copilot => "GitHub Copilot review",
        }
    }

    /// The account's numeric id on github.com. Copilot's coding agent shares
    /// the login `Copilot` with its reviewer, so a login is not enough.
    fn user_id(self) -> u64 {
        match self {
            Agent::Coderabbit => 136_622_811,
            Agent::Claude => 209_825_114,
            Agent::Codex => 199_175_422,
            Agent::Bugbot => 206_951_365,
            Agent::Copilot => 175_728_472,
        }
    }

    /// Whether `comment` is a finding of this agent: inline and not a reply.
    /// Its summaries and status notices are not findings.
    pub fn wrote(self, comment: &ReviewComment) -> bool {
        comment.bot
            && comment.author_id == Some(self.user_id())
            && comment.path.is_some()
            && !comment.reply
    }

    fn parse(name: &str) -> Result<Agent> {
        let name = name.trim().to_lowercase();
        ALL.into_iter()
            .find(|agent| agent.name() == name || (*agent == Agent::Bugbot && name == "cursor"))
            .with_context(|| {
                format!(
                    "`{}` is not a review agent oncebitten knows; use {}, or `{NONE}`",
                    plain(&name),
                    names(&ALL, ", ")
                )
            })
    }
}

/// The agents `names` list; `none` alone lists no agent.
pub fn parse_names(names: &[String]) -> Result<Vec<Agent>> {
    if names.len() == 1 && names[0] == NONE {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for name in names {
        let agent = Agent::parse(name)?;
        if !out.contains(&agent) {
            out.push(agent);
        }
    }
    Ok(out)
}

fn names(agents: &[Agent], separator: &str) -> String {
    let names: Vec<&str> = agents.iter().map(|agent| agent.name()).collect();
    names.join(separator)
}

fn titles(agents: &[Agent]) -> String {
    match agents {
        [] => "no review agent".to_owned(),
        _ => agents
            .iter()
            .map(|agent| agent.title())
            .collect::<Vec<_>>()
            .join(" and "),
    }
}

/// `text` without terminal control and invisible direction characters.
pub fn plain(text: &str) -> String {
    text.chars()
        .filter(|c| {
            !(c.is_control() && !matches!(c, '\n' | '\t'))
                && !matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
        })
        .collect()
}

/// `text` without each `open`..`close` span, in any case and nested ones
/// included. A span that never closes runs to the end.
fn without_spans(text: &str, open: &str, close: &str) -> String {
    let mut out = String::new();
    let mut depth = 0usize;
    let mut rest = text;
    let starts = |rest: &str, tag: &str| {
        rest.get(..tag.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(tag))
    };
    while !rest.is_empty() {
        if starts(rest, open) {
            depth += 1;
            rest = &rest[open.len()..];
        } else if depth > 0 && starts(rest, close) {
            depth -= 1;
            rest = &rest[close.len()..];
        } else {
            let step = rest.chars().next().map_or(1, char::len_utf8);
            if depth == 0 {
                out.push_str(&rest[..step]);
            }
            rest = &rest[step..];
        }
    }
    out
}

/// The prose of an agent's comment: hidden HTML comments, folded sections
/// (prompts for other agents, logs), badges and bold marks removed.
pub fn prose(body: &str) -> String {
    let text = without_spans(&plain(body), "<!--", "-->");
    let text = without_spans(&text, "<details", "</details>");
    let text = CODE_OR_MARKUP.replace_all(&text, |found: &Captures| {
        if found[0].starts_with('`') {
            found[0].to_owned()
        } else {
            found.get(1).map_or("", |label| label.as_str()).to_owned()
        }
    });
    HEADING.replace_all(&text, "").into_owned()
}

/// The newest inline comments of `repo`, or why they cannot be read, in words
/// that say what to do.
pub fn recent(repo: &Path, configured: Option<forge::Kind>) -> Result<Vec<ReviewComment>> {
    let kind = forge::select(configured, forge::origin_url(repo)?.as_deref())?;
    forge::backend(kind, repo)
        .recent_inline_comments()
        .map_err(|error| {
            let text = format!("{error:#}");
            if text.contains("gh auth login") {
                anyhow!("the GitHub command line, `gh`, is not signed in; run `gh auth login`")
            } else if text.contains("is not installed") {
                anyhow!("the GitHub command line, `gh`, is not installed; get it from https://cli.github.com, then run `gh auth login`")
            } else {
                anyhow!(plain(&text))
            }
        })
}

/// The agents that wrote some of `comments`, most findings first.
pub fn found(comments: &[ReviewComment]) -> Vec<(Agent, usize)> {
    let mut out: Vec<(Agent, usize)> = ALL
        .into_iter()
        .map(|agent| (agent, comments.iter().filter(|c| agent.wrote(c)).count()))
        .filter(|(_, count)| *count > 0)
        .collect();
    out.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
    out
}

/// What the past comments of `agents` hold.
pub fn preview(comments: &[ReviewComment], agents: &[Agent], tracked: &BTreeSet<String>) -> String {
    let theirs: Vec<ReviewComment> = comments
        .iter()
        .filter(|c| agents.iter().any(|agent| agent.wrote(c)))
        .cloned()
        .collect();
    let mut out = String::new();
    let since = comments
        .iter()
        .filter_map(|c| c.created.get(..10))
        .min()
        .map_or(String::new(), |day| format!(" (since {day})"));
    for agent in agents {
        let own: Vec<&ReviewComment> = theirs.iter().filter(|c| agent.wrote(c)).collect();
        let prs: BTreeSet<u64> = own.iter().map(|c| c.pr).collect();
        out.push_str(&format!(
            "{}: {} on {}, among the newest {} line comments{since}\n",
            agent.title(),
            count(own.len(), "comment"),
            count(prs.len(), "pull request"),
            comments.len()
        ));
    }
    if theirs.is_empty() {
        out.push_str("Nothing to learn from yet. New comments count from now on.\n");
        return out;
    }
    let themes = reviews::themes_with(&theirs, tracked, agents);
    let stating: BTreeSet<usize> = themes.iter().map(|theme| theme.comment).collect();
    let repeats = reviews::repeats(&theirs, &themes);
    out.push_str(&format!(
        "  {} in words such as \"never\", \"must\" or \"avoid\"\n",
        match stating.len() {
            1 => "1 states a rule".to_owned(),
            n => format!("{n} state a rule"),
        }
    ));
    if repeats.is_empty() {
        out.push_str("  none repeats on a second pull request, so there is no draft yet\n");
    } else {
        out.push_str(&format!(
            "  {} on two or more pull requests and can become a draft:\n",
            match repeats.len() {
                1 => "1 repeats".to_owned(),
                n => format!("{n} repeat"),
            }
        ));
        for Repeat { text, prs } in repeats.iter().take(REPEATS_SHOWN) {
            out.push_str(&format!("    {prs} pull requests: {}\n", shortened(text)));
        }
        if repeats.len() > REPEATS_SHOWN {
            out.push_str(&format!("    and {} more\n", repeats.len() - REPEATS_SHOWN));
        }
    }
    out
}

/// The free command that records what `preview` counted.
fn harvest(comments: &[ReviewComment], agents: &[Agent]) -> Option<String> {
    comments
        .iter()
        .filter(|c| agents.iter().any(|agent| agent.wrote(c)))
        .filter_map(|c| c.created.get(..10))
        .min()
        .map(|day| format!("oncebitten review-comments --since {day}"))
}

fn next_step(comments: &[ReviewComment], agents: &[Agent]) -> String {
    let mut out = "No model ran, and nothing was recorded.\n".to_owned();
    if let Some(command) = harvest(comments, agents) {
        out.push_str(&format!(
            "next:\n  {command}\n    records these comments from closed pull requests and drafts what repeats; free\n  oncebitten review-agent --draft\n    one model call that finds the same rule in other words; shows its size and asks first\n  oncebitten proposals list\n    the drafts; none is active until you accept it\n"
        ));
    }
    out
}

fn count(n: usize, noun: &str) -> String {
    format!("{n} {noun}{}", if n == 1 { "" } else { "s" })
}

fn shortened(text: &str) -> String {
    if text.chars().count() <= SHOWN_CHARS {
        return text.to_owned();
    }
    format!("{}...", text.chars().take(SHOWN_CHARS).collect::<String>())
}

/// `existing` project config with `reviews.agents` set, or `None` when it
/// already lists exactly `agents`.
pub fn config_with(existing: Option<&str>, agents: &[Agent]) -> Result<Option<String>> {
    let mut doc: DocumentMut = existing
        .unwrap_or_default()
        .parse()
        .context("parsing the project config")?;
    if listed(&doc).is_some_and(|names| names.iter().eq(agents.iter().map(|a| a.name()))) {
        return Ok(None);
    }
    let list: Array = agents.iter().map(|agent| agent.name()).collect();
    doc.entry("reviews")
        .or_insert_with(|| Item::Table(Table::new()))
        .as_table_like_mut()
        .context("`reviews` in the project config is not a table")?
        .insert("agents", toml_edit::value(list));
    Ok(Some(doc.to_string()))
}

fn listed(doc: &DocumentMut) -> Option<Vec<String>> {
    let list = doc.get("reviews")?.get("agents")?.as_array()?;
    Some(
        list.iter()
            .filter_map(|name| name.as_str().map(str::to_owned))
            .collect(),
    )
}

fn project_config(root: &Path) -> Result<Option<String>> {
    let path = init::config_path(root);
    if !path.exists() {
        return Ok(None);
    }
    fs::read_to_string(&path)
        .map(Some)
        .with_context(|| format!("reading {}", path.display()))
}

/// Writes the setting; false when it already said so.
fn set(root: &Path, agents: &[Agent]) -> Result<bool> {
    let Some(text) = config_with(project_config(root)?.as_deref(), agents)? else {
        return Ok(false);
    };
    init::write(&init::config_path(root), &text)?;
    Ok(true)
}

/// `oncebitten review-agent [name]...`. `ask` puts a yes-or-no question to the
/// person, and returns `None` when no terminal is there to answer it.
pub fn run(wanted: &[String], ask: &dyn Fn(&str) -> Result<Option<bool>>) -> Result<()> {
    let inputs = Inputs::from_process()?;
    let root = config::repo_root(&inputs.cwd).context("not inside a git repository")?;
    let settings = config::load(&inputs)?.config;
    let path = init::config_path(&root);
    let mut choosing = true;
    let (agents, comments) = if wanted.is_empty() {
        let comments = recent(&root, settings.forge).with_context(|| {
            format!(
                "cannot look for a review agent; name yours: oncebitten review-agent {}",
                names(&ALL, "|")
            )
        })?;
        let agents = if settings.reviews.agents.is_empty() {
            match pick(&comments, ask)? {
                Some(agents) => agents,
                None => return Ok(()),
            }
        } else {
            choosing = false;
            settings.reviews.agents
        };
        (agents, Ok(comments))
    } else {
        (parse_names(wanted)?, recent(&root, settings.forge))
    };
    if choosing && set(&root, &agents)? {
        println!("now learning from {} ({})", titles(&agents), path.display());
        println!("{VERSION_NOTE}");
    } else {
        println!("already learning from {}", titles(&agents));
    }
    if agents.is_empty() {
        return Ok(());
    }
    match comments {
        Ok(comments) => print!(
            "{}{}",
            preview(&comments, &agents, &reviews::tracked_paths(&root)?),
            next_step(&comments, &agents)
        ),
        Err(error) => println!("past comments not counted: {error:#}"),
    }
    Ok(())
}

/// Shows which agents already comment and asks whether to learn from them.
fn pick(
    comments: &[ReviewComment],
    ask: &dyn Fn(&str) -> Result<Option<bool>>,
) -> Result<Option<Vec<Agent>>> {
    let found = found(comments);
    if found.is_empty() {
        println!(
            "no review agent oncebitten knows wrote any of the newest {} line comments",
            comments.len()
        );
        println!(
            "to choose one anyway: oncebitten review-agent {}",
            names(&ALL, "|")
        );
        return Ok(None);
    }
    for (agent, comments) in &found {
        println!("found {}: {}", agent.title(), count(*comments, "comment"));
    }
    let agents: Vec<Agent> = found.into_iter().map(|(agent, _)| agent).collect();
    match ask(&format!("Learn from {}?", titles(&agents)))? {
        Some(true) => return Ok(Some(agents)),
        Some(false) => println!("nothing written"),
        None => println!(
            "nothing written; to choose: oncebitten review-agent {}",
            names(&agents, " ")
        ),
    }
    Ok(None)
}

/// What `setup` does about the review agent.
pub struct Step {
    state: State,
    comments: Vec<ReviewComment>,
}

enum State {
    Present(String),
    Set {
        agents: Vec<Agent>,
        uncounted: Option<String>,
    },
    Skipped(String),
}

/// The step for `root`: `asked` names win, a project config that sets the key
/// stays, else the agents that already comment are proposed. An unreadable
/// GitHub never fails the setup.
pub fn plan(inputs: &Inputs, root: &Path, asked: &[String]) -> Result<Step> {
    let doc: DocumentMut = project_config(root)?
        .unwrap_or_default()
        .parse()
        .context("parsing the project config")?;
    let step = |state, comments| Ok(Step { state, comments });
    let current = listed(&doc);
    if let (true, Some(names)) = (asked.is_empty(), &current) {
        return step(State::Present(plain(&names.join(", "))), Vec::new());
    }
    let agents = parse_names(asked)?;
    if !asked.is_empty() && agents.is_empty() && current.is_none() {
        return step(State::Skipped("none, as asked".to_owned()), Vec::new());
    }
    if !asked.is_empty() && config_with(project_config(root)?.as_deref(), &agents)?.is_none() {
        return step(State::Present(names(&agents, ", ")), Vec::new());
    }
    let configured = config::load(inputs).ok().and_then(|l| l.config.forge);
    let kind = forge::select(
        configured,
        forge::origin_url(root).ok().flatten().as_deref(),
    )
    .ok();
    if asked.is_empty() && kind != Some(forge::Kind::Github) {
        return step(State::Skipped(NOT_ON_GITHUB.to_owned()), Vec::new());
    }
    let read = recent(root, configured);
    if !asked.is_empty() {
        let (comments, uncounted) = match read {
            Ok(comments) => (comments, None),
            Err(error) => (Vec::new(), Some(format!("{error:#}"))),
        };
        return step(State::Set { agents, uncounted }, comments);
    }
    match read {
        Err(error) => step(
            State::Skipped(format!(
                "nothing to do, unless a review agent comments on your pull requests: then run oncebitten review-agent (not looked for: {error:#})"
            )),
            Vec::new(),
        ),
        Ok(comments) => {
            let agents: Vec<Agent> = found(&comments).into_iter().map(|(a, _)| a).collect();
            if agents.is_empty() {
                step(
                    State::Skipped(format!(
                        "none seen; if you use one: oncebitten review-agent {}",
                        names(&ALL, "|")
                    )),
                    comments,
                )
            } else {
                let uncounted = None;
                step(State::Set { agents, uncounted }, comments)
            }
        }
    }
}

impl Step {
    pub fn changes(&self) -> bool {
        matches!(self.state, State::Set { .. })
    }

    pub fn apply(&self, root: &Path) -> Result<()> {
        if let State::Set { agents, .. } = &self.state {
            set(root, agents)?;
        }
        Ok(())
    }

    /// The step's line in the plan and, once applied, what the comments hold.
    pub fn print(&self, root: &Path, applied: bool) -> Result<()> {
        match &self.state {
            State::Present(names) if names.is_empty() => {
                println!("  review agent   already set to none")
            }
            State::Present(names) => println!("  review agent   already set: {names}"),
            State::Skipped(why) => println!("  review agent   {why}"),
            State::Set { agents, uncounted } => {
                let verb = if applied { "learning" } else { "would learn" };
                println!(
                    "  review agent   {verb} from {}; change it with --review-agent <name> or none",
                    titles(agents)
                );
                println!("                 {VERSION_NOTE}");
                match uncounted {
                    Some(why) => println!("                 past comments not counted: {why}"),
                    None if agents.is_empty() => {}
                    None => {
                        let tracked = reviews::tracked_paths(root)?;
                        for line in preview(&self.comments, agents, &tracked).lines() {
                            println!("                 {line}");
                        }
                        if let Some(command) = harvest(&self.comments, agents) {
                            println!("                 to draft what repeats, free: {command}");
                        }
                    }
                }
            }
        }
        Ok(())
    }
}
