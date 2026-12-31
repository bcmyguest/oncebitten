//! Command rules about a thing the sentence names: a branch, a file or one
//! word of the bad example. Without it a rule blocks the whole subcommand.

use regex::{escape, Regex};

use crate::spellings::{hits, options, Row, END, START, WORDS};
use crate::triage::draft::{command_head, Head};

/// Words of `git push` without a dry run.
const PUSH_WORDS: &str = r"(?:\s+(?:-[46dfquv]+|--(?:[a-ce-z]\S*|delete)?|'--[a-ce-z][^']*'|(?:-o|--push-option)\s+(?:'[^']*'|\S+)|'[^'-][^']*'|[^\s'-]\S*))*";
/// What can stand before the branch in a refspec: `HEAD:`, `+x:refs/heads/`.
const REF_BEFORE: &str = r"'?\+?(?:[^\s:']*:)?(?:refs/heads/)?";
const HEADS: &str = "refs/heads/";
/// Shell words that end the command.
const OPERATORS: [&str; 6] = ["|", "||", "&&", ";", "&", "|&"];
/// A short flag, a long flag, a quoted argument and a path after `--`.
const SHAPES: [&str; 4] = ["-x", "--long", "'two words'", "-- a/path"];
const BRANCH_UNKNOWN: &str =
    "it pushes the branch you are on, and a rule reads the command, not the branch";

/// The row for a push to a branch the sentence or the examples name.
pub fn push_row(sentence: &str, bad: &str, allowed: &[&str]) -> Option<Row> {
    let words = words_of(bad)?;
    let head = command_head(bad)?;
    if head.program != "git" || head.words != ["push"] {
        return None;
    }
    let at = words.iter().position(|word| word == "push")? + 1;
    let named: Vec<&str> = words[at..]
        .iter()
        .map(String::as_str)
        .filter(|word| !word.starts_with('-'))
        .collect();
    let [remote, refspec] = named[..] else {
        return None;
    };
    let branch = refspec.trim_start_matches('+').rsplit(':').next()?;
    let branch = branch.strip_prefix(HEADS).unwrap_or(branch);
    let plain = |word: &str| {
        word.chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./".contains(c))
    };
    if branch.is_empty() || branch == "HEAD" || !plain(branch) || !plain(remote) {
        return None;
    }
    let regex = format!(
        r"{START}git{}\s+push{PUSH_WORDS}\s+{REF_BEFORE}{}'?{PUSH_WORDS}\s*$",
        options("git"),
        escape(branch)
    );
    let any_push = format!(r"{START}git{}\s+push{END}", options("git"));
    let told = allowed.iter().any(|text| hits(&any_push, text));
    if !hits(&regex, bad)
        || allowed.iter().any(|text| hits(&regex, text))
        || !(told || names(sentence, branch))
    {
        return None;
    }
    let forms = |list: &[&str]| -> Vec<String> {
        list.iter()
            .map(|text| text.replace("{r}", remote).replace("{b}", branch))
            .collect()
    };
    let why = |list: &[(&str, &'static str)]| -> Vec<(String, &'static str)> {
        list.iter()
            .map(|(text, why)| (forms(&[text]).remove(0), *why))
            .collect()
    };
    Some(Row {
        regex,
        forms: forms(&[
            "git push {r} {b}",
            "git push -u {r} {b}",
            "git push {r} HEAD:{b}",
            "git push {r} dev:{b}",
            "git push {r} +{b}",
            "git push {r} HEAD:refs/heads/{b}",
            "git push {r} --delete {b}",
        ]),
        harmless: forms(&[
            "git push {r} feature/{b}-menu",
            "git push --dry-run {r} {b}",
        ]),
        related: why(&[
            ("git push", BRANCH_UNKNOWN),
            ("git push {r}", BRANCH_UNKNOWN),
            ("git push {r} HEAD", BRANCH_UNKNOWN),
            ("git push --all", "it pushes every branch"),
            ("git push --mirror", "it pushes every branch"),
        ]),
        ..Row::default()
    })
}

/// The row for a command that writes to a file the sentence names.
pub fn file_row(sentence: &str, bad: &str) -> Option<Row> {
    let words = words_of(bad)?;
    let head = command_head(bad)?;
    let file = words.iter().skip(1).find(|word| {
        word.contains(['.', '/']) && !word.contains(['\'', '"', '$']) && names(sentence, word)
    })?;
    // "Never use sed -i on .env" is about sed.
    if names(sentence, &head.program) {
        return None;
    }
    let path = match file.contains('/') {
        true => format!("'?{}'?", escape(file)),
        false => format!(r"'?(?:[^\s']*/)?{}'?", escape(file)),
    };
    let regex = format!(
        r"^\s*(?:(?:\S*/)?(?:(?:sed|perl){WORDS}\s+(?:-[pnlaswEruz0-9]*i\S*|'-[pnlaswEruz0-9]*i[^']*'|--in-place\S*){WORDS}\s+{path}|(?:tee|truncate|vi|vim|nvim|nano|emacs|code){WORDS}\s+{path}|(?:cp|mv|install|ln){WORDS}\s+{path}\s*$)|\S+{WORDS}\s+\d*&?>{{1,2}}\|?\s*{path}){END}"
    );
    if !hits(&regex, bad) {
        return None;
    }
    let forms = |list: &[&str]| -> Vec<String> {
        list.iter().map(|text| text.replace("{f}", file)).collect()
    };
    Some(Row {
        regex,
        forms: forms(&[
            "sed -i s/a/b/ {f}",
            "perl -pi -e s/a/b/ {f}",
            "echo A=1 >> {f}",
            "echo A=1 > {f}",
            "echo A=1 | tee -a {f}",
            "cp other {f}",
            "mv other {f}",
            "truncate -s 0 {f}",
            "vim {f}",
        ]),
        harmless: forms(&["cat {f}", "sed -i s/a/b/ README.md"]),
        related: vec![
            (format!("rm {file}"), "it deletes the file"),
            (
                format!("python3 edit.py {file}"),
                "a rule cannot see what a script writes",
            ),
            (
                format!("an edit of {file} with the agent's edit tool"),
                "a command rule sees shell commands only",
            ),
        ],
        ..Row::default()
    })
}

/// `typed`, the trigger of `bad`, narrowed to the words the sentence names or,
/// when it also finds an allowed example, to a word that example lacks.
pub fn narrowed(sentence: &str, bad: &str, allowed: &[&str], typed: &str) -> Option<String> {
    let head = command_head(bad)?;
    let words = words_of(bad)?;
    let args = arguments(&head, &words);
    let base = head.base();
    let flag = head.flag.map(str::to_owned);
    let works = |regex: &String| hits(regex, bad) && !allowed.iter().any(|text| hits(regex, text));
    // A sentence that repeats the whole command names no word in particular.
    let repeated = head.words.is_empty() || !one_line(sentence).contains(&one_line(bad));
    let named: Vec<String> = args
        .iter()
        .filter(|word| !word.starts_with('-') && repeated && names(sentence, word))
        .cloned()
        .collect();
    if !named.is_empty() {
        // The sentence, not the example, says whether a flag such as `-j4` matters.
        let told = |flag: &&String| !head.words.is_empty() || names(sentence, flag);
        let pieces: Vec<String> = flag.iter().filter(told).cloned().chain(named).collect();
        let regex = with_words(&base, &pieces);
        if works(&regex) {
            return Some(regex);
        }
    }
    let same: Vec<Vec<String>> = allowed
        .iter()
        .filter(|text| hits(typed, text))
        .filter_map(|text| words_of(text))
        .collect();
    if same.is_empty() {
        return None;
    }
    if args.is_empty() && flag.is_none() {
        return Some(format!(r"{base}\s*$")).filter(works);
    }
    let differs = args
        .iter()
        .filter(|word| !same.iter().any(|other| other.contains(word)));
    differs
        .flat_map(|word| {
            let both = flag.iter().filter(|flag| *flag != word).cloned();
            let both: Vec<String> = both.chain([word.clone()]).collect();
            [
                with_words(&base, &both),
                with_words(&base, &both[both.len() - 1..]),
            ]
        })
        .find(works)
}

/// The trigger without the flag of `bad`, when `sentence` forbids the program as such:
/// "Never run bare pytest", "Never use grep, use rg".
pub fn whole_program(sentence: &str, bad: &str, allowed: &[&str]) -> Option<String> {
    let head = command_head(bad)?;
    let flag = head.flag?;
    let said = sentence.split(|c: char| c.is_whitespace() || ",;:`\"'()".contains(c));
    if said
        .map(|word| word.trim_end_matches('.'))
        .any(|word| word == flag)
    {
        return None;
    }
    let name: Vec<&str> = head
        .program
        .split(' ')
        .chain(head.words.iter().copied())
        .collect();
    let name: Vec<String> = name.into_iter().map(escape).collect();
    let forbids = format!(
        r#"(?i)\b(?:never|do not|don['’]t|stop|avoid)\s+(?:(?:run|running|use|using|call|calling|invoke|type)\s+)?(?:(?:a|the|bare|plain|raw)\s+)*[`"']?{}[`"']?(?:\s+(?:directly|here|anymore|instead|yourself|by hand))*\s*(?:$|[.,;:!(]|\s[–—-]\s|\buse\b)"#,
        name.join(r"\s+")
    );
    if !Regex::new(&forbids).ok()?.is_match(sentence) {
        return None;
    }
    let regex = format!("{}{END}", head.base());
    (hits(&regex, bad) && !allowed.iter().any(|text| hits(&regex, text))).then_some(regex)
}

/// Commands near `bad`, for a program without a table: without its flag or its arguments,
/// with another argument, and another subcommand.
pub fn nearby(bad: &str) -> Vec<String> {
    let (Some(head), Some(words)) = (command_head(bad), words_of(bad)) else {
        return Vec::new();
    };
    let base = head.said();
    let mut forms = vec![base.clone(), format!("{base} other")];
    if let Some(flag) = head.flag {
        let args = arguments(&head, &words);
        let rest = std::iter::once(base.clone()).chain(args);
        forms.push(rest.collect::<Vec<_>>().join(" "));
        forms.push(format!("{base} {flag} other"));
    }
    let another = base.rsplit_once(' ').map(|(start, _)| start);
    forms.extend(another.map(|start| format!("{start} other")));
    let typed = one_line(bad);
    let mut unique = Vec::new();
    for form in forms {
        let quotes = form.contains(['\'', '"', '$', '`', '*', '(', '<', '>']);
        if form != typed && !quotes && !unique.contains(&form) {
            unique.push(form);
        }
    }
    unique
}

/// `subject` with each kind of word a shell line can add. This is syntax: it says nothing
/// about what the command does with that word.
pub fn shapes(subject: &str) -> Vec<(&'static str, String)> {
    let shape = |added: &&'static str| (*added, format!("{subject} {added}"));
    SHAPES.iter().map(shape).collect()
}

/// `bad` without a `sudo` that neither the sentence nor an allowed example is about.
pub fn without_sudo<'a>(sentence: &str, bad: &'a str, allowed: &[&str]) -> &'a str {
    match bad.strip_prefix("sudo ").map(str::trim_start) {
        Some(rest)
            if !sentence.is_empty()
                && !rest.starts_with('-')
                && !names(sentence, "sudo")
                && !allowed.iter().any(|text| text.trim() == rest) =>
        {
            rest
        }
        _ => bad,
    }
}

/// The program of `bad` with its subcommand, or else its first flag.
pub fn shown(bad: &str) -> String {
    let Some(head) = command_head(bad) else {
        return bad.to_owned();
    };
    let flag = head.flag.filter(|_| head.words.is_empty());
    let said = head.said();
    flag.map_or(said.clone(), |flag| format!("{said} {flag}"))
}

/// The shortest form of `bad` that `regex` finds: the subcommand, that with its flag, or all of it.
/// `None` when `bad` is more than one command.
pub fn subject(bad: &str, regex: &str) -> Option<String> {
    let head = command_head(bad)?;
    let said = head.said();
    let flagged = head.flag.map(|flag| format!("{said} {flag}"));
    let forms = [Some(said), flagged, Some(one_line(bad))];
    let found = forms.into_iter().flatten().find(|form| hits(regex, form))?;
    (!found.contains(['|', ';', '&', '<', '>', '`', '$'])).then_some(found)
}

/// What a person should know about a rule drafted from `bad` alone: how much
/// more, or how little, it blocks.
pub fn reach(bad: &str, regex: &str) -> Option<String> {
    let args = arguments(&command_head(bad)?, &words_of(bad)?);
    let mut shown = shown(bad);
    let program = shown.split(' ').next().unwrap_or_default();
    let bare: Vec<&str> = std::iter::once(program)
        .chain(args.iter().map(String::as_str))
        .collect();
    if hits(regex, &bare.join(" ")) {
        // The rule does not look at a flag such as the `-j4` of `make -j4 deploy`.
        shown = program.to_owned();
    }
    if hits(regex, &format!("{shown} oncebitten")) {
        return Some(format!(
            "it blocks every `{shown}`, whatever follows; if one of them must stay allowed, \
             draft it again with that command: --clean '{shown} ...'"
        ));
    }
    let without = |word: &String| {
        let rest = bad.split_whitespace().filter(|given| given != word);
        rest.collect::<Vec<_>>().join(" ")
    };
    let needed: Vec<String> = args
        .iter()
        .filter(|word| !hits(regex, &without(word)))
        .map(|word| format!("`{word}`"))
        .collect();
    Some(match needed.is_empty() {
        true if args.is_empty() && !hits(regex, &shown) => {
            let flag = command_head(bad)?.flag?;
            format!("it blocks `{shown}` only with `{flag}`")
        }
        true if args.is_empty() => {
            format!("it blocks `{shown}` only when nothing follows, as in your bad example")
        }
        true => return None,
        false => format!("it blocks `{shown}` only with {}", needed.join(" and ")),
    })
}

/// The words after the subcommand, without the flag the trigger looks for.
fn arguments(head: &Head, words: &[String]) -> Vec<String> {
    let after = match head.words.last() {
        Some(last) => words.iter().position(|word| word == last),
        None => words
            .iter()
            .position(|word| word.rsplit('/').next() == head.program.split(' ').next_back()),
    };
    let after = after.map_or(words.len(), |at| at + 1);
    let mut args: Vec<String> = words[after..].to_vec();
    if let Some(at) = args
        .iter()
        .position(|word| Some(word.as_str()) == head.flag)
    {
        args.remove(at);
    }
    args
}

/// `base` followed by every one of `pieces`, two of them in either order.
pub fn with_words(base: &str, pieces: &[String]) -> String {
    let piece = |word: &String| {
        let word = shlex::try_quote(word).map_or_else(|_| word.clone(), |word| word.into_owned());
        format!(r"{WORDS}\s+{}", escape(&word))
    };
    let pieces: Vec<String> = pieces.iter().map(piece).collect();
    let tail = match &pieces[..] {
        [one, other] => format!("(?:{one}{other}|{other}{one})"),
        all => all.concat(),
    };
    format!("{base}{tail}{END}")
}

/// The words of the first command of `line`, unquoted.
pub fn words_of(line: &str) -> Option<Vec<String>> {
    let words = shlex::split(line)?;
    let end = words
        .iter()
        .position(|word| OPERATORS.contains(&word.as_str()));
    Some(words[..end.unwrap_or(words.len())].to_vec())
}

/// Whether `sentence` has `word` as a word of its own.
fn names(sentence: &str, word: &str) -> bool {
    let word = word.to_lowercase();
    let quoted = Regex::new(r#"[\s`'"“”,;:()]+"#).expect("the pattern is a constant");
    let sentence = sentence.to_lowercase();
    let mut words = quoted.split(&sentence);
    words.any(|found| found == word || found.trim_end_matches(['.', '!', '?']) == word)
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}
