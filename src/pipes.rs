//! Rules about a command whose output goes down a pipe: what a draft of one
//! looks for, and the forms it is tried on.

use regex::Regex;

use crate::named;
use crate::shell;
use crate::spellings::{self, Drafted, END};
use crate::triage::draft::{after_cd, command_head, command_trigger, default_trigger, trigger_for};

/// `piped_into` of a rule that names no command after the pipe.
pub const ANYTHING: &str = ".";
/// A sentence about the pipe, not about a command in it.
const SAYS_PIPE: &str = r"(?i)\bpip(?:e|es|ed|ing)\b";
/// "into tail or head".
const NAMED_AFTER: &str = r"(?i)\b(?:to|into|through)\s+(?P<names>[`\w./-]+(?:\s+or\s+[`\w./-]+)*)";
const OR: &str = r"(?i)\s+or\s+";
/// A shell runs whatever comes down the pipe, so one stands for all.
const SHELLS: [&str; 6] = ["sh", "bash", "dash", "zsh", "ksh", "fish"];
/// Each prints the script it fetches.
const DOWNLOADERS: [&str; 2] = ["curl", "wget"];
const NEEDS_ITS_OWN: &str = "no pipe into a shell: needs a rule of its own";
/// Forms without a pipe between the download and the shell; `{}` is the download.
const NO_PIPE: [(&str, &str); 6] = [
    ("bash <({})", NEEDS_ITS_OWN),
    ("source <({})", NEEDS_ITS_OWN),
    ("sh -c \"$({})\"", NEEDS_ITS_OWN),
    ("eval \"$({})\"", NEEDS_ITS_OWN),
    ("{} | python3", "python3 may also read data here"),
    ("{} > i.sh && sh i.sh", NEEDS_ITS_OWN),
];
/// `2>&1`, `> out` at the end of a command.
const REDIRECTIONS: &str = r"^\s+\d*&?[<>]";

/// The two regexes of a rule about a pipe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pipe {
    pub command: String,
    pub piped_into: String,
}

/// What a person or a model gave for a command rule.
pub struct Asked<'a> {
    pub sentence: &'a str,
    pub bad: &'a str,
    /// The fixed and clean examples.
    pub allowed: &'a [&'a str],
    pub regex: Option<&'a str>,
    pub piped_into: Option<&'a str>,
    /// Only the form in the bad example.
    pub exact: bool,
}

impl Pipe {
    pub fn hits(&self, line: &str) -> bool {
        let (Ok(from), Ok(into)) = (Regex::new(&self.command), Regex::new(&self.piped_into)) else {
            return false;
        };
        shell::parse(line).piped(
            |act| !act.opaque && from.is_match(&act.text),
            |act| !act.opaque && into.is_match(&act.text),
        )
    }

    /// The command before and after the pipe of `line` that the rule is about.
    fn ends(&self, line: &str) -> Option<(String, String)> {
        let line = shell::parse(line);
        let matching = |regex: &str, texts: &[&str]| {
            let regex = Regex::new(regex).ok()?;
            let mut texts = plain(texts).into_iter();
            texts.find(|text| regex.is_match(text)).map(str::to_owned)
        };
        line.pipes().iter().find_map(|(before, after)| {
            Some((
                matching(&self.command, before)?,
                plain(after).first().map(|text| (*text).to_owned())?,
            ))
        })
    }
}

/// The rule for `asked` when its mistake is the pipe: the sentence says so, or
/// a rule about the command alone cannot tell the bad example from an allowed one.
pub fn drafted(asked: &Asked) -> Option<Pipe> {
    let line = shell::parse(asked.bad);
    let pipes = line.pipes();
    let pairs: Vec<(&str, Vec<&str>)> = pipes
        .iter()
        .flat_map(|(before, after)| {
            let after = plain(after);
            let before = plain(before).into_iter();
            before.map(move |text| (text, after.clone()))
        })
        .collect();
    let alone = match (asked.regex, asked.exact) {
        (Some(regex), _) => regex.to_owned(),
        (None, true) => command_trigger(after_cd(asked.bad.trim())),
        (None, false) => trigger_for(asked.sentence, asked.bad, asked.allowed),
    };
    let allows = |regex: &str| {
        !asked
            .allowed
            .iter()
            .any(|text| spellings::hits(regex, text))
    };
    let found = match asked.regex {
        Some(regex) => pairs
            .iter()
            .find(|(text, _)| Regex::new(regex).is_ok_and(|regex| regex.is_match(text))),
        None => {
            let unnamed = pairs.iter().find(|(text, _)| !allows(&bare_trigger(text)));
            let named = || {
                let programs = pairs.iter().filter(|(text, _)| {
                    program(text).is_some_and(|name| words(asked.sentence).any(|word| word == name))
                });
                programs.into_iter().next().or(pairs.first())
            };
            let says = asked.piped_into.is_some() || says_pipe(asked.sentence);
            unnamed.or_else(|| named().filter(|_| says))
        }
    };
    let works_alone = spellings::hits(&alone, asked.bad) && allows(&alone);
    let about_it = asked.regex.is_none() && says_pipe(asked.sentence);
    if asked.piped_into.is_none() && works_alone && !about_it {
        return None;
    }
    let Some((before, after)) = found else {
        return asked.piped_into.map(|into| Pipe {
            command: alone,
            piped_into: into.to_owned(),
        });
    };
    let commands = match (asked.regex, asked.exact) {
        (Some(regex), _) => vec![regex.to_owned()],
        (None, true) => vec![command_trigger(before)],
        (None, false) if downloads(before) && after.first().is_some_and(|text| is_shell(text)) => {
            vec![any_program(&DOWNLOADERS)]
        }
        (None, false) => vec![bare_trigger(before), command_trigger(before)],
    };
    let consumers = match (asked.piped_into, asked.exact, after.first()) {
        (Some(into), ..) => vec![into.to_owned()],
        (None, true, Some(after)) => vec![command_trigger(after)],
        (None, _, after) => consumers(asked.sentence, after.copied()),
    };
    let all: Vec<Pipe> = commands
        .iter()
        .flat_map(|command| {
            consumers.iter().map(|into| Pipe {
                command: command.clone(),
                piped_into: into.clone(),
            })
        })
        .collect();
    let works = |pipe: &&Pipe| {
        pipe.hits(asked.bad) && !asked.allowed.iter().any(|allowed| pipe.hits(allowed))
    };
    all.iter().find(works).or(all.first()).cloned()
}

/// Regexes for what may stand after the pipe, the best first.
fn consumers(sentence: &str, after: Option<&str>) -> Vec<String> {
    let Some(name) = after.and_then(program) else {
        return vec![ANYTHING.to_owned()];
    };
    if SHELLS.contains(&name.as_str()) {
        return vec![any_program(&SHELLS)];
    }
    let or = constant(OR);
    for found in constant(NAMED_AFTER).captures_iter(sentence) {
        let names: Vec<&str> = or
            .split(&found["names"])
            .map(|name| name.trim_matches(['`', '.']))
            .collect();
        if names.contains(&name.as_str()) {
            return vec![any_program(&names)];
        }
    }
    vec![ANYTHING.to_owned(), any_program(&[&name])]
}

fn any_program(names: &[&str]) -> String {
    let names: Vec<String> = names.iter().map(|name| regex::escape(name)).collect();
    format!(r"^\s*(?:\S*/)?(?:{})(?:\s|$)", names.join("|"))
}

/// What a rule does with other forms of its bad example.
pub struct Tried {
    /// The command before the pipe, as the bad example has it.
    pub command: String,
    pub blocked: Vec<String>,
    pub missed: Vec<String>,
    /// Other ways to the same end, and why the rule does not see them.
    pub related: Vec<(String, &'static str)>,
    /// Whether the command's other spellings are known here.
    pub known: bool,
}

pub fn try_on(pipe: &Pipe, bad: &str) -> Option<Tried> {
    let (command, into) = pipe.ends(bad)?;
    let typed = format!("{command} | {into}");
    let mut forms = vec![
        typed.clone(),
        format!("{command} 2>&1 | {into}"),
        format!("{command} |& {into}"),
    ];
    if let Ok(script) = shlex::try_quote(&typed) {
        forms.push(format!("bash -c {script}"));
    }
    forms.push(format!("cd web && {typed}"));
    let spelled = spellings::try_on(&Drafted {
        sentence: "",
        regex: &pipe.command,
        written: false,
        bad: &command,
        allowed: Vec::new(),
        closest: true,
    });
    let spellings = spelled.blocked.iter().chain(&spelled.missed);
    forms.extend(spellings.map(|text| format!("{text} | {into}")));
    let consumer = program(&into).unwrap_or_default();
    let shell = SHELLS.contains(&consumer.as_str());
    let scripts = scripts(&command, &into);
    if scripts {
        let address = command.split_whitespace().find(|word| word.contains("://"));
        let address = address.unwrap_or("https://example.com/x.sh");
        for other in ["curl", "wget -qO-"] {
            forms.push(format!("{other} {address} | {into}"));
        }
    }
    let others = ["bash", "sh", "cat", "tee out.txt"].into_iter();
    let others = others.filter(|other| program(other).as_deref() != Some(consumer.as_str()));
    let others: Vec<&str> = others.skip(if shell { 0 } else { 2 }).collect();
    forms.extend(others.iter().map(|other| format!("{command} | {other}")));
    forms.extend([
        command.clone(),
        format!("{command} > out.txt"),
        format!("{command} > >({into})"),
    ]);
    if !spelled.known && !scripts {
        let near = named::nearby(&command).into_iter();
        forms.extend(near.map(|text| format!("{text} | {into}")));
    }
    forms.retain(|form| form != bad.trim());
    let related = NO_PIPE.iter().filter(|_| scripts);
    let related = related.map(|(form, why)| (form.replace("{}", &command), *why));
    let related = related.filter(|(form, _)| !pipe.hits(form)).collect();
    let (blocked, missed) = forms.into_iter().partition(|form| pipe.hits(form));
    Some(Tried {
        command,
        blocked,
        missed,
        related,
        known: spelled.known,
    })
}

/// Whether the pipe runs a script it fetches.
fn scripts(command: &str, into: &str) -> bool {
    is_shell(into) && downloads(command)
}

fn downloads(command: &str) -> bool {
    program(command).is_some_and(|name| DOWNLOADERS.contains(&name.as_str()))
}

fn is_shell(command: &str) -> bool {
    program(command).is_some_and(|name| SHELLS.contains(&name.as_str()))
}

fn says_pipe(sentence: &str) -> bool {
    constant(SAYS_PIPE).is_match(sentence)
}

/// The trigger for `command`'s program and subcommand. The mistake is the
/// pipe, so neither a flag nor an address narrows it.
fn bare_trigger(command: &str) -> String {
    let Some(head) = command_head(command) else {
        return command_trigger(command);
    };
    if head.odd() {
        return format!("{}{END}", head.base());
    }
    let subcommand = head.words.iter().copied();
    let words: Vec<&str> = std::iter::once(head.program.as_str())
        .chain(subcommand.filter(|word| !word.contains("://")))
        .collect();
    default_trigger(&words.join(" "), &[])
}

fn program(command: &str) -> Option<String> {
    command_head(command).map(|head| head.program)
}

/// `texts`, the forms of one stage, from the barest on, without those that
/// only add redirections.
fn plain<'a>(texts: &[&'a str]) -> Vec<&'a str> {
    let redirections = constant(REDIRECTIONS);
    let mut plain: Vec<&str> = Vec::new();
    for text in texts {
        let adds = |shorter: &&str| {
            let rest = text.strip_prefix(shorter);
            rest.is_some_and(|rest| rest.is_empty() || redirections.is_match(rest))
        };
        if !plain.iter().any(adds) {
            plain.push(text);
        }
    }
    plain.reverse();
    plain
}

fn words(sentence: &str) -> impl Iterator<Item = &str> {
    sentence
        .split_whitespace()
        .map(|word| word.trim_matches(|c: char| !c.is_alphanumeric()))
}

fn constant(pattern: &str) -> Regex {
    Regex::new(pattern).expect("the pattern is a constant")
}
