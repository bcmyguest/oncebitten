//! `oncebitten draft`: one sentence, a bad and a fixed example, and what to
//! look for become a tested rule that waits for a person. The caller is the
//! person or their own agent session, so no model runs here.

use std::collections::BTreeSet;
use std::path::Path;

use anyhow::{bail, Context, Result};
use ast_grep_core::Language;
use ast_grep_language::SupportLang;
use regex::Regex;

use crate::capture::PROMPT_SOURCE_ENV;
use crate::check;
use crate::config::{self, Inputs};
use crate::engine::{astgrep, Outcome};
use crate::evidence;
use crate::proof::Replayed;
use crate::proposals::{self, Recorded, State};
use crate::replay::Verdict;
use crate::rule::{self, Check, Mode, Rule};
use crate::signal::{is_relayed, typed_words, SUGGESTION};
use crate::steer::{self, SteerEvent};
use crate::store::Store;
use crate::suggest;
use crate::triage::draft::{command_trigger, CommandTrigger, Draft, DraftFile, Engine};

/// Every host's shell tool, as the shipped steer rules name it.
const SHELL_TOOLS: &str = "{bash,shell,run_shell_command}";
const EXAMPLE_TOOL: &str = "Bash";
/// One per supported language; the first the language claims names its examples.
const EXTENSIONS: [&str; 5] = ["py", "rs", "js", "ts", "tsx"];
const ID_WORDS: usize = 6;
const TRACKED: [&str; 2] = ["ls-files", "-z"];
/// Bounds the search for a clean file in a large repository.
const MAX_CANDIDATES: usize = 2000;
const MAX_TRIES: usize = 50;
const MAX_CLEAN_BYTES: u64 = 16 * 1024;
/// A clause that opens like a standing rule. A miss costs nothing: the person can ask for one.
const STATED_RULE: &str =
    r"(?i)(?:^|[.!?;:\n]\s*)(?:please\s+)?(?:never|always|from now on|going forward)\b";
const HINT: &str = "oncebitten: if the user just stated a standing rule for this repository, draft it now, \
without asking first: a draft blocks nothing. `oncebitten draft code` (a code pattern) or `oncebitten \
draft command` (a shell command) takes their sentence, a bad and a fixed example, and tests the rule; \
see `--help`. Show them what it prints and ask whether to turn it on.";

/// What a drafted rule looks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Look {
    /// An ast-grep pattern in files of `language`.
    Pattern { language: String, pattern: String },
    /// The text of a full ast-grep rule file.
    CheckFile { language: String, text: String },
    /// A shell command the agent runs; without a regex, one is made from the bad example.
    Command { regex: Option<String> },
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
    let stated = Regex::new(STATED_RULE).expect("the pattern is a constant");
    if inputs.vars.contains_key(PROMPT_SOURCE_ENV) || !stated.is_match(&typed_words(prompt)) {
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
    let mut draft = build(request)?;
    draft.validate()?;
    test(&draft)?;
    if draft.engine == Engine::AstGrep && draft.corpus.is_none() {
        draft.corpus = Some(vec![own_clean_file(inputs, &repo, &draft)?]);
    }
    let name = format!("{} in {}", draft.id, proposals::repo_key(&repo));
    let engine = suggest::engine_name(draft.engine);
    let proposal = evidence::cluster_id(SUGGESTION, &engine, &name);
    if let Some(row) = store.proposal(&proposal)? {
        if row.state != State::Waiting {
            bail!(
                "`{}` is already {} as {proposal}; name this one with --id",
                draft.id,
                row.state.as_str()
            );
        }
        store.remove_waiting_proposal(&proposal)?;
        if let Some(dir) = row.dir.filter(|dir| dir.is_dir()) {
            std::fs::remove_dir_all(&dir)
                .with_context(|| format!("removing the earlier draft {}", dir.display()))?;
        }
    }
    let entry = suggest::Entry {
        name: &name,
        summary: draft.description.clone(),
        root_cause: draft.description.clone(),
        draft: &draft,
    };
    match suggest::record_entry(store, inputs, &repo, &entry, prove, now)? {
        (proposal, Recorded::Proposed { proven }) => Ok(Queued { proposal, proven }),
        (proposal, other) => bail!("{proposal} was not queued: {other:?}"),
    }
}

/// A tracked file of this repository that the rule leaves alone, the one that
/// shares the most words with the bad example. A code proof needs one.
fn own_clean_file(inputs: &Inputs, repo: &Path, draft: &Draft) -> Result<DraftFile> {
    let scratch = tempfile::tempdir().context("cannot create a scratch directory")?;
    let dir = draft.write(scratch.path())?;
    let Check::AstGrep { file: check } = rule::load_rule(&dir)?.check else {
        bail!("only a code rule takes a file of this repository");
    };
    let extension = Path::new(&draft.bad.name).extension();
    let wanted = words(&draft.bad.content);
    let mut found: Vec<(usize, String, String)> = check::git_names(inputs, repo, &TRACKED)?
        .into_iter()
        .filter(|path| Path::new(path).extension() == extension)
        .take(MAX_CANDIDATES)
        .filter_map(|path| {
            let file = repo.join(&path);
            let small = file.metadata().ok()?.len() <= MAX_CLEAN_BYTES;
            let text = small.then(|| std::fs::read_to_string(&file).ok())??;
            let shared = words(&text).intersection(&wanted).count();
            (shared > 0).then_some((shared, path, text))
        })
        .collect();
    found.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    for (_, path, text) in found.into_iter().take(MAX_TRIES) {
        if hits(&check, repo, &path)?.is_empty() {
            let name = Path::new(&path).file_name().and_then(|name| name.to_str());
            return Ok(DraftFile {
                name: name.unwrap_or_default().to_owned(),
                content: text,
            });
        }
    }
    bail!("no file here can show what the rule must leave alone; add --clean with similar code that is fine")
}

fn words(text: &str) -> BTreeSet<&str> {
    text.split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|word| !word.is_empty())
        .collect()
}

/// The rule `request` describes, still untested.
pub fn build(request: &Request) -> Result<Draft> {
    let sentence = request.sentence.trim();
    let id = match &request.id {
        Some(id) => id.clone(),
        None => id_from(sentence),
    };
    let (engine, language, check, trigger) = match &request.look {
        Look::Pattern { language, pattern } => (
            Engine::AstGrep,
            Some(language.clone()),
            Some(check_yaml(&id, language, sentence, pattern)?),
            None,
        ),
        Look::CheckFile { language, text } => (
            Engine::AstGrep,
            Some(language.clone()),
            Some(text.clone()),
            None,
        ),
        Look::Command { regex } => {
            let command = regex
                .clone()
                .unwrap_or_else(|| command_trigger(&request.bad));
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
    let clean: Vec<DraftFile> = request
        .clean
        .iter()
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
    if hits(file, &dir, &format!("fixtures/{}", draft.bad.name))?.is_empty() {
        bail!("the rule does not find the bad example; correct the pattern or the example");
    }
    let clean = draft
        .corpus
        .iter()
        .flatten()
        .map(|file| format!("corpus/{}", file.name));
    for path in std::iter::once(format!("fixtures/{}", draft.fixed.name)).chain(clean) {
        if let Some(line) = hits(file, &dir, &path)?.first() {
            bail!("the rule also finds {path}, which must stay clean: line {line}");
        }
    }
    Ok(())
}

fn hits(check: &Path, dir: &Path, path: &str) -> Result<Vec<usize>> {
    match astgrep::run_in(check, dir, &[path.to_owned()]) {
        Outcome::Clean => Ok(Vec::new()),
        Outcome::Fired(findings) => Ok(findings
            .iter()
            .map(|finding| finding.line.unwrap_or(0))
            .collect()),
        Outcome::CouldNotRun(why) => bail!("could not test {path}: {why}"),
    }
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
