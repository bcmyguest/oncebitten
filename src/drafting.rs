//! `oncebitten draft`: one sentence, a bad and a fixed example, and what to
//! look for become a tested rule that waits for a person. The caller is the
//! person or their own agent session, so no model runs here.

use std::path::Path;

use anyhow::{bail, Context, Result};
use ast_grep_core::Language;
use ast_grep_language::SupportLang;
use regex::Regex;

use crate::capture::PROMPT_SOURCE_ENV;
use crate::check;
use crate::config::{self, Inputs};
use crate::engine::astgrep::{self, Scanner};
use crate::evidence;
use crate::lifecycle;
use crate::pattern_advice::{self, Import};
use crate::proof::Replayed;
use crate::proposals::{self, Recorded, State};
use crate::replay::openshell::CORPUS_IN_SANDBOX;
use crate::replay::{host, Verdict};
use crate::rule::{self, Check, Mode, Rule, Trigger};
use crate::signal::{is_relayed, typed_words, SUGGESTION};
use crate::spellings::{self, Drafted, Tried};
use crate::steer::{self, SteerEvent};
use crate::store::Store;
use crate::suggest;
use crate::triage::draft::{after_cd, command_trigger, CommandTrigger, Draft, DraftFile, Engine};

/// Every host's shell tool, as the shipped steer rules name it.
const SHELL_TOOLS: &str = "{bash,shell,run_shell_command}";
/// Host recorded on the evidence of a rule a person asked for.
pub const HOST: &str = "draft";
const EXAMPLE_TOOL: &str = "Bash";
/// One per supported language; the first the language claims names its examples.
const EXTENSIONS: [&str; 5] = ["py", "rs", "js", "ts", "tsx"];
const ID_WORDS: usize = 6;
const MISSES_BAD: &str =
    "the rule does not find the bad example; correct the pattern or the example";
/// A clause that opens like a standing rule. A miss costs nothing: the person can ask for one.
const STATED_RULE: &str = concat!(
    r"(?i)(?:",
    r"(?:^|[.!?;:\n]\s*)(?:please\s+)?(?:never|always|from now on|going forward)\s+(?P<next>\w+)",
    r"|(?:^|[.!?;\n]\s*)(?:no,?\s+)?(?:please\s+)?(?:don['\x{2019}]?t use|do not use|stop using)\s+(?P<named>\S+)",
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
const HINT: &str = "oncebitten: if the user just stated a standing rule for this repository, draft it now, \
without asking first: a draft blocks nothing. `oncebitten draft code` (a code pattern) or `oncebitten \
draft command` (a shell command) takes their sentence, a bad and a fixed example, and tests the rule; \
see `--help`. Show them what it prints and ask whether to turn it on.";

/// What a drafted rule looks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Look {
    /// An ast-grep pattern in files of `language`.
    /// `paths` and `ignores` are globs that say where the rule looks.
    Pattern {
        language: String,
        pattern: String,
        paths: Vec<String>,
        ignores: Vec<String>,
    },
    /// The text of a full ast-grep rule file.
    CheckFile { language: String, text: String },
    /// A shell command the agent runs; without a regex, one is made from the bad example.
    /// `wider` also covers the same tool's other spellings.
    Command { regex: Option<String>, wider: bool },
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
    config::repo_root(&inputs.cwd)?;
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
        let (Some(first), named) = (
            found.name("next").or(found.name("named")),
            found.name("named"),
        ) else {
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
    let also = match request.clean.len() {
        0 => "example",
        _ => "and clean examples",
    };
    format!("tested: blocks your bad example, lets your fixed {also} through")
}

/// What a drafted command rule does with other spellings of its bad example,
/// and the command that drafts the wider rule. Nothing widens by itself.
pub fn tried(rule: &Rule, request: &Request) -> Vec<String> {
    let Check::Steer(steer) = &rule.check else {
        return Vec::new();
    };
    let Trigger::Tool {
        command: Some(regex),
        ..
    } = &steer.trigger
    else {
        return Vec::new();
    };
    report(&spellings::try_on(&drafted(request, regex)), request)
}

fn drafted<'a>(request: &'a Request, regex: &'a str) -> Drafted<'a> {
    let allowed = std::iter::once(&request.fixed).chain(&request.clean);
    Drafted {
        regex,
        written: matches!(&request.look, Look::Command { regex: Some(_), .. }),
        bad: after_cd(request.bad.trim()),
        allowed: allowed.map(String::as_str).collect(),
    }
}

fn report(tried: &Tried, request: &Request) -> Vec<String> {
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
    let missed = tried.missed.iter().chain(&tried.missed_after);
    let mut missed: Vec<String> = missed.map(|text| format!("  {text}")).collect();
    let others = tried.others.iter();
    missed.extend(others.map(|text| format!("  {text}  (another tool: needs a rule of its own)")));
    if !missed.is_empty() {
        lines.push("also tried, NOT blocked:".to_owned());
        lines.extend(missed);
    }
    if !tried.known {
        let words: Vec<&str> = after_cd(&request.bad).split_whitespace().take(2).collect();
        lines.push(format!(
            "not tried: other spellings of `{}`; think of your own and add a --regex",
            words.join(" ")
        ));
    }
    if let Some(command) = tried.wider.as_ref().and_then(|_| wider_command(request)) {
        lines.push(
            "to block the same tool's other spellings too, draft the wider rule in its place:"
                .to_owned(),
        );
        lines.push(format!("  {command}"));
    }
    lines
}

/// `None` when an argument cannot be quoted for a shell.
fn wider_command(request: &Request) -> Option<String> {
    let mut words = vec![
        "oncebitten",
        "draft",
        "command",
        &request.sentence,
        "--bad",
        &request.bad,
        "--fixed",
        &request.fixed,
    ];
    for clean in &request.clean {
        words.extend(["--clean", clean]);
    }
    if let Look::Command {
        regex: Some(regex), ..
    } = &request.look
    {
        words.extend(["--regex", regex]);
    }
    if let Some(id) = &request.id {
        words.extend(["--id", id]);
    }
    if let Some(rule) = &request.replaces {
        words.extend(["--replaces", rule]);
    }
    words.push("--wider");
    shlex::try_join(words).ok()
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
    let repo = config::repo_root(&inputs.cwd).context("not inside a git repository")?;
    let replaces = match &request.replaces {
        Some(name) => Some(lifecycle::replaceable(inputs, name).map_err(proposals::failure_error)?),
        None => None,
    };
    let request = &scoped(&repo, request);
    let mut draft = build(request)?;
    explain_pattern(request, &draft)?;
    if replaces.is_some() && request.id.is_none() {
        let id = free_id(store, inputs, &repo, &draft)?;
        draft = build(&Request {
            id: Some(id),
            ..request.clone()
        })?;
    }
    draft.validate()?;
    test(&draft)?;
    let (name, proposal) = proposal_of(&repo, &draft, &draft.id);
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
        store.remove_waiting_proposal(&proposal)?;
        if let Some(dir) = row.dir.filter(|dir| dir.is_dir()) {
            std::fs::remove_dir_all(&dir)
                .with_context(|| format!("removing the earlier draft {}", dir.display()))?;
        }
    }
    let entry = suggest::Entry {
        host: HOST,
        name: &name,
        summary: draft.description.clone(),
        root_cause: draft.description.clone(),
        draft: &draft,
    };
    // Before the proposal exists, so nobody can accept it without the link.
    store.set_replaces(&proposal, replaces.as_deref())?;
    match suggest::record_entry(store, inputs, &repo, &entry, prove, now)? {
        (proposal, Recorded::Proposed { proven }) => Ok(Queued { proposal, proven }),
        (proposal, other) => bail!("{proposal} was not queued: {other:?}"),
    }
}

/// The name a draft is recorded under, and its proposal id.
fn proposal_of(repo: &Path, draft: &Draft, id: &str) -> (String, String) {
    let name = format!("{id} in {}", proposals::repo_key(repo));
    let engine = suggest::engine_name(draft.engine);
    let proposal = evidence::cluster_id(SUGGESTION, &engine, &name);
    (name, proposal)
}

/// The draft's id, or with `-2`, `-3` and so on when a rule or a decided proposal has it.
fn free_id(store: &Store, inputs: &Inputs, repo: &Path, draft: &Draft) -> Result<String> {
    let loaded = proposals::load_rules(inputs)?;
    let later = (2..).map(|number| format!("{}-{number}", draft.id));
    for id in std::iter::once(draft.id.clone()).chain(later) {
        let free = match store.proposal(&proposal_of(repo, draft, &id).1)? {
            Some(row) => {
                row.state == State::Waiting && row.target.is_none() && row.commit.is_none()
            }
            None => loaded.iter().all(|entry| entry.rule.id != id),
        };
        if free {
            return Ok(id);
        }
    }
    unreachable!("the numbers do not end")
}

/// `--paths lib` means everything under the directory `lib`.
fn scoped(repo: &Path, request: &Request) -> Request {
    let glob = |given: &String| {
        // Elsewhere a backslash escapes a glob character.
        let given = match cfg!(windows) {
            true => astgrep::slashed(given),
            false => given.clone(),
        };
        let given = given.trim_start_matches("./");
        let path = given.trim_end_matches('/');
        match path {
            "" | "." => "**".to_owned(),
            _ if repo.join(path).is_dir() => format!("{path}/**"),
            _ => given.to_owned(),
        }
    };
    let mut request = request.clone();
    if let Look::Pattern { paths, ignores, .. } = &mut request.look {
        *paths = paths.iter().map(glob).collect();
        *ignores = ignores.iter().map(glob).collect();
    }
    request
}

/// Says in plain words why a pattern cannot work, with one that does when a
/// whole statement around it finds the bad example and leaves the others alone.
fn explain_pattern(request: &Request, draft: &Draft) -> Result<()> {
    let Look::Pattern {
        language, pattern, ..
    } = &request.look
    else {
        return Ok(());
    };
    extension(language)?;
    let with = |pattern: &str| {
        let mut other = request.clone();
        other.look = Look::Pattern {
            language: language.clone(),
            pattern: pattern.to_owned(),
            paths: Vec::new(),
            ignores: Vec::new(),
        };
        build(&other)
    };
    let parses =
        |draft: &Draft| Scanner::new(draft.check.as_deref().unwrap_or_default(), "check.yml");
    let whole = parses(&with(pattern)?).is_ok();
    if whole {
        parses(draft).map_err(|why| anyhow::anyhow!("--paths or --ignore: {why}"))?;
        match test(&with(pattern)?) {
            Err(why) if why.to_string() == MISSES_BAD => {}
            _ => return Ok(()),
        }
    }
    let works = |pattern: &String| {
        with(pattern).is_ok_and(|draft| parses(&draft).is_ok() && test(&draft).is_ok())
    };
    if let Some(works) = pattern_advice::completed(language, pattern)
        .into_iter()
        .find(works)
    {
        bail!(
            "`{pattern}` is only part of a statement, and a pattern must be a whole one\n\
             this one finds your bad example and leaves the fixed one alone:\n  --pattern {}",
            shlex::try_quote(&works)?
        );
    }
    if whole {
        return Ok(());
    }
    bail!(
        "`{pattern}` is not one whole piece of {language} code, so it cannot be a pattern\n\
         write the whole statement or expression, with $NAME for one part that varies and \
         $$$NAME for any number of them, such as `f($$$ARGS)`; or pass a full rule file with --check"
    )
}

/// What the person should know about a code pattern: where it looks, the
/// imports it misses, and the linter setting that covers it.
pub fn code_notes(inputs: &Inputs, request: &Request) -> Vec<String> {
    let Some(repo) = config::repo_root(&inputs.cwd) else {
        return Vec::new();
    };
    let request = &scoped(&repo, request);
    let Look::Pattern {
        language,
        pattern,
        paths,
        ignores,
    } = &request.look
    else {
        return Vec::new();
    };
    let import = pattern_advice::imported_name(language, pattern)
        .and_then(|root| import_of(inputs, &repo, request, root));
    let list = |label: &str, globs: &[String]| {
        (!globs.is_empty()).then(|| format!("{label}: {}", globs.join(", ")))
    };
    let misses = pattern_advice::imported_name(language, pattern)
        .and_then(|_| pattern_advice::misses(pattern, import.as_ref()));
    let unused = (!paths.is_empty() && looks_nowhere(inputs, &repo, request) == Some(true))
        .then(|| format!("no tracked {language} file is there now; check the path"));
    [
        list("looks only in", paths),
        list("leaves out", ignores),
        unused,
        misses,
        pattern_advice::linter(language, pattern, import.as_ref()),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// Whether the rule's globs admit no tracked file; `None` when that is unknown.
fn looks_nowhere(inputs: &Inputs, repo: &Path, request: &Request) -> Option<bool> {
    let draft = build(request).ok()?;
    let scanner = Scanner::new(draft.check.as_deref()?, "check.yml").ok()?;
    let files = check::git_names(inputs, repo, &["ls-files", "-z"]).ok()?;
    Some(!files.iter().any(|file| scanner.applies(file)))
}

/// How the examples, or else the repository's Python files, import `root`.
fn import_of(inputs: &Inputs, repo: &Path, request: &Request, root: &str) -> Option<Import> {
    let examples = [&request.bad, &request.fixed];
    let mut examples = examples.into_iter().chain(&request.clean);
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

/// The rule `request` describes, still untested.
pub fn build(request: &Request) -> Result<Draft> {
    let sentence = request.sentence.trim();
    let id = match &request.id {
        Some(id) => id.clone(),
        None => id_from(sentence),
    };
    let (engine, language, check, trigger) = match &request.look {
        Look::Pattern {
            language,
            pattern,
            paths,
            ignores,
        } => (
            Engine::AstGrep,
            Some(language.clone()),
            Some(format!(
                "{}{}",
                check_yaml(&id, language, sentence, pattern)?,
                globs_yaml(paths, ignores)?
            )),
            None,
        ),
        Look::CheckFile { language, text } => (
            Engine::AstGrep,
            Some(language.clone()),
            Some(text.clone()),
            None,
        ),
        Look::Command { regex, wider } => {
            let bad = after_cd(request.bad.trim());
            let mut command = regex.clone().unwrap_or_else(|| command_trigger(bad));
            if *wider {
                let tried = spellings::try_on(&drafted(request, &command));
                match tried.wider {
                    Some(regex) => command = regex,
                    None if tried.known && tried.missed.is_empty() => {}
                    None => bail!("--wider knows no wider form of `{bad}`; write one with --regex"),
                }
            }
            let trigger = CommandTrigger {
                tool: SHELL_TOOLS.to_owned(),
                command,
            };
            (Engine::Steer, None, None, Some(trigger))
        }
    };
    let example = |stem: &str, text: &str| -> Result<DraftFile> {
        let (extension, content) = match &language {
            Some(language) => (extension(language)?, format!("{}\n", text.trim_end())),
            None => ("json", shell_event(text)?),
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
        when_changed: None,
        require_changed: None,
        prompt: None,
        rubric: None,
        files: None,
    })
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
                    draft.trigger.as_ref().map_or("", |t| t.command.as_str())
                ),
            }
        }
        Check::AstGrep { file } => file,
        _ => bail!("only code and command rules can be drafted"),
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
fn check_yaml(id: &str, language: &str, message: &str, pattern: &str) -> Result<String> {
    Ok(format!(
        "id: {id}\nlanguage: {}\nseverity: error\nmessage: {}\nrule:\n  pattern: {}\n",
        serde_json::to_string(language)?,
        serde_json::to_string(message)?,
        serde_json::to_string(pattern)?,
    ))
}

fn shell_event(command: &str) -> Result<String> {
    Ok(serde_json::to_string(&SteerEvent::Tool {
        tool: EXAMPLE_TOOL.to_owned(),
        command: Some(command.trim().to_owned()),
        paths: Vec::new(),
    })?)
}

fn extension(language: &str) -> Result<&'static str> {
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
