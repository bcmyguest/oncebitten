//! Shell command lines as steer rules see them: every simple command of a
//! line, with each wrapper layer peeled off, and the text of commands whose
//! program oncebitten cannot see. Nothing runs, and only [`parse_with`] reads files.

use std::ops::{Deref, DerefMut, Range};
use std::rc::Rc;
use std::sync::Arc;

use crate::ignores::{self, MARKER};
use crate::scripts::{Files, Found};
use crate::workdir::{add, End, Made, Place, Walk};

const MAX_DEPTH: usize = 8;
/// How deep parentheses and substitutions may nest in one text.
const MAX_NEST: usize = 100;
const PLACEHOLDER: &str = "$()";
/// Joins a here-document's delimiter to the index of its body in a word.
const BODY_MARK: char = '\0';
/// Wrap the index of a command substitution's source text in a word.
const SUB_START: char = '\u{1}';
const SUB_END: char = '\u{2}';
pub(crate) const SHELLS: &[&str] = &[
    "ash", "bash", "dash", "hush", "ksh", "ksh93", "loksh", "mksh", "oksh", "pdksh", "posh",
    "rbash", "rksh", "sh", "yash", "zsh",
];
/// Shells with a language of their own: their `-c` script is read as POSIX
/// and also counts as opaque.
const FOREIGN_SHELLS: &[&str] = &["csh", "tcsh", "fish", "nu", "elvish", "xonsh"];
const KEYWORDS: &[&str] = &[
    "!", "{", "}", "if", "then", "elif", "else", "fi", "while", "until", "do", "done", "esac",
];
/// Keywords that start a compound command, whose output one `|` after its end takes.
const OPENERS: &[&str] = &["{", "if", "while", "until", "for", "select", "case"];
const CLOSERS: &[&str] = &["}", "fi", "done", "esac"];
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
const PACKAGE_MANAGERS: &[&str] = &["npm", "pnpm", "yarn"];
const RUN_SCRIPT: &[&str] = &["run", "run-script"];
/// Options that run the script of another package; these take a value.
const PACKAGE_VALUE_OPTIONS: &[&str] = &[
    "-C",
    "-F",
    "--cwd",
    "--dir",
    "--filter",
    "--prefix",
    "--workspace",
];
const PACKAGE_OPTIONS: &[&str] = &["-r", "-w", "-ws", "--recursive", "--workspaces"];
/// Programs that write the files they are given.
const WRITERS: &[&str] = &["patch", "tee", "truncate"];
/// Programs that write their last argument, or a file of the same name in it.
const COPIERS: &[&str] = &["cp", "install", "ln", "mv", "rsync"];
const DOWNLOADERS: &[&str] = &["curl", "wget"];
/// `git` global options that take the next word as their value.
pub(crate) const GIT_VALUE_OPTIONS: &[&str] = &[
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

/// Whether `program` runs the command after it, as `sudo` and `timeout` do.
pub(crate) fn is_launcher(program: &str) -> bool {
    LAUNCHERS.iter().any(|launcher| launcher.name == program)
}

/// What a steer trigger reads in one command line.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Line {
    /// Each simple command of the line itself, once as written and once per wrapper peeled off
    /// (`sudo env X=1 npm i`, `env X=1 npm i`, `npm i`), words re-quoted.
    /// A command with redirections is listed once without them and once
    /// with them at the end (`npm i`, `npm i > log`). A command with a
    /// substitution is listed with `$()` in its place and again with its
    /// source text (`kill '$()'`, `kill $(pgrep x)`); the substitution's
    /// commands are listed on their own.
    pub commands: Vec<String>,
    /// The text after a program that hides what it runs (`ssh`, `docker`,
    /// an interpreter, a program that is an expansion).
    pub opaque: Vec<String>,
    /// Every text above with the directories its command acts on. A `git`
    /// command that runs in another directory than the line starts in is also
    /// here as `git -C <that directory> <subcommand>`.
    pub acts: Vec<Act>,
    /// The folders its `git` commands make.
    pub made: Vec<Made>,
    /// Each `a | b | c`, inside scripts and compound commands too.
    pipelines: Vec<Pipeline>,
    /// How many substitutions the text being read is in.
    captured: usize,
    /// The place in a script that is being read.
    at: Option<Origin>,
}

/// Where a script that the line runs holds a command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Origin {
    pub file: Arc<str>,
    pub line: usize,
}

/// One text of a [`Line`] and the places it acts on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Act {
    pub text: String,
    pub opaque: bool,
    pub places: Vec<Place>,
    /// `None` for a command of the line itself.
    pub origin: Option<Origin>,
    /// Whether this is the `git -C <directory>` form, which `commands` lacks.
    pub moved: bool,
    /// How many substitutions capture the command's output.
    captured: usize,
    /// The command with its here-document bodies, its substitutions' too, when it has any.
    whole: Option<String>,
}

impl Act {
    fn size(&self) -> usize {
        size_of::<Act>()
            + self.text.len()
            + self.whole.as_ref().map_or(0, String::len)
            + self.places.iter().map(Place::size).sum::<usize>()
    }

    /// The command with the here-document bodies `text` leaves out.
    pub fn whole(&self) -> &str {
        self.whole.as_deref().unwrap_or(&self.text)
    }
}

/// Two or more stages joined by `|`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Pipeline {
    /// Each stage's texts in [`Line::acts`]; those with another `captured`
    /// belong to a substitution, whose output does not go down this pipe.
    stages: Vec<Range<usize>>,
    captured: usize,
}

impl Line {
    /// Whether a command that is `from` sends its output down a pipe to one
    /// that is `into`, in the next stage or a later one.
    pub fn piped(&self, from: impl Fn(&Act) -> bool, into: impl Fn(&Act) -> bool) -> bool {
        self.first_piped(from, into).is_some()
    }

    /// The first command that [`Line::piped`] finds.
    pub fn first_piped(
        &self,
        from: impl Fn(&Act) -> bool,
        into: impl Fn(&Act) -> bool,
    ) -> Option<&Act> {
        if self.pipelines.is_empty() {
            return None;
        }
        let from: Vec<bool> = self.acts.iter().map(from).collect();
        let into: Vec<bool> = self.acts.iter().map(into).collect();
        self.pipelines.iter().find_map(|pipeline| {
            let holds = |found: &[bool], stage: &Range<usize>| {
                stage
                    .clone()
                    .find(|&at| found[at] && self.acts[at].captured == pipeline.captured)
            };
            let mut stages = pipeline.stages.iter().enumerate();
            let (first, act) = stages.find_map(|(at, stage)| Some((at, holds(&from, stage)?)))?;
            let last = pipeline
                .stages
                .iter()
                .rposition(|stage| holds(&into, stage).is_some())?;
            (first < last).then(|| &self.acts[act])
        })
    }

    /// The commands before and after each `|`, in every form they are listed.
    pub fn pipes(&self) -> Vec<(Vec<&str>, Vec<&str>)> {
        let texts = |pipeline: &Pipeline, stage: &Range<usize>| -> Vec<&str> {
            self.acts[stage.clone()]
                .iter()
                .filter(|act| !act.opaque && act.captured == pipeline.captured)
                .map(|act| act.text.as_str())
                .collect()
        };
        self.pipelines
            .iter()
            .flat_map(|pipeline| {
                pipeline
                    .stages
                    .windows(2)
                    .map(|pair| (texts(pipeline, &pair[0]), texts(pipeline, &pair[1])))
            })
            .collect()
    }

    fn command(&mut self, text: String) {
        self.act(text.clone(), false);
        if self.at.is_none() {
            push(&mut self.commands, text);
        }
    }

    fn hidden(&mut self, text: String) {
        self.act(text.clone(), true);
        if self.at.is_none() {
            push(&mut self.opaque, text);
        }
    }

    fn act(&mut self, text: String, opaque: bool) {
        self.acts.push(Act {
            text,
            opaque,
            places: Vec::new(),
            origin: self.at.clone(),
            moved: false,
            captured: self.captured,
            whole: None,
        });
    }

    /// Gives the texts from `from` on the command as written in full, if it differs.
    fn wholly(&mut self, from: usize, words: &[String], io: &Io) {
        let whole = io.whole(words);
        for act in &mut self.acts[from..] {
            act.whole.clone_from(&whole);
        }
    }

    /// Gives `places` to the texts from `from` on that have none yet.
    fn place(&mut self, from: usize, places: &[Place]) {
        for act in &mut self.acts[from..] {
            if act.places.is_empty() {
                act.places = places.to_vec();
            }
        }
    }
}

/// A piece of a line in the order the shell runs it.
enum Token {
    /// With where it starts, counted in characters.
    Command(String, End, usize),
    /// A subshell or substitution starts and ends.
    Open(Paren),
    Close(Paren),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Paren {
    Subshell,
    Substitution,
}

/// The pipelines of a script while its tokens are read, one entry per open
/// subshell, substitution or compound command.
struct Pipes(Vec<Group>);

struct Group {
    /// Ended by a `)`, not by a keyword.
    paren: bool,
    stages: Vec<Range<usize>>,
    /// Where the stage being read starts in [`Line::acts`].
    from: usize,
}

impl Pipes {
    fn open(&mut self, paren: bool, out: &Line) {
        self.0.push(Group {
            paren,
            stages: Vec::new(),
            from: out.acts.len(),
        });
    }

    /// Ends the innermost group; its commands are part of the stage around it.
    fn close(&mut self, out: &mut Line) {
        self.end(End::Seq, out);
        self.0.pop();
    }

    fn close_paren(&mut self, out: &mut Line) {
        while self.0.last().is_some_and(|group| !group.paren) {
            self.close(out);
        }
        self.close(out);
    }

    /// Reads the keywords in front of a command.
    fn keywords(&mut self, words: &[String], out: &mut Line) {
        for word in words.iter().map(String::as_str) {
            if CLOSERS.contains(&word) {
                if self.0.last().is_some_and(|group| !group.paren) {
                    self.close(out);
                }
            } else if OPENERS.contains(&word) {
                self.open(false, out);
            }
            if !KEYWORDS.contains(&word) {
                break;
            }
        }
    }

    /// Whether a line break here only continues the pipeline: `a |` and `b`
    /// on the next line.
    fn continues(&self, out: &Line) -> bool {
        self.0
            .last()
            .is_some_and(|group| !group.stages.is_empty() && group.from == out.acts.len())
    }

    fn end(&mut self, end: End, out: &mut Line) {
        let Some(group) = self.0.last_mut() else {
            return;
        };
        let to = out.acts.len();
        group.stages.push(group.from..to);
        group.from = to;
        if end == End::Pipe {
            return;
        }
        let stages = std::mem::take(&mut group.stages);
        if stages.len() > 1 {
            out.pipelines.push(Pipeline {
                stages,
                captured: out.captured,
            });
        }
    }
}

/// Splits `line` into simple commands across `;`, `&&`, `||`, `|`, `&`,
/// newlines, subshells, groups and command substitutions, skipping comments,
/// and peels launchers, shells' `-c` scripts, `eval`, `find -exec` and `git`
/// global options. A here-document body is read only as a shell's script or
/// an interpreter's input.
pub fn parse(line: &str) -> Line {
    let mut out = Out {
        line: Line::default(),
        files: None,
        tangled: false,
        counted: 0,
    };
    parse_into(line, 0, &mut Walk::default(), &mut out);
    out.line
}

/// [`parse`], with the commands of the scripts that `line` runs among `acts`.
pub(crate) fn parse_with(line: &str, files: &mut Files) -> Line {
    let mut out = Out {
        line: Line::default(),
        files: Some(files),
        tangled: false,
        counted: 0,
    };
    parse_into(line, 0, &mut Walk::default(), &mut out);
    out.line
}

/// The line being read and, when it may read scripts, what reads them.
struct Out<'a> {
    line: Line,
    files: Option<&'a mut Files>,
    /// Whether the script file just read nests too deep.
    tangled: bool,
    /// How many of the line's `acts` count towards the memory limit already.
    counted: usize,
}

impl Deref for Out<'_> {
    type Target = Line;

    fn deref(&self) -> &Line {
        &self.line
    }
}

impl DerefMut for Out<'_> {
    fn deref_mut(&mut self) -> &mut Line {
        &mut self.line
    }
}

impl Out<'_> {
    fn spent(&mut self) -> bool {
        let Some(files) = &mut self.files else {
            return false;
        };
        let new = self.line.acts[self.counted..].iter().map(Act::size).sum();
        self.counted = self.line.acts.len();
        files.found(new);
        files.spent()
    }

    /// Counts `text`, which starts a script that was not read, as opaque.
    fn unread(&mut self, text: String) {
        if self.files.is_some() {
            self.hidden(text);
        }
    }

    fn wrote(&mut self, walk: &Walk, words: &[String]) {
        if let Some(files) = &mut self.files {
            for word in words {
                files.wrote(&walk.named(word));
            }
        }
    }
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

/// Lists the commands of `script`, which starts where `walk` is, and returns
/// every place they act on.
fn parse_into(script: &str, depth: usize, walk: &mut Walk, out: &mut Out) -> Vec<Place> {
    parse_file(script, None, depth, walk, out)
}

/// [`parse_into`]; with `file`, each command has its line in that file as origin.
fn parse_file(
    script: &str,
    file: Option<&Arc<str>>,
    depth: usize,
    walk: &mut Walk,
    out: &mut Out,
) -> Vec<Place> {
    let chars: Vec<char> = script.chars().collect();
    let mut tokens = Vec::new();
    let mut bodies = Vec::new();
    let mut subs = Vec::new();
    let mut full_subs = Vec::new();
    let mut comments = Vec::new();
    let mut tangled = false;
    Scanner {
        chars: &chars,
        tokens: &mut tokens,
        bodies: &mut bodies,
        subs: &mut subs,
        full_subs: &mut full_subs,
        skipped: Vec::new(),
        base: 0,
        comments: &mut comments,
        arithmetic: false,
        nest: 0,
        tangled: &mut tangled,
    }
    .scan(0, false);
    if tangled {
        out.tangled = file.is_some();
        if file.is_none() {
            let from = out.acts.len();
            out.hidden(script.to_owned());
            out.place(from, &walk.here());
        }
        return walk.here();
    }
    if let (Some(file), Some(files)) = (file, &mut out.files) {
        if script.contains(MARKER) {
            let spans = byte_ranges(script, &comments);
            files.keep_comments(file, ignores::among(script, spans));
        }
    }
    let subs: Rc<[String]> = subs.into();
    // One list when they are equal, so that comparing them is cheap.
    let full_subs = match full_subs[..] == subs[..] {
        true => subs.clone(),
        false => full_subs.into(),
    };
    let breaks: Vec<usize> = match file {
        Some(_) => (0..chars.len()).filter(|&at| chars[at] == '\n').collect(),
        None => Vec::new(),
    };
    let mut places = Vec::new();
    let mut outer = Vec::new();
    let mut pipes = Pipes(Vec::new());
    pipes.open(true, out);
    for token in tokens {
        if out.at.is_some() && out.spent() {
            break;
        }
        let (segment, end) = match token {
            Token::Open(paren) => {
                out.captured += usize::from(paren == Paren::Substitution);
                pipes.open(true, out);
                let inner = walk.subshell();
                outer.push(std::mem::replace(walk, inner));
                continue;
            }
            Token::Close(paren) => {
                pipes.close_paren(out);
                out.captured -= usize::from(paren == Paren::Substitution);
                if let Some(shell) = outer.pop() {
                    *walk = shell;
                    walk.after_subshell();
                }
                continue;
            }
            Token::Command(segment, end, at) => {
                if let Some(file) = file {
                    out.at = Some(Origin {
                        file: file.clone(),
                        line: breaks.partition_point(|&end| end < at) + 1,
                    });
                }
                (segment, end)
            }
        };
        if segment.trim().is_empty() {
            if end != End::Seq || !pipes.continues(out) {
                pipes.end(end, out);
            }
            if end != End::Seq || !walk.continues() {
                walk.finish(end);
            }
            continue;
        }
        match shlex::split(&segment) {
            Some(words) => {
                let (words, mut io) = split_redirections(words, &bodies);
                io.subs = subs.clone();
                io.full_subs = full_subs.clone();
                let written = io
                    .redirections
                    .iter()
                    .filter(|to| to.operator.contains('>'));
                let written: Vec<String> = written.map(|to| to.target.clone()).collect();
                pipes.keywords(&words, out);
                walk.begin(&words, end);
                add(&mut places, &unwrap(words, &io, depth, walk, out));
                out.wrote(walk, &written);
                let text = segment.trim();
                if text.ends_with('(') && !text.contains('=') {
                    // The scanner ends `name()` at its `)`.
                    walk.define();
                } else if text.starts_with("function ") {
                    walk.lose();
                }
                walk.finish(end);
            }
            None => {
                let text = without_marks(segment.trim());
                let from = out.acts.len();
                out.command(resolve(&text, None));
                out.command(resolve(&text, Some(&subs)));
                walk.lose();
                out.place(from, &walk.here());
                add(&mut places, &walk.here());
            }
        }
        pipes.end(end, out);
    }
    pipes.close_paren(out);
    places
}

struct Scanner<'a> {
    chars: &'a [char],
    tokens: &'a mut Vec<Token>,
    /// Here-document bodies, indexed by the number after [`BODY_MARK`].
    bodies: &'a mut Vec<String>,
    /// Substitutions' source text, indexed by the number after [`SUB_START`].
    subs: &'a mut Vec<String>,
    /// The same with comments and here-document bodies.
    full_subs: &'a mut Vec<String>,
    /// Ranges of `chars` left out of a substitution's source text: comments
    /// and here-document bodies.
    skipped: Vec<(usize, usize)>,
    /// Where `chars` starts in the script.
    base: usize,
    /// The script's comments.
    comments: &'a mut Vec<Range<usize>>,
    /// Whether `<<` is a shift, not a here-document.
    arithmetic: bool,
    nest: usize,
    /// Set when the text nests deeper than `MAX_NEST`; the scan ends then.
    tangled: &'a mut bool,
}

/// A simple command's redirections and the input it reads.
#[derive(Default)]
struct Io {
    /// `> out`, `2>&1`, `<<EOF`, `<<< word`.
    redirections: Vec<Redirection>,
    /// Here-document tails as written: newline, body, delimiter.
    heredocs: Vec<String>,
    /// Here-document bodies and here-string words: the command's input.
    stdin: Vec<String>,
    /// The line's substitutions' source text.
    subs: Rc<[String]>,
    /// The same with comments and here-document bodies.
    full_subs: Rc<[String]>,
}

impl Io {
    /// The command with every here-document body, or `None` when it has none.
    fn whole(&self, words: &[String]) -> Option<String> {
        let subs = (self.full_subs != self.subs).then_some(&self.full_subs[..]);
        if self.heredocs.is_empty() && subs.is_none() {
            return None;
        }
        let subs = subs.or(Some(&self.subs));
        Some(with_redirections(words, self, subs) + &self.heredocs.concat())
    }
}

/// One redirection: the operator as written, with the space after it if any,
/// and its target word.
struct Redirection {
    operator: String,
    target: String,
    /// False for a here-document delimiter, which is kept as written.
    quote: bool,
}

impl Scanner<'_> {
    /// Scans from `at` to the end, or past the `)` that closes a
    /// substitution or subshell when `in_paren`; returns the next index.
    fn scan(&mut self, at: usize, in_paren: bool) -> usize {
        self.nest += 1;
        if self.nest > MAX_NEST {
            *self.tangled = true;
        }
        let end = match *self.tangled {
            true => self.chars.len(),
            false => self.scan_text(at, in_paren),
        };
        self.nest -= 1;
        end
    }

    fn scan_text(&mut self, mut at: usize, in_paren: bool) -> usize {
        let chars = self.chars;
        let mut current = String::new();
        let mut heredocs: Vec<(String, bool, usize)> = Vec::new();
        let mut start = at;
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
                '$' if next == Some('(') => at = self.substitution(at, &mut current),
                '$' if next == Some('{') => {
                    let end = find(chars, at + 2, '}').unwrap_or(chars.len() - 1);
                    current.extend(&chars[at..=end]);
                    at = end + 1;
                }
                '<' | '>' if next == Some('(') && word_start(&current) => {
                    at = self.substitution(at, &mut current);
                }
                '#' if word_start(&current) => {
                    let start = at;
                    while at < chars.len() && chars[at] != '\n' {
                        at += 1;
                    }
                    self.skipped.push((start, at));
                    self.comments.push(self.base + start..self.base + at);
                }
                '(' if current.trim().is_empty() => {
                    current.clear();
                    self.tokens.push(Token::Open(Paren::Subshell));
                    let outer = self.arithmetic;
                    self.arithmetic |= next == Some('(');
                    at = self.scan(at + 1, true);
                    self.arithmetic = outer;
                    self.tokens.push(Token::Close(Paren::Subshell));
                    start = at;
                }
                ')' if in_paren => {
                    self.end(current, End::Seq, start);
                    return at + 1;
                }
                '<' if next == Some('<') && chars.get(at + 2) == Some(&'<') => {
                    current.push_str("<<<");
                    at += 3;
                }
                '<' if next == Some('<') && !self.arithmetic => {
                    at = heredoc(chars, at + 2, &mut current, &mut heredocs, self.bodies);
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
                    let end = match (ch, next) {
                        ('&', Some('&')) => End::And,
                        ('|', Some('|')) => End::Or,
                        ('|', _) => End::Pipe,
                        ('&', _) => End::Background,
                        _ => End::Seq,
                    };
                    self.end(std::mem::take(&mut current), end, start);
                    at += 1;
                    if ch != '\n' && matches!(chars.get(at), Some(';' | '&' | '|')) {
                        at += 1;
                    }
                    if ch == '\n' {
                        let start = at;
                        at = read_heredocs(chars, at, &mut heredocs, self.bodies);
                        if at > start {
                            self.skipped.push((start, at));
                        }
                    }
                    start = at;
                }
                _ => {
                    current.push(ch);
                    at += 1;
                }
            }
        }
        self.end(current, End::Seq, start);
        at
    }

    /// Ends the command read since `start`.
    fn end(&mut self, command: String, end: End, start: usize) {
        let blank = self.chars[start.min(self.chars.len())..]
            .iter()
            .take_while(|ch| ch.is_whitespace());
        let start = self.base + start + blank.count();
        self.tokens.push(Token::Command(command, end, start));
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
                '$' if chars.get(at + 1) == Some(&'(') => at = self.substitution(at, current),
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
        let mut inner = Scanner {
            chars: &body,
            tokens: self.tokens,
            bodies: self.bodies,
            subs: self.subs,
            full_subs: self.full_subs,
            skipped: Vec::new(),
            base: self.base + start + 1,
            comments: self.comments,
            arithmetic: false,
            nest: self.nest,
            tangled: self.tangled,
        };
        inner.tokens.push(Token::Open(Paren::Substitution));
        inner.scan(0, false);
        inner.tokens.push(Token::Close(Paren::Substitution));
        let source = format!("`{}`", inner.source(0, body.len()));
        let full = format!("`{}`", body.iter().collect::<String>());
        self.mark(source, full, current);
        end + 1
    }

    /// Scans the `$(`, `<(` or `>(` substitution at `start`, marks it in
    /// `current` and returns the index past its `)`.
    fn substitution(&mut self, start: usize, current: &mut String) -> usize {
        self.tokens.push(Token::Open(Paren::Substitution));
        let outer = self.arithmetic;
        self.arithmetic = self.chars.get(start + 2) == Some(&'(');
        let end = self.scan(start + 2, true);
        self.arithmetic = outer;
        self.tokens.push(Token::Close(Paren::Substitution));
        let source = self.source(start, end);
        let full = self.chars[start..end.min(self.chars.len())]
            .iter()
            .collect();
        self.mark(source, full, current);
        end
    }

    /// `chars[from..to]` without the skipped ranges inside it.
    fn source(&self, from: usize, to: usize) -> String {
        let to = to.min(self.chars.len());
        let first = self.skipped.partition_point(|&(_, end)| end <= from);
        let mut text = String::new();
        let mut at = from;
        for &(start, end) in &self.skipped[first..] {
            if start >= to {
                break;
            }
            text.extend(&self.chars[at..start.max(at)]);
            at = end.max(at);
        }
        text.extend(&self.chars[at.min(to)..to]);
        text
    }

    fn mark(&mut self, source: String, full: String, current: &mut String) {
        current.push(SUB_START);
        current.push_str(&self.subs.len().to_string());
        current.push(SUB_END);
        self.subs.push(source);
        self.full_subs.push(full);
    }
}

fn find(chars: &[char], from: usize, target: char) -> Option<usize> {
    (from..chars.len()).find(|&at| chars[at] == target)
}

/// `ranges` of characters of `text` as ranges of bytes.
fn byte_ranges(text: &str, ranges: &[Range<usize>]) -> Vec<Range<usize>> {
    let mut offsets: Vec<usize> = text.char_indices().map(|(at, _)| at).collect();
    offsets.push(text.len());
    let range = |range: &Range<usize>| offsets[range.start]..offsets[range.end];
    ranges.iter().map(range).collect()
}

fn word_start(current: &str) -> bool {
    current.chars().next_back().is_none_or(char::is_whitespace)
}

/// Reads a here-document operator's delimiter word after `<<` and marks it
/// with the index of its body, which is read at the next newline.
fn heredoc(
    chars: &[char],
    mut at: usize,
    current: &mut String,
    heredocs: &mut Vec<(String, bool, usize)>,
    bodies: &mut Vec<String>,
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
        current.push(BODY_MARK);
        current.push_str(&bodies.len().to_string());
        current.push(' ');
        heredocs.push((delimiter, strip_tabs, bodies.len()));
        bodies.push(String::new());
    }
    at
}

/// Reads the bodies of the here-documents opened on the line that just ended.
fn read_heredocs(
    chars: &[char],
    mut at: usize,
    heredocs: &mut Vec<(String, bool, usize)>,
    bodies: &mut [String],
) -> usize {
    for (delimiter, strip_tabs, index) in heredocs.drain(..) {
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
            bodies[index].push_str(line);
            bodies[index].push('\n');
        }
    }
    at.min(chars.len())
}

/// `text` with the here-document body marks removed.
fn without_marks(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == BODY_MARK {
            while chars.next_if(char::is_ascii_digit).is_some() {}
        } else {
            out.push(ch);
        }
    }
    out
}

/// `text` with each substitution mark replaced by the substitution's source
/// text from `subs`, or by `$()` without `subs`.
fn resolve(text: &str, subs: Option<&[String]>) -> String {
    let mut out = String::new();
    each_piece(text, |piece| match piece {
        Piece::Text(text) => out.push_str(text),
        Piece::Sub(index) => out.push_str(sub_text(index, subs)),
    });
    out
}

enum Piece<'a> {
    Text(&'a str),
    Sub(usize),
}

fn each_piece<'a>(text: &'a str, mut visit: impl FnMut(Piece<'a>)) {
    let mut rest = text;
    while let Some(start) = rest.find(SUB_START) {
        visit(Piece::Text(&rest[..start]));
        let after = &rest[start + SUB_START.len_utf8()..];
        let end = after.find(SUB_END).unwrap_or(after.len());
        visit(Piece::Sub(after[..end].parse().unwrap_or(usize::MAX)));
        rest = after.get(end + SUB_END.len_utf8()..).unwrap_or("");
    }
    visit(Piece::Text(rest));
}

fn sub_text(index: usize, subs: Option<&[String]>) -> &str {
    subs.and_then(|subs| subs.get(index))
        .map_or(PLACEHOLDER, String::as_str)
}

/// Lists one simple command, words without redirections, and peels its
/// wrappers; `io` holds the redirections, which every peeled form keeps.
/// Returns the places the command acts on, which all its forms share.
fn unwrap(
    mut words: Vec<String>,
    io: &Io,
    depth: usize,
    walk: &mut Walk,
    out: &mut Out,
) -> Vec<Place> {
    while words
        .first()
        .is_some_and(|word| KEYWORDS.contains(&word.as_str()))
    {
        words.remove(0);
    }
    if words.is_empty() {
        return Vec::new();
    }
    let from = out.acts.len();
    let mut places = peel(words, io, depth, walk, out);
    if places.is_empty() {
        places = walk.here();
    }
    out.place(from, &places);
    places
}

/// The work of [`unwrap`]; no places when the command acts where the shell is.
fn peel(
    mut words: Vec<String>,
    io: &Io,
    depth: usize,
    walk: &mut Walk,
    out: &mut Out,
) -> Vec<Place> {
    emit(out, &words, io);
    let assignments = words.iter().take_while(|word| is_assignment(word)).count();
    if assignments == words.len() {
        walk.assign(&words);
        return Vec::new();
    }
    let rest = words.split_off(assignments);
    let assigned = words;
    let mut words = rest;
    if assignments > 0 {
        emit(out, &words, io);
    }
    let typed = words[0].clone();
    let program = basename(&typed).to_owned();
    if program != typed {
        words[0] = program.clone();
        emit(out, &words, io);
    }
    let args = &words[1..];
    let source = |text: &str| resolve(text, Some(&io.subs));
    if program.contains(['$', '`', SUB_START]) || depth >= MAX_DEPTH {
        out.hidden(resolve(&words.join(" "), None));
        return Vec::new();
    }
    let program = program.to_ascii_lowercase();
    let program = program.strip_suffix(".exe").unwrap_or(&program);
    if SHELLS.contains(&program) || FOREIGN_SHELLS.contains(&program) {
        let scripts = match shell_script(args) {
            Some(script) => vec![script],
            None if reads_stdin(args) => io.stdin.clone(),
            None => {
                let Some(file) = shell_file(args) else {
                    return Vec::new();
                };
                let text = resolve(&args.join(" "), None);
                if FOREIGN_SHELLS.contains(&program) {
                    out.unread(text);
                    return Vec::new();
                }
                let run = Run {
                    file,
                    by: By::Shell,
                    text,
                };
                return run_file(&run, &assigned, depth, walk, out);
            }
        };
        let mut places = Vec::new();
        for script in scripts {
            if FOREIGN_SHELLS.contains(&program) {
                out.hidden(resolve(&script, None));
            }
            let mut inner = walk.subshell();
            inner.assign(&assigned);
            let acted = parse_into(&source(&script), depth + 1, &mut inner, out);
            add(&mut places, &acted);
        }
        return places;
    }
    if OPAQUE_PROGRAMS.contains(&program) {
        if !io.heredocs.is_empty() {
            for subs in forms(&words, io) {
                let full = with_redirections(&words, io, subs) + &io.heredocs.concat();
                out.command(full);
            }
        }
        out.hidden(resolve(&args.join(" "), None));
        for input in &io.stdin {
            out.hidden(resolve(input, None));
        }
        return Vec::new();
    }
    let script = |text: &str, walk: &Walk, out: &mut Out| {
        parse_into(&source(text), depth + 1, &mut walk.subshell(), out)
    };
    out.wrote(walk, &written(program, args));
    match program {
        "source" | "." => {
            let Some(file) = args.first() else {
                return Vec::new();
            };
            let run = Run {
                file,
                by: By::Source,
                text: resolve(&args.join(" "), None),
            };
            run_file(&run, &assigned, depth, walk, out)
        }
        _ if PACKAGE_MANAGERS.contains(&program) => run_package(args, depth, walk, out),
        "eval" => {
            let mut inner = walk.subshell();
            let places = parse_into(&source(&args.join(" ")), depth + 1, &mut inner, out);
            walk.adopt(inner);
            places
        }
        "cd" | "pushd" | "popd" => walk.cd(program, args),
        "export" => {
            walk.assign(args);
            Vec::new()
        }
        "su" | "script" => option_value(args, 'c', "--command")
            .map(|text| script(&text, walk, out))
            .unwrap_or_default(),
        "flock" => {
            let rest = skip_options(args, "wE", &["--timeout", "--wait", "--conflict-exit-code"]);
            match rest.get(1).map(String::as_str) {
                Some("-c" | "--command") => rest
                    .get(2)
                    .map(|text| script(text, walk, out))
                    .unwrap_or_default(),
                Some(_) => unwrap(rest[1..].to_vec(), io, depth + 1, &mut walk.subshell(), out),
                None => Vec::new(),
            }
        }
        "watch" => {
            let rest = skip_options(args, "nd", &["--interval"]);
            script(&rest.join(" "), walk, out)
        }
        "find" => find_exec(args, io, depth, walk, out),
        "git" => {
            let rest = git_subcommand(args);
            if rest.len() != args.len() {
                let mut normal = vec!["git".to_owned()];
                normal.extend_from_slice(rest);
                let from = out.acts.len();
                for subs in forms(&normal, io) {
                    out.command(render(&normal, subs));
                }
                out.wholly(from, &normal, io);
            }
            let mut inner = walk.clone();
            inner.assign(&assigned);
            let (places, paths) = inner.git(&args[..args.len() - rest.len()], rest);
            walk.learn(inner);
            out.made.extend(Made::by(&places, rest));
            for path in paths {
                let mut moved = vec!["git".to_owned(), "-C".to_owned(), path];
                moved.extend_from_slice(rest);
                let from = out.acts.len();
                out.act(render(&moved, None), false);
                out.acts[from].moved = true;
                out.wholly(from, &moved, io);
            }
            places
        }
        "command"
            if args
                .first()
                .is_some_and(|arg| arg.starts_with('-') && arg.contains(['v', 'V'])) =>
        {
            Vec::new()
        }
        _ => {
            let Some(launcher) = LAUNCHERS.iter().find(|launcher| launcher.name == program) else {
                if typed == words[0] {
                    return Vec::new();
                }
                let mut line = vec![typed.clone()];
                line.extend_from_slice(args);
                let run = Run {
                    file: &typed,
                    by: By::Path,
                    text: resolve(&line.join(" "), None),
                };
                return run_file(&run, &assigned, depth, walk, out);
            };
            let rest = launched(launcher, args);
            if rest.is_empty() {
                return Vec::new();
            }
            let options = &args[..args.len() - rest.len()];
            // These run a builtin in this shell; every other launcher starts a process.
            if matches!(program, "builtin" | "command" | "time") {
                return unwrap(rest.to_vec(), io, depth + 1, walk, out);
            }
            let mut inner = walk.clone();
            inner.launch(program, options);
            inner.assign(&assigned);
            inner.assign(options);
            let places = unwrap(rest.to_vec(), io, depth + 1, &mut inner, out);
            walk.learn(inner);
            places
        }
    }
}

/// What starts a script file.
#[derive(Clone, Copy, PartialEq, Eq)]
enum By {
    Shell,
    /// `source` and `.`, which run it in this shell.
    Source,
    /// Its own path.
    Path,
}

struct Run<'a> {
    file: &'a str,
    by: By,
    /// What counts as opaque when the file cannot be read.
    text: String,
}

/// Lists the commands of the script file that `run` starts, or its text as
/// opaque. Without a file reader it does nothing.
fn run_file(
    run: &Run,
    assigned: &[String],
    depth: usize,
    walk: &mut Walk,
    out: &mut Out,
) -> Vec<Place> {
    let mut places = Vec::new();
    let mut unread = false;
    let named = walk.named(run.file);
    for place in &named {
        let Some(files) = &mut out.files else {
            return Vec::new();
        };
        let from = (run.by != By::Source).then(|| walk.here());
        let script = match files.script(place, run.by == By::Path, from) {
            Found::Script(script) => script,
            Found::Listed | Found::Program => continue,
            Found::Unreadable => {
                unread = true;
                continue;
            }
        };
        let (at, captured) = (out.at.take(), out.captured);
        let mut inner = walk.subshell();
        inner.assign(assigned);
        let acted = parse_file(&script.text, Some(&script.file), depth + 1, &mut inner, out);
        (out.at, out.captured) = (at, captured);
        if let Some(files) = &mut out.files {
            files.leave();
        }
        add(&mut places, &acted);
        unread |= std::mem::take(&mut out.tangled) || out.spent();
        if run.by == By::Source && named.len() == 1 {
            walk.adopt(inner);
        }
    }
    if unread {
        out.unread(run.text.clone());
    }
    places
}

/// Lists the commands that `npm run <name>` and its kind start.
fn run_package(args: &[String], depth: usize, walk: &mut Walk, out: &mut Out) -> Vec<Place> {
    let Some((name, elsewhere)) = package_script(args) else {
        return Vec::new();
    };
    let mut places = Vec::new();
    let mut unread = elsewhere;
    let dirs = if elsewhere { Vec::new() } else { walk.here() };
    for dir in &dirs {
        let Some(files) = &mut out.files else {
            return Vec::new();
        };
        let Some(package) = files.package(dir, name) else {
            unread = true;
            continue;
        };
        if package.scripts.is_empty() {
            continue;
        }
        let at = out.at.take();
        for (line, script) in &package.scripts {
            out.at = Some(Origin {
                file: package.file.clone(),
                line: *line,
            });
            let mut inner = walk.subshell();
            inner.start_in(package.dir.clone().unwrap_or_else(|| dir.clone()));
            add(&mut places, &parse_into(script, depth + 1, &mut inner, out));
        }
        out.at = at;
        if let Some(files) = &mut out.files {
            files.leave();
        }
        unread |= out.spent();
    }
    if unread {
        out.unread(resolve(&args.join(" "), None));
    }
    places
}

/// The script that `run <name>` starts, and whether an option takes it from another package.
fn package_script(args: &[String]) -> Option<(&str, bool)> {
    let mut elsewhere = false;
    let mut running = false;
    let mut name = None;
    let mut words = args.iter().map(String::as_str);
    while let Some(word) = words.next() {
        if word == "--" {
            break;
        }
        if word.starts_with('-') {
            let option = word.split_once('=').map_or(word, |(option, _)| option);
            let valued = PACKAGE_VALUE_OPTIONS.contains(&option);
            elsewhere |= valued || PACKAGE_OPTIONS.contains(&option);
            if valued && option == word {
                words.next();
            }
        } else if running {
            name = name.or(Some(word));
        } else if RUN_SCRIPT.contains(&word) {
            running = true;
        } else {
            return None;
        }
    }
    Some((name?, elsewhere))
}

/// The files that `program` writes, as far as its name and arguments tell.
fn written(program: &str, args: &[String]) -> Vec<String> {
    let operands = || args.iter().filter(|word| !word.starts_with('-'));
    let name = |word: &String| basename(word.trim_end_matches('/')).to_owned();
    if WRITERS.contains(&program)
        || program == "sed"
            && args
                .iter()
                .any(|word| word.starts_with("-i") || word.starts_with("--in-place"))
    {
        return operands().cloned().collect();
    }
    if COPIERS.contains(&program) {
        let Some(target) = operands().next_back() else {
            return Vec::new();
        };
        let inside = operands().map(|word| format!("{target}/{}", name(word)));
        return inside.chain([target.clone()]).collect();
    }
    if DOWNLOADERS.contains(&program) {
        return operands()
            .flat_map(|word| [word.clone(), name(word)])
            .collect();
    }
    if program == "dd" {
        let target = args.iter().filter_map(|word| word.strip_prefix("of="));
        return target.map(str::to_owned).collect();
    }
    Vec::new()
}

/// Lists `words` without and, when there are any, with the redirections,
/// each with `$()` for a substitution and, when there is one, with its source.
fn emit(out: &mut Out, words: &[String], io: &Io) {
    let from = out.acts.len();
    for subs in forms(words, io) {
        out.command(render(words, subs));
        if !io.redirections.is_empty() {
            out.command(with_redirections(words, io, subs));
        }
    }
    out.wholly(from, words, io);
}

/// `None` for the form with `$()`, then `Some` for the form with each
/// substitution's source when `words` or the redirections hold one.
fn forms<'a>(words: &[String], io: &'a Io) -> Vec<Option<&'a [String]>> {
    let marked = words
        .iter()
        .chain(
            io.redirections
                .iter()
                .map(|redirection| &redirection.target),
        )
        .any(|word| word.contains(SUB_START));
    let mut forms = vec![None];
    if marked {
        forms.push(Some(&io.subs[..]));
    }
    forms
}

fn with_redirections(words: &[String], io: &Io, subs: Option<&[String]>) -> String {
    let mut text = render(words, subs);
    for redirection in &io.redirections {
        text.push(' ');
        text.push_str(&redirection.operator);
        if redirection.quote {
            text.push_str(&render_word(&redirection.target, subs));
        } else {
            text.push_str(&redirection.target);
        }
    }
    text
}

fn push(list: &mut Vec<String>, text: String) {
    if !list.contains(&text) {
        list.push(text);
    }
}

fn render(words: &[String], subs: Option<&[String]>) -> String {
    words
        .iter()
        .map(|word| render_word(word, subs))
        .collect::<Vec<_>>()
        .join(" ")
}

/// `word` re-quoted. With `subs`, each substitution is its source text, and
/// a word that needs quotes around its other text is double-quoted.
fn render_word(word: &str, subs: Option<&[String]>) -> String {
    let Some(subs) = subs.filter(|_| word.contains(SUB_START)) else {
        return quote(&resolve(word, None));
    };
    let mut literal = String::new();
    each_piece(word, |piece| {
        if let Piece::Text(text) = piece {
            literal.push_str(text);
        }
    });
    if literal.is_empty() || quote(&literal) == literal {
        return resolve(word, Some(subs));
    }
    let mut out = String::from('"');
    each_piece(word, |piece| match piece {
        Piece::Text(text) => {
            for ch in text.chars() {
                if "\\\"$`".contains(ch) {
                    out.push('\\');
                }
                out.push(ch);
            }
        }
        Piece::Sub(index) => out.push_str(sub_text(index, Some(subs))),
    });
    out.push('"');
    out
}

fn quote(word: &str) -> String {
    shlex::try_quote(word).map_or_else(|_| word.to_owned(), |quoted| quoted.into_owned())
}

pub(crate) fn basename(program: &str) -> &str {
    program.rsplit(['/', '\\']).next().unwrap_or(program)
}

fn is_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        !name.is_empty()
            && !name.starts_with(|c: char| c.is_ascii_digit())
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

/// Splits `>file`, `2>&1`, `< file`, `<<EOF` and their targets from the
/// words; `bodies` holds the here-document bodies the scanner read.
fn split_redirections(words: Vec<String>, bodies: &[String]) -> (Vec<String>, Io) {
    let mut kept = Vec::new();
    let mut io = Io::default();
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
        let Some(op) = operator else {
            kept.push(word);
            continue;
        };
        let written = &word[..word.len() - rest.len() + op.len()];
        let (target, joined) = if rest.len() == op.len() {
            (words.next().unwrap_or_default(), " ")
        } else {
            (rest[op.len()..].to_owned(), "")
        };
        let target = match target.split_once(BODY_MARK) {
            Some((delimiter, index)) => {
                let body = index
                    .parse::<usize>()
                    .ok()
                    .and_then(|index| bodies.get(index))
                    .cloned()
                    .unwrap_or_default();
                io.heredocs.push(format!("\n{body}{delimiter}"));
                io.stdin.push(body);
                (delimiter.to_owned(), false)
            }
            None => {
                if *op == "<<<" {
                    io.stdin.push(target.clone());
                }
                (target, true)
            }
        };
        io.redirections.push(Redirection {
            operator: format!("{written}{joined}"),
            target: target.0,
            quote: target.1,
        });
    }
    (kept, io)
}

/// Whether a shell without `-c` reads its script from standard input: no
/// script file argument, or `-s`.
fn reads_stdin(args: &[String]) -> bool {
    for word in args {
        if word == "--" || !word.starts_with(['-', '+']) || word.len() < 2 {
            return false;
        }
        if !word.starts_with("--") && word.contains('s') {
            return true;
        }
    }
    true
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

/// The script file that a shell without `-c` runs; `None` for `-n`, which only checks it.
fn shell_file(args: &[String]) -> Option<&str> {
    let mut words = args.iter();
    while let Some(word) = words.next() {
        if word == "--" {
            return words.next().map(String::as_str);
        }
        if word.len() < 2 || !word.starts_with(['-', '+']) {
            return Some(word);
        }
        let long = word.starts_with("--");
        if !long && word.starts_with('-') && word.contains('n') {
            return None;
        }
        if matches!(word.as_str(), "--rcfile" | "--init-file")
            || !long && word.ends_with(['o', 'O'])
        {
            words.next();
        }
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

fn find_exec(args: &[String], io: &Io, depth: usize, walk: &Walk, out: &mut Out) -> Vec<Place> {
    let mut places = Vec::new();
    let mut words = args.iter();
    while let Some(word) = words.next() {
        if matches!(word.as_str(), "-exec" | "-execdir" | "-ok" | "-okdir") {
            let command: Vec<String> = words
                .by_ref()
                .take_while(|word| !matches!(word.as_str(), ";" | "+"))
                .cloned()
                .collect();
            if !command.is_empty() {
                let mut inner = walk.subshell();
                if word.ends_with("dir") {
                    inner.elsewhere();
                }
                add(
                    &mut places,
                    &unwrap(command, io, depth + 1, &mut inner, out),
                );
            }
        }
    }
    places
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
