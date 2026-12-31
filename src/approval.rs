//! Who may turn a rule on or off: a person, never the agent on its own. A
//! person does it in their own terminal, or answers the host's permission
//! prompt that the steer hook raises when an agent runs `proposals accept`,
//! `rules promote`, `rules retire`, `rules rollback`, `exception add`,
//! `proposals linter` or a `baseline update` that lets more through.
//! The hook puts a one-use secret into the very command it asks about, so a
//! "no" releases nothing and no other process can use the question.

use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context, Result};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::baseline::{self, Baseline};
use crate::checker;
use crate::config::{self, Inputs, Platform};
use crate::drafting;
use crate::engine::astgrep::Scanner;
use crate::exceptions::{self, Exception};
use crate::gate;
use crate::hits;
use crate::hooks;
use crate::host::{Host, SteerInput};
use crate::lifecycle;
use crate::linter_setting::{self, Edit, Plan};
use crate::pipes::ANYTHING;
use crate::proof;
use crate::proposals::{self, Kind, ProposalRow, State};
use crate::registry::{Layer, Resolved};
use crate::replay::{host, CheckKind};
use crate::rule::{self, fixture, Check, Effect, Rule, Status, Trigger};
use crate::rules;
use crate::shell;
use crate::steer::{self, Decision, Matcher, SteerEvent};
use crate::store::{self, Store};

/// Set in the environment of commands an agent runs.
const AGENT_VARS: [&str; 3] = ["CLAUDECODE", "AI_AGENT", "CURSOR_AGENT"];
/// Claude Code permission modes in which a hook's `ask` reaches a person.
const ASKING_MODES: [&str; 4] = ["default", "plan", "acceptEdits", "auto"];
/// It prompts for a hook's `ask` too, but only a change that makes a rule stricter is asked about here.
const BYPASS_MODE: &str = "bypassPermissions";
/// Claude Code sets it to `1` where a person can answer a prompt and to `0` under `-p`.
const ATTENDED_VAR: &str = "CLAUDE_CODE_SESSION_ATTENDED";
/// How Claude Code was started; `sdk-cli` under `-p`.
const ENTRYPOINT_VAR: &str = "CLAUDE_CODE_ENTRYPOINT";
const UNATTENDED_ENTRYPOINT: &str = "sdk";
/// Carries the secret to the approved command.
const APPROVAL_VAR: &str = "ONCEBITTEN_APPROVAL";
/// The one tool whose command the hook can rewrite in a shell syntax it knows.
const ASKING_TOOL: &str = "Bash";
const GRANTS_DIR: &str = "approvals";
/// How long a person may take to answer the prompt.
const GRANT_TTL_MS: i64 = 60 * 60 * 1000;
const EVERYWHERE_HINT: &str = "; to have it everywhere, draft it again with --everywhere";
const EVERYWHERE_LINE: &str = "applies: everywhere, in every directory you work in";
const PREVIEW_LINES: usize = 6;
/// A check is shown longer than an example, since two of them are compared.
const CHECK_LINES: usize = 20;
/// Characters that show nothing or reorder a line, next to the control characters.
const HIDDEN: [std::ops::RangeInclusive<char>; 7] = [
    '\u{00AD}'..='\u{00AD}',
    '\u{061C}'..='\u{061C}',
    '\u{200B}'..='\u{200F}',
    '\u{2028}'..='\u{202E}',
    '\u{2060}'..='\u{2069}',
    '\u{FEFF}'..='\u{FEFF}',
    '\u{E0000}'..='\u{E007F}',
];
const ACCEPT_PATTERN: &str =
    r"(?:^|[\s/\\])oncebitten(?:\.exe)?['\x22]?\s+proposals\s+accept(\s.*)?$";
const CHANGE_PATTERN: &str = r"(?s)(?:^|[\s/\\])oncebitten(?:\.exe)?['\x22]?\s+(rules\s+promote|rules\s+retire|rules\s+rollback|exception\s+add|baseline\s+update|proposals\s+linter)(\s.*)?$";
/// One accept or promote and nothing else: a yes to it covers no other command.
const ALONE_PATTERN: &str = r"^(?:'(?:[^']*[/\\])?oncebitten(?:\.exe)?'|(?:[\w./:~+@-]*/)?oncebitten(?:\.exe)?)[ \t]+(?:proposals[ \t]+accept(?:[ \t]+--(?:deny|remind))?[ \t]+\w[\w-]*(?:[ \t]+--(?:deny|remind))?|rules[ \t]+promote[ \t]+\w[\w./-]*)$";
const REASON_FLAG: &str = "--reason";
const PATHS_FLAG: &str = "--paths";
const EXPIRES_FLAG: &str = "--expires";
const HELP_FLAGS: [&str; 2] = ["--help", "-h"];
/// Files named in the question about a baseline.
const BASELINE_FILES: usize = 20;

/// The effect a person asks for as they accept a rule.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Wish {
    /// What the rule file says.
    #[default]
    AsDrafted,
    /// `--deny`
    Block,
    /// `--remind`
    Remind,
}

impl Wish {
    /// Its flag of `proposals accept`, with a space before it.
    pub fn flag(self) -> &'static str {
        match self {
            Wish::AsDrafted => "",
            Wish::Block => " --deny",
            Wish::Remind => " --remind",
        }
    }
}

/// What the hook showed the person: this rule, in these bytes, with the effect
/// they were told. Only the hash of the secret is stored.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Grant {
    dir_sha256: String,
    wish: Wish,
    ts: i64,
    secret_sha256: String,
    /// What the question said about the rule that a yes turns off or excepts.
    #[serde(default)]
    replaces: Option<String>,
}

/// A change to a rule that is on, or to what it lets through, for a person to judge.
#[derive(Debug)]
pub struct Change {
    /// What a yes to it is recorded under.
    key: String,
    /// The rule's directory, of a change to one rule; a yes covers these bytes only.
    dir: Option<PathBuf>,
    /// The question, with what the person needs to answer it.
    pub shown: String,
    refusal: String,
    /// Its own command, of a change that only makes a rule stricter.
    stricter: Option<String>,
}

/// The two commands that turn an active rule off; `retire` with the reason given.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Off<'a> {
    Retire(Option<&'a str>),
    Rollback,
}

impl Off<'_> {
    fn verb(self) -> &'static str {
        match self {
            Off::Retire(_) => "retire",
            Off::Rollback => "rollback",
        }
    }

    fn command(self, id: &str) -> Result<String> {
        let reason = match self {
            Off::Retire(Some(reason)) => {
                let quoted = shlex::try_quote(reason).context("quoting the reason")?;
                format!(" {REASON_FLAG} {quoted}")
            }
            Off::Retire(None) => format!(" {REASON_FLAG} \"<why>\""),
            Off::Rollback => String::new(),
        };
        let name = hooks::command_name();
        Ok(format!("{name} rules {} {id}{reason}", self.verb()))
    }
}

/// Adds to `decision` what an agent's `proposals accept` needs: a question to
/// the person where the host can ask one, else a refusal that names the command
/// for the person's own terminal. A [`Change`] needs the same.
/// Any other command adds nothing. With a
/// question it returns the tool input to run on a yes, which carries the secret.
pub fn review(
    host: Host,
    input: &SteerInput,
    inputs: &Inputs,
    now: i64,
    decision: &mut Decision,
) -> Result<Option<Value>> {
    let SteerEvent::Tool {
        tool,
        command: Some(command),
        ..
    } = &input.event
    else {
        return Ok(None);
    };
    let path = store::events_db_path_for(&inputs.vars, Platform::current())?;
    let wanted = match path.is_file() {
        true => accepts(command),
        false => Vec::new(),
    };
    let changes = changes(command, inputs)?;
    if wanted.is_empty() && changes.is_empty() {
        return Ok(None);
    }
    let store = Store::open(&path)?;
    let asked_in = |stricter: bool| {
        host == Host::Claude
            && tool == ASKING_TOOL
            && person_answers(input.mode.as_deref(), inputs, stricter)
    };
    let alone = Regex::new(ALONE_PATTERN)
        .expect("the pattern is a constant")
        .is_match(command.trim());
    let secret = store.random_hex()?;
    let mut asked = false;
    for (id, wish) in wanted {
        let Some(row) = store.proposal(&id)? else {
            continue;
        };
        if row.kind != Kind::Proposal || row.state != State::Waiting {
            continue;
        }
        if !asked_in(store.replaces(&row.cluster)?.is_none()) {
            decision.deny.push(refusal(&id, wish));
            continue;
        }
        if !alone {
            let name = hooks::command_name();
            let flag = wish.flag();
            let accept = format!("{name} proposals accept {id}{flag}");
            decision.deny.push(run_alone(&accept));
            continue;
        }
        let Some(dir) = row.dir.as_deref() else {
            continue;
        };
        // Before the text is read, so that a later edit fails the yes.
        let contents = proof::dir_hash(dir)?;
        let replaces = replaced(&store, inputs, &row, wish)?;
        let shown = preview(inputs, &row, wish, replaces.as_deref())?;
        let grant = Grant {
            dir_sha256: contents.clone(),
            wish,
            ts: now,
            secret_sha256: proof::text_sha256(&secret),
            replaces,
        };
        write_grant(&path, &id, &grant)?;
        asked = true;
        // Claude Code cuts a question after about 11 lines, so the hash comes first.
        decision.ask.push(format!(
            "Turn this rule on? All of it: {} proposals show {id}\n{}\n{}",
            hooks::command_name(),
            contents_line(&contents),
            shown.replace(EVERYWHERE_HINT, "")
        ));
    }
    for change in changes {
        if !asked_in(change.stricter.is_some()) {
            decision.deny.push(change.refusal);
            continue;
        }
        if let Some(own) = change.stricter.as_ref().filter(|_| !alone) {
            decision.deny.push(run_alone(own));
            continue;
        }
        let grant = Grant {
            dir_sha256: bytes_of(change.dir.as_deref())?,
            wish: Wish::AsDrafted,
            ts: now,
            secret_sha256: proof::text_sha256(&secret),
            replaces: Some(change.shown.clone()),
        };
        write_grant(&path, &change.key, &grant)?;
        asked = true;
        decision.ask.push(change.shown);
    }
    if !asked {
        return Ok(None);
    }
    let mut approved = input.input.clone();
    approved["command"] = json!(format!("export {APPROVAL_VAR}={secret}; {command}"));
    Ok(Some(approved))
}

/// Whether a person is sure to see the prompt that a hook's `ask` raises.
fn person_answers(mode: Option<&str>, inputs: &Inputs, stricter: bool) -> bool {
    let var = |name: &str| inputs.vars.get(name).map(String::as_str);
    let attended = var(ATTENDED_VAR);
    if attended == Some("0")
        || var(ENTRYPOINT_VAR).is_some_and(|how| how.starts_with(UNATTENDED_ENTRYPOINT))
    {
        return false;
    }
    match mode {
        Some(BYPASS_MODE) => stricter && attended == Some("1"),
        Some(mode) => ASKING_MODES.contains(&mode),
        None => false,
    }
}

fn run_alone(command: &str) -> String {
    format!(
        "The user approves one rule at a time, so this command may hold nothing else: no `cd`, \
         pipe, redirect, wrapper or other option. Run it alone and the user is asked: {command}"
    )
}

/// The hash a yes covers, as the question and `proposals show` print it.
pub fn contents_line(sha256: &str) -> String {
    format!("contents: sha256 {sha256}")
}

/// Fails unless a person stands behind this `accept`: they typed it in a
/// terminal no agent runs, or the hook asked them about these exact files.
pub fn require(
    inputs: &Inputs,
    row: &ProposalRow,
    wish: Wish,
    replaces: Option<&str>,
    terminal: bool,
    now: i64,
) -> Result<()> {
    let Some(why) = no_person(inputs, terminal) else {
        return Ok(());
    };
    if let Some(dir) = row.dir.as_deref() {
        if granted(inputs, &row.cluster, Some(dir), wish, replaces, now)? {
            return Ok(());
        }
    }
    bail!("{why}. {}", refusal(&row.cluster, wish))
}

/// [`require`] for a [`Change`].
pub fn require_change(inputs: &Inputs, change: &Change, terminal: bool, now: i64) -> Result<()> {
    let Some(why) = no_person(inputs, terminal) else {
        return Ok(());
    };
    let shown = Some(change.shown.as_str());
    if granted(
        inputs,
        &change.key,
        change.dir.as_deref(),
        Wish::AsDrafted,
        shown,
        now,
    )? {
        return Ok(());
    }
    bail!("{why}. {}", change.refusal)
}

/// Uses up the yes recorded under `key`; false when there is none for these exact files.
fn granted(
    inputs: &Inputs,
    key: &str,
    dir: Option<&Path>,
    wish: Wish,
    replaces: Option<&str>,
    now: i64,
) -> Result<bool> {
    let Some(secret) = inputs.vars.get(APPROVAL_VAR) else {
        return Ok(false);
    };
    let path = store::events_db_path_for(&inputs.vars, Platform::current())?;
    let Some(grant) =
        read_grant(&path, key)?.filter(|grant| grant.secret_sha256 == proof::text_sha256(secret))
    else {
        return Ok(false);
    };
    let file = grant_path(&path, key);
    std::fs::remove_file(&file).with_context(|| format!("removing {}", file.display()))?;
    let fresh = (0..=GRANT_TTL_MS).contains(&(now - grant.ts));
    let same = grant.wish == wish && grant.replaces.as_deref() == replaces;
    Ok(fresh && same && grant.dir_sha256 == bytes_of(dir)?)
}

fn bytes_of(dir: Option<&Path>) -> Result<String> {
    dir.map_or(Ok(String::new()), proof::dir_hash)
}

impl Change {
    /// Making the active `rule`, which warns or reminds, block; `id` as the command names it.
    pub fn promote(rule: &Resolved, id: &str) -> Result<Change> {
        let dir = dir_of(&rule.rule)?;
        let contents = contents_line(&proof::dir_hash(dir)?);
        let mut lines = vec![
            "Make this rule block?".to_owned(),
            contents,
            format!("{}: {}", rule.id, one_line(&rule.rule.description)),
            format!("it now {}", effect_text(&rule.rule, Wish::AsDrafted)),
            format!("on your yes it {}", effect_text(&rule.rule, Wish::Block)),
            match rule.layer {
                Layer::Everywhere => EVERYWHERE_LINE.to_owned(),
                _ => format!("applies: with the rules in {}", canonical(dir)?.display()),
            },
            looks_for(&rule.rule)?,
        ];
        if let Ok(bad) = example(dir, "bad") {
            lines.push(format!("bad:\n{bad}"));
        }
        Ok(Change {
            key: format!("promote {}", canonical(dir)?.display()),
            dir: Some(dir.to_owned()),
            shown: visible(&lines.join("\n")),
            refusal: promote_refusal(id),
            stricter: Some(format!("{} rules promote {id}", hooks::command_name())),
        })
    }

    /// Turning the active `rule` off; shows what it stops today.
    pub fn off(off: Off<'_>, rule: &Resolved) -> Result<Change> {
        let mut lines = vec![
            format!("Turn this rule off ({})?", off.verb()),
            format!("{}: {}", rule.id, one_line(&rule.rule.description)),
            match rule.layer {
                Layer::Everywhere => {
                    format!(
                        "it now {}, everywhere",
                        effect_text(&rule.rule, Wish::AsDrafted)
                    )
                }
                _ => format!("it now {}", effect_text(&rule.rule, Wish::AsDrafted)),
            },
            looks_for(&rule.rule)?,
        ];
        lines.extend(no_longer_caught(&rule.rule)?);
        let dir = dir_of(&rule.rule)?;
        Ok(Change {
            key: format!("{} {}", off.verb(), canonical(dir)?.display()),
            dir: Some(dir.to_owned()),
            shown: visible(&lines.join("\n")),
            refusal: format!(
                "Only a person can turn a rule off. Tell the user why it should go and ask them \
                 to run this in their own terminal: {}",
                visible(&off.command(&rule.id)?)
            ),
            stricter: None,
        })
    }

    /// Writing a rule's setting into the configuration of the project's linter.
    pub fn configure(edit: &Edit, id: &str) -> Result<Change> {
        Ok(Change {
            key: format!("linter {}", canonical(&edit.dir)?.display()),
            dir: Some(edit.dir.clone()),
            shown: visible(&edit.shown()),
            refusal: format!(
                "Only a person can change the linter's configuration this way. Show the user the \
                 setting and ask them to run this in their own terminal: {} proposals linter {id}",
                hooks::command_name()
            ),
            stricter: None,
        })
    }

    /// Letting the findings of `rule` through in `repo` where `exception` says.
    pub fn exempt(repo: &Path, rule: &Resolved, exception: &Exception) -> Result<Change> {
        // The yes covers the shown text, so hook and command must spell the path alike.
        let repo = canonical(repo)?;
        let effect = effect_text(&rule.rule, Wish::AsDrafted);
        let mut lines = vec![
            "Let this rule's findings through (exception)?".to_owned(),
            format!("{}: {}", rule.id, one_line(&rule.rule.description)),
            match rule.rule.status {
                Status::Active => format!("it now {effect}"),
                _ => format!("it is not on; once on, it {effect}"),
            },
            format!("in: {}", repo.display()),
        ];
        lines.extend(exception.paths.iter().map(|glob| {
            let all = match glob.as_str() {
                exceptions::EVERY_PATH | "**/*" => " (every file: the rule stops nothing here)",
                _ => "",
            };
            format!("no longer checked: {}{all}", one_line(glob))
        }));
        lines.push(format!("until: {}", exception.expires));
        lines.push(format!("reason given: {}", one_line(&exception.reason)));
        if matches!(rule.rule.check, Check::Steer(_)) {
            lines.push("note: an exception does not change what the agent's hook stops".to_owned());
        }
        lines.push(looks_for(&rule.rule)?);
        lines.extend(no_longer_caught(&rule.rule)?);
        let expires = exception.expires.to_string();
        let mut command = vec!["exception", "add", &rule.id, PATHS_FLAG];
        command.extend(exception.paths.iter().map(String::as_str));
        command.extend([REASON_FLAG, &exception.reason, EXPIRES_FLAG, &expires]);
        let command = shlex::try_join(command).context("quoting the command")?;
        let dir = dir_of(&rule.rule)?;
        Ok(Change {
            key: format!(
                "except {} {} {command}",
                repo.display(),
                canonical(dir)?.display()
            ),
            dir: Some(dir.to_owned()),
            shown: visible(&lines.join("\n")),
            refusal: format!(
                "Only a person can except a file from a rule. Fix the code, or tell the user why \
                 the rule is wrong there and ask them to run this in their own terminal: {} {}",
                hooks::command_name(),
                visible(&command)
            ),
            stricter: None,
        })
    }

    /// Letting through what `current` holds in `repo` and the baseline there does
    /// not; `None` when that is nothing.
    pub fn allow(repo: &Path, known: &Baseline, current: &Baseline) -> Result<Option<Change>> {
        let files = baseline::allowed_lines(known, current);
        if files.is_empty() {
            return Ok(None);
        }
        let repo = canonical(repo)?;
        let mut lines = vec![
            "Let these findings through (baseline)? The baseline does not hold them yet:"
                .to_owned(),
            format!("in: {}", repo.display()),
        ];
        lines.extend(files.iter().take(BASELINE_FILES).cloned());
        if files.len() > BASELINE_FILES {
            lines.push(format!("  ({} more files)", files.len() - BASELINE_FILES));
        }
        let shown = visible(&lines.join("\n"));
        // The whole new file, so that a yes covers the findings the question does not name.
        let after = proof::text_sha256(&baseline::render(current)?);
        Ok(Some(Change {
            key: format!("baseline {} {after}", repo.display()),
            dir: None,
            refusal: format!(
                "Only a person can put findings in the baseline. Fix the code, or show the user \
                 this and ask them to run this in their own terminal: {} baseline update\n{shown}",
                hooks::command_name()
            ),
            shown,
            stricter: None,
        }))
    }
}

/// The bad example; a native or diff rule may have none.
fn no_longer_caught(rule: &Rule) -> Result<Option<String>> {
    let bad = example(dir_of(rule)?, "bad").ok();
    Ok(bad.map(|bad| format!("no longer caught:\n{bad}")))
}

/// Part of a grant's key: the command may run in another repository than the hook saw.
fn canonical(dir: &Path) -> Result<PathBuf> {
    dunce::canonicalize(dir).with_context(|| format!("resolving {}", dir.display()))
}

fn dir_of(rule: &Rule) -> Result<&Path> {
    rule.file.parent().context("a rule file has a directory")
}

/// What `command` promotes, turns off or excepts. An argument that does not resolve here
/// is left to the command, which refuses without a yes.
fn changes(command: &str, inputs: &Inputs) -> Result<Vec<Change>> {
    let pattern = Regex::new(CHANGE_PATTERN).expect("the pattern is a constant");
    let line = shell::parse(command);
    let mut found: Vec<Change> = Vec::new();
    for text in line.commands.iter().chain(&line.opaque) {
        let Some(matched) = pattern.captures(text) else {
            continue;
        };
        let args = matched.get(2).map_or("", |args| args.as_str());
        let off = |off| {
            first_name(args)
                .and_then(|id| lifecycle::turns_off(inputs, &id))
                .map(|rule| Change::off(off, &rule))
        };
        let change = match matched[1].split_whitespace().last() {
            Some("retire") => off(Off::Retire(given_reason(args).as_deref())),
            Some("rollback") => off(Off::Rollback),
            Some("promote") => first_name(args).and_then(|id| {
                let rule = lifecycle::promotable(inputs, &id)?;
                Some(Change::promote(&rule, &id))
            }),
            Some("update") => allowed(args, inputs),
            Some("linter") => first_name(args).and_then(|id| configured(inputs, &id)),
            _ => excepted(args, inputs),
        };
        if let Some(change) = change.transpose()? {
            if !found.iter().any(|known| known.key == change.key) {
                found.push(change);
            }
        }
    }
    Ok(found)
}

/// What `baseline update` would let through now; `None` when nothing, or when it cannot run.
fn allowed(args: &str, inputs: &Inputs) -> Option<Result<Change>> {
    if args
        .split_whitespace()
        .any(|word| HELP_FLAGS.contains(&word))
    {
        return None;
    }
    let (repo, current) = gate::current_baseline(inputs).ok()?;
    let known = baseline::read_all(&repo, false).unwrap_or_default();
    Change::allow(&repo, &known, &current).transpose()
}

/// The linter setting that `proposals linter <id>` would write; `None` when it writes nothing.
fn configured(inputs: &Inputs, id: &str) -> Option<Result<Change>> {
    let path = store::events_db_path_for(&inputs.vars, Platform::current()).ok()?;
    if !path.is_file() {
        return None;
    }
    let row = Store::open(&path).ok()?.proposal(id).ok()??;
    match linter_setting::plan(inputs, &row).ok()? {
        Plan::Write(edit) => Some(Change::configure(&edit, id)),
        Plan::Paste(_) => None,
    }
}

/// The exception that `exception add` with `args` would write; `None` when it would refuse them.
fn excepted(args: &str, inputs: &Inputs) -> Option<Result<Change>> {
    let (mut rule, mut paths, mut reason, mut expires) = (None, Vec::new(), None, None);
    let mut option = String::new();
    for word in shlex::split(args)? {
        let value = match word.split_once('=') {
            Some((name, value)) if name.starts_with("--") => {
                option = name.to_owned();
                value.to_owned()
            }
            _ if word.starts_with("--") => {
                option = word;
                continue;
            }
            _ => word,
        };
        match option.as_str() {
            PATHS_FLAG => {
                paths.push(value);
                continue;
            }
            REASON_FLAG => reason = Some(value),
            EXPIRES_FLAG => expires = Some(value),
            _ => rule = Some(value),
        }
        option.clear();
    }
    let repo = config::repo_root(&inputs.cwd)?;
    let rules = rules::load(inputs, false).ok()?;
    let rule = rules::named(&rules, &rule?).ok()?;
    let exception = Exception::new(&rule.id, &paths, &reason?, &expires?).ok()?;
    Some(Change::exempt(&repo, rule, &exception))
}

/// The first argument that is neither an option nor the value of `--reason`.
fn first_name(args: &str) -> Option<String> {
    let mut words = shlex::split(args)?.into_iter();
    while let Some(word) = words.next() {
        match word.as_str() {
            REASON_FLAG => drop(words.next()),
            option if option.starts_with('-') => {}
            _ => return Some(word),
        }
    }
    None
}

/// The value of `--reason`, when it names one.
fn given_reason(args: &str) -> Option<String> {
    let mut words = shlex::split(args)?.into_iter();
    while let Some(word) = words.next() {
        if word == REASON_FLAG {
            return words.next();
        }
        if let Some(reason) = word
            .strip_prefix(REASON_FLAG)
            .and_then(|rest| rest.strip_prefix('='))
        {
            return Some(reason.to_owned());
        }
    }
    None
}

/// The variable that says an agent runs this shell.
pub fn agent(inputs: &Inputs) -> Option<&'static str> {
    AGENT_VARS
        .into_iter()
        .find(|name| inputs.vars.contains_key(*name))
}

/// Why no person can be typing this command; `None` when one may be.
pub fn no_person(inputs: &Inputs, terminal: bool) -> Option<String> {
    match agent(inputs) {
        Some(name) => Some(format!("{name} is set, so an agent runs this shell")),
        None if !terminal => Some("this command does not run in a terminal".to_owned()),
        None => None,
    }
}

fn effect_of(rule: &Rule, wish: Wish) -> Effect {
    let steer = matches!(rule.check, Check::Steer(_));
    match wish {
        Wish::AsDrafted => rule.effect(),
        Wish::Block => Effect::Blocks,
        Wish::Remind if steer => Effect::Reminds,
        Wish::Remind => Effect::Warns,
    }
}

/// What `rule` does once a person accepts it with `wish`; it starts with the `Effect` word.
pub fn effect_text(rule: &Rule, wish: Wish) -> &'static str {
    match (&rule.check, effect_of(rule, wish)) {
        (Check::Steer(_), Effect::Blocks) => "blocks the agent's command",
        (Check::Steer(_), _) => "reminds the agent, blocks nothing",
        (_, Effect::Warns) => "warns about new hits in the agent and at git push, blocks nothing",
        (Check::Diff { .. }, _) => "blocks the push, and tells the agent after the edit",
        _ => "blocks new hits in the agent and at git push",
    }
}

/// What a person needs to judge a rule: its sentence, its two examples and
/// what it already finds here, and what [`replaced`] says.
pub fn preview(
    inputs: &Inputs,
    row: &ProposalRow,
    wish: Wish,
    replaces: Option<&str>,
) -> Result<String> {
    let dir = row
        .dir
        .as_deref()
        .context("the proposal names no rule directory")?;
    let rule = rule::load_rule(dir)?;
    let effect = effect_text(&rule, wish);
    let mut looks = looks_for(&rule)?;
    if let Some(plain) = drafting::plainly_in(dir, &rule, effect_of(&rule, wish)) {
        looks = format!("{plain}\n{looks}");
    }
    let mut lines = vec![
        format!("{}: {}", rule.id, one_line(&rule.description)),
        format!("effect: {effect}"),
        reach(inputs, row, &rule).unwrap_or_else(|| format!("applies: in {}", row.repo)),
        looks,
        format!("bad:\n{}", example(dir, "bad")?),
        format!("fixed:\n{}", example(dir, "fixed")?),
    ];
    if let Some(old) = replaces {
        lines.insert(2, old.to_owned());
    }
    if let Some(found) = &row.hits {
        lines.push(format!("already here: {}", hits::summary_text(found)));
        lines.extend(found.samples.iter().map(|sample| format!("  {sample}")));
    }
    if !row.proven {
        let why = row.note.as_deref().unwrap_or("no valid replay on record");
        lines.push(format!("not proven: {why}"));
    } else if let Some(note) = &row.note {
        lines.push(note.clone());
    }
    Ok(visible(&lines.join("\n")))
}

/// Where a drafted rule about commands applies; nothing for another rule.
pub fn reach(inputs: &Inputs, row: &ProposalRow, rule: &Rule) -> Option<String> {
    if proposals::is_everywhere(row, inputs) {
        return Some(EVERYWHERE_LINE.to_owned());
    }
    let Check::Steer(steer) = &rule.check else {
        return None;
    };
    matches!(
        steer.trigger,
        Trigger::Tool {
            command: Some(_),
            ..
        }
    )
    .then(|| format!("applies: in {} only{EVERYWHERE_HINT}", row.repo))
}

/// `text` with every character replaced that could hide or reorder another line of a question.
pub(crate) fn visible(text: &str) -> String {
    let hides = |c: char| {
        (c.is_control() && !matches!(c, '\n' | '\t'))
            || HIDDEN.iter().any(|range| range.contains(&c))
    };
    text.replace(hides, "\u{FFFD}")
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The active rule that accepting `row` retires: what it stops today, and whether
/// the new rule still stops that. `None` when the proposal replaces nothing.
pub fn replaced(
    store: &Store,
    inputs: &Inputs,
    row: &ProposalRow,
    wish: Wish,
) -> Result<Option<String>> {
    let (Some(id), Some(dir)) = (store.replaces(&row.cluster)?, row.dir.as_deref()) else {
        return Ok(None);
    };
    let in_repo = Inputs {
        cwd: PathBuf::from(&row.repo),
        vars: inputs.vars.clone(),
    };
    let loaded = rules::beside(&in_repo, &id).map_err(proposals::failure_error)?;
    let found = loaded.into_iter().find(|entry| entry.id == id);
    let Some(old) = found.filter(|entry| entry.rule.status == Status::Active) else {
        return Ok(Some(format!("replaces: {id}, which is not on any more")));
    };
    let old = old.rule;
    let old_dir = dir_of(&old)?;
    let new = rule::load_rule(dir)?;
    let (before, after) = (effect_text(&old, Wish::AsDrafted), effect_text(&new, wish));
    let mut lines = vec![
        format!("replaces: {id}, which is retired on your yes"),
        // First, so that no text of a rule comes before it.
        match finds_bad_of(&new, &old, old_dir)? {
            true => "the new rule finds the old bad example too; compare what each matches".into(),
            false => {
                "WEAKER: the new rule does not find the old bad example, so it stops being caught"
                    .into()
            }
        },
    ];
    if before.starts_with("blocks") && !after.starts_with("blocks") {
        lines.push(format!("WEAKER: the old rule blocks; the new one {after}"));
    }
    lines.extend([
        format!("it says: {}", one_line(&old.description)),
        format!("its effect: {before}"),
        looks_for(&old)?,
        format!("its bad example:\n{}", example(old_dir, "bad")?),
        format!("the new rule {}", looks_for(&new)?),
    ]);
    Ok(Some(visible(&lines.join("\n").replace('\n', "\n  "))))
}

/// Whether `new` finds the bad example of `old`, a rule in `old_dir`.
fn finds_bad_of(new: &Rule, old: &Rule, old_dir: &Path) -> Result<bool> {
    let bad = fixture(old_dir, "bad")?;
    match (&new.check, &old.check) {
        (Check::Steer(steer), Check::Steer(_)) => {
            let matcher = Matcher::new(steer).map_err(anyhow::Error::msg)?;
            let (event, input) = steer::read_fixture(&bad).map_err(anyhow::Error::msg)?;
            Ok(matcher.matches_input(&event, &input))
        }
        (Check::AstGrep { file }, Check::AstGrep { .. }) => {
            let read = |path: &Path| {
                std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))
            };
            let scanner = Scanner::new(&read(file)?, &file.display().to_string())
                .map_err(|why| anyhow!("could not compare the rules: {why}"))?;
            // The path a proof tests an example under, which a rule's `files:` admits.
            let shown = host::shown(0, &bad);
            Ok(!scanner.scan(&shown, &read(&bad)?).is_empty())
        }
        (Check::Diff { .. }, Check::Diff { .. }) => {
            let found = checker::report(CheckKind::Diff, &new.file, &bad, "bad");
            Ok(found["status"] == "fired")
        }
        _ => Ok(false),
    }
}

/// What a rule looks for, so two rules can be compared; later lines are indented.
fn looks_for(rule: &Rule) -> Result<String> {
    let text = match &rule.check {
        Check::Steer(steer) => match &steer.trigger {
            Trigger::Tool {
                command: Some(command),
                contains,
                piped_into,
                ..
            } => {
                let contains = contains.as_ref();
                let contains =
                    contains.map_or(String::new(), |text| format!("\ncontaining: {text}"));
                let pipe = match piped_into.as_deref() {
                    None => String::new(),
                    Some(ANYTHING) => "\npiped into: any command".to_owned(),
                    Some(into) => format!("\npiped into: {into}"),
                };
                format!("matches: {command}{contains}{pipe}")
            }
            Trigger::Tool { name, .. } => format!("matches: each call of the tool {name}"),
            Trigger::Path { globs } => format!("matches: edits of {}", globs.join(", ")),
            Trigger::Prompt { pattern } => format!("matches: prompts like {pattern}"),
        },
        Check::AstGrep { file } => {
            let text = std::fs::read_to_string(file)
                .with_context(|| format!("reading {}", file.display()))?;
            format!("matches:\n{}", text.trim_end())
        }
        Check::Native { command } => format!("runs: {}", command.join(" ")),
        Check::Diff {
            when_changed,
            require_changed,
        } => format!(
            "matches: a change to {} without one to {}",
            when_changed.join(", "),
            require_changed.join(", ")
        ),
        Check::Judge { rubric, files } => format!("judges {}: {rubric}", files.join(", ")),
    };
    let mut lines: Vec<&str> = text.lines().take(CHECK_LINES).collect();
    let more = format!(
        "({} more lines; read the whole file first)",
        text.lines().count().saturating_sub(CHECK_LINES)
    );
    if text.lines().count() > CHECK_LINES {
        lines.push(&more);
    }
    Ok(lines.join("\n  "))
}

/// The id and wished effect of each `oncebitten proposals accept` in `command`.
fn accepts(command: &str) -> Vec<(String, Wish)> {
    let pattern = Regex::new(ACCEPT_PATTERN).expect("the pattern is a constant");
    let line = shell::parse(command);
    let mut found: Vec<(String, Wish)> = Vec::new();
    for text in line.commands.iter().chain(&line.opaque) {
        let Some(args) = pattern.captures(text).and_then(|found| found.get(1)) else {
            continue;
        };
        let words = || {
            args.as_str()
                .split_whitespace()
                .map(|word| word.trim_matches(['"', '\'']))
        };
        let given = |wish: &Wish| words().any(|word| word == wish.flag().trim_start());
        let wish = [Wish::Block, Wish::Remind].into_iter().find(given);
        let wish = wish.unwrap_or_default();
        for id in words().filter(|word| !word.starts_with('-')) {
            if !found.iter().any(|(known, _)| known == id) {
                found.push((id.to_owned(), wish));
            }
        }
    }
    found
}

/// Why an agent's `rules promote` is refused.
pub fn promote_refusal(id: &str) -> String {
    format!(
        "Only a person can make a rule block. Ask the user to run this in their own terminal: \
         {} rules promote {id}",
        hooks::command_name()
    )
}

fn refusal(id: &str, wish: Wish) -> String {
    let flag = wish.flag();
    let name = hooks::command_name();
    format!(
        "Only a person can turn a rule on. Show the user the rule ({name} proposals show {id}) \
         and ask them to run this in their own terminal: {name} proposals accept {id}{flag}"
    )
}

/// The rule's `bad` or `fixed` fixture, indented; a steer event shows its command or prompt.
fn example(dir: &Path, stem: &str) -> Result<String> {
    let path = fixture(dir, stem)?;
    let text =
        std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    let shown = match serde_json::from_str::<Value>(&text) {
        Ok(event) => ["command", "prompt"]
            .iter()
            .find_map(|key| event[key].as_str().map(str::to_owned))
            .unwrap_or(text),
        Err(_) => text,
    };
    let total = shown.trim_end().lines().count();
    let mut lines: Vec<String> = shown
        .trim_end()
        .lines()
        .take(PREVIEW_LINES)
        .map(|line| format!("  {line}"))
        .collect();
    if total > PREVIEW_LINES {
        lines.push(format!("  ({} more lines)", total - PREVIEW_LINES));
    }
    Ok(lines.join("\n"))
}

/// The id is agent input, so its hash names the file.
fn grant_path(db: &Path, id: &str) -> PathBuf {
    grants_dir(db).join(proof::text_sha256(id))
}

/// Where the questions to a person are recorded, beside the store at `db`.
pub fn grants_dir(db: &Path) -> PathBuf {
    db.with_file_name(GRANTS_DIR)
}

fn write_grant(db: &Path, id: &str, grant: &Grant) -> Result<()> {
    let path = grant_path(db, id);
    let dir = grants_dir(db);
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    std::fs::write(&path, serde_json::to_string(grant)?)
        .with_context(|| format!("writing {}", path.display()))
}

fn read_grant(db: &Path, id: &str) -> Result<Option<Grant>> {
    let path = grant_path(db, id);
    match std::fs::read_to_string(&path) {
        Ok(text) => Ok(serde_json::from_str(&text).ok()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("reading {}", path.display())),
    }
}
