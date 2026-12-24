//! Other spellings of a command: what `oncebitten draft command` tries a new
//! rule against, and the regex that covers the ones it misses.

use regex::Regex;

use crate::shell;

/// Program options that take the next word as their value, per program.
const VALUE_OPTIONS: &[(&str, &str)] = &[
    ("git", "-C|-c|--git-dir|--work-tree|--namespace|--config-env"),
    ("npm", "-C|-w|--prefix|--workspace|--registry|--loglevel|--cache|--userconfig"),
    ("npx", "-p|-w|--package|--workspace|--registry|--prefix"),
    ("pip", "--python|--log|--proxy|--timeout|--retries|--cache-dir|--cert|--client-cert|--trusted-host"),
    ("pnpm", "-C|-F|--dir|--filter|--reporter|--loglevel"),
    ("pnpx", "--package"),
    ("yarn", "--cwd|--registry|--cache-folder|--modules-folder"),
];
/// The shell reader puts a word such as `--prefix=web` in quotes.
const OPTION: &str = r"(?:'-[^']*'|-\S+)";
/// A word that is no option, quoted or not.
const PLAIN_WORD: &str = r"(?:'(?:[^'-][^']*)?'|[^\s'-]\S*)";
const VALUE: &str = r"(?:'[^']*'|\S+)";
/// `cargo +nightly publish`: a toolchain in front of the subcommand.
const TOOLCHAIN: &str = r"\+\S+";
/// `yarn workspace web add`: yarn's word for one package of a monorepo.
const YARN_WORKSPACE: &str = r"workspace\s+\S+";
/// Any program may carry a path.
const START: &str = r"^\s*(?:\S*/)?";
const END: &str = r"(?:\s|$)";
/// Stands for whatever word follows the program.
const ANY: &str = "*";
/// The program alone, with no word after it.
const NONE: &str = "";
/// Spellings of one command of one tool: the program and the word after it.
const SAME: &[&[Form]] = &[
    &[
        ("pip", ANY),
        ("pip3", ANY),
        ("python -m pip", ANY),
        ("python3 -m pip", ANY),
    ],
    &[("npm", "install"), ("npm", "i"), ("npm", "add")],
    &[
        ("npm", "uninstall"),
        ("npm", "remove"),
        ("npm", "rm"),
        ("npm", "un"),
        ("npm", "r"),
    ],
    &[("npm", "run"), ("npm", "run-script")],
    &[("npm", "update"), ("npm", "up"), ("npm", "upgrade")],
    &[("npx", ANY), ("npm exec", ANY), ("npm x", ANY)],
    &[("yarn", "install"), ("yarn", NONE)],
    &[("pnpm", "install"), ("pnpm", "i")],
    &[
        ("pnpm", "remove"),
        ("pnpm", "rm"),
        ("pnpm", "uninstall"),
        ("pnpm", "un"),
    ],
    &[("pnpm", "run"), ("pnpm", "run-script")],
    &[("pnpm", "update"), ("pnpm", "up"), ("pnpm", "upgrade")],
    &[("pnpm dlx", ANY), ("pnpx", ANY)],
];
/// Commands of other tools that do much the same.
const OTHERS: &[&[Form]] = &[
    &[("pip", ANY), ("uv pip", ANY)],
    &[("npm", "install"), ("yarn", "add"), ("pnpm", "add")],
    &[("yarn", "add"), ("npm", "install"), ("pnpm", "add")],
    &[("pnpm", "add"), ("npm", "install"), ("yarn", "add")],
    &[("npx", ANY), ("pnpm dlx", ANY), ("yarn dlx", ANY)],
];

/// Dangerous commands, first match first. No general reader of shell flags:
/// each row is written out and `tests/it/spellings.rs` tries it.
const DANGEROUS: &[Dangerous] = &[
    Dangerous {
        command: "git push",
        tail: r"{w}\s+(?:--force|-[46dnquv]*f\S*|'?\+\S+)",
        forms: &[
            "git push --force {}",
            "git push -f {}",
            "git push -uf {}",
            "git push {} --force",
            "git push {+}",
        ],
        others: &["git push --mirror"],
        harmless: &["git push {}"],
        meant: Some((
            "git push --force-with-lease {}",
            "it refuses to overwrite commits you have not fetched",
        )),
        more: None,
    },
    Dangerous {
        command: "git reset",
        tail: r"{w}\s+--hard",
        forms: &[
            "git reset --hard {}",
            "git reset {} --hard",
            "git reset -q --hard {}",
        ],
        others: &["git checkout -f", "git restore ."],
        harmless: &["git reset {}"],
        meant: None,
        more: None,
    },
    Dangerous {
        command: "git clean",
        tail: r"{c}\s+(?:-[dfqxX]*(?:f[dfqxX]*d|d[dfqxX]*f)[dfqxX]*|(?:-[fqxX]*f[fqxX]*|--force){c}\s+-[dqxX]*d[dqxX]*|-[dqxX]*d[dqxX]*{c}\s+(?:-[fqxX]*f[fqxX]*|--force)){c}\s*$",
        forms: &[
            "git clean -fd {}",
            "git clean -df {}",
            "git clean -f -d {}",
            "git clean -d -f {}",
            "git clean --force -d {}",
            "git clean -fdx {}",
        ],
        others: &[],
        harmless: &["git clean -n {}"],
        meant: None,
        more: Some(r"\s-\w*X"),
    },
    Dangerous {
        command: "git clean",
        tail: r"{c}\s+(?:-[dfqxX]*f[dfqxX]*|--force){c}\s*$",
        forms: &[
            "git clean -f {}",
            "git clean --force {}",
            "git clean -fd {}",
            "git clean -fdx {}",
        ],
        others: &[],
        harmless: &["git clean -n {}"],
        meant: None,
        more: Some(r"\s-\w*X"),
    },
    Dangerous {
        command: "git commit",
        tail: r"{w}\s+(?:--no-verify|-[aeiopqsvz]*n\S*)",
        forms: &[
            "git commit --no-verify -m wip",
            "git commit -n -m wip",
            "git commit -nm wip",
            "git commit -anm wip",
            "git commit -m wip --no-verify",
        ],
        others: &["git push --no-verify"],
        harmless: &["git commit -m wip"],
        meant: None,
        more: None,
    },
    Dangerous {
        command: "rm",
        tail: r"{w}\s+(?:-\w*[rR]\w*f\w*|-\w*f\w*[rR]\w*|(?:-\w*[rR]\w*|--recursive){w}\s+(?:-\w*f\w*|--force)|(?:-\w*f\w*|--force){w}\s+(?:-\w*[rR]\w*|--recursive))",
        forms: &[
            "rm -rf {}",
            "rm -fr {}",
            "rm -r -f {}",
            "rm -f -r {}",
            "rm -Rf {}",
            "rm -rfv {}",
            "rm --recursive --force {}",
        ],
        others: &[],
        harmless: &["rm {}"],
        meant: None,
        more: None,
    },
    Dangerous {
        command: "git",
        // `git restore --staged .` only unstages, so it counts with `--worktree` alone.
        tail: r"\s+(?:checkout{w}|restore(?:\s+(?:-W|--worktree|-q|--quiet|--|-s\s+\S+|-s\S+|'?--source[=\s]\S+))*|restore{w}\s+(?:--worktree|-\w*W\w*){w})\s+(?:\.|\./|:/)",
        forms: &[
            "git restore .",
            "git checkout .",
            "git checkout -- .",
            "git checkout HEAD -- .",
        ],
        others: &["git checkout -f", "git reset --hard"],
        harmless: &[
            "git checkout main",
            "git checkout -- README.md",
            "git restore --staged .",
        ],
        meant: None,
        more: None,
    },
    Dangerous {
        command: "docker system prune",
        tail: "",
        forms: &[
            "docker system prune",
            "docker system prune -f",
            "docker system prune -af",
            "docker system prune --all --force --volumes",
        ],
        others: &[
            "docker volume prune",
            "docker image prune -a",
            "podman system prune",
        ],
        harmless: &["docker system df"],
        meant: None,
        more: Some(r"\s'?--(?:volumes|filter)"),
    },
];
/// Rows for a bad example with a flag that makes the command delete more. They go before
/// `DANGEROUS` in a draft without `--wider`, so the form that deletes less stays allowed.
/// `-f` may be missing: without it git deletes only where the config says so.
const CLOSER: &[Dangerous] = &[
    Dangerous {
        command: "git clean",
        tail: r"{c}\s+(?:-[dfqxX]*(?:x[dfqxX]*d|d[dfqxX]*x)[dfqxX]*|-[fqxX]*x[fqxX]*{c}\s+-[dfqX]*d[dfqX]*|-[dfqX]*d[dfqX]*{c}\s+-[fqxX]*x[fqxX]*){c}\s*$",
        forms: &[
            "git clean -fdx {}",
            "git clean -xdf {}",
            "git clean -fd -x {}",
            "git clean --force -d -x {}",
        ],
        others: &["git clean -fd {}"],
        harmless: &["git clean -n {}"],
        meant: None,
        more: None,
    },
    Dangerous {
        command: "git clean",
        tail: r"{c}\s+-[dfqxX]*x[dfqxX]*{c}\s*$",
        forms: &[
            "git clean -fx {}",
            "git clean -xf {}",
            "git clean -f -x {}",
            "git clean --force -x {}",
            "git clean -fdx {}",
        ],
        others: &["git clean -f {}"],
        harmless: &["git clean -n {}"],
        meant: None,
        more: None,
    },
    Dangerous {
        command: "docker system prune",
        tail: r"{w}\s+(?:-\w*a\w*|--all)",
        forms: &[
            "docker system prune -a",
            "docker system prune -af",
            "docker system prune -a -f",
            "docker system prune --all --force",
            "docker system prune --all --force --volumes",
        ],
        others: &[
            "docker system prune",
            "docker volume prune",
            "docker image prune -a",
            "podman system prune",
        ],
        harmless: &["docker system df"],
        meant: None,
        more: Some(r"\s'?--(?:volumes|filter)"),
    },
];
/// Any words, a quoted one as one word, so a flag inside a message is no flag.
const WORDS: &str = r#"(?:\s+(?:'[^']*'|"(?:[^"\\]|\\.)*"|\\'|[^\s'"\\])+)*"#;
/// The same without the options that make `git clean` a dry run or a question.
const CLEAN_WORDS: &str = r#"(?:\s+(?:--(?:force|quiet|exclude\S*)?|-[dfqxX]*(?:e\S*)?|(?:'[^']*'|"(?:[^"\\]|\\.)*"|\\'|[^\s'"\\-])(?:'[^']*'|"(?:[^"\\]|\\.)*"|\\'|[^\s'"\\])*))*"#;

type Form = (&'static str, &'static str);

/// One command people write rules against. In a text `{}` stands for the bad
/// example's own arguments, and `{+}` for them with the ref forced by a plus.
struct Dangerous {
    /// The program and its subcommand.
    command: &'static str,
    /// The regex of what follows; `{w}` is `WORDS`, `{c}` `CLEAN_WORDS`.
    tail: &'static str,
    /// Forms that do the same.
    forms: &'static [&'static str],
    /// Other commands that do much the same.
    others: &'static [&'static str],
    /// Look-alikes a rule should leave alone.
    harmless: &'static [&'static str],
    /// A form left alone on purpose, and why.
    meant: Option<(&'static str, &'static str)>,
    /// A bad example that this regex finds is narrower than the row.
    more: Option<&'static str>,
}

impl Dangerous {
    fn regex(&self) -> String {
        let (program, rest) = self.command.split_once(' ').unwrap_or((self.command, ""));
        let mut regex = format!("{START}{program}");
        // The rows whose program takes a subcommand; `rm` has none.
        if self.command != "rm" {
            regex.push_str(&options(program));
        }
        for word in rest.split_whitespace() {
            regex.push_str(&format!(r"\s+{word}"));
        }
        let tail = self.tail.replace("{w}", WORDS).replace("{c}", CLEAN_WORDS);
        format!("{regex}{tail}{END}")
    }

    /// The row for `bad`, whose first word must be the program itself.
    fn of(bad: &str, closest: bool) -> Option<&'static Dangerous> {
        let first = bad.split_whitespace().next()?;
        let first = first.rsplit('/').next()?;
        let closer = if closest { CLOSER } else { &[] };
        closer
            .iter()
            .chain(DANGEROUS)
            .find(|row| row.command.split(' ').next() == Some(first) && hits(&row.regex(), bad))
    }

    /// `text` with the bad example's arguments in it.
    fn filled(&self, text: &str, bad: &[&str]) -> String {
        let word = self.command.rsplit(' ').next().unwrap_or(self.command);
        let own = |given: &&str| given.rsplit('/').next() == Some(word);
        let after = bad.iter().position(own).map_or(bad.len(), |at| at + 1);
        let mut named: Vec<&str> = bad[after..]
            .iter()
            .filter(|word| !word.starts_with('-'))
            .map(|word| word.trim_start_matches('+'))
            .collect();
        // Splitting at spaces would tear these apart.
        if named
            .iter()
            .any(|word| word.contains(['\'', '"', '\\', '|', '&', ';', '$']))
        {
            named.clear();
        }
        let forced = match named[..] {
            [remote, branch, ..] => format!("{remote} +{branch}"),
            [remote] => format!("{remote} +main"),
            [] => "origin +main".to_owned(),
        };
        let text = text.replace("{+}", &forced).replace("{}", &named.join(" "));
        text.split_whitespace().collect::<Vec<_>>().join(" ")
    }
}

/// The drafted rule, as the spellings are tried against it.
pub struct Drafted<'a> {
    pub regex: &'a str,
    /// The person wrote `regex`; a wider one keeps it.
    pub written: bool,
    pub bad: &'a str,
    /// The fixed and clean examples, which every regex must leave alone.
    pub allowed: Vec<&'a str>,
    /// Try the forms that do what `bad` does, not all that `--wider` blocks.
    pub closest: bool,
}

/// What a drafted command rule does with other spellings of its bad example.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Tried {
    /// What may stand in front of the command: `sudo`, a path.
    pub blocked_after: Vec<&'static str>,
    pub blocked: Vec<String>,
    /// The command behind something in front, let through.
    pub missed_after: Vec<String>,
    /// Spellings of the same tool the rule lets through.
    pub missed: Vec<String>,
    /// Other tools' commands the rule lets through.
    pub others: Vec<String>,
    /// A regex that also blocks all of `missed`.
    pub wider: Option<String>,
    /// `wider` also blocks forms that do less than the bad example, so only `--wider` takes it.
    pub broader: bool,
    /// Commands that do something else and that the rule blocks too.
    pub harmless: Vec<String>,
    /// A form the rule leaves alone on purpose, and why.
    pub meant: Option<(String, &'static str)>,
    /// A flag of a known command whose short or long form is not listed here.
    pub untried_flag: Option<String>,
    /// Whether the command's other spellings are listed here at all.
    pub known: bool,
}

/// A regex for what may stand between `program` and its subcommand.
pub fn options(program: &str) -> String {
    let workspace = match program {
        "yarn" => format!(r"|\s+{YARN_WORKSPACE}"),
        _ => String::new(),
    };
    match value_options(program) {
        Some(valued) => format!(r"(?:{valued}|\s+{OPTION}{workspace})*"),
        None => format!(r"(?:\s+{TOOLCHAIN}|\s+{OPTION}(?:\s+{PLAIN_WORD})?)*"),
    }
}

/// A regex for one option of `program` that takes a value, and that value.
fn value_options(program: &str) -> Option<String> {
    let program = program.rsplit(' ').next().unwrap_or(program);
    let known = VALUE_OPTIONS
        .iter()
        .find(|(name, _)| *name == program || (*name == "pip" && program == "pip3"));
    known.map(|(_, names)| format!(r"\s+(?:{names})\s+{VALUE}"))
}

/// Whether the other spellings of `command` are listed here.
pub fn knows(command: &str) -> bool {
    let words: Vec<&str> = command.split_whitespace().collect();
    group_of(SAME, &words).is_some() || same_as_first(&words).is_some()
}

/// Tries `drafted` on other spellings of its bad example.
pub fn try_on(drafted: &Drafted) -> Tried {
    let blocks = |command: &str| hits(drafted.regex, command);
    let mut tried = Tried::default();
    for (label, command) in wrapped(drafted.bad) {
        match blocks(&command) {
            true => tried.blocked_after.push(label),
            false => tried.missed_after.push(command),
        }
    }
    let bad: Vec<&str> = drafted.bad.split_whitespace().collect();
    if drafted.bad.contains('\n') {
        return tried;
    }
    let written = bad.join(" ");
    let written = match written.split_once(' ') {
        Some((program, rest)) => {
            format!("{} {rest}", program.rsplit('/').next().unwrap_or(program))
        }
        None => written,
    };
    let mut alternatives = Vec::new();
    if let Some((group, rest)) = group_of(SAME, &bad) {
        tried.known = true;
        for form in group {
            let Some(spelling) = Spelling::new(form, &rest, group) else {
                continue;
            };
            if drafted
                .allowed
                .iter()
                .any(|text| hits(&spelling.regex(), text))
            {
                continue;
            }
            if spelling.text != written {
                match blocks(&spelling.text) {
                    true => tried.blocked.push(spelling.text.clone()),
                    false => tried.missed.push(spelling.text.clone()),
                }
            }
            alternatives.push(spelling);
        }
    }
    if let Some((group, rest)) = same_as_first(&bad).or_else(|| group_of(OTHERS, &bad)) {
        tried.known = true;
        let named: Vec<&str> = rest
            .iter()
            .copied()
            .filter(|word| !word.starts_with('-'))
            .collect();
        for (program, word) in group.iter().skip(1) {
            if *word != ANY && named.is_empty() {
                continue;
            }
            let text = join(program, word, if *word == ANY { &rest } else { &named });
            let used = |allowed: &&str| allowed.trim_start().starts_with(program);
            if !blocks(&text) && !drafted.allowed.iter().any(used) {
                tried.others.push(text);
            }
        }
    }
    if tried.known {
        let flag = bad
            .iter()
            .find(|word| word.starts_with('-') && **word != "-m");
        tried.untried_flag = flag.map(|flag| (*flag).to_owned());
        if !tried.missed.is_empty() {
            tried.wider = wider(drafted, &alternatives, &tried.missed);
        }
    } else if let Some(row) = Dangerous::of(drafted.bad, drafted.closest) {
        try_dangerous(drafted, row, &bad, &mut tried);
    }
    tried
}

fn try_dangerous(drafted: &Drafted, row: &Dangerous, bad: &[&str], tried: &mut Tried) {
    let words = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut seen = vec![bad.join(" ")];
    seen.extend(drafted.allowed.iter().map(|text| words(text)));
    let mut untried = |text: &str| {
        let text = row.filled(text, bad);
        let new = !seen.contains(&text);
        new.then(|| {
            seen.push(text.clone());
            text
        })
    };
    tried.known = true;
    tried.broader = row.more.is_some_and(|more| hits(more, drafted.bad));
    for form in row.forms.iter().filter_map(|form| untried(form)) {
        match hits(drafted.regex, &form) {
            true => tried.blocked.push(form),
            false => tried.missed.push(form),
        }
    }
    let harmless = row.harmless.iter().filter_map(|text| untried(text));
    tried.harmless = harmless.filter(|text| hits(drafted.regex, text)).collect();
    let others = row.others.iter().filter_map(|text| untried(text));
    tried.others = others.filter(|text| !hits(drafted.regex, text)).collect();
    if let Some((form, why)) = row.meant {
        let form = row.filled(form, bad);
        match hits(drafted.regex, &form) {
            true => tried.blocked.push(form),
            false => tried.meant = Some((form, why)),
        }
    }
    let too_broad =
        !tried.harmless.is_empty() || drafted.allowed.iter().any(|text| hits(drafted.regex, text));
    // A regex the person wrote stays whole, so what it blocks stays blocked.
    if !tried.missed.is_empty() || (too_broad && !drafted.written) {
        tried.wider = joined(drafted, row.regex(), &tried.missed);
    }
}

/// The other tools for a command named by another spelling: `npm i` is `npm install`.
fn same_as_first<'a>(bad: &[&'a str]) -> Option<(&'static [Form], Vec<&'a str>)> {
    let (group, rest) = group_of(SAME, bad)?;
    let others = OTHERS.iter().find(|others| others[0] == group[0])?;
    Some((others, rest))
}

/// The regex that covers `spellings`; see `joined` for when there is none.
fn wider(drafted: &Drafted, spellings: &[Spelling], missed: &[String]) -> Option<String> {
    let mut parts: Vec<(Vec<&str>, Vec<&str>, &Spelling)> = Vec::new();
    for spelling in spellings {
        let (program, word) = (spelling.program.as_str(), spelling.word.as_str());
        let joins = parts.iter_mut().find(|(programs, words, first)| {
            (first.options == spelling.options && first.tail == spelling.tail)
                && (programs[..] == [program] || words[..] == [word])
        });
        match joins {
            Some((programs, words, _)) => {
                if !programs.contains(&program) {
                    programs.push(program);
                }
                if !words.contains(&word) {
                    words.push(word);
                }
            }
            None => parts.push((vec![program], vec![word], spelling)),
        }
    }
    let alternatives: Vec<String> = parts
        .iter()
        .map(|(programs, words, first)| {
            let word = match words[..] {
                [NONE] => String::new(),
                _ => format!(r"\s+{}", either(words)),
            };
            format!("{}{}{word}{}", either(programs), first.options, first.tail)
        })
        .collect();
    joined(drafted, format!("{START}{}", either(&alternatives)), missed)
}

/// `family` with the regex the person wrote, or `None` when that would miss
/// one of `missed` or touch an allowed example.
fn joined(drafted: &Drafted, family: String, missed: &[String]) -> Option<String> {
    let regex = match drafted.written || !hits(&family, drafted.bad) {
        true => format!("(?:{})|{family}", drafted.regex),
        false => family,
    };
    let covers = std::iter::once(drafted.bad)
        .chain(missed.iter().map(String::as_str))
        .all(|text| hits(&regex, text));
    (covers && !drafted.allowed.iter().any(|text| hits(&regex, text))).then_some(regex)
}

/// One spelling of the bad example and the regex parts that match it.
struct Spelling {
    text: String,
    program: String,
    options: String,
    word: String,
    tail: String,
}

impl Spelling {
    /// `None` when the form cannot carry the bad example's words.
    fn new(form: &Form, rest: &[&str], group: &[Form]) -> Option<Spelling> {
        let (program, word) = *form;
        let flag = rest.iter().position(|word| word.starts_with('-'));
        let named = match word {
            ANY => rest.first().copied().filter(|word| !word.starts_with('-')),
            NONE if rest.is_empty() => None,
            NONE => return None,
            word => Some(word),
        };
        let mut tail = String::new();
        if let Some(at) = flag {
            tail.push_str(&format!(r"(?s:\s.*)?\s{}", regex::escape(rest[at])));
        }
        let program_alone = word == NONE && group.len() > 1;
        tail.push_str(if program_alone { r"\s*$" } else { END });
        Some(Spelling {
            text: join(program, word, rest),
            program: program_regex(program),
            options: match named {
                None if !program_alone => String::new(),
                // `yarn --version` installs nothing, so the bare form takes only options with a value.
                None => {
                    value_options(program).map_or(String::new(), |valued| format!("(?:{valued})*"))
                }
                Some(_) => options(program),
            },
            word: named.map_or(String::new(), regex::escape),
            tail,
        })
    }

    fn regex(&self) -> String {
        format!(
            "{START}{}{}{}{}{}",
            self.program,
            self.options,
            if self.word.is_empty() { "" } else { r"\s+" },
            self.word,
            self.tail
        )
    }
}

/// `pip` and `python` also carry a version: `pip3.12`.
fn program_regex(program: &str) -> String {
    let words: Vec<String> = program
        .split(' ')
        .map(|word| match word {
            "pip" | "pip3" => r"pip[\d.]*".to_owned(),
            "python" | "python3" => r"python[\d.]*".to_owned(),
            word => word.to_owned(),
        })
        .collect();
    words.join(r"\s+")
}

fn either<T: AsRef<str>>(parts: &[T]) -> String {
    match parts {
        [one] => one.as_ref().to_owned(),
        _ => {
            let all: Vec<&str> = parts.iter().map(AsRef::as_ref).collect();
            format!("(?:{})", all.join("|"))
        }
    }
}

/// The first group with a form `bad` starts with, and the words after that form.
fn group_of<'a>(
    groups: &'static [&'static [Form]],
    bad: &[&'a str],
) -> Option<(&'static [Form], Vec<&'a str>)> {
    groups.iter().find_map(|group| {
        let rest = group.iter().find_map(|form| after(form, bad))?;
        Some((*group, rest))
    })
}

fn after<'a>((program, word): &Form, bad: &[&'a str]) -> Option<Vec<&'a str>> {
    let mut wanted: Vec<&str> = program.split(' ').collect();
    match *word {
        ANY => {}
        NONE if bad.len() > wanted.len() => return None,
        NONE => {}
        word => wanted.push(word),
    }
    let given = bad.get(..wanted.len())?;
    let same = given
        .iter()
        .zip(&wanted)
        .enumerate()
        .all(|(index, (given, wanted))| match index {
            0 => given.rsplit('/').next() == Some(*wanted),
            _ => given == wanted,
        });
    same.then(|| bad[wanted.len()..].to_vec())
}

fn join(program: &str, word: &str, rest: &[&str]) -> String {
    let word = (word != ANY && word != NONE).then_some(word);
    std::iter::once(program)
        .chain(word)
        .chain(rest.iter().copied())
        .collect::<Vec<_>>()
        .join(" ")
}

/// `command` behind each thing that commonly stands in front of one.
fn wrapped(command: &str) -> Vec<(&'static str, String)> {
    let mut all = vec![
        ("sudo", format!("sudo {command}")),
        ("env", format!("env {command}")),
        ("cd … &&", format!("cd sub && {command}")),
    ];
    if let Ok(script) = shlex::try_quote(command) {
        all.push(("bash -c", format!("bash -c {script}")));
    }
    let program = command.split_whitespace().next().unwrap_or_default();
    if !program.contains(['/', '=']) {
        all.push(("a path", format!("/usr/bin/{command}")));
    }
    all
}

/// Whether `regex` matches a simple command of `line`, as a steer rule reads it.
pub fn hits(regex: &str, line: &str) -> bool {
    let Ok(regex) = Regex::new(regex) else {
        return false;
    };
    let commands = shell::parse(line).commands;
    commands.iter().any(|command| regex.is_match(command))
}
