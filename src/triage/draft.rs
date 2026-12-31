use std::path::{Component, Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

use crate::engine::{astgrep, diff};
use crate::named;
use crate::pipes::{self, Asked};
use crate::replay::Verdict;
use crate::rule::{
    self, example_name, is_fixture_named, is_kebab_case, stored_name, Action, At, Check, Mode,
    OnOpaque, Status, Steer, Trigger,
};
use crate::shell;
use crate::spellings::{self, Drafted, Valued};
use crate::steer::{self, Matcher, SteerEvent};

/// Subcommands that run the tool named after them, as `npx` does.
const RUNNERS: [(&str, &str); 4] = [
    ("npm", "exec"),
    ("npm", "x"),
    ("pnpm", "dlx"),
    ("yarn", "dlx"),
];
/// Subcommands that start the program after them: the rule is about that program.
const STARTERS: [(&str, &str); 12] = [
    ("bundle", "exec"),
    ("hatch", "run"),
    ("mise", "exec"),
    ("mise", "x"),
    ("pdm", "run"),
    ("pipenv", "run"),
    ("pixi", "run"),
    ("pnpm", "exec"),
    ("poetry", "run"),
    ("rye", "run"),
    ("uv", "run"),
    ("yarn", "exec"),
];
/// Programs, beside the shell launchers, that run another program.
const PROGRAM_RUNNERS: [&str; 5] = ["bunx", "npx", "pipx", "rtk", "uvx"];
/// Subcommands that take one more: `docker volume prune`; `*` is every one.
const NESTED: [(&str, &str); 17] = [
    ("aws", "*"),
    ("brew", "services"),
    ("bun", "run"),
    (
        "docker",
        "builder|buildx|compose|config|container|context|image|manifest|network|node|plugin|secret|service|stack|swarm|system|trust|volume",
    ),
    ("gcloud", "*"),
    ("gh", "*"),
    ("git", "bisect|config|lfs|notes|reflog|remote|stash|submodule|worktree"),
    ("helm", "plugin|repo"),
    ("kubectl", "config|rollout|set"),
    ("npm", "run|run-script"),
    ("pnpm", "run|run-script"),
    ("podman", "container|image|network|pod|system|volume"),
    ("poetry", "env|self"),
    ("terraform", "state|workspace"),
    ("tofu", "state|workspace"),
    ("uv", "pip|python|tool"),
    ("yarn", "run"),
];
pub const MAX_ID_CHARS: usize = 64;
pub const MAX_TEXT_CHARS: usize = 1000;
pub const MAX_FILE_BYTES: usize = 64 * 1024;
pub const MAX_CORPUS_FILES: usize = 10;
/// Characters Windows refuses in a file name; draft files are rejected on every
/// platform so a rule written on Linux checks out on Windows.
const WINDOWS_FORBIDDEN: [char; 6] = ['<', '>', '"', '|', '?', '*'];
const WINDOWS_DEVICES: &[&str] = &["con", "prn", "aux", "nul"];
const RULE_FILE: &str = "rule.toml";
const CHECK_FILE: &str = "check.yml";
const FIXTURES_DIR: &str = "fixtures";
const CORPUS_DIR: &str = "corpus";
const EVENT_EXTENSION: &str = "json";
/// Starts the name of a corpus file that holds a recorded command.
pub const RECORDED_PREFIX: &str = "corpus-";
/// The tool glob of a drafted command rule: the shell tool of every host.
pub const SHELL_TOOLS: &str = "{bash,shell,run_shell_command}";
/// The `[needs].model` a judge draft declares; `needs::MODELS` lists the known ones.
const JUDGE_MODEL: &str = "claude-p";
/// A message for the end of a turn: "Before you finish, verify ...".
const CLOSING: &str = r"(?i)(?:^\s*(?:please\s+)?|\b(?:verify|check|confirm|ensure|review|make sure)\b[^.!?]*\s)before\s+(?:you\s+|you['’]re\s+|you are\s+)?(?:finish|complet|conclud|wrap|end(?:ing)?\b|done\b|declar|marking|reporting)";

/// The rule a triage call drafts beside its verdict. Every optional key may be
/// absent or `null`; the schema lists them all so strict hosts accept it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Draft {
    pub id: String,
    pub description: String,
    pub mode: Mode,
    pub engine: Engine,
    #[serde(default, deserialize_with = "empty_string_as_none")]
    pub language: Option<String>,
    /// The ast-grep `check.yml` text.
    #[serde(default, deserialize_with = "empty_string_as_none")]
    pub check: Option<String>,
    #[serde(default, deserialize_with = "empty_vec_as_none")]
    pub command: Option<Vec<String>>,
    #[serde(default, deserialize_with = "empty_vec_as_none")]
    pub fired_exit_codes: Option<Vec<i32>>,
    #[serde(default, deserialize_with = "empty_string_as_none")]
    pub fired_output_contains: Option<String>,
    #[serde(default, deserialize_with = "empty_vec_as_none")]
    pub when_changed: Option<Vec<String>>,
    #[serde(default, deserialize_with = "empty_vec_as_none")]
    pub require_changed: Option<Vec<String>>,
    /// A prompt steer draft's trigger regex, matched against the user's prompt.
    #[serde(default, deserialize_with = "empty_string_as_none")]
    pub prompt: Option<String>,
    /// A judge draft's rubric: the rule the model checks.
    #[serde(default, deserialize_with = "empty_string_as_none")]
    pub rubric: Option<String>,
    /// A judge draft's globs: the changed files the model reads.
    #[serde(default, deserialize_with = "empty_vec_as_none")]
    pub files: Option<Vec<String>>,
    pub bad: DraftFile,
    pub fixed: DraftFile,
    #[serde(default, deserialize_with = "empty_vec_as_none")]
    pub corpus: Option<Vec<DraftFile>>,
    pub rationale: String,
    /// A command steer's trigger when the author names it; else it comes from `bad`.
    #[serde(default)]
    pub trigger: Option<CommandTrigger>,
}

/// The shell tool glob and command regex of a steer rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommandTrigger {
    #[serde(skip, default = "shell_tools")]
    pub tool: String,
    pub command: String,
    /// Regex of the text that makes the command a mistake, here-document bodies included.
    #[serde(default, deserialize_with = "empty_string_as_none")]
    pub contains: Option<String>,
    /// Regex of the command that takes the output, when the pipe is the mistake.
    #[serde(default, deserialize_with = "empty_string_as_none")]
    pub piped_into: Option<String>,
    /// Whether the draft's examples are its author's, not recorded commands.
    #[serde(skip)]
    pub own_examples: bool,
}

impl CommandTrigger {
    /// The compiled trigger; fails when a regex does not compile.
    pub fn matcher(&self) -> Result<Matcher> {
        let steer = Steer {
            trigger: Trigger::Tool {
                name: self.tool.clone(),
                command: Some(self.command.clone()),
                contains: self.contains.clone(),
                piped_into: self.piped_into.clone(),
                input: Default::default(),
            },
            action: Action::Deny,
            at: At::Prompt,
            on_opaque: OnOpaque::Allow,
            message: String::new(),
        };
        Matcher::new(&steer).map_err(anyhow::Error::msg)
    }

    /// Whether the trigger finds `command` when an agent runs it.
    pub fn finds(&self, command: &str) -> bool {
        let event = SteerEvent::Tool {
            tool: "Bash".to_owned(),
            command: Some(command.to_owned()),
            paths: Vec::new(),
        };
        self.matcher().is_ok_and(|matcher| matcher.matches(&event))
    }

    /// Whether text or a pipe, not the command alone, is the mistake.
    pub fn is_precise(&self) -> bool {
        self.contains.is_some() || self.piped_into.is_some()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DraftFile {
    pub name: String,
    pub content: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Engine {
    #[serde(rename = "ast-grep")]
    AstGrep,
    #[serde(rename = "diff")]
    Diff,
    #[serde(rename = "native")]
    Native,
    #[serde(rename = "steer")]
    Steer,
    #[serde(rename = "judge")]
    Judge,
}

fn shell_tools() -> String {
    SHELL_TOOLS.to_owned()
}

/// `rule.toml` as a proposal writes it. Field order matches docs/rules.md.
#[derive(Serialize)]
struct RuleToml<'a> {
    id: &'a str,
    description: &'a str,
    mode: &'a str,
    status: &'a str,
    engine: Engine,
    #[serde(skip_serializing_if = "Option::is_none")]
    language: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    command: Option<&'a [String]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    fired_exit_codes: Option<&'a [i32]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    fired_output_contains: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    when_changed: Option<&'a [String]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    require_changed: Option<&'a [String]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    rubric: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    files: Option<&'a [String]>,
    /// Tables come last so TOML writes them after the scalar keys.
    #[serde(skip_serializing_if = "Option::is_none")]
    steer: Option<SteerToml<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    needs: Option<NeedsToml>,
}

/// A judge rule's `[needs]` table.
#[derive(Serialize)]
struct NeedsToml {
    model: &'static str,
}

/// A steer rule's `[steer]` table. A command draft denies, a prompt draft can only inform.
#[derive(Serialize)]
struct SteerToml<'a> {
    action: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    at: Option<&'a str>,
    message: &'a str,
    trigger: TriggerToml<'a>,
}

#[derive(Serialize)]
#[serde(untagged)]
enum TriggerToml<'a> {
    Tool {
        tool: String,
        command: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        contains: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        piped_into: Option<String>,
    },
    Prompt {
        prompt: &'a str,
    },
}

/// The `[steer]` table for a steer draft. A prompt draft triggers on its own
/// regex and speaks at stop. A command draft takes the recorded command's
/// tool and its `recorded_trigger`. `None` for other engines.
fn steer_table(draft: &Draft) -> Option<SteerToml<'_>> {
    if draft.engine != Engine::Steer {
        return None;
    }
    if let Some(prompt) = &draft.prompt {
        return Some(SteerToml {
            action: "inform",
            at: Some("stop"),
            message: draft.rationale.trim(),
            trigger: TriggerToml::Prompt { prompt },
        });
    }
    if let Some(trigger) = &draft.trigger {
        return Some(SteerToml {
            action: "deny",
            at: None,
            message: draft.rationale.trim(),
            trigger: TriggerToml::Tool {
                tool: trigger.tool.clone(),
                command: trigger.command.clone(),
                contains: trigger.contains.clone(),
                piped_into: trigger.piped_into.clone(),
            },
        });
    }
    let trigger = recorded_trigger(draft)?;
    Some(SteerToml {
        action: "deny",
        at: None,
        message: draft.rationale.trim(),
        trigger: TriggerToml::Tool {
            tool: trigger.tool,
            command: trigger.command,
            contains: trigger.contains,
            piped_into: trigger.piped_into,
        },
    })
}

/// What a steer draft without a trigger of its own looks for: the pipe in its
/// `bad` command when that is the mistake, else the command's `default_trigger`.
pub fn recorded_trigger(draft: &Draft) -> Option<CommandTrigger> {
    let event = steer_event(&draft.bad.content).ok()?;
    let allowed: Vec<String> = std::iter::once(&draft.fixed)
        .chain(draft.corpus.iter().flatten())
        .filter_map(command_of)
        .collect();
    let allowed: Vec<&str> = allowed.iter().map(String::as_str).collect();
    let SteerEvent::Tool {
        tool,
        command: Some(command),
        ..
    } = event
    else {
        return None;
    };
    let pipe = pipes::drafted(&Asked {
        sentence: &draft.description,
        bad: &command,
        allowed: &allowed,
        regex: None,
        piped_into: None,
        exact: false,
    });
    Some(match pipe {
        Some(pipe) => CommandTrigger {
            tool,
            command: pipe.command,
            contains: None,
            piped_into: Some(pipe.piped_into),
            own_examples: false,
        },
        None => CommandTrigger {
            tool,
            command: default_trigger(&command, &allowed),
            contains: None,
            piped_into: None,
            own_examples: false,
        },
    })
}

/// The regex of a drafted rule against `command`; see [`trigger_for`].
pub fn default_trigger(command: &str, allowed: &[&str]) -> String {
    trigger_for("", command, allowed)
}

/// The regex of a drafted rule against `command`: it also finds the forms known to do
/// the same, unless one is in `allowed`. For other commands it is `command_trigger`,
/// kept to the words that `sentence` names or that `allowed` lacks.
pub fn trigger_for(sentence: &str, command: &str, allowed: &[&str]) -> String {
    let bad = named::without_sudo(sentence, after_cd(command.trim()), allowed);
    let typed = command_trigger(bad);
    let tried = spellings::try_on(&Drafted {
        sentence,
        regex: &typed,
        written: false,
        bad,
        allowed: allowed.to_vec(),
        closest: true,
    });
    match tried.wider {
        Some(same) if !tried.broader => return same,
        _ => {}
    }
    if !tried.known {
        if let Some(whole) = named::whole_program(sentence, bad, allowed) {
            return whole;
        }
    }
    let sentence = if tried.known { "" } else { sentence };
    named::narrowed(sentence, bad, allowed, &typed).unwrap_or(typed)
}

/// `command_trigger`, narrowed when it also finds an allowed example.
pub fn exact_trigger(command: &str, allowed: &[&str]) -> String {
    let typed = command_trigger(command);
    named::narrowed("", command, allowed, &typed).unwrap_or(typed)
}

/// A regex for `command`'s program, its subcommand and its first flag. Only
/// options may stand between the program and the subcommand, so `npm install`
/// leaves `npm run install` alone. Leading `NAME=value` assignments are skipped
/// and the program may carry a path, so `git push --force origin main` becomes
/// a trigger that also matches `git -C repo push origin dev --force` but not
/// `git push origin main`.
pub fn command_trigger(command: &str) -> String {
    let Some(head) = command_head(command) else {
        return format!("^{}$", regex::escape(command));
    };
    let mut pattern = head.base();
    if let Some(flag) = head.flag.map(regex::escape) {
        let after = format!(r"(?s:\s.*)?\s{flag}");
        pattern = match head.leading {
            // The flag may stand on either side of the subcommand.
            true => {
                let (start, words) = (head.start(), head.subcommand());
                let options = spellings::options(&head.program);
                format!(r"{start}(?:{options}\s+{flag}{words}|{words}{after})")
            }
            false => pattern + &after,
        };
    }
    pattern + spellings::END
}

/// What a trigger looks for in a command.
pub struct Head<'a> {
    /// Without its path; `python -m pip` and `npm exec` are one program.
    pub program: String,
    /// The subcommand, two words for `docker volume prune`.
    pub words: Vec<&'a str>,
    /// The first flag, without the options that take a value before the subcommand.
    pub flag: Option<&'a str>,
    /// Whether `flag` stands before the subcommand.
    pub leading: bool,
    /// What stands before the program a runner starts, when its usual options do not say it.
    before: Option<Before<'a>>,
}

#[derive(Clone, Copy, PartialEq)]
enum Before<'a> {
    /// Tools, options and `--`: `mise exec node@20 -- node`.
    Dashes,
    /// `mise exec node`, which names a tool and no program.
    NoDashes,
    /// An option nobody listed, and whether the word after it was read as its value.
    Unknown { option: &'a str, valued: bool },
}

impl Head<'_> {
    fn start(&self) -> String {
        let words: Vec<String> = self.program.split(' ').map(regex::escape).collect();
        format!("{}{}", spellings::START, words.join(r"\s+"))
    }

    fn subcommand(&self) -> String {
        let options = spellings::options(&self.program);
        let own = match self.before {
            Some(Before::Dashes) => Some(spellings::before_dashes()),
            Some(Before::Unknown {
                option,
                valued: true,
            }) => Some(spellings::options_and(&self.program, option)),
            _ => None,
        };
        let word = |(at, word): (usize, &&str)| {
            let before = own.as_ref().filter(|_| at == 1).unwrap_or(&options);
            format!(r"{before}\s+{}", regex::escape(word))
        };
        self.words.iter().enumerate().map(word).collect()
    }

    /// The program and its subcommand as a person types them.
    pub fn said(&self) -> String {
        let mut said = self.program.clone();
        for (at, word) in self.words.iter().enumerate() {
            if at == 1 && self.before == Some(Before::Dashes) {
                said.push_str(" --");
            }
            said.push(' ');
            said.push_str(word);
        }
        said
    }

    /// Whether `said` is a whole program: nothing after it is a subcommand, or it
    /// is a program that another one starts.
    pub fn is_program(&self) -> bool {
        let starts = |sub: &&str| STARTERS.contains(&(self.program.as_str(), *sub));
        self.words.is_empty()
            || self.words.first().is_some_and(starts)
            || PROGRAM_RUNNERS.contains(&self.program.as_str())
            || RUNNERS
                .iter()
                .any(|(name, sub)| self.program == format!("{name} {sub}"))
            || shell::is_launcher(&self.program)
    }

    /// Whether only `base`, and no regex for `said`, finds the command.
    pub fn odd(&self) -> bool {
        matches!(
            self.before,
            Some(Before::Dashes | Before::Unknown { valued: true, .. })
        )
    }

    /// A regex for the program and its subcommand.
    pub fn base(&self) -> String {
        format!("{}{}", self.start(), self.subcommand())
    }
}

/// Leading `NAME=value` assignments are skipped.
pub fn command_head(command: &str) -> Option<Head<'_>> {
    let mut words = command
        .split_whitespace()
        .skip_while(|word| is_assignment(word));
    let program = words.next()?;
    let mut program = program.rsplit('/').next().unwrap_or(program).to_owned();
    let mut rest: Vec<&str> = words.collect();
    if program.starts_with("python") && rest.len() > 1 && rest[0] == "-m" {
        program = format!("{program} -m {}", rest[1]);
        rest.drain(..2);
    } else if rest.len() > 1 && RUNNERS.contains(&(program.as_str(), rest[0])) {
        program = format!("{program} {}", rest.remove(0));
    }
    let tool = |(name, sub): &(&str, &str)| program == format!("{name} {sub}");
    if RUNNERS.iter().any(tool) {
        rest.drain(..before_tool(&rest));
    }
    let mut leading = None;
    let mut at = 0;
    while let Some(word) = rest.get(at).filter(|word| word.starts_with('-')) {
        // Only in a program whose options are listed is the word after one a subcommand.
        match spellings::takes_value(&program, word) {
            None => break,
            Some(Valued::Next) => at += 1,
            Some(Valued::Attached) => {}
            Some(Valued::No) => leading = leading.or(Some(*word)),
        }
        at += 1;
    }
    let plain = |word: &&&str| !word.starts_with('-');
    let mut words: Vec<&str> = rest.get(at).filter(plain).copied().into_iter().collect();
    if words.is_empty() {
        at = 0;
        leading = None;
    }
    let nested = |sub: &str| {
        let known = NESTED.iter().find(|(name, _)| *name == program);
        known.is_some_and(|(_, subs)| *subs == "*" || subs.split('|').any(|known| known == sub))
    };
    if words.first().is_some_and(|sub| nested(sub)) {
        words.extend(rest.get(at + 1).filter(plain));
    }
    let mut end = at + words.len();
    let mut before = None;
    let starts = |sub: &&str| STARTERS.contains(&(program.as_str(), *sub));
    if words.first().is_some_and(starts) {
        (end, before) = before_program(&program, &rest, end);
        let started = rest.get(end).copied();
        words.extend(started);
        end += usize::from(started.is_some());
        let module = started.is_some_and(|name| name.starts_with("python"));
        if module && rest.get(end) == Some(&"-m") && rest.len() > end + 1 {
            words.extend(&rest[end..end + 2]);
            end += 2;
        }
    }
    let mut after = rest.iter().skip(end).copied();
    let flag = leading.or_else(|| after.find(|word| word.starts_with('-')));
    Some(Head {
        program,
        words,
        flag,
        leading: leading.is_some(),
        before,
    })
}

/// Where in `rest` the program that `runner` starts stands, looking from `at` on.
fn before_program<'a>(
    runner: &str,
    rest: &[&'a str],
    mut at: usize,
) -> (usize, Option<Before<'a>>) {
    if runner == "mise" {
        let dashes = rest.iter().skip(at).position(|word| *word == "--");
        return match dashes {
            Some(found) => (at + found + 1, Some(Before::Dashes)),
            None => (at, Some(Before::NoDashes)),
        };
    }
    let mut before = None;
    while let Some(word) = rest.get(at).copied() {
        at += 1;
        match word {
            "--" => break,
            _ if word.starts_with('+') && runner == "hatch" => continue,
            _ if !word.starts_with('-') => return (at - 1, before),
            _ => {}
        }
        if matches!(spellings::takes_value(runner, word), Some(Valued::Next)) {
            at += 1;
        } else if spellings::may_take_value(runner, word) && rest.get(at) != Some(&"--") {
            let valued = rest.get(at + 1) == Some(&"--");
            before = Some(Before::Unknown {
                option: word,
                valued,
            });
            at += usize::from(valued);
        }
    }
    (at, before)
}

/// What to tell a person when the program that the runner in `bad` starts is a guess.
pub fn unsure(bad: &str) -> Option<String> {
    let head = command_head(after_cd(bad.trim()))?;
    let runner = format!("{} {}", head.program, head.words.first()?);
    let took = match head.words.get(1) {
        Some(word) => format!("it took `{word}`"),
        None => "it took none".to_owned(),
    };
    let (why, dashes) = match head.before? {
        Before::Dashes => return None,
        Before::NoDashes => (
            format!("`{runner}` runs the word after `--` and there is no `--`"),
            " --",
        ),
        Before::Unknown { option, .. } => (
            format!("oncebitten does not know whether `{option}` of `{runner}` takes a value"),
            "",
        ),
    };
    Some(format!(
        "not sure which word is the program: {why}, so {took}\n\
         if that is wrong, draft the rule again with the program right after `{runner}{dashes}`: \
         --bad '{runner}{dashes} <program> ...'"
    ))
}

/// How many of a runner's `words` end its own options: `--yes --` in `npm exec --yes -- jest`.
pub fn before_tool(words: &[&str]) -> usize {
    let options = words.iter().take_while(|word| word.starts_with('-'));
    let options = options.take_while(|word| **word != "--").count();
    match words.get(options) {
        Some(&"--") if words.len() > options + 1 => options + 1,
        _ => 0,
    }
}

/// Whether both commands run the same program and subcommand, after any
/// leading `cd <dir> &&`.
pub fn similar_commands(one: &str, other: &str) -> bool {
    let head = |command: &str| {
        command_head(after_cd(command)).map(|head| {
            (
                head.program,
                head.words.first().map(|word| (*word).to_owned()),
            )
        })
    };
    head(one).is_some_and(|found| Some(found) == head(other))
}

/// `command` without a leading `cd <dir> &&`.
pub fn after_cd(command: &str) -> &str {
    match command.split_once("&&") {
        Some((first, rest)) if first.trim_start().starts_with("cd ") => rest.trim_start(),
        _ => command,
    }
}

fn is_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

fn steer_event(content: &str) -> Result<SteerEvent> {
    serde_json::from_str(content).context("the steer fixture is not a recorded tool event")
}

fn command_of(fixture: &DraftFile) -> Option<String> {
    match steer_event(&fixture.content).ok()? {
        SteerEvent::Tool { command, .. } => command,
        SteerEvent::Prompt { .. } => None,
    }
}

impl Draft {
    /// The command a steer draft's `bad` fixture names, when it names one.
    pub fn bad_command(&self) -> Option<String> {
        command_of(&self.bad)
    }

    /// The command a steer draft's `fixed` fixture names, when it names one.
    pub fn fixed_command(&self) -> Option<String> {
        command_of(&self.fixed)
    }

    /// Drops a trigger the model wrote that no command steer can use, so the
    /// recorded command gives one instead.
    pub fn without_unusable_trigger(mut self) -> Self {
        self.trigger = self.trigger.take().filter(|trigger| {
            self.engine == Engine::Steer
                && self.prompt.is_none()
                && !trigger.command.trim().is_empty()
                && trigger.matcher().is_ok()
        });
        self
    }

    /// Sets a steer draft's fixtures from recorded commands: `command` run with
    /// `tool` is `bad`, and each of `corpus` is a clean event. Empty `corpus`
    /// keeps the model's own corpus.
    pub fn with_recorded_command(
        &mut self,
        tool: &str,
        command: &str,
        corpus: &[String],
    ) -> Result<()> {
        self.bad = DraftFile {
            name: "bad.json".to_owned(),
            content: serde_json::to_string(&SteerEvent::Tool {
                tool: tool.to_owned(),
                command: Some(command.to_owned()),
                paths: Vec::new(),
            })?,
        };
        if !corpus.is_empty() {
            let mut files = Vec::with_capacity(corpus.len());
            for (index, text) in corpus.iter().enumerate() {
                files.push(DraftFile {
                    name: format!("{RECORDED_PREFIX}{index}.json"),
                    content: serde_json::to_string(&SteerEvent::Tool {
                        tool: tool.to_owned(),
                        command: Some(text.clone()),
                        paths: Vec::new(),
                    })?,
                });
            }
            self.corpus = Some(files);
        }
        Ok(())
    }

    /// Checks the draft as strictly as a hand-written rule: it must load with
    /// `rule::load_rule`, its check file must compile and its globs must parse.
    pub fn validate(&self) -> Result<()> {
        if !is_kebab_case(&self.id) || self.id.chars().count() > MAX_ID_CHARS {
            bail!(
                "draft id `{}` must be lowercase kebab-case of at most {MAX_ID_CHARS} characters",
                self.id
            );
        }
        bounded_text("description", &self.description)?;
        bounded_text("rationale", &self.rationale)?;
        self.check_engine_keys()?;
        check_file_name(&self.bad, Some("bad"))?;
        check_file_name(&self.fixed, Some("fixed"))?;
        let corpus = self.corpus.as_deref().unwrap_or_default();
        if corpus.len() > MAX_CORPUS_FILES {
            bail!("draft corpus lists more than {MAX_CORPUS_FILES} files");
        }
        let mut names = std::collections::BTreeSet::new();
        for file in corpus {
            check_file_name(file, None)?;
            if !names.insert(stored_name(&file.name)) {
                bail!("draft corpus names `{}` twice", file.name);
            }
        }
        let scratch = tempfile::Builder::new()
            .prefix("oncebitten-draft-")
            .tempdir()
            .context("cannot create a scratch directory for the draft")?;
        let dir = self.write(scratch.path())?;
        let loaded = rule::load_rule(&dir).context("the drafted rule does not load")?;
        if loaded.status != Status::Proposed {
            bail!("a drafted rule must be proposed");
        }
        if let (Some(_), Check::Steer(steer)) = (&self.prompt, &loaded.check) {
            match steer::replay(&dir, steer) {
                Verdict::Proven => {}
                Verdict::Rejected(reason) | Verdict::CouldNotRun(reason) => {
                    bail!("the drafted prompt regex fails its fixtures: {reason}")
                }
            }
        }
        Ok(())
    }

    /// Refuses a command steer whose message suits the end of a turn, not a refused command.
    pub fn check_refusal(&self) -> Result<()> {
        let closing = regex::Regex::new(CLOSING).expect("the pattern is a constant");
        let refuses = self.engine == Engine::Steer && self.prompt.is_none();
        if refuses && closing.is_match(&self.rationale) {
            bail!(
                "the rationale `{}` reads as a checklist for the end of a turn, but the agent \
                 reads it when the command is refused: say why, and what to run instead",
                self.rationale.trim()
            );
        }
        Ok(())
    }

    /// Writes the rule directory `<parent>/<id>` with `status = "proposed"`.
    /// Fails when the directory exists, so a proposal never replaces a rule.
    pub fn write(&self, parent: &Path) -> Result<PathBuf> {
        let dir = parent.join(&self.id);
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating {}", parent.display()))?;
        std::fs::create_dir(&dir).with_context(|| format!("creating {}", dir.display()))?;
        if let Err(error) = self.write_contents(&dir) {
            let _ = std::fs::remove_dir_all(&dir);
            return Err(error);
        }
        Ok(dir)
    }

    fn write_contents(&self, dir: &Path) -> Result<()> {
        let rule = RuleToml {
            id: &self.id,
            description: self.description.trim(),
            mode: self.mode.as_str(),
            status: Status::Proposed.as_str(),
            engine: self.engine,
            language: self.language.as_deref(),
            command: self.command.as_deref(),
            fired_exit_codes: self.fired_exit_codes.as_deref(),
            fired_output_contains: self.fired_output_contains.as_deref(),
            when_changed: self.when_changed.as_deref(),
            require_changed: self.require_changed.as_deref(),
            rubric: self.rubric.as_deref().map(str::trim),
            files: self.files.as_deref(),
            steer: steer_table(self),
            needs: (self.engine == Engine::Judge).then_some(NeedsToml { model: JUDGE_MODEL }),
        };
        write_file(&dir.join(RULE_FILE), &toml::to_string(&rule)?)?;
        if let Some(check) = &self.check {
            write_file(&dir.join(CHECK_FILE), check)?;
        }
        let fixtures = dir.join(FIXTURES_DIR);
        std::fs::create_dir(&fixtures)
            .with_context(|| format!("creating {}", fixtures.display()))?;
        write_file(
            &fixtures.join(stored_name(&self.bad.name)),
            &self.bad.content,
        )?;
        write_file(
            &fixtures.join(stored_name(&self.fixed.name)),
            &self.fixed.content,
        )?;
        let corpus = self.corpus.as_deref().unwrap_or_default();
        if !corpus.is_empty() {
            let corpus_dir = dir.join(CORPUS_DIR);
            std::fs::create_dir(&corpus_dir)
                .with_context(|| format!("creating {}", corpus_dir.display()))?;
            for file in corpus {
                write_file(&corpus_dir.join(stored_name(&file.name)), &file.content)?;
            }
        }
        Ok(())
    }

    /// The fixtures of a prompt steer draft are the model's: all prompt events.
    /// Replay reads only `.json` corpus files, so any other name would pass
    /// unchecked.
    fn check_prompt_steer(&self, pattern: &str) -> Result<()> {
        bounded_text("prompt", pattern)?;
        let regex = regex::Regex::new(pattern)
            .with_context(|| format!("draft prompt regex `{pattern}` does not compile"))?;
        if regex.is_match("") {
            bail!("draft prompt regex `{pattern}` matches the empty string");
        }
        let corpus = self.corpus.as_deref().unwrap_or_default();
        for file in corpus {
            let json = Path::new(example_name(&file.name))
                .extension()
                .is_some_and(|ext| ext == EVENT_EXTENSION);
            if !json {
                bail!(
                    "a prompt steer draft's corpus file `{}` must be named <name>.json",
                    file.name
                );
            }
        }
        for file in [&self.bad, &self.fixed].into_iter().chain(corpus) {
            prompt_event(file)?;
        }
        Ok(())
    }

    fn check_engine_keys(&self) -> Result<()> {
        let globs = self.when_changed.is_some() || self.require_changed.is_some();
        let native_keys = self.command.is_some()
            || self.fired_exit_codes.is_some()
            || self.fired_output_contains.is_some();
        if matches!(self.engine, Engine::Steer) && !matches!(self.mode, Mode::Steer) {
            bail!("engine = \"steer\" needs mode = \"steer\"");
        }
        if self.prompt.is_some() && !matches!(self.engine, Engine::Steer) {
            bail!("only a steer draft takes `prompt`");
        }
        if (self.rubric.is_some() || self.files.is_some()) && self.engine != Engine::Judge {
            bail!("only a judge draft takes `rubric` and `files`");
        }
        match self.engine {
            Engine::Steer => {
                if self.check.is_some() || globs || native_keys {
                    bail!("a steer draft takes only its recorded fixtures");
                }
                if let Some(pattern) = &self.prompt {
                    return self.check_prompt_steer(pattern);
                }
                let event = steer_event(&self.bad.content)?;
                match event {
                    SteerEvent::Tool {
                        command: Some(ref c),
                        ..
                    } if !c.trim().is_empty() => {}
                    _ => bail!("a steer draft's bad fixture needs a recorded command"),
                }
                steer_event(&self.fixed.content)?;
            }
            Engine::AstGrep => {
                if globs || native_keys {
                    bail!("an ast-grep draft takes only `check`");
                }
                let Some(check) = &self.check else {
                    bail!("an ast-grep draft needs `check`, the check.yml text");
                };
                bounded_file("check", check)?;
                let rules = astgrep::parse_rules(check, CHECK_FILE).map_err(anyhow::Error::msg)?;
                astgrep::collection(rules, CHECK_FILE).map_err(anyhow::Error::msg)?;
            }
            Engine::Diff => {
                if self.check.is_some() || native_keys {
                    bail!("a diff draft takes only `when_changed` and `require_changed`");
                }
                for (key, patterns) in [
                    ("when_changed", &self.when_changed),
                    ("require_changed", &self.require_changed),
                ] {
                    let Some(patterns) = patterns.as_deref().filter(|p| !p.is_empty()) else {
                        bail!("a diff draft needs a non-empty `{key}`");
                    };
                    diff::check_globs(patterns).map_err(anyhow::Error::msg)?;
                }
            }
            Engine::Native => {
                if self.check.is_some() || globs {
                    bail!("a native draft takes only `command` and its fired keys");
                }
                match self.command.as_deref() {
                    Some([program, ..]) if !program.trim().is_empty() => {}
                    _ => bail!("a native draft needs a non-empty `command`"),
                }
                match self.fired_exit_codes.as_deref() {
                    Some(codes) if !codes.is_empty() && !codes.contains(&0) => {}
                    _ => bail!("a native draft needs non-zero `fired_exit_codes`"),
                }
            }
            Engine::Judge => {
                if self.check.is_some() || globs || native_keys {
                    bail!("a judge draft takes only `rubric` and `files`");
                }
                let Some(rubric) = &self.rubric else {
                    bail!("a judge draft needs `rubric`");
                };
                bounded_text("rubric", rubric)?;
                let Some(files) = &self.files else {
                    bail!("a judge draft needs `files`");
                };
                diff::check_globs(files).map_err(anyhow::Error::msg)?;
            }
        }
        Ok(())
    }
}

fn prompt_event(file: &DraftFile) -> Result<()> {
    match steer_event(&file.content) {
        Ok(SteerEvent::Prompt { .. }) => Ok(()),
        Ok(SteerEvent::Tool { .. }) => bail!(
            "a draft is a command steer or a prompt steer, never both: `prompt` is set and `{}` records a tool event",
            file.name
        ),
        Err(_) => bail!(
            "a prompt steer draft's `{}` must be a prompt event",
            file.name
        ),
    }
}

fn bounded_text(key: &str, text: &str) -> Result<()> {
    if text.trim().is_empty() {
        bail!("draft {key} is empty");
    }
    if text.chars().count() > MAX_TEXT_CHARS {
        bail!("draft {key} exceeds {MAX_TEXT_CHARS} characters");
    }
    Ok(())
}

fn bounded_file(key: &str, content: &str) -> Result<()> {
    if content.len() > MAX_FILE_BYTES {
        bail!("draft {key} exceeds {MAX_FILE_BYTES} bytes");
    }
    Ok(())
}

fn is_windows_device(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    WINDOWS_DEVICES.contains(&stem.as_str())
        || (stem.len() == 4
            && (stem.starts_with("com") || stem.starts_with("lpt"))
            && stem.ends_with(|c: char| c.is_ascii_digit() && c != '0'))
}

/// A draft file name is one plain path component; fixtures carry their stem.
fn check_file_name(file: &DraftFile, stem: Option<&str>) -> Result<()> {
    let name = file.name.as_str();
    let mut components = Path::new(name).components();
    let plain = matches!(components.next(), Some(Component::Normal(_)))
        && components.next().is_none()
        && !name.contains(['/', '\\', ':'])
        && !name.starts_with('.')
        && !name.contains(WINDOWS_FORBIDDEN)
        && !name.chars().any(char::is_control)
        && !name.ends_with(['.', ' '])
        && !is_windows_device(name);
    if !plain {
        bail!("draft file name `{name}` must be a plain file name");
    }
    if let Some(stem) = stem {
        if !is_fixture_named(name, stem) || Path::new(name).extension().is_none() {
            bail!("draft fixture `{name}` must be named {stem}.<ext>");
        }
    }
    bounded_file(name, &file.content)
}

fn write_file(path: &Path, content: &str) -> Result<()> {
    std::fs::write(path, content).with_context(|| format!("writing {}", path.display()))
}

/// Hosts that enforce strict JSON schemas send every draft key, and a model
/// often fills an unused one with `""` rather than `null`. Both mean absent.
fn empty_string_as_none<'de, D>(deserializer: D) -> std::result::Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value: Option<String> = Option::deserialize(deserializer)?;
    Ok(value.filter(|text| !text.trim().is_empty()))
}

/// As `empty_string_as_none`, for `[]`.
fn empty_vec_as_none<'de, D, T>(deserializer: D) -> std::result::Result<Option<Vec<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    let value: Option<Vec<T>> = Option::deserialize(deserializer)?;
    Ok(value.filter(|items| !items.is_empty()))
}
