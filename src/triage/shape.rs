//! Which part of a recorded command a drafted rule looks for: the program and its
//! subcommand, unless the verdict or the allowed command says a flag or a wildcard
//! is the mistake.

use anyhow::{bail, Result};
use regex::Regex;

use crate::named::{with_words, words_of};
use crate::spellings::{self, hits, END};
use crate::triage::draft::{
    after_cd, command_head, command_trigger, default_trigger, CommandTrigger, Head,
};

const GLOB_CHARS: [char; 3] = ['*', '?', '['];
const GLOB_WORDS: &str = r"(?i)\b(?:glob(?:s|bing|bed)?|wildcards?|asterisks?)\b";
/// Stands for an argument nobody would name.
const ANY_ARGUMENT: &str = "x";
const ELLIPSES: [&str; 2] = ["...", "…"];

/// A command an agent ran by mistake, and what triage said about it.
pub struct Mistake<'a> {
    pub about: &'a str,
    pub bad: &'a str,
    pub fixed: Option<&'a str>,
}

/// `None` in `look` keeps the trigger that `bad` gives by itself.
#[derive(Default)]
pub struct Shape {
    pub look: Option<Look>,
    /// The harmless command that keeps the rule narrow.
    pub harmless: Option<String>,
}

pub struct Look {
    pub command: String,
    pub contains: Option<String>,
}

/// A rule that needs `flag`, which nobody named.
pub struct Narrowed<'a> {
    pub said: String,
    pub flag: &'a str,
    pub spares: Spares<'a>,
}

/// What the rule would block without the flag.
pub enum Spares<'a> {
    /// Every call of a program.
    Program,
    /// The allowed example.
    Allowed(&'a str),
    /// A recorded command.
    Ran(&'a str),
}

impl Mistake<'_> {
    /// Whether a trigger the model wrote finds the mistake, not a word beside it.
    pub fn fits(&self, trigger: &CommandTrigger, ran: &[String]) -> bool {
        let bad = after_cd(self.bad.trim());
        if self.is_glob() && trigger.piped_into.is_none() {
            return !trigger.finds(&without(bad, |word| word.contains(GLOB_CHARS)));
        }
        let unnamed = match command_head(bad) {
            Some(head) => self.unnamed(&head),
            None => false,
        };
        let whole = command_head(bad)
            .filter(|head| unnamed && head.is_program())
            .is_some_and(|head| trigger.finds(&format!("{} {ANY_ARGUMENT}", head.said())));
        if whole {
            return false;
        }
        if trigger.is_precise() || !unnamed {
            return true;
        }
        let needs =
            |flag: &&str| !self.names(flag) && !trigger.finds(&without(bad, |word| word == *flag));
        !flags(bad).iter().any(needs) && !ran.iter().any(|ran| trigger.finds(ran))
    }

    /// What the rule looks for, given the commands that `ran` without harm.
    pub fn shape(&self, ran: &[String]) -> Result<Shape> {
        let bad = after_cd(self.bad.trim());
        let Some(head) = command_head(bad) else {
            return Ok(Shape::default());
        };
        let allows = |look: &Look| self.fixed.is_none_or(|fixed| !look.finds(fixed));
        if self.is_glob() {
            let look = glob(&head, bad);
            if !allows(&look) {
                bail!(
                    "the mistake is the wildcard in `{bad}`, and a rule cannot tell it from the \
                     allowed `{}`; nothing was drafted",
                    self.fixed.unwrap_or_default()
                );
            }
            return Ok(Shape::of(look));
        }
        let flag = head.flag.is_some();
        if spellings::dangerous(bad) || (flag && !self.unnamed(&head)) {
            return Ok(Shape::default());
        }
        let of_word = |word: &str| Look::of(with_words(&head.base(), &[word.to_owned()]));
        let works = |look: &Look| look.finds(bad) && allows(look);
        let after = |word: &&str| !head.words.contains(word) && !head.program.contains(word);
        let words = bad.split_whitespace().filter(after);
        let words = flags(bad).into_iter().chain(words);
        let named = words.into_iter().find(|word| self.names(word));
        if named.is_some() || !flag {
            let look = named.map(of_word).filter(works);
            return Ok(Shape {
                look,
                harmless: None,
            });
        }
        let wide = Look::of(wide(&head, bad));
        if !allows(&wide) {
            let look = self.missing(&head).map(|word| of_word(&word));
            return Ok(Shape {
                look: look.filter(works),
                harmless: None,
            });
        }
        if head.is_program() {
            return Ok(Shape::default());
        }
        let Some(harmless) = ran.iter().find(|ran| wide.finds(ran)) else {
            return Ok(Shape::of(wide));
        };
        let look = bad.contains('*').then(|| glob(&head, bad)).filter(works);
        Ok(Shape {
            harmless: look.is_none().then(|| harmless.clone()),
            look,
        })
    }

    /// Why the rule needs a flag nobody named, given the commands that `ran`.
    pub fn narrowed_by<'c>(
        &'c self,
        trigger: &CommandTrigger,
        ran: &'c [String],
    ) -> Option<Narrowed<'c>> {
        let bad = after_cd(self.bad.trim());
        let head = command_head(bad)?;
        let flag = head.flag.filter(|_| self.unnamed(&head))?;
        let only_with_flag = trigger.finds(&format!("{} {flag}", head.said()))
            && !trigger.finds(&without(bad, |word| word == flag));
        let default = trigger.command == command_trigger(bad);
        if trigger.is_precise() || !(default || only_with_flag) {
            return None;
        }
        let wide = Look::of(wide(&head, bad));
        let spares = match self.fixed.filter(|fixed| wide.finds(fixed)) {
            Some(_) if self.missing(&head).as_deref() == Some(flag) => return None,
            Some(fixed) => Spares::Allowed(fixed),
            None if head.is_program() => Spares::Program,
            None => Spares::Ran(ran.iter().find(|ran| wide.finds(ran))?),
        };
        Some(Narrowed {
            said: head.said(),
            flag,
            spares,
        })
    }

    /// Whether the first flag of the command is there by chance.
    fn unnamed(&self, head: &Head) -> bool {
        let bad = after_cd(self.bad.trim());
        head.flag.is_some_and(|flag| !self.names(flag)) && !spellings::dangerous(bad)
    }

    fn is_glob(&self) -> bool {
        let bad = after_cd(self.bad.trim());
        let says = Regex::new(GLOB_WORDS).expect("the pattern is a constant");
        let mut globs = bad.split_whitespace().filter(|word| is_glob_word(word));
        match says.is_match(self.about) {
            true => globs.next().is_some(),
            false => globs.any(|word| self.names(word)),
        }
    }

    /// The word of the command that the allowed one lacks, when there is one.
    fn missing(&self, head: &Head) -> Option<String> {
        let fixed = words_of(after_cd(self.fixed?.trim()))?;
        let words = words_of(after_cd(self.bad.trim()))?;
        let last = head.words.last().copied();
        let after = words.iter().position(|word| Some(word.as_str()) == last);
        let missing: Vec<String> = words
            .into_iter()
            .skip(after.map_or(1, |at| at + 1))
            .filter(|word| !fixed.contains(word))
            .collect();
        let named: Vec<&String> = missing.iter().filter(|word| self.names(word)).collect();
        match (&missing[..], &named[..]) {
            ([one], _) => Some(one.clone()),
            (_, [one]) => Some((*one).clone()),
            _ => None,
        }
    }

    /// Whether the text singles out `word`, rather than repeating the command it is in.
    fn names(&self, word: &str) -> bool {
        let bad: Vec<&str> = self.bad.split_whitespace().collect();
        let at = bad.iter().position(|given| *given == word);
        let next = at.and_then(|at| bad.get(at + 1)).copied();
        let before = at.and_then(|at| bad.get(at.checked_sub(1)?)).copied();
        self.about.split('`').enumerate().any(|(part, text)| {
            let code = part % 2 == 1;
            let raw: Vec<&str> = text.split_whitespace().collect();
            let said: Vec<&str> = raw.iter().map(|word| bare(word)).collect();
            (0..said.len()).filter(|at| said[*at] == word).any(|at| {
                let earlier = at.checked_sub(1).map(|at| said[at]);
                let listed = earlier.is_some_and(|word| word.starts_with('-'));
                let whole = next.is_none() && earlier.is_some() && earlier == before;
                if listed || whole {
                    return false;
                }
                if code || !word.starts_with('-') {
                    let alone = said.len() == 1;
                    return code && at + 1 == said.len() && (alone || word.starts_with('-'));
                }
                let later = said.get(at + 1).copied();
                let cut = raw
                    .get(at + 1)
                    .is_some_and(|word| ELLIPSES.iter().any(|dots| word.starts_with(dots)));
                !cut && (later.is_none() || later != next)
            })
        })
    }
}

impl Shape {
    fn of(look: Look) -> Self {
        Shape {
            look: Some(look),
            harmless: None,
        }
    }
}

impl Look {
    fn of(command: String) -> Self {
        Look {
            command,
            contains: None,
        }
    }

    pub fn trigger(&self, tool: &str) -> CommandTrigger {
        CommandTrigger {
            tool: tool.to_owned(),
            command: self.command.clone(),
            contains: self.contains.clone(),
            piped_into: None,
            own_examples: false,
        }
    }

    fn finds(&self, command: &str) -> bool {
        self.trigger("Bash").finds(command)
    }
}

/// The program and its subcommand, with the forms known to do the same.
fn wide(head: &Head, bad: &str) -> String {
    let same = spellings::knows(bad)
        .then(|| default_trigger(&without(bad, |word| word.starts_with('-')), &[]))
        .filter(|regex| hits(regex, bad));
    same.unwrap_or_else(|| format!("{}{END}", head.base()))
}

/// The command with any wildcard of the kind `bad` has.
fn glob(head: &Head, bad: &str) -> Look {
    let globs: Vec<&str> = bad
        .split_whitespace()
        .filter(|word| is_glob_word(word))
        .collect();
    let used = |mark: &&char| globs.iter().any(|word| word.contains(**mark));
    let marks: Vec<String> = GLOB_CHARS.iter().filter(used).map(escaped).collect();
    Look {
        command: format!("{}{END}", head.base()),
        contains: Some(marks.join("|")),
    }
}

fn escaped(mark: &char) -> String {
    regex::escape(&mark.to_string())
}

fn is_glob_word(word: &str) -> bool {
    !word.starts_with('-') && word.contains(GLOB_CHARS)
}

fn flags(command: &str) -> Vec<&str> {
    let words = command.split_whitespace();
    words.filter(|word| word.starts_with('-')).collect()
}

fn without(command: &str, drop: impl Fn(&str) -> bool) -> String {
    let words = command.split_whitespace().filter(|word| !drop(word));
    words.collect::<Vec<_>>().join(" ")
}

fn bare(word: &str) -> &str {
    word.trim_matches(|c: char| "'\"“”‘’,;:()".contains(c))
        .trim_end_matches(['.', '!', '?'])
}
