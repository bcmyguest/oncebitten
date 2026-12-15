//! Shell command lines as steer rules see them: every simple command of a
//! line, with each wrapper layer peeled off, and the text of commands whose
//! program oncebitten cannot see. Pure: nothing runs.

const MAX_DEPTH: usize = 8;
const PLACEHOLDER: &str = "$()";
const SHELLS: &[&str] = &[
    "ash", "bash", "dash", "hush", "ksh", "ksh93", "loksh", "mksh", "oksh", "pdksh", "posh",
    "rbash", "rksh", "sh", "yash", "zsh",
];
/// Shells with a language of their own: their `-c` script is read as POSIX
/// and also counts as opaque.
const FOREIGN_SHELLS: &[&str] = &["csh", "tcsh", "fish", "nu", "elvish", "xonsh"];
const KEYWORDS: &[&str] = &[
    "!", "{", "}", "if", "then", "elif", "else", "fi", "while", "until", "do", "done", "esac",
];
/// Programs that run code oncebitten does not read: remote shells, container
/// runners and interpreters.
const OPAQUE_PROGRAMS: &[&str] = &[
    "ssh",
    "docker",
    "podman",
    "nerdctl",
    "kubectl",
    "oc",
    "python",
    "python2",
    "python3",
    "node",
    "nodejs",
    "deno",
    "bun",
    "perl",
    "ruby",
    "php",
    "lua",
    "osascript",
    "pwsh",
    "powershell",
    "cmd",
];
/// `git` global options that take the next word as their value.
const GIT_VALUE_OPTIONS: &[&str] = &[
    "-C",
    "-c",
    "--git-dir",
    "--work-tree",
    "--namespace",
    "--config-env",
    "--super-prefix",
];
// Option arities follow ratchet-shell's launcher table (MIT, github.com/itsthecsguy/ratchet).
const LAUNCHERS: &[Launcher] = &[
    launcher("builtin", "", &[], 0, false),
    launcher("busybox", "", &[], 0, false),
    launcher("caffeinate", "tw", &[], 0, false),
    launcher("chronic", "", &[], 0, false),
    launcher("chroot", "", &["--userspec", "--groups"], 1, false),
    launcher("command", "", &[], 0, false),
    launcher("doas", "uC", &[], 0, false),
    launcher("env", "uC", &["--unset", "--chdir"], 0, true),
    launcher("exec", "a", &[], 0, false),
    launcher("fakeroot", "lisb", &["--lib", "--faked"], 0, false),
    launcher("ionice", "cn", &["--class", "--classdata"], 0, false),
    launcher("nice", "n", &["--adjustment"], 0, false),
    launcher("nohup", "", &[], 0, false),
    launcher(
        "nsenter",
        "tSG",
        &["--target", "--setuid", "--setgid"],
        0,
        false,
    ),
    launcher("pkexec", "", &["--user"], 0, false),
    launcher("prlimit", "op", &["--output", "--pid"], 0, false),
    launcher(
        "run0",
        "ugD",
        &[
            "--chdir",
            "--description",
            "--group",
            "--machine",
            "--nice",
            "--property",
            "--setenv",
            "--slice",
            "--unit",
            "--user",
        ],
        0,
        false,
    ),
    launcher(
        "runuser",
        "ugGsw",
        &["--user", "--group", "--supp-group", "--shell"],
        0,
        false,
    ),
    launcher(
        "setpriv",
        "",
        &[
            "--ambient-caps",
            "--bounding-set",
            "--egid",
            "--euid",
            "--groups",
            "--inh-caps",
            "--pdeathsig",
            "--regid",
            "--reuid",
            "--rgid",
            "--ruid",
            "--securebits",
            "--selinux-label",
            "--apparmor-profile",
        ],
        0,
        false,
    ),
    launcher("setsid", "", &[], 0, false),
    launcher(
        "stdbuf",
        "ioe",
        &["--input", "--output", "--error"],
        0,
        false,
    ),
    launcher(
        "strace",
        "abeEIoOpPsSuUX",
        &[
            "--output",
            "--trace",
            "--signal",
            "--user",
            "--env",
            "--string-limit",
        ],
        0,
        false,
    ),
    launcher(
        "sudo",
        "ughpCDRrtTU",
        &[
            "--user",
            "--group",
            "--host",
            "--prompt",
            "--chdir",
            "--chroot",
            "--role",
            "--type",
            "--other-user",
            "--close-from",
            "--command-timeout",
        ],
        0,
        true,
    ),
    launcher(
        "systemd-run",
        "HMCupE",
        &[
            "--host",
            "--machine",
            "--unit",
            "--property",
            "--description",
            "--slice",
            "--service-type",
            "--uid",
            "--gid",
            "--nice",
            "--working-directory",
            "--setenv",
            "--on-active",
            "--on-calendar",
        ],
        0,
        false,
    ),
    launcher("taskset", "", &[], 1, false),
    launcher("time", "fo", &["--format", "--output"], 0, false),
    launcher("timeout", "sk", &["--signal", "--kill-after"], 1, false),
    launcher("toybox", "", &[], 0, false),
    launcher("unbuffer", "", &[], 0, false),
    launcher(
        "unshare",
        "SGRw",
        &["--setuid", "--setgid", "--root", "--wd", "--propagation"],
        0,
        false,
    ),
    launcher("wsl", "du", &["--distribution", "--user", "--cd"], 0, false),
    launcher(
        "xargs",
        "IEnPLsda",
        &[
            "--max-args",
            "--max-procs",
            "--max-lines",
            "--max-chars",
            "--delimiter",
            "--arg-file",
            "--eof",
        ],
        0,
        false,
    ),
];

struct Launcher {
    name: &'static str,
    value_short: &'static str,
    value_long: &'static [&'static str],
    positional: usize,
    assigns: bool,
}

const fn launcher(
    name: &'static str,
    value_short: &'static str,
    value_long: &'static [&'static str],
    positional: usize,
    assigns: bool,
) -> Launcher {
    Launcher {
        name,
        value_short,
        value_long,
        positional,
        assigns,
    }
}

/// What a steer trigger reads in one command line.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Line {
    /// Each simple command, once as written and once per wrapper peeled off
    /// (`sudo env X=1 npm i`, `env X=1 npm i`, `npm i`), words re-quoted.
    pub commands: Vec<String>,
    /// The text after a program that hides what it runs (`ssh`, `docker`,
    /// an interpreter, a program that is an expansion).
    pub opaque: Vec<String>,
}

/// Splits `line` into simple commands across `;`, `&&`, `||`, `|`, `&`,
/// newlines, subshells, groups and command substitutions, skipping comments
/// and here-document bodies, and peels launchers, shells' `-c` scripts,
/// `eval`, `find -exec` and `git` global options.
pub fn parse(line: &str) -> Line {
    let mut out = Line::default();
    parse_into(line, 0, &mut out);
    out
}

/// The suffixes of `text` that start a word, so an anchored pattern finds a
/// program anywhere in text oncebitten cannot parse.
pub fn word_starts(text: &str) -> impl Iterator<Item = &str> {
    text.char_indices()
        .filter(move |(at, _)| {
            *at == 0
                || text[..*at]
                    .chars()
                    .next_back()
                    .is_some_and(|before| before.is_whitespace() || "'\"`(;&|=".contains(before))
        })
        .map(move |(at, _)| &text[at..])
}

fn parse_into(script: &str, depth: usize, out: &mut Line) {
    let chars: Vec<char> = script.chars().collect();
    let mut segments = Vec::new();
    Scanner {
        chars: &chars,
        segments: &mut segments,
    }
    .scan(0, false);
    for segment in segments {
        if segment.trim().is_empty() {
            continue;
        }
        match shlex::split(&segment) {
            Some(words) => unwrap(words, depth, out),
            None => push(&mut out.commands, segment.trim().to_owned()),
        }
    }
}

struct Scanner<'a> {
    chars: &'a [char],
    segments: &'a mut Vec<String>,
}

impl Scanner<'_> {
    /// Scans from `at` to the end, or past the `)` that closes a
    /// substitution or subshell when `in_paren`; returns the next index.
    fn scan(&mut self, mut at: usize, in_paren: bool) -> usize {
        let chars = self.chars;
        let mut current = String::new();
        let mut heredocs: Vec<(String, bool)> = Vec::new();
        while at < chars.len() {
            let ch = chars[at];
            let next = chars.get(at + 1).copied();
            match ch {
                '\\' => {
                    current.extend(&chars[at..(at + 2).min(chars.len())]);
                    at += 2;
                }
                '\'' => {
                    let end = find(chars, at + 1, '\'').unwrap_or(chars.len() - 1);
                    current.extend(&chars[at..=end]);
                    at = end + 1;
                }
                '"' => at = self.double_quoted(at, &mut current),
                '`' => at = self.backticks(at, &mut current),
                '$' if next == Some('(') => {
                    at = self.scan(at + 2, true);
                    current.push_str(PLACEHOLDER);
                }
                '$' if next == Some('{') => {
                    let end = find(chars, at + 2, '}').unwrap_or(chars.len() - 1);
                    current.extend(&chars[at..=end]);
                    at = end + 1;
                }
                '<' | '>' if next == Some('(') && word_start(&current) => {
                    at = self.scan(at + 2, true);
                    current.push_str(PLACEHOLDER);
                }
                '#' if word_start(&current) => {
                    while at < chars.len() && chars[at] != '\n' {
                        at += 1;
                    }
                }
                '(' if current.trim().is_empty() => at = self.scan(at + 1, true),
                ')' if in_paren => {
                    self.segments.push(current);
                    return at + 1;
                }
                '<' if next == Some('<') && chars.get(at + 2) != Some(&'<') => {
                    at = heredoc(chars, at + 2, &mut current, &mut heredocs);
                }
                '&' if current.ends_with(['<', '>']) || next == Some('>') => {
                    current.push(ch);
                    at += 1;
                }
                '|' if current.ends_with('>') => {
                    current.push(ch);
                    at += 1;
                }
                ';' | '\n' | '&' | '|' | ')' => {
                    self.segments.push(std::mem::take(&mut current));
                    at += 1;
                    if ch != '\n' && matches!(chars.get(at), Some(';' | '&' | '|')) {
                        at += 1;
                    }
                    if ch == '\n' {
                        at = skip_heredocs(chars, at, &mut heredocs);
                    }
                }
                _ => {
                    current.push(ch);
                    at += 1;
                }
            }
        }
        self.segments.push(current);
        at
    }

    fn double_quoted(&mut self, start: usize, current: &mut String) -> usize {
        let chars = self.chars;
        current.push('"');
        let mut at = start + 1;
        while at < chars.len() {
            match chars[at] {
                '\\' => {
                    current.extend(&chars[at..(at + 2).min(chars.len())]);
                    at += 2;
                }
                '"' => {
                    current.push('"');
                    return at + 1;
                }
                '$' if chars.get(at + 1) == Some(&'(') => {
                    at = self.scan(at + 2, true);
                    current.push_str(PLACEHOLDER);
                }
                '`' => at = self.backticks(at, current),
                ch => {
                    current.push(ch);
                    at += 1;
                }
            }
        }
        at
    }

    fn backticks(&mut self, start: usize, current: &mut String) -> usize {
        let chars = self.chars;
        let mut end = start + 1;
        while end < chars.len() && chars[end] != '`' {
            end += if chars[end] == '\\' { 2 } else { 1 };
        }
        let body: Vec<char> = chars[start + 1..end.min(chars.len())].to_vec();
        Scanner {
            chars: &body,
            segments: self.segments,
        }
        .scan(0, false);
        current.push_str(PLACEHOLDER);
        end + 1
    }
}

fn find(chars: &[char], from: usize, target: char) -> Option<usize> {
    (from..chars.len()).find(|&at| chars[at] == target)
}

fn word_start(current: &str) -> bool {
    current.chars().next_back().is_none_or(char::is_whitespace)
}

/// Reads a here-document operator's delimiter word after `<<`; the body is
/// skipped at the next newline.
fn heredoc(
    chars: &[char],
    mut at: usize,
    current: &mut String,
    heredocs: &mut Vec<(String, bool)>,
) -> usize {
    current.push_str("<<");
    let strip_tabs = chars.get(at) == Some(&'-');
    if strip_tabs {
        at += 1;
    }
    while chars.get(at).is_some_and(|ch| *ch == ' ' || *ch == '\t') {
        at += 1;
    }
    let mut delimiter = String::new();
    while let Some(&ch) = chars.get(at) {
        if ch.is_whitespace() || ";&|<>()".contains(ch) {
            break;
        }
        if !"'\"\\".contains(ch) {
            delimiter.push(ch);
        }
        at += 1;
    }
    current.push_str(&delimiter);
    if !delimiter.is_empty() {
        heredocs.push((delimiter, strip_tabs));
    }
    at
}

fn skip_heredocs(chars: &[char], mut at: usize, heredocs: &mut Vec<(String, bool)>) -> usize {
    for (delimiter, strip_tabs) in heredocs.drain(..) {
        while at < chars.len() {
            let end = find(chars, at, '\n').unwrap_or(chars.len());
            let line: String = chars[at..end].iter().collect();
            at = end + 1;
            let line = if strip_tabs {
                line.trim_start_matches('\t')
            } else {
                line.as_str()
            };
            if line == delimiter {
                break;
            }
        }
    }
    at.min(chars.len())
}

fn unwrap(words: Vec<String>, depth: usize, out: &mut Line) {
    let mut words = strip_redirections(words);
    while words
        .first()
        .is_some_and(|word| KEYWORDS.contains(&word.as_str()))
    {
        words.remove(0);
    }
    if words.is_empty() {
        return;
    }
    push(&mut out.commands, render(&words));
    let assignments = words.iter().take_while(|word| is_assignment(word)).count();
    if assignments == words.len() {
        return;
    }
    let mut words = words.split_off(assignments);
    if assignments > 0 {
        push(&mut out.commands, render(&words));
    }
    let program = basename(&words[0]).to_owned();
    if program != words[0] {
        words[0] = program.clone();
        push(&mut out.commands, render(&words));
    }
    let args = &words[1..];
    if program.contains(['$', '`']) || depth >= MAX_DEPTH {
        push(&mut out.opaque, words.join(" "));
        return;
    }
    let program = program.to_ascii_lowercase();
    let program = program.strip_suffix(".exe").unwrap_or(&program);
    if SHELLS.contains(&program) || FOREIGN_SHELLS.contains(&program) {
        if let Some(script) = shell_script(args) {
            if FOREIGN_SHELLS.contains(&program) {
                push(&mut out.opaque, script.clone());
            }
            parse_into(&script, depth + 1, out);
        }
        return;
    }
    if OPAQUE_PROGRAMS.contains(&program) {
        push(&mut out.opaque, args.join(" "));
        return;
    }
    match program {
        "eval" => parse_into(&args.join(" "), depth + 1, out),
        "su" | "script" => {
            if let Some(script) = option_value(args, 'c', "--command") {
                parse_into(&script, depth + 1, out);
            }
        }
        "flock" => {
            let rest = skip_options(args, "wE", &["--timeout", "--wait", "--conflict-exit-code"]);
            match rest.get(1).map(String::as_str) {
                Some("-c" | "--command") => {
                    if let Some(script) = rest.get(2) {
                        parse_into(script, depth + 1, out);
                    }
                }
                Some(_) => unwrap(rest[1..].to_vec(), depth + 1, out),
                None => {}
            }
        }
        "watch" => {
            let rest = skip_options(args, "nd", &["--interval"]);
            parse_into(&rest.join(" "), depth + 1, out);
        }
        "find" => find_exec(args, depth, out),
        "git" => {
            let rest = git_subcommand(args);
            if rest.len() != args.len() {
                let mut normal = vec!["git".to_owned()];
                normal.extend_from_slice(rest);
                push(&mut out.commands, render(&normal));
            }
        }
        "command"
            if args
                .first()
                .is_some_and(|arg| arg.starts_with('-') && arg.contains(['v', 'V'])) => {}
        _ => {
            if let Some(launcher) = LAUNCHERS.iter().find(|launcher| launcher.name == program) {
                let rest = launched(launcher, args);
                if !rest.is_empty() {
                    unwrap(rest.to_vec(), depth + 1, out);
                }
            }
        }
    }
}

fn push(list: &mut Vec<String>, text: String) {
    if !list.contains(&text) {
        list.push(text);
    }
}

fn render(words: &[String]) -> String {
    words
        .iter()
        .map(|word| {
            shlex::try_quote(word).map_or_else(|_| word.clone(), |quoted| quoted.into_owned())
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn basename(program: &str) -> &str {
    program.rsplit(['/', '\\']).next().unwrap_or(program)
}

fn is_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        !name.is_empty()
            && !name.starts_with(|c: char| c.is_ascii_digit())
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

/// Drops `>file`, `2>&1`, `< file`, `<<EOF` and their targets.
fn strip_redirections(words: Vec<String>) -> Vec<String> {
    let mut kept = Vec::new();
    let mut words = words.into_iter();
    while let Some(word) = words.next() {
        let rest = word.trim_start_matches(|c: char| c.is_ascii_digit());
        let rest = rest
            .strip_prefix('&')
            .filter(|r| r.starts_with('>'))
            .unwrap_or(rest);
        let operator = ["<<<", "<<-", "<<", "<>", "<&", ">&", ">>", ">|", "<", ">"]
            .iter()
            .find(|op| rest.starts_with(**op));
        match operator {
            Some(op) => {
                if rest.len() == op.len() {
                    words.next();
                }
            }
            None => kept.push(word),
        }
    }
    kept
}

/// The script of `sh -c 'script'`, `bash -lc 'script'`, `fish --command=script`.
fn shell_script(args: &[String]) -> Option<String> {
    let mut command = false;
    let mut words = args.iter();
    while let Some(word) = words.next() {
        if word == "--" {
            return command.then(|| words.next().cloned()).flatten();
        }
        if let Some(long) = word.strip_prefix("--") {
            match long.split_once('=') {
                Some(("command", value)) => return Some(value.to_owned()),
                _ if long == "command" => return words.next().cloned(),
                _ if matches!(long, "rcfile" | "init-file") => {
                    words.next();
                }
                _ => {}
            }
            continue;
        }
        if word.len() > 1 && (word.starts_with('-') || word.starts_with('+')) {
            command |= word.contains('c');
            if word.ends_with(['o', 'O']) {
                words.next();
            }
            continue;
        }
        return command.then(|| word.clone());
    }
    None
}

/// The value of `-c value`, `-qc value`, `--command value` or `--command=value`.
fn option_value(args: &[String], short: char, long: &str) -> Option<String> {
    let mut words = args.iter();
    while let Some(word) = words.next() {
        if let Some(value) = word.strip_prefix(&format!("{long}=")) {
            return Some(value.to_owned());
        }
        if word == long
            || (word.starts_with('-') && !word.starts_with("--") && word.ends_with(short))
        {
            return words.next().cloned();
        }
    }
    None
}

/// `args` from the first word that is not an option.
fn skip_options<'a>(args: &'a [String], value_short: &str, value_long: &[&str]) -> &'a [String] {
    let mut at = 0;
    while let Some(word) = args.get(at) {
        if word == "--" {
            return &args[at + 1..];
        }
        if word.len() < 2 || !word.starts_with('-') {
            break;
        }
        at += if takes_value(word, value_short, value_long) {
            2
        } else {
            1
        };
    }
    &args[at.min(args.len())..]
}

fn takes_value(word: &str, value_short: &str, value_long: &[&str]) -> bool {
    if word.starts_with("--") {
        return !word.contains('=') && value_long.contains(&word);
    }
    word.chars()
        .next_back()
        .is_some_and(|last| value_short.contains(last))
}

fn launched<'a>(launcher: &Launcher, args: &'a [String]) -> &'a [String] {
    let mut at = 0;
    while let Some(word) = args.get(at) {
        if word == "--" {
            at += 1;
            break;
        }
        if launcher.assigns && is_assignment(word) {
            at += 1;
            continue;
        }
        if word == "-" && launcher.name == "env" {
            at += 1;
            continue;
        }
        if word.len() < 2 || !word.starts_with('-') {
            break;
        }
        at += if takes_value(word, launcher.value_short, launcher.value_long) {
            2
        } else {
            1
        };
    }
    &args[(at + launcher.positional).min(args.len())..]
}

fn find_exec(args: &[String], depth: usize, out: &mut Line) {
    let mut words = args.iter();
    while let Some(word) = words.next() {
        if matches!(word.as_str(), "-exec" | "-execdir" | "-ok" | "-okdir") {
            let command: Vec<String> = words
                .by_ref()
                .take_while(|word| !matches!(word.as_str(), ";" | "+"))
                .cloned()
                .collect();
            if !command.is_empty() {
                unwrap(command, depth + 1, out);
            }
        }
    }
}

fn git_subcommand(args: &[String]) -> &[String] {
    let mut at = 0;
    while let Some(word) = args.get(at) {
        if !word.starts_with('-') {
            break;
        }
        at += if GIT_VALUE_OPTIONS.contains(&word.as_str()) {
            2
        } else {
            1
        };
    }
    &args[at.min(args.len())..]
}
