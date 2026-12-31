//! Tells a prompt that answers what the agent did from one that sets work.
//! `do not push` is part of many tasks, so such a phrase needs a second sign.

use std::collections::BTreeSet;
use std::sync::LazyLock;

use regex::Regex;

use crate::signal::{matched_phrases, normalize_apostrophes, typed_words, KIND_PROMPT};
use crate::store::StoredEvent;

/// Correction phrases that tasks, bug reports and requirements use as well.
pub const TASK_PHRASES: &[&str] = &[
    "stop",
    "please stop",
    "don't",
    "don't do",
    "do not",
    "do not use",
    "please don't",
    "never",
    "never use",
    "always",
    "always use",
    "instead",
    "again",
    "wrong",
    "incorrect",
    "not right",
    "undo",
    "every time",
    "doesn't work",
    "does not work",
    "not working",
    "isn't working",
    "remember to",
    "make sure",
];
/// Task phrases that say what to leave alone; the words after them name it.
const REFUSALS_PATTERN: &str = r"\b(?:don't|do not|never|stop\s+\w+ing|instead of)\b";
const SENTENCE_END_PATTERN: &str = r"[.!?;]+(?:\s+|$)|\n+";
/// Openings that react: nothing comes before the refusal or the other choice.
const REACTS_FIRST_PATTERN: &str = concat!(
    r"^\W*(?:(?:please|pls|ok|okay|hey|hm+|wait|sorry|actually|well|oh|and|but)\b\W*)*(?:",
    r"(?:don't|do not|always|doesn't work|does not work|not working|isn't working|not right)\b",
    r"|never\s+(?:[^m]|m[^i])",
    r"|stop(?:\W*$|\W*[,.!]|\s+(?:\w+ing|it|that|this|now)\b)",
    r"|(?:just\s+|let's\s+)?(?:use|call|name|put|keep|run|make|write|do|try|go|move)\b.*\binstead\W*$",
    r")"
);
/// Signs, in the sentence of the phrase, that it is about what just happened.
const LOOKS_BACK_PATTERN: &str = concat!(
    r"\b(?:it|that|this|these|those|they)(?:'s|\s+is|\s+are|\s+was)?\s+(?:still\s+|just\s+)?",
    r"(?:not working|not right|wrong|incorrect|doesn't work|does not work|isn't working)\b",
    r"|^\W*(?:wrong|incorrect)\b|\bundo\s+(?:that|this|it|the|your)\b",
    r"|\b(?:fail|broke|crash|happen|hang)\w*\s+again\b",
    r"|\byour\s+(?:last\s+|latest\s+)?(?:change|commit|edit|fix|version|install|patch|refactor|code|test)s?\b",
    r"|(?:^|[,:(]|\b(?:but|and|because|since|as)\b)\W*we\s+(?:always|never|agreed|use|(?:don't|do not)\s+use)\b",
    r"|\byours\b|\bnext time\b|\bwithout asking\b",
    r"|\bi(?:'d|\s+would)\s+(?:rather|prefer)\b|\bi\s+(?:(?:only|never)\s+)?(?:asked|meant|wanted)\b"
);
/// The person tells the agent what it did or should have done.
const YOU_DID_PATTERN: &str = concat!(
    r"(?:^|[,:(]|\b(?:but|and|also|because|since|why)\b)\W*you(?:",
    r"\s+should\b|\s+shouldn't\b|\s+did\b|\s+didn't\b|\s+just\b|\s+still\b",
    r"|(?:'re|\s+are)\s+\w+ing\b",
    r"|(?:'ve|\s+have)?\s+(?:\w+[^e\W]ed|ran|run|wrote|written|made|put|left|took|taken|went|gone|broke|broken|did|done",
    r"|used|chose|chosen|built|sent|began|kept|threw|got|gave|given|set|cut|hid)\b",
    r")"
);
/// Work the prompt hands out: an order at the start of a clause, or a request or question.
const SETS_WORK_PATTERN: &str = concat!(
    r"\?|\b(?:can|could|would|will)\s+you\b|\b(?:i|we)\s+(?:need|want|should)\b|\b(?:must|should)\b|\bif\b",
    r"|(?:^|[.!?;:,\n]|\b(?:and|then|now|next|please|just|also|to|let's)\b)\W*(?:",
    r"add|allow|apply|benchmark|build|bump|change|check|clean|close|commit|compare|configure|convert|copy|create|debug|delete",
    r"|deploy|document|draft|drop|enable|expand|explain|export|extract|figure|find|fix|generate|give|go|handle|implement",
    r"|improve|install|investigate|list|look|make|merge|migrate|move|open|optimi[sz]e|port|post|profile|publish|push|put|read",
    r"|refactor|release|remove|rename|replace|reproduce|restart|review|rewrite|run|scaffold|search|send|set|ship|show|skip",
    r"|sort|split|start|summari[sz]e|support|take|tell|test|trace|translate|trim|tune|update|upgrade|validate|verify|wire",
    r"|work|write)\b"
);
/// Praise closes the last piece of work, so what follows it is the next one.
const APPROVES_PATTERN: &str = concat!(
    r"^\W*(?:(?:all|looks|that's|thats|that\s+is|it's|ok|okay|yes|yep|very|hm+)\W+)*",
    r"(?:ok|okay|good|great|nice|fine|perfect|thanks|thank|cool|right|correct|yes|yep|excellent|lovely|awesome|lgtm)\b"
);
const NEW_WORK_PATTERN: &str = r"^\W*(?:now|next|then)\b";
/// Words in most commands, paths and requests, which show no link between two of them.
const COMMON_WORDS: &[&str] = &[
    "add", "and", "any", "app", "bin", "cat", "change", "code", "docs", "file", "files", "for",
    "from", "git", "index", "into", "json", "lib", "main", "make", "new", "not", "run", "src",
    "test", "tests", "that", "the", "them", "then", "this", "use", "with", "yet", "you",
];
const MIN_WORD: usize = 3;

static SENTENCE_END: LazyLock<Regex> = LazyLock::new(|| compile(SENTENCE_END_PATTERN));
static REACTS_FIRST: LazyLock<Regex> = LazyLock::new(|| compile(REACTS_FIRST_PATTERN));
static SETS_WORK: LazyLock<Regex> = LazyLock::new(|| compile(SETS_WORK_PATTERN));
static APPROVES: LazyLock<Regex> = LazyLock::new(|| compile(APPROVES_PATTERN));
static LOOKS_BACK: LazyLock<Regex> = LazyLock::new(|| compile(LOOKS_BACK_PATTERN));
static YOU_DID: LazyLock<Regex> = LazyLock::new(|| compile(YOU_DID_PATTERN));
static REFUSALS: LazyLock<Regex> = LazyLock::new(|| compile(REFUSALS_PATTERN));
static NEW_WORK: LazyLock<Regex> = LazyLock::new(|| compile(NEW_WORK_PATTERN));

fn compile(pattern: &str) -> Regex {
    Regex::new(pattern).expect("the pattern is a constant")
}

/// Whether `prompt`, which holds the correction `phrases`, answers what the
/// agent did in the session `history`. A phrase outside `TASK_PHRASES` always does.
pub fn answers_the_agent(prompt: &str, phrases: &[String], history: &[StoredEvent]) -> bool {
    if phrases
        .iter()
        .any(|phrase| !TASK_PHRASES.contains(&phrase.as_str()))
    {
        return true;
    }
    let typed = normalize_apostrophes(&typed_words(prompt).to_lowercase());
    let sentences: Vec<&str> = SENTENCE_END
        .split(&typed)
        .map(str::trim)
        .filter(|sentence| !sentence.is_empty())
        .collect();
    if sentences
        .first()
        .is_some_and(|first| REACTS_FIRST.is_match(first))
    {
        return true;
    }
    if !SETS_WORK.is_match(&typed) && !APPROVES.is_match(&typed) {
        return true;
    }
    let touched = last_calls(history);
    sentences.iter().enumerate().any(|(at, sentence)| {
        if matched_phrases(sentence, phrases).is_empty() {
            return false;
        }
        let answers = |text: &str| LOOKS_BACK.is_match(text) || YOU_DID.is_match(text);
        let told_before = at > 0 && answers(sentences[at - 1]) && !NEW_WORK.is_match(sentence);
        let names_a_call = REFUSALS
            .find(sentence)
            .is_some_and(|found| !words(&sentence[found.end()..]).is_disjoint(&touched));
        told_before || names_a_call || answers(sentence)
    })
}

/// Whether `prompt` shares a word with a command, file or tool of the last turn.
pub fn names_a_call(prompt: &str, history: &[StoredEvent]) -> bool {
    !words(&typed_words(prompt)).is_disjoint(&last_calls(history))
}

/// The words of the commands and paths in the last turn that made a tool call.
fn last_calls(history: &[StoredEvent]) -> BTreeSet<String> {
    history
        .iter()
        .rev()
        .skip_while(|event| event.kind == KIND_PROMPT)
        .take_while(|event| event.kind != KIND_PROMPT)
        .flat_map(|event| words(&event.summary))
        .collect()
}

fn words(text: &str) -> BTreeSet<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| word.len() >= MIN_WORD && !COMMON_WORDS.contains(word))
        .map(str::to_owned)
        .collect()
}
