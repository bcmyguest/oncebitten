//! A correction that names both commands, `Never run npm install, use npm ci`,
//! becomes the rule `draft command` makes from it. No model runs here.

use anyhow::Result;
use regex::Regex;

use crate::config::{self, Inputs};
use crate::drafting::{self, Forms, Look, Request};
use crate::evidence::Cluster;
use crate::proposals::repo_key;
use crate::shell;
use crate::signal::{self, typed_words};
use crate::spellings;
use crate::store::{Store, TEXT_LIMIT};
use crate::triage::draft::Draft;
use crate::triage::flow::corrected_turns;
use crate::triage::verdict::{Answer, FixKind, Generality, Verdict};

/// Two commands in one sentence, or in two that follow each other. `COMMAND` is one of them.
const FORBIDS: &str = concat!(
    r"(?i)(?:^|[.!?;\n]\s*)",
    r"(?:(?:no|nope|hey|ok|okay|please|stop|again|from now on|going forward|in future)[,:.!]?\s+)*",
    r"(?P<said>(?:never|do not|don['\x{2019}]?t|stop)\s+(?:ever\s+)?",
    r"(?:run|running|use|using|call|calling|execute|executing)\s+",
    r"(?P<bad>COMMAND)\s*(?:[,;.:]|\s--?|\s?\x{2014}|\s\x{2013}|\s(?:and|but))\s*",
    r"(?:(?:always|please|just|instead)\s+)*(?:use|run|call|execute)\s+",
    r"(?P<fixed>COMMAND))(?:\s+(?:instead|please))*",
    r"(?:\s+(?:because|so that)\s[^.!?\n]*)?\s*(?:[.!;](?:\s|$)|\n|$)",
);
const COMMAND: &str = r#"`[^`\n]+`|"[^"\n]+"|[^\s,;!?()`"]+?(?:[ \t]+[^\s,;!?()`"]+?)*?"#;
/// A word that makes it a sentence about a command, or limits where the rule holds.
const NOT_A_COMMAND: &str = concat!(
    r"(?i)(?:^|\s)(?:the|an?|my|your|our|it|its|that|this|them|those|these|any|in|on|for|to|with|",
    r"when|if|unless|while|before|after|without|from|by|as|and|or|not|again|ever|here|now|today|yet|",
    r"first|there|directly|manually|something|anything|else|is|are)(?:\s|$)",
);
/// An exception or a retraction after the sentence, which the rule could not know.
const EXCEPTION: &str = concat!(
    r"(?i)\b(?:except|unless|only|but|however|apart from|other than|",
    r"actually|ignore|forget|never ?mind|scratch that)\b",
);
const PROGRAM: &str = r"^(?:[\w.~-]*/)*[a-z][\w.+-]*$";
const MAX_WORDS: usize = 6;
/// Commands of this repository asked for the programs an agent runs here.
const RECENT_COMMANDS: usize = 200;

/// What a prompt that names both commands says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stated {
    /// The person's sentence, from `never` on.
    pub sentence: String,
    pub bad: String,
    pub fixed: String,
}

/// The two commands `prompt` names, when it says no more than that about them.
pub fn stated(prompt: &str) -> Option<Stated> {
    let regex = |pattern: &str| Regex::new(pattern).expect("the pattern is a constant");
    let typed = typed_words(prompt);
    let found = regex(&FORBIDS.replace("COMMAND", COMMAND)).captures(&typed)?;
    let whole = found.get(0)?;
    if regex(EXCEPTION).is_match(&typed[whole.end()..]) {
        return None;
    }
    let command = |name: &str| {
        let text = found.name(name)?.as_str();
        let text = text.trim_matches(['`', '"']).trim_end_matches(['.', ':']);
        let words = text.split_whitespace().count();
        let program = text.split_whitespace().next()?;
        let plain = (1..=MAX_WORDS).contains(&words)
            && regex(PROGRAM).is_match(program)
            && !regex(NOT_A_COMMAND).is_match(text);
        plain.then(|| text.trim().to_owned())
    };
    let mut said = found.name("said")?.as_str().trim().to_owned();
    said[..1].make_ascii_uppercase();
    Some(Stated {
        sentence: said,
        bad: command("bad")?,
        fixed: command("fixed")?,
    })
}

/// The rule the newest correction of `cluster` states in so many words; `None` when a model
/// has to read it, or when the rule does not pass its own examples.
pub fn answer(store: &Store, inputs: &Inputs, cluster: &Cluster) -> Result<Option<Answer>> {
    if cluster.class != signal::USER_CORRECTION {
        return Ok(None);
    }
    let Some(prompt) = cluster.occurrences.last().map(|last| &last.event.summary) else {
        return Ok(None);
    };
    // A cut prompt may have lost the exception.
    if prompt.chars().count() >= TEXT_LIMIT {
        return Ok(None);
    }
    let Some(stated) = stated(prompt) else {
        return Ok(None);
    };
    if !spellings::knows(&stated.bad) && !ran_here(store, inputs, cluster, &stated.bad)? {
        return Ok(None);
    }
    let request = Request {
        sentence: stated.sentence,
        look: Look::Command {
            regex: None,
            contains: None,
            piped_into: None,
            forms: Forms::Same,
        },
        bad: stated.bad,
        fixed: stated.fixed,
        clean: Vec::new(),
        id: None,
        replaces: None,
        everywhere: false,
    };
    let Ok(draft) = drafting::tested_draft(&request) else {
        return Ok(None);
    };
    Ok(Some(Answer {
        verdict: verdict(&draft),
        draft: Some(draft),
    }))
}

fn verdict(draft: &Draft) -> Verdict {
    Verdict {
        repeatable: true,
        user_correction: true,
        root_cause: draft.description.clone(),
        proposed_fix_kind: FixKind::AgentWorkflow,
        generality: Generality::Project,
        mistake_class: None,
    }
}

/// Whether an agent ran the program of `command` in the corrected turn or in this repository,
/// so that `run migrations twice` is no command.
fn ran_here(store: &Store, inputs: &Inputs, cluster: &Cluster, command: &str) -> Result<bool> {
    let turns = corrected_turns(store, cluster)?;
    let actions = turns.into_iter().flat_map(|turn| turn.actions);
    let mut ran: Vec<String> = actions
        .filter(|(tool, _)| crate::host::is_command_tool(tool))
        .map(|(_, summary)| summary)
        .collect();
    if let Some(repo) = config::repo_root(&inputs.cwd) {
        let recent = store.successful_commands(&repo_key(&repo), "", RECENT_COMMANDS)?;
        ran.extend(recent.into_iter().map(|event| event.summary));
    }
    let wanted = program(command);
    Ok(ran.iter().any(|line| {
        let commands = shell::parse(line).commands;
        commands.iter().any(|one| program(one) == wanted)
    }))
}

fn program(command: &str) -> Option<&str> {
    let mut words = command.split_whitespace();
    let word = words.find(|word| !word.contains('='))?;
    word.rsplit('/').next()
}
