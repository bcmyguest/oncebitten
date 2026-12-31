//! `oncebitten draft`: one sentence, a bad and a fixed example, and what to
//! look for become a tested rule that waits for a person. The caller is the
//! person or their own agent session, so no model runs here.

use std::path::Path;

use anyhow::{bail, Context, Result};
use ast_grep_core::tree_sitter::{LanguageExt, StrDoc};
use ast_grep_core::{Language, Node};
use ast_grep_language::SupportLang;
use regex::Regex;

use crate::capture::PROMPT_SOURCE_ENV;
use crate::check;
use crate::checker;
use crate::config::{self, Inputs};
use crate::engine::astgrep::{self, Scanner};
use crate::evidence;
use crate::lifecycle;
use crate::named;
use crate::pattern_advice::{self, Import, Setting};
use crate::pipes::{self, Asked, Pipe};
use crate::proof::Replayed;
use crate::proposals::{self, ProposalRow, Recorded, State};
use crate::replay::openshell::CORPUS_IN_SANDBOX;
use crate::replay::{host, CheckKind, Verdict, CORPUS_DIR};
use crate::rule::{self, Check, Effect, Mode, Rule, Trigger};
use crate::rules::Home;
use crate::signal::{is_relayed, typed_words, SUGGESTION};
use crate::spellings::{self, Drafted, Tried};
use crate::steer::{self, SteerEvent};
use crate::store::Store;
use crate::suggest;
use crate::triage::draft::{
    after_cd, command_trigger, exact_trigger, trigger_for, unsure, CommandTrigger, Draft,
    DraftFile, Engine, SHELL_TOOLS,
};

/// What a comment starts with in the languages a pattern can be in.
const COMMENT_MARKS: [&str; 4] = ["#", "//", "/*", "--"];
/// Every host's shell tool, as the shipped steer rules name it.
/// Host recorded on the evidence of a rule a person asked for.
pub const HOST: &str = "draft";
const EXAMPLE_TOOL: &str = "Bash";
/// One per supported language; the first the language claims names its examples.
const EXTENSIONS: [&str; 5] = ["py", "rs", "js", "ts", "tsx"];
/// Languages with one syntax where a pattern reads the same.
const FAMILY: [&str; 3] = ["javascript", "typescript", "tsx"];
/// What the grammars name a call.
const CALLS: [&str; 2] = ["call", "call_expression"];
const ID_WORDS: usize = 6;
const MISSES_BAD: &str =
    "the rule does not find the bad example; correct the pattern or the example";
/// A clause that opens like a standing rule, or says that one change needs another. A miss costs nothing: the person can ask for one.
const STATED_RULE: &str = concat!(
    r"(?i)(?:",
    r"(?:^|[.!?;:\n]\s*)(?:please\s+)?(?:never|always|from now on|going forward)\s+(?P<next>\w+)",
    r"|(?:^|[.!?;\n]\s*)(?:no,?\s+)?(?:please\s+)?(?:don['\x{2019}]?t use|do not use|stop using)\s+(?P<named>\S+)",
    r"|(?:^|[.!?;\n]\s*)(?:(?P<pair>changing|changes to|(?:any|every|each) change to)\b",
    r"|(?P<when>when(?:ever)?|if|every time)\s(?:[^.!?;\n]|\.\w)*?\bchang(?:e|es|ed|ing)\b)",
    r"(?:[^.!?;\n]|\.\w)*?\b(?:needs?|requires?|must)\b",
    r"(?:[^.!?;\n]|\.\w)*?(?:\b(?:chang|updat(?:e|es|ed|ing)\b|edit(?:s|ed|ing)?\b|entry\b|lines?\b|tests?\b|docs?\b|migration)|changelog)",
    r")"
);
/// Text in quotation marks or backticks: somebody else's words, or a name.
const QUOTED: &str =
    r#""[^"]*"|\x{201c}[^\x{201d}]*\x{201d}|`[^`]*`|(?P<before>^|[\s(])'(?:[^'\n]|'\w)*'"#;
const SENTENCE_END: &str = r"[.!?](?:\s|$)|\n|$";
/// A wish for this one task.
const ONE_OFF: &str = r"(?i)\b(?:for now|right now|this time|yet|today|here)\b";
/// "Don't use that" names nothing a rule could look for.
const VAGUE: [&str; 14] = [
    "the", "it", "that", "this", "them", "those", "these", "any", "more", "so", "too", "your",
    "my", "up",
];
const TO_NARROW: &str = "to block only the form you typed, draft it again with --exact";
/// "In all my projects": the rule is about the person, not about this repository.
const EVERY_PROJECT: &str = concat!(
    r"(?i)\b(?:(?:all|any|each|every)(?:\s+of)?(?:\s+(?:my|the|other|single))*",
    r"\s+(?:projects?|repos?|repositor(?:y|ies)|codebases?)|everywhere)\b"
);
const HINT: &str = "oncebitten: if the user just stated a standing rule for this repository, draft it now, \
without asking first: a draft blocks nothing. There are three kinds: `oncebitten draft command` (a shell \
command the agent must not run), `oncebitten draft code` (a code pattern) and `oncebitten draft diff` (a \
change to one file that needs a change to another, such as a changelog, tests or docs). Each takes their \
sentence and tests the rule; see its `--help`. When they mean all their projects, or \
outside a git repository, add `--everywhere` to `draft command`. Show them what it prints and ask once \
whether to turn it on; if they want to leave it, run `oncebitten proposals snooze <id>` and never mention \
that rule again.";

/// What a drafted rule looks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Look {
    /// ast-grep patterns, any of which is the mistake, in files of `language`.
    /// `paths` and `ignores` are globs that say where the rule looks.
    Pattern {
        language: String,
        patterns: Vec<String>,
        paths: Vec<String>,
        ignores: Vec<String>,
        /// The patterns named from their module down, to find under any imported name.
        renamed: Vec<String>,
    },
    /// The text of a full ast-grep rule file.
    CheckFile { language: String, text: String },
    /// Files whose change needs one to any of `needs`, as globs.
    Change {
        changed: Vec<String>,
        needs: Vec<String>,
    },
    /// A shell command the agent runs; without a regex, one is made from the bad example.
    /// With `piped_into`, only when its output goes down a pipe to such a command.
    Command {
        regex: Option<String>,
        /// Regex of the text that makes the command a mistake.
        contains: Option<String>,
        piped_into: Option<String>,
        forms: Forms,
    },
}

/// Which forms of the bad example a command rule blocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Forms {
    /// Those known to do the same, or what the regex says when there is one.
    Same,
    /// The program, subcommand and first flag alone.
    Typed,
    /// All that oncebitten knows, added to a regex when there is one.
    Wider,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    /// What must not happen, in the person's words.
    pub sentence: String,
    pub look: Look,
    pub bad: String,
    pub fixed: String,
    /// More examples that must stay clean.
    pub clean: Vec<String>,
    pub id: Option<String>,
    /// The active rule that goes when a person accepts this one.
    pub replaces: Option<String>,
    /// For every directory of this account, not for one repository.
    pub everywhere: bool,
}

/// A queued draft: its proposal id and whether a replay proof stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Queued {
    pub proposal: String,
    pub proven: bool,
}

/// What the agent is told when a person's prompt reads like a standing rule.
/// Prompts another agent or tool relayed say nothing about what the person wants.
pub fn hint(prompt: &str, inputs: &Inputs) -> Option<&'static str> {
    if inputs.vars.contains_key(PROMPT_SOURCE_ENV) || !states_rule(prompt) {
        return None;
    }
    let markers = config::load(inputs)
        .ok()?
        .config
        .capture
        .relayed_prompt_markers;
    (!is_relayed(prompt, &markers)).then_some(HINT)
}

fn states_rule(prompt: &str) -> bool {
    let regex = |pattern: &str| Regex::new(pattern).expect("the pattern is a constant");
    let typed = typed_words(prompt);
    let typed = regex(QUOTED).replace_all(&typed, "${before}x");
    let (end, one_off) = (regex(SENTENCE_END), regex(ONE_OFF));
    regex(STATED_RULE).captures_iter(&typed).any(|found| {
        let mut named = ["named", "pair", "when"].iter();
        let named = named.find_map(|name| found.name(name));
        let Some(first) = found.name("next").or(named) else {
            return false;
        };
        let rest = &typed[first.start()..];
        let stop = end.find(rest).expect("the pattern matches the end");
        if stop.as_str().starts_with('?') {
            return false;
        }
        let word = first.as_str().to_lowercase();
        let word = word.trim_matches(|c: char| !c.is_alphanumeric());
        match named {
            None => word != "mind",
            Some(_) => !VAGUE.contains(&word) && !one_off.is_match(&rest[..stop.start()]),
        }
    })
}

/// What the test of a drafted rule showed, and nothing more.
pub fn tested(request: &Request) -> String {
    if let (Look::Change { .. }, Some(needed)) = (&request.look, request.clean.first()) {
        return format!(
            "tested: blocks a push that changes {}, lets it through with {needed}",
            request.bad
        );
    }
    let also = match request.clean.len() {
        0 => "example",
        _ => "and clean examples",
    };
    format!("tested: blocks your bad example, lets your fixed {also} through")
}

/// `tested` for the waiting rule in `dir`, from its fixtures alone.
pub fn tested_in(dir: &Path) -> String {
    let corpus = std::fs::read_dir(dir.join(CORPUS_DIR));
    let corpus = corpus.into_iter().flatten().flatten();
    let files = rule::fixture(dir, "fixed").into_iter();
    // A code draft keeps its fixed example in the corpus too.
    let texts: std::collections::BTreeSet<Vec<u8>> = files
        .chain(corpus.map(|entry| entry.path()))
        .filter_map(|path| std::fs::read(path).ok())
        .collect();
    let allowed = texts.len();
    let examples = if allowed == 1 { "example" } else { "examples" };
    let others = match rule::load_rule(dir) {
        Ok(rule) if contains_of(&rule).is_some() => "no other command was tried",
        Ok(rule) if command_regex(&rule).is_some() => "the other commands tried follow",
        _ => "no other code was tried",
    };
    format!(
        "tested: blocks its bad example, lets its {allowed} allowed {examples} through; {others}"
    )
}

/// One sentence on how far the command rule `rule` reaches, when the forms behind it were
/// found. A rule that does not block finds.
pub fn plainly(rule: &Rule, bad: &str, effect: Effect) -> Option<String> {
    let regex = command_regex(rule)?;
    if contains_of(rule).is_some() || pipe_of(rule).is_some() {
        return None;
    }
    let bad = named::without_sudo(&rule.description, after_cd(bad.trim()), &[]);
    let subject = named::subject(bad, regex)?;
    let however = spellings::however(regex, &subject, bad)?;
    let verb = match effect {
        Effect::Blocks => "blocks",
        _ => "finds",
    };
    Some(format!("{verb} {however}"))
}

/// `plainly` for the rule in `dir`, from its bad example.
pub fn plainly_in(dir: &Path, rule: &Rule, effect: Effect) -> Option<String> {
    plainly(rule, &example_command(dir, "bad")?, effect)
}

fn example_command(dir: &Path, stem: &str) -> Option<String> {
    command_in(&rule::fixture(dir, stem).ok()?)
}

fn command_in(path: &Path) -> Option<String> {
    match steer::read_event(path).ok()? {
        SteerEvent::Tool { command, .. } => command,
        SteerEvent::Prompt { .. } => None,
    }
}

/// What a drafted command rule does with other spellings of its bad example,
/// and the command that drafts the rule with other ones.
pub fn tried(rule: &Rule, request: &Request) -> Vec<String> {
    let Some(regex) = command_regex(rule) else {
        return Vec::new();
    };
    // The spellings are tried on the command regex alone, without the text.
    if contains_of(rule).is_some() {
        return Vec::new();
    }
    if let Some(pipe) = pipe_of(rule) {
        return tried_pipe(&pipe, request);
    }
    let asked = drafted(request, regex);
    let mut forms = spellings::try_on(&asked);
    let missed_some = !forms.missed.is_empty();
    let nearby = match forms.known {
        true => Vec::new(),
        false => named::nearby(asked.bad),
    };
    let nearby = nearby
        .into_iter()
        .filter(|text| !forms.blocked.contains(text) && !forms.missed.contains(text));
    let (blocked, mut spared): (Vec<_>, Vec<_>) =
        nearby.partition(|text| spellings::hits(regex, text));
    forms.blocked.extend(blocked);
    let subject = named::subject(asked.bad, regex).filter(|_| !forms.known);
    if let Some(subject) = subject {
        let (blocked, missed) = shapes(&subject, regex);
        forms.blocked.extend(blocked);
        spared.extend(missed);
    }
    if plainly(rule, &request.bad, rule.effect()).is_some() {
        forms.blocked_after.clear();
    }
    let mut lines = report(&forms, &spared, request);
    if !asked.written {
        lines.extend(unsure(asked.bad));
    }
    let narrow = forms.wider.is_none() && missed_some;
    if !asked.written && (!forms.known || narrow) {
        lines.extend(named::reach(asked.bad, regex));
    }
    let typed = command_trigger(asked.bad);
    let narrow = spellings::try_on(&drafted(request, &typed));
    // The typed regex of `git checkout .` also blocks `git checkout main`, so nobody wants it.
    if !asked.written
        && regex != typed
        && narrow.harmless.is_empty()
        && !asked
            .allowed
            .iter()
            .any(|text| spellings::hits(&typed, text))
        && !narrow.missed.is_empty()
    {
        lines.push(TO_NARROW.to_owned());
    }
    lines
}

/// `tried` for the waiting command rule in `dir`, whoever drafted it. The draft it
/// offers covers the same place and replaces the same rule.
pub fn tried_in(dir: &Path, everywhere: bool, replaces: Option<String>) -> Vec<String> {
    let example = |stem: &str| example_command(dir, stem);
    let Ok(rule) = rule::load_rule(dir) else {
        return Vec::new();
    };
    let (Some(regex), Some(bad), Some(fixed)) =
        (command_regex(&rule), example("bad"), example("fixed"))
    else {
        return Vec::new();
    };
    let clean = steer::corpus(&dir.join(CORPUS_DIR)).unwrap_or_default();
    let clean: Vec<String> = clean.iter().filter_map(|path| command_in(path)).collect();
    let allowed: Vec<&str> = std::iter::once(&fixed)
        .chain(&clean)
        .map(String::as_str)
        .collect();
    let pipe = pipe_of(&rule);
    let made = |exact: bool| {
        pipes::drafted(&Asked {
            sentence: &rule.description,
            bad: &bad,
            allowed: &allowed,
            regex: None,
            piped_into: None,
            exact,
        })
    };
    let contains = contains_of(&rule);
    let look = match &pipe {
        _ if contains.is_some() => (
            Some(regex.to_owned()),
            pipe.as_ref().map(|pipe| pipe.piped_into.clone()),
            Forms::Same,
        ),
        Some(_) if made(false) == pipe => (None, None, Forms::Same),
        Some(_) if made(true) == pipe => (None, None, Forms::Typed),
        Some(pipe) => (
            Some(regex.to_owned()),
            Some(pipe.piped_into.clone()),
            Forms::Same,
        ),
        None => {
            let made = [
                command_trigger(after_cd(bad.trim())),
                trigger_for(&rule.description, &bad, &allowed),
            ];
            let written = (!made.iter().any(|made| made == regex)).then(|| regex.to_owned());
            (written, None, Forms::Same)
        }
    };
    let (written, piped_into, forms) = look;
    let request = Request {
        sentence: rule.description.clone(),
        look: Look::Command {
            regex: written,
            contains,
            piped_into,
            forms,
        },
        bad,
        fixed,
        clean,
        id: Some(rule.id.clone()),
        replaces,
        everywhere,
    };
    tried(&rule, &request)
}

fn command_regex(rule: &Rule) -> Option<&str> {
    let Check::Steer(steer) = &rule.check else {
        return None;
    };
    match &steer.trigger {
        Trigger::Tool { command, .. } => command.as_deref(),
        _ => None,
    }
}

fn contains_of(rule: &Rule) -> Option<String> {
    let Check::Steer(steer) = &rule.check else {
        return None;
    };
    match &steer.trigger {
        Trigger::Tool { contains, .. } => contains.clone(),
        _ => None,
    }
}

fn pipe_of(rule: &Rule) -> Option<Pipe> {
    let Check::Steer(steer) = &rule.check else {
        return None;
    };
    match &steer.trigger {
        Trigger::Tool {
            command: Some(command),
            piped_into: Some(piped_into),
            ..
        } => Some(Pipe {
            command: command.clone(),
            piped_into: piped_into.clone(),
        }),
        _ => None,
    }
}

/// What a drafted rule about a pipe does with other forms of its bad example.
fn tried_pipe(pipe: &Pipe, request: &Request) -> Vec<String> {
    let Some(tried) = pipes::try_on(pipe, &request.bad) else {
        return Vec::new();
    };
    let listed = |forms: &[String]| -> Vec<String> {
        forms.iter().map(|text| format!("  {text}")).collect()
    };
    let mut missed = listed(&tried.missed);
    missed.extend(related_lines(&tried.related));
    let mut lines = Vec::new();
    for (title, forms) in [
        ("also tried, blocked:", listed(&tried.blocked)),
        ("also tried, NOT blocked:", missed),
    ] {
        if !forms.is_empty() {
            lines.push(title.to_owned());
            lines.extend(forms);
        }
    }
    if !tried.known {
        lines.push(unknown(&tried.command));
    }
    lines.extend(unsure(&tried.command));
    let exact = |exact: bool| pipe_for(request, exact).as_ref() == Some(pipe);
    let forms = match &request.look {
        Look::Command { forms, .. } => *forms,
        _ => Forms::Same,
    };
    if forms == Forms::Typed {
        if let Some(command) = draft_command(request, false) {
            lines.push(
                "to block it before other commands too, draft the rule without --exact in its place:"
                    .to_owned(),
            );
            lines.push(format!("  {command}"));
        }
        return lines;
    }
    if pipe.piped_into != pipes::ANYTHING {
        lines.push(
            "to block it before other commands, name them with --piped-into <REGEX>; `.` is any command"
                .to_owned(),
        );
    }
    if exact(false) && !exact(true) {
        lines.push(TO_NARROW.to_owned());
    }
    lines
}

/// The rule about a pipe that `request` asks for, if it does.
fn pipe_for(request: &Request, exact: bool) -> Option<Pipe> {
    let Look::Command {
        regex, piped_into, ..
    } = &request.look
    else {
        return None;
    };
    pipes::drafted(&Asked {
        sentence: &request.sentence,
        bad: &request.bad,
        allowed: &drafted(request, "").allowed,
        regex: regex.as_deref(),
        piped_into: piped_into.as_deref(),
        exact,
    })
}

/// The shapes of `subject` that `regex` finds, in one line when it finds them all, and the others.
fn shapes(subject: &str, regex: &str) -> (Vec<String>, Vec<String>) {
    let shapes = named::shapes(subject);
    let added: Vec<String> = shapes
        .iter()
        .map(|(added, _)| format!("`{added}`"))
        .collect();
    let lines = shapes.into_iter().map(|(_, line)| line);
    let (blocked, missed): (Vec<_>, Vec<_>) = lines.partition(|line| spellings::hits(regex, line));
    match (&added[..], missed.is_empty()) {
        ([start @ .., last], true) => (
            vec![format!(
                "{subject}, followed by {} or {last}",
                start.join(", ")
            )],
            missed,
        ),
        _ => (blocked, missed),
    }
}

fn unknown(command: &str) -> String {
    format!(
        "not tried: other spellings of `{}`, because oncebitten knows its syntax, not \
         its meaning; one that must be blocked too needs a rule of its own",
        named::shown(command)
    )
}

fn drafted<'a>(request: &'a Request, regex: &'a str) -> Drafted<'a> {
    let allowed = std::iter::once(&request.fixed).chain(&request.clean);
    let allowed: Vec<&str> = allowed.map(String::as_str).collect();
    let (written, forms) = match &request.look {
        Look::Command { regex, forms, .. } => (regex.is_some(), *forms),
        _ => (false, Forms::Same),
    };
    Drafted {
        sentence: &request.sentence,
        regex,
        written,
        bad: match written {
            true => after_cd(request.bad.trim()),
            false => named::without_sudo(&request.sentence, after_cd(request.bad.trim()), &allowed),
        },
        allowed,
        closest: !written && forms != Forms::Wider,
    }
}

fn related_lines(related: &[(String, &'static str)]) -> Vec<String> {
    let line = |(text, why): &(String, &str)| format!("  {text}  ({why})");
    related.iter().map(line).collect()
}

fn report(tried: &Tried, spared: &[String], request: &Request) -> Vec<String> {
    let mut lines = Vec::new();
    if !tried.blocked_after.is_empty() || !tried.blocked.is_empty() {
        lines.push("also tried, blocked:".to_owned());
        if !tried.blocked_after.is_empty() {
            lines.push(format!(
                "  the same after {}",
                tried.blocked_after.join(", ")
            ));
        }
        lines.extend(tried.blocked.iter().map(|text| format!("  {text}")));
    }
    let missed = tried.missed.iter().chain(&tried.missed_after).chain(spared);
    let mut missed: Vec<String> = missed.map(|text| format!("  {text}")).collect();
    let others = tried.others.iter();
    let program = |text: &str| text.split_whitespace().next().map(str::to_owned);
    missed.extend(others.map(|text| {
        let kind = match program(text) == program(after_cd(&request.bad)) {
            true => "another command",
            false => "another tool",
        };
        format!("  {text}  ({kind}: needs a rule of its own)")
    }));
    missed.extend(related_lines(&tried.related));
    if !missed.is_empty() {
        lines.push("also tried, NOT blocked:".to_owned());
        lines.extend(missed);
    }
    if !tried.harmless.is_empty() {
        lines.push("also tried, blocked although it does something else:".to_owned());
        lines.extend(tried.harmless.iter().map(|text| format!("  {text}")));
    }
    if let Some((form, why)) = &tried.meant {
        lines.push(format!(
            "NOT blocked, on purpose: {form} ({why}); to block it too, add a --regex"
        ));
    }
    if let Some(flag) = &tried.untried_flag {
        lines.push(format!("not tried: a short or long form of `{flag}`"));
    }
    if !tried.known {
        lines.push(unknown(drafted(request, "").bad));
    }
    match &tried.wider {
        Some(_) => {
            let wider = needs_wider(tried, request);
            let why = match (tried.missed.is_empty(), wider) {
                (true, true) => "to leave that alone, draft the rule with --wider in its place:",
                (true, false) => {
                    "to leave that alone, draft the rule without --exact in its place:"
                }
                (false, true) => {
                    "to block the same tool's other spellings too, draft the wider rule in its place:"
                }
                (false, false) => "to block the same tool's other spellings too, draft the rule without --exact in its place:",
            };
            if let Some(command) = draft_command(request, wider) {
                lines.push(why.to_owned());
                lines.push(format!("  {command}"));
            }
        }
        None if !tried.missed.is_empty() => lines.push(
            "no wider rule covers those and leaves your allowed examples alone; each needs a rule of its own"
                .to_owned(),
        ),
        None => {}
    }
    lines
}

/// Whether only `--wider` takes the wider regex, and a draft without a flag does not.
fn needs_wider(tried: &Tried, request: &Request) -> bool {
    tried.broader || matches!(&request.look, Look::Command { regex: Some(_), .. })
}

/// `None` when an argument cannot be quoted for a shell.
fn draft_command(request: &Request, wider: bool) -> Option<String> {
    let mut words = vec!["oncebitten", "draft"];
    words.push(match request.look {
        Look::Command { .. } => "command",
        _ => "code",
    });
    words.extend([
        request.sentence.as_str(),
        "--bad",
        &request.bad,
        "--fixed",
        &request.fixed,
    ]);
    for clean in &request.clean {
        words.extend(["--clean", clean]);
    }
    match &request.look {
        Look::Command {
            regex,
            contains,
            piped_into,
            ..
        } => {
            for (flag, value) in [
                ("--regex", regex),
                ("--contains", contains),
                ("--piped-into", piped_into),
            ] {
                words.extend(value.iter().flat_map(|value| [flag, value]));
            }
        }
        Look::Pattern {
            language,
            patterns,
            paths,
            ignores,
            renamed,
        } => {
            words.extend(["--lang", language]);
            if !renamed.is_empty() {
                words.push("--renamed-imports");
            }
            for (flag, values) in [
                ("--pattern", patterns),
                ("--paths", paths),
                ("--ignore", ignores),
            ] {
                words.extend(values.iter().flat_map(|value| [flag, value]));
            }
        }
        _ => {}
    }
    if let Some(id) = &request.id {
        words.extend(["--id", id]);
    }
    if let Some(rule) = &request.replaces {
        words.extend(["--replaces", rule]);
    }
    if wider {
        words.push("--wider");
    }
    if request.everywhere {
        words.push("--everywhere");
    }
    shlex::try_join(words).ok()
}

/// What to say when the sentence is about all the person's projects and the draft is not.
pub fn offer_everywhere(request: &Request) -> Vec<String> {
    let every = Regex::new(EVERY_PROJECT).expect("the pattern is a constant");
    if request.everywhere || !every.is_match(&request.sentence) {
        return Vec::new();
    }
    let Look::Command { forms, .. } = &request.look else {
        return vec![
            "this sounds like a rule for all your projects; only a command rule covers them all, so draft this one in each".to_owned(),
        ];
    };
    let everywhere = Request {
        everywhere: true,
        // A draft with --replaces changes the rule of this repository.
        replaces: None,
        ..request.clone()
    };
    let Some(mut command) = draft_command(&everywhere, *forms == Forms::Wider) else {
        return Vec::new();
    };
    if *forms == Forms::Typed {
        command.push_str(" --exact");
    }
    vec![
        "this sounds like a rule for all your projects; to have it everywhere, draft it in its place with:".to_owned(),
        format!("  {command}"),
    ]
}

/// Builds the rule, tests it on its own examples and queues it. A rule that
/// fails its examples queues nothing. A waiting draft of the same name in this
/// repository is replaced, so a wording can be corrected.
pub fn queue(
    store: &Store,
    inputs: &Inputs,
    request: &Request,
    prove: &dyn Fn(&Rule) -> Replayed,
    now: i64,
) -> Result<Queued> {
    let code = !matches!(request.look, Look::Command { .. });
    if request.everywhere && code {
        bail!("--everywhere takes command rules only: a code rule starts with a baseline of what is already there, and each repository needs its own; draft it in each repository");
    }
    let home = Home::of_draft(inputs, request.everywhere)?;
    let replaces = match &request.replaces {
        Some(name) => Some(
            lifecycle::replaceable(inputs, name, request.everywhere)
                .map_err(proposals::failure_error)?,
        ),
        None => None,
    };
    let request = &scoped(home.path(), request);
    let mut draft = build(request)?;
    explain_pattern(inputs, home.path(), request, &draft)?;
    if replaces.is_some() && request.id.is_none() {
        let id = free_id(store, inputs, &home, &draft)?;
        draft = build(&Request {
            id: Some(id),
            ..request.clone()
        })?;
    }
    draft.validate()?;
    if let Some(allowed) = alike(request, &draft) {
        bail!(
            "the rule fails its examples: `{allowed}` must stay allowed, and nothing tells it from \
             the bad example\ngive another example: a --bad with a word that only the forbidden \
             command has, or an allowed command that lacks one of its words"
        );
    }
    test(&draft)?;
    let (name, proposal) = proposal_of(&home, &draft, &draft.id);
    if let Some(row) = store.proposal(&proposal)? {
        if row.state != State::Waiting {
            bail!(
                "`{}` is already {} as {proposal}; name this one with --id{}",
                draft.id,
                row.state.as_str(),
                match row.state {
                    State::Accepted => ", or change that rule with --replaces",
                    _ => "",
                }
            );
        }
        if row.target.is_some() || row.commit.is_some() {
            bail!(
                "`{}` was already delivered as {proposal}; name this one with --id",
                draft.id
            );
        }
        remove_waiting(store, row)?;
    }
    let entry = suggest::Entry {
        host: HOST,
        home: home.clone(),
        name: &name,
        summary: draft.description.clone(),
        root_cause: draft.description.clone(),
        draft: &draft,
    };
    // Before the proposal exists, so nobody can accept it without the link.
    store.set_replaces(&proposal, replaces.as_deref())?;
    let queued = match suggest::record_entry(store, inputs, &entry, prove, now)? {
        (proposal, Recorded::Proposed { proven }) => Queued { proposal, proven },
        (proposal, other) => bail!("{proposal} was not queued: {other:?}"),
    };
    if let (true, Some(repo)) = (request.everywhere, config::repo_root(&inputs.cwd)) {
        let (_, narrower) = proposal_of(&Home::Repo(repo), &draft, &draft.id);
        if let Some(row) = store.proposal(&narrower)?.filter(is_open_draft) {
            remove_waiting(store, row)?;
        }
    }
    Ok(queued)
}

fn is_open_draft(row: &ProposalRow) -> bool {
    row.state == State::Waiting && row.target.is_none() && row.commit.is_none()
}

fn remove_waiting(store: &Store, row: ProposalRow) -> Result<()> {
    store.remove_waiting_proposal(&row.cluster)?;
    if let Some(dir) = row.dir.filter(|dir| dir.is_dir()) {
        std::fs::remove_dir_all(&dir)
            .with_context(|| format!("removing the earlier draft {}", dir.display()))?;
    }
    Ok(())
}

/// The name a draft is recorded under, and its proposal id.
fn proposal_of(home: &Home, draft: &Draft, id: &str) -> (String, String) {
    let name = format!("{id} in {}", proposals::home_key(home));
    let engine = suggest::engine_name(draft.engine);
    let proposal = evidence::cluster_id(SUGGESTION, &engine, &name);
    (name, proposal)
}

/// The draft's id, or with `-2`, `-3` and so on when a rule or a decided proposal has it.
fn free_id(store: &Store, inputs: &Inputs, home: &Home, draft: &Draft) -> Result<String> {
    let loaded = home.load(inputs).map_err(proposals::failure_error)?;
    let later = (2..).map(|number| format!("{}-{number}", draft.id));
    for id in std::iter::once(draft.id.clone()).chain(later) {
        let free = match store.proposal(&proposal_of(home, draft, &id).1)? {
            Some(row) => is_open_draft(&row),
            None => loaded.iter().all(|entry| entry.rule.id != id),
        };
        if free {
            return Ok(id);
        }
    }
    unreachable!("the numbers do not end")
}

/// `--paths lib` means everything under the directory `lib`.
pub(crate) fn repo_glob(repo: &Path, given: &str) -> String {
    // Elsewhere a backslash escapes a glob character.
    let given = match cfg!(windows) {
        true => astgrep::slashed(given),
        false => given.to_owned(),
    };
    let given = given.trim_start_matches("./");
    let path = given.trim_end_matches('/');
    match path {
        "" | "." => "**".to_owned(),
        _ if repo.join(path).is_dir() => format!("{path}/**"),
        _ => given.to_owned(),
    }
}

/// `request` with its path filters as globs.
fn scoped(repo: &Path, request: &Request) -> Request {
    let glob = |given: &String| repo_glob(repo, given);
    let mut request = request.clone();
    if let Look::Pattern { paths, ignores, .. } = &mut request.look {
        *paths = paths.iter().map(glob).collect();
        *ignores = ignores.iter().map(glob).collect();
    }
    request
}

/// Says in plain words why a pattern cannot work, with one that does when a
/// whole statement around it, or its other dotted form, finds the bad example
/// and leaves the others alone.
fn explain_pattern(inputs: &Inputs, repo: &Path, request: &Request, draft: &Draft) -> Result<()> {
    let Look::Pattern {
        language, patterns, ..
    } = &request.look
    else {
        return Ok(());
    };
    extension(language)?;
    let with = |patterns: Vec<String>| {
        let mut other = request.clone();
        other.look = Look::Pattern {
            language: language.clone(),
            patterns,
            paths: Vec::new(),
            ignores: Vec::new(),
            renamed: Vec::new(),
        };
        build(&other)
    };
    let alone = |pattern: &String| with(vec![pattern.clone()]);
    let parses =
        |draft: &Draft| Scanner::new(draft.check.as_deref().unwrap_or_default(), "check.yml");
    let mut broken = None;
    for pattern in patterns {
        if parses(&alone(pattern)?).is_err() {
            broken = Some(pattern);
            break;
        }
    }
    if broken.is_none() {
        parses(draft).map_err(|why| anyhow::anyhow!("--paths or --ignore: {why}"))?;
        match test(&with(patterns.clone())?) {
            Err(why) if why.to_string() == MISSES_BAD => {}
            _ => return Ok(()),
        }
    }
    let works = |pattern: &String| {
        alone(pattern).is_ok_and(|draft| parses(&draft).is_ok() && test(&draft).is_ok())
    };
    for pattern in broken.map_or(patterns.iter().collect(), |pattern| vec![pattern]) {
        let whole = pattern_advice::completed(language, pattern);
        if let Some(works) = whole.into_iter().find(works) {
            bail!(
                "`{pattern}` is only part of a statement, and a pattern must be a whole one\n\
                 this one finds your bad example and leaves the fixed one alone:\n  --pattern {}",
                shlex::try_quote(&works)?
            );
        }
        let import = imported(inputs, repo, &examples(request), language, pattern);
        let other = pattern_advice::other_form(language, pattern, import.as_ref());
        if let Some((other, after)) = other.filter(|(other, _)| works(other)) {
            bail!(
                "{MISSES_BAD}\n`{other}`, as after `{after}`, is another text than `{pattern}`; \
                 this finds both:\n  --pattern {} --pattern {}",
                quoted(&other)?,
                quoted(pattern)?
            );
        }
    }
    let Some(pattern) = broken else {
        return Ok(());
    };
    bail!(
        "`{pattern}` is not one whole piece of {language} code, so it cannot be a pattern\n\
         write the whole statement or expression, with $NAME for one part that varies and \
         $$$NAME for any number of them, such as `f($$$ARGS)`; or pass a full rule file with --check"
    )
}

fn quoted(text: &str) -> Result<String> {
    Ok(shlex::try_quote(text)?.into_owned())
}

/// How this repository imports the first name of a dotted `pattern`.
fn imported(
    inputs: &Inputs,
    repo: &Path,
    examples: &[&str],
    language: &str,
    pattern: &str,
) -> Option<Import> {
    let root = pattern_advice::imported_name(language, pattern)?;
    import_of(inputs, repo, examples, root)
}

fn examples(request: &Request) -> Vec<&str> {
    let examples = [&request.bad, &request.fixed].into_iter();
    examples.chain(&request.clean).map(String::as_str).collect()
}

/// The linter settings that together cover `patterns`, and the import line that
/// the examples `[bad, fixed]` lack. `None` when a pattern has no setting.
pub fn linter_settings(
    inputs: &Inputs,
    repo: &Path,
    language: &str,
    patterns: &[String],
    examples: [&str; 2],
) -> Option<(Vec<Setting>, String)> {
    let mut settings: Vec<Setting> = Vec::new();
    let mut line = String::new();
    for pattern in patterns {
        let import = imported(inputs, repo, &examples, language, pattern);
        let setting = pattern_advice::setting(language, pattern, import.as_ref())?;
        if !settings.contains(&setting) {
            settings.push(setting);
        }
        let root = pattern_advice::imported_name(language, pattern);
        let bare = |root| pattern_advice::import_of(root, examples[0]).is_none();
        if root.is_some_and(bare) && pattern_advice::named_in(pattern, examples[0]).is_some() {
            let import = pattern_advice::import_line(pattern, import.as_ref())?;
            line = format!("{import}\n");
        }
    }
    (!settings.is_empty()).then_some((settings, line))
}

/// What the person should know about a code rule: where it looks, the files
/// and the forms it misses, and the linter setting that covers it.
pub fn code_notes(inputs: &Inputs, request: &Request) -> Vec<String> {
    let Some(repo) = config::repo_root(&inputs.cwd) else {
        return Vec::new();
    };
    let request = &scoped(&repo, request);
    let files = check::git_names(inputs, &repo, &["ls-files", "-z"]).unwrap_or_default();
    let Look::Pattern {
        language,
        patterns,
        paths,
        ignores,
        renamed,
    } = &request.look
    else {
        return family_notes(request, &files);
    };
    let list = |label: &str, globs: &[String]| {
        (!globs.is_empty()).then(|| format!("{label}: {}", globs.join(", ")))
    };
    let unused = (!paths.is_empty() && looks_nowhere(request, &files) == Some(true))
        .then(|| format!("no tracked {language} file is there now; check the path"));
    let mut notes: Vec<String> = [list("looks only in", paths), list("leaves out", ignores)]
        .into_iter()
        .chain([unused])
        .flatten()
        .collect();
    notes.extend(family_notes(request, &files));
    let mut linters = Vec::new();
    for (index, pattern) in patterns.iter().enumerate() {
        let import = imported(inputs, &repo, &examples(request), language, pattern);
        if index == 0 && !renamed.is_empty() {
            notes.push(format!(
                "also caught: `{pattern}` under any name that an `import` or `from … import` in the file gives it"
            ));
        } else if index == 0 {
            notes.extend(form_notes(request, language, pattern, import.as_ref()));
            if pattern_advice::imported_name(language, pattern).is_some() {
                notes.extend(pattern_advice::misses(pattern, import.as_ref()));
                notes.extend(offer_renamed(inputs, request));
            }
        }
        linters.extend(pattern_advice::linter(language, pattern, import.as_ref()));
        notes.extend(comment_notes(&repo, request, language, pattern, &files));
    }
    linters.dedup();
    notes.extend(linters);
    notes
}

/// `request` as a rule that also finds its patterns under other imported names.
pub fn with_renamed_imports(inputs: &Inputs, request: &Request) -> Result<Request> {
    let mut request = request.clone();
    let repo = config::repo_root(&inputs.cwd).context("not inside a git repository")?;
    let texts = request.clone();
    if let Look::Pattern {
        language,
        patterns,
        renamed,
        ..
    } = &mut request.look
    {
        for pattern in patterns.iter() {
            let import = imported(inputs, &repo, &examples(&texts), language, pattern);
            let full = pattern_advice::from_module(language, pattern, import.as_ref());
            if full.is_empty() {
                bail!(
                    "--renamed-imports takes the dotted name of something Python imports, such as \
                     `time.time()`, and nothing says where `{pattern}` comes from\n\
                     put the import in the bad example, or leave the flag out"
                );
            }
            renamed.extend(full);
        }
    }
    Ok(request)
}

/// The command that also finds renamed imports, when that rule passes the examples.
fn offer_renamed(inputs: &Inputs, request: &Request) -> Vec<String> {
    let command = with_renamed_imports(inputs, request)
        .ok()
        .filter(|wider| build(wider).is_ok_and(|draft| test(&draft).is_ok()))
        .and_then(|wider| draft_command(&wider, false));
    let Some(command) = command else {
        return Vec::new();
    };
    vec![
        "to catch those too, draft the rule with --renamed-imports in its place:".to_owned(),
        format!("  {command}"),
    ]
}

/// Says when a text search finds more lines than a pattern that is one comment:
/// `# type: ignore` is not `# type: ignore[code]`.
fn comment_notes(
    repo: &Path,
    request: &Request,
    language: &str,
    pattern: &str,
    files: &[String],
) -> Vec<String> {
    let text = pattern.trim();
    let marker = COMMENT_MARKS.iter().find(|mark| text.starts_with(**mark));
    let Some(text) = marker.map(|mark| text.trim_start_matches(*mark).trim()) else {
        return Vec::new();
    };
    let text = text.trim_end_matches("*/").trim();
    let scanner = build(request)
        .ok()
        .and_then(|draft| Scanner::new(draft.check.as_deref()?, "check.yml").ok());
    let Some(scanner) = scanner.filter(|_| !text.is_empty() && !text.contains('\n')) else {
        return Vec::new();
    };
    let (mut all, mut missed) = (0, Vec::new());
    for file in files.iter().filter(|file| scanner.applies(file)) {
        let Ok(source) = std::fs::read_to_string(repo.join(file)) else {
            continue;
        };
        if !source.contains(text) {
            continue;
        }
        let found = scanner.scan(file, &source);
        for (index, line) in source.lines().enumerate() {
            if line.contains(text) {
                all += 1;
                if !found.iter().any(|hit| hit.line == Some(index + 1)) {
                    missed.push(format!("{file}:{}: {}", index + 1, line.trim()));
                }
            }
        }
    }
    let Some(first) = missed.first() else {
        return Vec::new();
    };
    let mut notes = vec![format!(
        "NOT caught: {} of the {all} lines a text search finds for `{text}`, such as {first}",
        missed.len()
    )];
    let quoted = regex::escape(text).replace("\\-", "-").replace('\'', "''");
    for kind in ["comment", "line_comment"] {
        let rule = format!("rule: {{ kind: {kind}, regex: '{quoted}' }}");
        let check = format!("id: comment\nlanguage: {language}\n{rule}\n");
        if Scanner::new(&check, "check.yml").is_ok() {
            notes.push(format!(
                "to find every such comment, draft the rule with --check and a rule file that has:\n  {rule}"
            ));
            break;
        }
    }
    notes
}

/// Whether the rule finds the bad example with the pattern's other dotted
/// form in it, and the command that adds that form when it does not.
fn form_notes(
    request: &Request,
    language: &str,
    pattern: &str,
    import: Option<&Import>,
) -> Vec<String> {
    let Some((other, after)) = pattern_advice::other_form(language, pattern, import) else {
        return Vec::new();
    };
    let (Ok(draft), Ok(extension)) = (build(request), extension(language)) else {
        return Vec::new();
    };
    let Ok(scanner) = Scanner::new(draft.check.as_deref().unwrap_or_default(), "check.yml") else {
        return Vec::new();
    };
    let example = pattern_advice::in_other_form(&request.bad, pattern, &other);
    let path = host::shown(0, Path::new(&format!("bad.{extension}")));
    let shown = format!("`{other}`, as after `{after}`");
    if !scanner.scan(&path, &example).is_empty() {
        return vec![format!("also caught: {shown}")];
    }
    let mut notes = vec![format!("NOT caught: {shown}")];
    let mut wider = request.clone();
    if let Look::Pattern { patterns, .. } = &mut wider.look {
        patterns.push(other);
    }
    let safe = build(&wider).is_ok_and(|draft| test(&draft).is_ok());
    if let Some(command) = safe.then(|| draft_command(&wider, false)).flatten() {
        notes.push("to catch both, draft the rule with both patterns in its place:".to_owned());
        notes.push(format!("  {command}"));
    }
    notes
}

/// Which JavaScript, TypeScript and TSX files the rule reads besides those of
/// its own language, and which it does not.
fn family_notes(request: &Request, files: &[String]) -> Vec<String> {
    let (language, globs) = match &request.look {
        Look::Pattern {
            language,
            paths,
            ignores,
            ..
        } => (language, globs_yaml(paths, ignores).unwrap_or_default()),
        Look::CheckFile { language, .. } => (language, String::new()),
        Look::Command { .. } | Look::Change { .. } => return Vec::new(),
    };
    let Some(own) = family_member(language) else {
        return Vec::new();
    };
    let check = build(request).ok().and_then(|draft| draft.check);
    let read: Vec<SupportLang> = astgrep::parse_rules(&check.unwrap_or_default(), "check.yml")
        .unwrap_or_default()
        .iter()
        .map(|rule| rule.language)
        .collect();
    let (mut covered, mut missed) = (Vec::new(), Vec::new());
    for name in FAMILY.into_iter().filter(|name| *name != own) {
        let any = format!("id: any\nlanguage: {name}\nrule:\n  kind: program\n{globs}");
        let Ok(scanner) = Scanner::new(&any, "check.yml") else {
            continue;
        };
        let there: Vec<&String> = files.iter().filter(|file| scanner.applies(file)).collect();
        if there.is_empty() {
            continue;
        }
        let mut endings: Vec<String> = there
            .iter()
            .filter_map(|file| Some(format!(".{}", Path::new(file).extension()?.to_str()?)))
            .collect();
        endings.sort();
        endings.dedup();
        let plural = if there.len() == 1 { "" } else { "s" };
        let count = there.len();
        let line = format!("{count} {name} file{plural} ({})", endings.join(", "));
        match read.iter().any(|lang| name.parse().ok() == Some(*lang)) {
            true => covered.push(line),
            false => missed.push((name, line)),
        }
    }
    let mut notes = Vec::new();
    if !covered.is_empty() {
        notes.push(format!("also covers: {}", covered.join(", ")));
    }
    if let [(first, _), ..] = missed[..] {
        let lines: Vec<&str> = missed.iter().map(|(_, line)| line.as_str()).collect();
        notes.push(format!(
            "NOT covered: {}: the rule does not read as the same code there; where the same mistake is possible, draft a second one with --lang {first}",
            lines.join(", ")
        ));
    }
    notes
}

/// The family's name for `language`: `ts` is `typescript`.
fn family_member(language: &str) -> Option<&'static str> {
    let wanted: SupportLang = language.parse().ok()?;
    let same = |name: &&str| name.parse::<SupportLang>().is_ok_and(|lang| lang == wanted);
    FAMILY.into_iter().find(same)
}

/// The languages beside `language` in which every pattern reads the same and
/// the rule treats each example the same.
fn siblings(request: &Request, language: &str, patterns: &[String]) -> Vec<&'static str> {
    let Some(own) = family_member(language) else {
        return Vec::new();
    };
    let same = |name: &&str| {
        let (Ok(one), Ok(other)) = (own.parse(), name.parse()) else {
            return false;
        };
        let reads = |lang: SupportLang, text: &str| shape(&lang.ast_grep(text).root());
        if patterns
            .iter()
            .any(|text| reads(one, text) != reads(other, text))
        {
            return false;
        }
        let Some(scanner) = check_yaml("sibling", name, "m", patterns, &[])
            .ok()
            .and_then(|check| Scanner::new(&check, "check.yml").ok())
        else {
            return false;
        };
        let Ok(extension) = extension(name) else {
            return false;
        };
        let finds = |text: &str| !scanner.scan(&format!("x.{extension}"), text).is_empty();
        let mut allowed = std::iter::once(&request.fixed).chain(&request.clean);
        finds(&request.bad) && !allowed.any(|text| finds(text))
    };
    let others = FAMILY.into_iter().filter(|name| *name != own);
    others.filter(same).collect()
}

/// The pattern for the one call that `bad` makes, `fixed` does not and the
/// sentence names; else an error that shows one.
pub fn pattern_from(language: &str, sentence: &str, bad: &str, fixed: &str) -> Result<String> {
    extension(language)?;
    let lang: SupportLang = language.parse().map_err(anyhow::Error::msg)?;
    let allowed = calls(lang, fixed);
    let mut found = calls(lang, bad);
    found.retain(|name| !allowed.contains(name));
    if let [name] = found.as_slice() {
        if pattern_advice::named_in(name, sentence).is_some() {
            return Ok(format!("{name}($$$ARGS)"));
        }
    }
    let shown = match found.first() {
        Some(name) => format!("{name}($$$ARGS)"),
        None => bad.trim().to_owned(),
    };
    let any = found.first().and_then(|name| name.rsplit_once('.'));
    let any = any.map_or(String::new(), |(_, method)| {
        format!(", or --pattern '$X.{method}($$$ARGS)' for `{method}` on anything")
    });
    bail!(
        "give --pattern: the examples and the sentence do not say which part is the mistake. Such as --pattern '{shown}'{any}"
    )
}

/// The plain or dotted names that `code` calls, each once.
fn calls(lang: SupportLang, code: &str) -> Vec<String> {
    let root = lang.ast_grep(code);
    let mut names: Vec<String> = Vec::new();
    for node in root.root().dfs() {
        if !CALLS.contains(&&*node.kind()) {
            continue;
        }
        let Some(name) = node.field("function").map(|name| name.text().into_owned()) else {
            continue;
        };
        if pattern_advice::named_in(&name, &name).is_some() && !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

/// The kinds of `node` and all below it, in order.
fn shape(node: &Node<'_, StrDoc<SupportLang>>) -> String {
    let below: Vec<String> = node.children().map(|child| shape(&child)).collect();
    format!("({} {})", node.kind(), below.concat())
}

/// Whether the rule's globs admit no tracked file; `None` when that is unknown.
fn looks_nowhere(request: &Request, files: &[String]) -> Option<bool> {
    let draft = build(request).ok()?;
    let scanner = Scanner::new(draft.check.as_deref()?, "check.yml").ok()?;
    Some(!files.iter().any(|file| scanner.applies(file)))
}

/// How the examples, or else the repository's Python files, import `root`.
fn import_of(inputs: &Inputs, repo: &Path, examples: &[&str], root: &str) -> Option<Import> {
    let mut examples = examples.iter();
    if let Some(import) = examples.find_map(|text| pattern_advice::import_of(root, text)) {
        return Some(import);
    }
    let args = ["grep", "-lzwF", "-e", root, "--", "*.py"];
    // `git grep` exits 1 when no file matches.
    let files = check::git_names(inputs, repo, &args).unwrap_or_default();
    let mut imports = files.iter().filter_map(|file| {
        let source = std::fs::read_to_string(repo.join(file)).ok()?;
        pattern_advice::import_of(root, &source)
    });
    let first = imports.next()?;
    // `import time` in one file and `from datetime import time` in another name two things.
    imports.all(|import| import == first).then_some(first)
}

/// The rule `request` describes, when it tells its own examples apart.
pub fn tested_draft(request: &Request) -> Result<Draft> {
    let draft = build(request)?;
    draft.validate()?;
    test(&draft)?;
    Ok(draft)
}

/// Whether `repo` already has the rule `draft` describes, or a person decided about it as
/// a draft of `queue`.
pub fn is_known(store: &Store, inputs: &Inputs, repo: &Path, draft: &Draft) -> Result<bool> {
    let decided =
        store.proposal(&proposal_of(&Home::Repo(repo.to_path_buf()), draft, &draft.id).1)?;
    let loaded = proposals::load_rules(inputs)?;
    Ok(decided.is_some() || loaded.iter().any(|entry| entry.rule.id == draft.id))
}

/// The rule `request` describes, still untested.
pub fn build(request: &Request) -> Result<Draft> {
    let sentence = request.sentence.trim();
    let id = match &request.id {
        Some(id) => id.clone(),
        None => id_from(sentence),
    };
    let (engine, language, check, trigger) = match &request.look {
        Look::Change { .. } => (Engine::Diff, None, None, None),
        Look::Pattern {
            language,
            patterns,
            paths,
            ignores,
            renamed,
        } => {
            let globs = globs_yaml(paths, ignores)?;
            let siblings = siblings(request, language, patterns);
            let documents = std::iter::once(language.as_str())
                .chain(siblings)
                .map(
                    |language| Ok(check_yaml(&id, language, sentence, patterns, renamed)? + &globs),
                )
                .collect::<Result<Vec<_>>>()?;
            (
                Engine::AstGrep,
                Some(language.clone()),
                Some(documents.join("---\n")),
                None,
            )
        }
        Look::CheckFile { language, text } => (
            Engine::AstGrep,
            Some(language.clone()),
            Some(text.clone()),
            None,
        ),
        Look::Command {
            regex,
            contains,
            forms,
            ..
        } => {
            let pipe = pipe_for(request, *forms == Forms::Typed);
            let tried = pipe
                .as_ref()
                .and_then(|pipe| pipes::try_on(pipe, &request.bad));
            let bad = match &tried {
                Some(tried) => tried.command.as_str(),
                None => after_cd(request.bad.trim()),
            };
            let mut command = match (regex, forms) {
                _ if pipe.is_some() => pipe.as_ref().map_or(String::new(), |p| p.command.clone()),
                (Some(regex), _) => regex.clone(),
                (None, Forms::Same) => trigger_for(sentence, bad, &drafted(request, "").allowed),
                (None, Forms::Typed) => exact_trigger(bad, &drafted(request, "").allowed),
                (None, _) => command_trigger(bad),
            };
            if *forms == Forms::Wider {
                let mut drafted = drafted(request, &command);
                if pipe.is_some() {
                    // The examples without the pipe stay allowed whatever the regex says.
                    (drafted.bad, drafted.allowed) = (bad, Vec::new());
                }
                let tried = spellings::try_on(&drafted);
                match tried.wider {
                    Some(regex) => command = regex,
                    None if tried.known && tried.missed.is_empty() => {}
                    None => bail!("--wider knows no wider form of `{bad}`; write one with --regex"),
                }
            }
            let trigger = CommandTrigger {
                tool: SHELL_TOOLS.to_owned(),
                command,
                contains: contains.clone(),
                piped_into: pipe.map(|pipe| pipe.piped_into),
                own_examples: true,
            };
            (Engine::Steer, None, None, Some(trigger))
        }
    };
    let example = |stem: &str, text: &str| -> Result<DraftFile> {
        let line = || format!("{}\n", text.trim_end());
        let (extension, content) = match (&language, engine) {
            (Some(language), _) => (extension(language)?, line()),
            (None, Engine::Diff) => ("diff", line()),
            (None, _) => ("json", shell_event(text)?),
        };
        Ok(DraftFile {
            name: format!("{stem}.{extension}"),
            content,
        })
    };
    // A code proof needs a clean file. The fixed example is one, and quotes no repository code.
    let fallback =
        (request.clean.is_empty() && engine == Engine::AstGrep).then(|| request.fixed.clone());
    let clean: Vec<DraftFile> = request
        .clean
        .iter()
        .chain(&fallback)
        .enumerate()
        .map(|(index, text)| example(&format!("clean-{}", index + 1), text))
        .collect::<Result<_>>()?;
    let (when_changed, require_changed) = match &request.look {
        Look::Change { changed, needs } => (Some(changed.clone()), Some(needs.clone())),
        _ => (None, None),
    };
    Ok(Draft {
        mode: match engine {
            Engine::Steer => Mode::Steer,
            _ => Mode::Block,
        },
        engine,
        description: sentence.to_owned(),
        rationale: sentence.to_owned(),
        bad: example("bad", &request.bad)?,
        fixed: example("fixed", &request.fixed)?,
        corpus: (!clean.is_empty()).then_some(clean),
        id,
        language,
        check,
        trigger,
        command: None,
        fired_exit_codes: None,
        fired_output_contains: None,
        when_changed,
        require_changed,
        prompt: None,
        rubric: None,
        files: None,
    })
}

fn looks_for(trigger: &CommandTrigger) -> String {
    let mut text = trigger.command.clone();
    if let Some(contains) = &trigger.contains {
        text.push_str(&format!(" containing {contains}"));
    }
    if let Some(into) = &trigger.piped_into {
        text.push_str(&format!(" piped into {into}"));
    }
    text
}

/// Fails unless the rule finds the bad example and leaves the others alone.
fn test(draft: &Draft) -> Result<()> {
    let scratch = tempfile::Builder::new()
        .prefix("oncebitten-draft-")
        .tempdir()
        .context("cannot create a scratch directory for the draft")?;
    let dir = draft.write(scratch.path())?;
    let rule = rule::load_rule(&dir)?;
    let file = match &rule.check {
        Check::Steer(steer) => {
            return match steer::replay(&dir, steer) {
                Verdict::Proven => Ok(()),
                Verdict::Rejected(why) | Verdict::CouldNotRun(why) => bail!(
                    "the rule fails its examples: {why}\nit matches commands by the regex {}",
                    draft.trigger.as_ref().map_or(String::new(), looks_for)
                ),
            }
        }
        Check::Diff { .. } => return test_change(&dir, &rule.file),
        Check::AstGrep { file } => file,
        _ => bail!("only code, command and diff rules can be drafted"),
    };
    let check =
        std::fs::read_to_string(file).with_context(|| format!("reading {}", file.display()))?;
    let scanner = Scanner::new(&check, "check.yml").map_err(anyhow::Error::msg)?;
    // The proof tests each example under this path, so the globs must admit it here too.
    let shown = |index: usize, file: &DraftFile| host::shown(index, Path::new(&file.name));
    let bad = shown(0, &draft.bad);
    if scanner.scan(&bad, &draft.bad.content).is_empty() {
        if !scanner.applies(&bad) && has_globs(&check, &bad)? {
            let listed = check.contains(CORPUS_IN_SANDBOX)
                || !check.lines().any(|line| line.starts_with("files:"));
            let fix = match listed {
                true => "make --ignore or `ignores:` narrower, so that it does not match that path".to_owned(),
                false => format!("add \"{CORPUS_IN_SANDBOX}/*\" to `files:` in the rule file, or check its `ignores:`"),
            };
            bail!(
                "the path filter leaves out the bad example, which is tested as {bad}, so the rule \
                 cannot find it\n{fix}"
            );
        }
        bail!(MISSES_BAD);
    }
    let fixed = (format!("fixtures/{}", draft.fixed.name), &draft.fixed);
    let clean = draft.corpus.iter().flatten();
    let clean = clean.map(|file| (format!("corpus/{}", file.name), file));
    for (index, (path, file)) in std::iter::once(fixed).chain(clean).enumerate() {
        if let Some(found) = scanner.scan(&shown(index + 1, file), &file.content).first() {
            let line = found.line.unwrap_or(0);
            bail!("the rule also finds {path}, which must stay clean: line {line}");
        }
    }
    Ok(())
}

/// `test` for a diff rule: the checker reads the paths as the proof will.
fn test_change(dir: &Path, rule: &Path) -> Result<()> {
    let verdict = |file: &Path| checker::report(CheckKind::Diff, rule, file, "example");
    let bad = verdict(&rule::fixture(dir, "bad")?);
    if bad["status"] != "fired" {
        bail!("{MISSES_BAD}: {bad}");
    }
    let mut allowed = vec![rule::fixture(dir, "fixed")?];
    for entry in std::fs::read_dir(dir.join(CORPUS_DIR))? {
        allowed.push(entry?.path());
    }
    for file in allowed {
        let found = verdict(&file);
        if found["status"] != "clean" {
            bail!("the rule also blocks an example that must pass: {found}");
        }
    }
    Ok(())
}

/// An allowed example that a drafted command rule blocks, unless the person wrote its regex.
fn alike<'a>(request: &'a Request, draft: &'a Draft) -> Option<&'a str> {
    let trigger = draft.trigger.as_ref()?;
    let asked = drafted(request, &trigger.command);
    let mut allowed = asked.allowed.into_iter();
    allowed.find(|text| {
        !asked.written && !trigger.is_precise() && spellings::hits(&trigger.command, text)
    })
}

/// Whether a rule for the language of `path` also filters by path.
fn has_globs(check: &str, path: &str) -> Result<bool> {
    let language = SupportLang::from_path(path);
    let rules = astgrep::parse_rules(check, "check.yml").map_err(anyhow::Error::msg)?;
    Ok(rules
        .iter()
        .filter(|rule| Some(rule.language) == language)
        .any(|rule| rule.files.is_some() || rule.ignores.is_some()))
}

/// The proof's own directory joins `files:`: no repository path starts with `/`.
fn globs_yaml(paths: &[String], ignores: &[String]) -> Result<String> {
    let mut yaml = String::new();
    if !paths.is_empty() {
        let examples = format!("{CORPUS_IN_SANDBOX}/*");
        let files: Vec<&String> = paths.iter().chain([&examples]).collect();
        yaml.push_str(&format!("files: {}\n", serde_json::to_string(&files)?));
    }
    if !ignores.is_empty() {
        yaml.push_str(&format!("ignores: {}\n", serde_json::to_string(ignores)?));
    }
    Ok(yaml)
}

/// A JSON string is a valid YAML scalar, so quoting needs no YAML writer.
fn check_yaml(
    id: &str,
    language: &str,
    message: &str,
    patterns: &[String],
    renamed: &[String],
) -> Result<String> {
    let rule = match patterns {
        [pattern] if renamed.is_empty() => {
            format!("  pattern: {}\n", serde_json::to_string(pattern)?)
        }
        _ => {
            let mut any = "  any:\n".to_owned();
            let others = renamed.iter().filter(|full| !patterns.contains(full));
            for pattern in patterns.iter().chain(others) {
                any.push_str(&format!(
                    "    - pattern: {}\n",
                    serde_json::to_string(pattern)?
                ));
            }
            for full in renamed {
                any.extend(pattern_advice::renamed_imports(full, patterns));
            }
            any
        }
    };
    Ok(format!(
        "id: {id}\nlanguage: {}\nseverity: error\nmessage: {}\nrule:\n{rule}",
        serde_json::to_string(language)?,
        serde_json::to_string(message)?,
    ))
}

fn shell_event(command: &str) -> Result<String> {
    Ok(serde_json::to_string(&SteerEvent::Tool {
        tool: EXAMPLE_TOOL.to_owned(),
        command: Some(command.trim().to_owned()),
        paths: Vec::new(),
    })?)
}

pub fn extension(language: &str) -> Result<&'static str> {
    let wanted: SupportLang = language.parse().map_err(|_| {
        anyhow::anyhow!("cannot read `{language}`; use python, rust, javascript, typescript or tsx")
    })?;
    EXTENSIONS
        .into_iter()
        .find(|ext| SupportLang::from_path(format!("x.{ext}")) == Some(wanted))
        .with_context(|| format!("no file extension known for `{language}`"))
}

/// A rule name from the sentence's first clause: `Never use eval, use ast` is `never-use-eval`.
fn id_from(sentence: &str) -> String {
    let clause = [", ", "; ", ": ", ". "]
        .iter()
        .filter_map(|end| sentence.split_once(end).map(|(head, _)| head))
        .min_by_key(|head| head.len())
        .unwrap_or(sentence);
    clause
        .to_ascii_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .take(ID_WORDS)
        .collect::<Vec<_>>()
        .join("-")
}
