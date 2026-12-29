//! Steer rules: guidance for lessons git cannot see. A steer rule matches a
//! normalized hook event (a tool call or a user prompt) and either adds its
//! message to the agent's context or refuses the tool call. A prompt rule with
//! `at = "stop"` holds its message until the agent tries to finish the turn.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{bail, Context, Result};
use globset::{GlobBuilder, GlobMatcher, GlobSet, GlobSetBuilder};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::approval;
use crate::config::{self, Inputs, Platform};
use crate::drafting;
use crate::fires::{self, Refusal};
use crate::hooks;
use crate::host::{self, Boundary, Host};
use crate::post_edit;
use crate::proposals::{self, ProposalRow};
use crate::registry::Resolved;
use crate::replay::{Verdict, CORPUS_DIR, FIXTURES_DIR};
use crate::rule::{
    example_name, stored_file, Action, At, Check, Checkout, OnOpaque, Status, Steer, Trigger,
};
use crate::rules::{self, Failure};
use crate::shell::{self, Act};
use crate::shell_edits;
use crate::store::{self, Store};
use crate::workdir::Here;

const BAD_FIXTURE: &str = "bad.json";
const FIXED_FIXTURE: &str = "fixed.json";
const FIXTURE_EXTENSION: &str = "json";
const TRIAGE_ENV: &str = "ONCEBITTEN_TRIAGE";

/// A hook event as steer rules see it. Fixtures hold this shape as JSON.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "lowercase")]
pub enum SteerEvent {
    /// A tool call about to run. `command` is set for shell tools; `paths`
    /// holds the files an edit or write tool touches, repo-relative and
    /// `/`-separated when they lie inside the repository.
    Tool {
        tool: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        command: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        paths: Vec<String>,
    },
    /// A prompt the user submitted.
    Prompt { prompt: String },
}

/// A compiled trigger.
pub struct Matcher {
    kind: Kind,
    on_opaque: OnOpaque,
}

/// How a trigger matched an event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hit {
    /// The trigger matched what the event shows.
    Plain,
    /// The command pattern matched only text behind a program that hides
    /// what it runs; the rule's `on_opaque` decides.
    Opaque,
}

enum Kind {
    Tool {
        name: GlobMatcher,
        command: Option<Regex>,
        contains: Option<Regex>,
        piped_into: Option<Regex>,
        input: BTreeMap<String, Value>,
    },
    Path(GlobSet),
    Prompt(Regex),
}

impl Matcher {
    pub fn new(steer: &Steer) -> Result<Matcher, String> {
        let kind = match &steer.trigger {
            Trigger::Tool {
                name,
                command,
                contains,
                piped_into,
                input,
            } => Kind::Tool {
                input: input.clone(),
                name: GlobBuilder::new(name)
                    .case_insensitive(true)
                    .build()
                    .map_err(|error| format!("tool glob `{name}`: {error}"))?
                    .compile_matcher(),
                command: command.as_deref().map(regex).transpose()?,
                contains: contains.as_deref().map(regex).transpose()?,
                piped_into: piped_into.as_deref().map(regex).transpose()?,
            },
            Trigger::Path { globs } => {
                let mut builder = GlobSetBuilder::new();
                for glob in globs {
                    builder.add(
                        GlobBuilder::new(glob)
                            .literal_separator(true)
                            .build()
                            .map_err(|error| format!("path glob `{glob}`: {error}"))?,
                    );
                }
                Kind::Path(
                    builder
                        .build()
                        .map_err(|error| format!("path globs: {error}"))?,
                )
            }
            Trigger::Prompt { pattern } => Kind::Prompt(regex(pattern)?),
        };
        Ok(Matcher {
            kind,
            on_opaque: steer.on_opaque,
        })
    }

    /// Matches an event whose tool input is unknown: every input field counts as missing.
    pub fn matches(&self, event: &SteerEvent) -> bool {
        self.matches_input(event, &Value::Null)
    }

    /// Matches an event together with the tool's raw input object. An
    /// opaque hit counts unless the rule's `on_opaque` is `allow`.
    pub fn matches_input(&self, event: &SteerEvent, tool_input: &Value) -> bool {
        self.matches_at(event, tool_input, None)
    }

    fn matches_at(&self, event: &SteerEvent, tool_input: &Value, main: Option<&Here>) -> bool {
        match self.hit_at(event, tool_input, main) {
            Some(Hit::Plain) => true,
            Some(Hit::Opaque) => self.on_opaque != OnOpaque::Allow,
            None => false,
        }
    }

    /// How the trigger matches an event and its tool input, if it does. A
    /// command pattern runs against every simple command of the line (see
    /// [`shell::parse`]), never the raw text.
    pub fn hit(&self, event: &SteerEvent, tool_input: &Value) -> Option<Hit> {
        self.hit_at(event, tool_input, None)
    }

    /// [`Matcher::hit`]; with `main`, for a rule with `checkout = "main"`, a
    /// command counts only when it acts on the main checkout.
    pub fn hit_at(
        &self,
        event: &SteerEvent,
        tool_input: &Value,
        main: Option<&Here>,
    ) -> Option<Hit> {
        let plain = match (&self.kind, event) {
            (
                Kind::Tool {
                    name,
                    command,
                    contains,
                    piped_into,
                    input,
                },
                SteerEvent::Tool {
                    tool,
                    command: given,
                    ..
                },
            ) => {
                name.is_match(tool)
                    && input.iter().all(|(key, want)| {
                        let got = tool_input.get(key).unwrap_or(&Value::Null);
                        got == want || (got.is_null() && *want == Value::Bool(false))
                    })
                    && match command {
                        None => true,
                        Some(pattern) => {
                            return given.as_deref().and_then(|text| match piped_into {
                                None => command_hit(pattern, contains.as_ref(), text, main),
                                Some(into) => {
                                    pipe_hit(pattern, contains.as_ref(), into, text, main)
                                }
                            });
                        }
                    }
            }
            (Kind::Path(globs), SteerEvent::Tool { paths, .. }) => {
                paths.iter().any(|path| globs.is_match(path))
            }
            (Kind::Prompt(pattern), SteerEvent::Prompt { prompt }) => pattern.is_match(prompt),
            _ => false,
        };
        plain.then_some(Hit::Plain)
    }
}

fn in_opaque(pattern: &Regex, text: &str) -> bool {
    shell::word_starts(text).any(|suffix| pattern.is_match(suffix))
}

/// Whether the command, here-document bodies included, has what `contains` asks for.
fn holds(contains: Option<&Regex>, act: &Act) -> bool {
    contains.is_none_or(|contains| contains.is_match(act.whole()))
}

/// How a command that matches `pattern` is piped into one that matches `into`.
fn pipe_hit(
    pattern: &Regex,
    contains: Option<&Regex>,
    into: &Regex,
    command: &str,
    main: Option<&Here>,
) -> Option<Hit> {
    let line = shell::parse(command);
    let here = |act: &Act| main.is_none_or(|main| act.places.iter().any(|at| main.is_main(at)));
    if line.piped(
        |act| !act.opaque && pattern.is_match(&act.text) && holds(contains, act) && here(act),
        |act| !act.opaque && into.is_match(&act.text),
    ) {
        return Some(Hit::Plain);
    }
    let found = |pattern: &Regex, act: &Act| match act.opaque {
        true => in_opaque(pattern, &act.text),
        false => pattern.is_match(&act.text),
    };
    let hidden = line.piped(
        |act| found(pattern, act) && holds(contains, act) && here(act),
        |act| found(into, act),
    ) || line.acts.iter().any(|act| {
        act.opaque && here(act) && holds(contains, act) && pipes_in_opaque(pattern, into, &act.text)
    });
    hidden.then_some(Hit::Opaque)
}

/// Whether text oncebitten cannot parse names such a pipe between two `;`, `&&` or `||`.
fn pipes_in_opaque(pattern: &Regex, into: &Regex, text: &str) -> bool {
    let parts = text.split([';', '\n']).flat_map(|text| text.split("&&"));
    parts.flat_map(|text| text.split("||")).any(|part| {
        let last = part.match_indices('|').rev().find(|(at, _)| {
            let after = part[at + 1..]
                .trim_start_matches(|c: char| c.is_whitespace() || "&'\"".contains(c));
            into.is_match(after)
        });
        last.is_some_and(|(at, _)| in_opaque(pattern, &part[..at]))
    })
}

fn command_hit(
    pattern: &Regex,
    contains: Option<&Regex>,
    command: &str,
    main: Option<&Here>,
) -> Option<Hit> {
    let line = shell::parse(command);
    let in_opaque = |text: &str| in_opaque(pattern, text);
    let (plain, opaque) = match (main, contains) {
        (None, None) => (
            line.commands.iter().any(|simple| pattern.is_match(simple)),
            line.opaque.iter().any(|text| in_opaque(text)),
        ),
        _ => {
            let hit = |opaque: bool| {
                line.acts
                    .iter()
                    .filter(|act| act.opaque == opaque)
                    .filter(|act| match opaque {
                        true => in_opaque(&act.text),
                        false => pattern.is_match(&act.text),
                    })
                    .filter(|act| holds(contains, act))
                    .any(|act| {
                        main.is_none_or(|here| act.places.iter().any(|place| here.is_main(place)))
                    })
            };
            (hit(false), hit(true))
        }
    };
    match (plain, opaque) {
        (true, _) => Some(Hit::Plain),
        (false, true) => Some(Hit::Opaque),
        (false, false) => None,
    }
}

/// Replays a steer rule against its fixtures: `fixtures/bad.json` must match,
/// `fixtures/fixed.json` and every `corpus/*.json` must not. Pure and local:
/// the matcher reads only the fixtures.
pub fn replay(dir: &Path, steer: &Steer) -> Verdict {
    replay_for(dir, steer, None)
}

/// [`replay`] of a rule with this `checkout`: `main` judges each command's
/// directory as if the session ran in the main checkout that holds `dir`.
pub fn replay_for(dir: &Path, steer: &Steer, checkout: Option<Checkout>) -> Verdict {
    let matcher = match Matcher::new(steer) {
        Ok(matcher) => matcher,
        Err(error) => return Verdict::CouldNotRun(error),
    };
    let fixtures = dir.join(FIXTURES_DIR);
    let mut clean = vec![stored_file(&fixtures, FIXED_FIXTURE)];
    match corpus(&dir.join(CORPUS_DIR)) {
        Ok(files) => clean.extend(files),
        Err(error) => return Verdict::CouldNotRun(error),
    }
    let mut rejected = Vec::new();
    for (path, expect) in std::iter::once((stored_file(&fixtures, BAD_FIXTURE), true))
        .chain(clean.into_iter().map(|path| (path, false)))
    {
        let (event, input) = match read_fixture(&path) {
            Ok(fixture) => fixture,
            Err(error) => return Verdict::CouldNotRun(error),
        };
        let name = path.display();
        let main = checkout.map(|_| Here::fixture(dir, expect));
        match (matcher.matches_at(&event, &input, main.as_ref()), expect) {
            (false, true) => rejected.push(format!("{name} did not trigger")),
            (true, false) => rejected.push(format!("{name} triggered")),
            _ => {}
        }
    }
    if rejected.is_empty() {
        Verdict::Proven
    } else {
        Verdict::Rejected(rejected.join("; "))
    }
}

/// A fixture's event and its optional `input` object (the tool's raw input).
pub fn read_fixture(path: &Path) -> Result<(SteerEvent, Value), String> {
    let event = read_event(path)?;
    let text = std::fs::read_to_string(path)
        .map_err(|error| format!("missing input: {}: {error}", path.display()))?;
    let value: Value = serde_json::from_str(&text)
        .map_err(|error| format!("{} is not a steer event: {error}", path.display()))?;
    Ok((event, value.get("input").cloned().unwrap_or(Value::Null)))
}

pub fn read_event(path: &Path) -> Result<SteerEvent, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|error| format!("missing input: {}: {error}", path.display()))?;
    serde_json::from_str(&text)
        .map_err(|error| format!("{} is not a steer event: {error}", path.display()))
}

pub fn corpus(dir: &Path) -> Result<Vec<std::path::PathBuf>, String> {
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    let entries =
        std::fs::read_dir(dir).map_err(|error| format!("reading {}: {error}", dir.display()))?;
    let mut files = Vec::new();
    for entry in entries {
        let path = entry
            .map_err(|error| format!("reading {}: {error}", dir.display()))?
            .path();
        if path.is_file() && is_event_file(&path) {
            files.push(path);
        }
    }
    files.sort();
    Ok(files)
}

/// Whether the file holds a recorded event: `x.json` or `x.json.txt`.
fn is_event_file(path: &Path) -> bool {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    Path::new(example_name(&name))
        .extension()
        .is_some_and(|ext| ext == FIXTURE_EXTENSION)
}

fn regex(pattern: &str) -> Result<Regex, String> {
    Regex::new(pattern).map_err(|error| format!("regex `{pattern}`: {error}"))
}

/// What the active steer rules make of one event.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Decision {
    /// `<rule id>: <message>` for each matching deny rule.
    pub deny: Vec<String>,
    /// `<rule id>: <message>` for each rule with `on_opaque = "ask"` whose
    /// pattern matched only behind an opaque program.
    pub ask: Vec<String>,
    /// `<rule id>: <message>` for each matching inform rule.
    pub inform: Vec<String>,
}

/// Which list of a [`Decision`] a matching rule adds its message to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Effect {
    Deny,
    Ask,
    Inform,
}

impl Decision {
    pub fn is_empty(&self) -> bool {
        self.deny.is_empty() && self.ask.is_empty() && self.inform.is_empty()
    }
}

/// Matches `event` against `rules` (id and steer table). A deny rule on a
/// prompt event cannot load, so deny lines only come from tool events. An
/// `at = "stop"` rule adds nothing here; see [`held`].
pub fn decide<'a>(
    event: &SteerEvent,
    rules: impl IntoIterator<Item = (&'a str, &'a Steer)>,
) -> Decision {
    decide_input(event, &Value::Null, rules)
}

/// [`decide`] with the tool's raw input, for rules with an `input` trigger.
pub fn decide_input<'a>(
    event: &SteerEvent,
    tool_input: &Value,
    rules: impl IntoIterator<Item = (&'a str, &'a Steer)>,
) -> Decision {
    decide_at(
        event,
        tool_input,
        rules.into_iter().map(|(id, steer)| (id, steer, None)),
    )
}

/// [`decide_input`], with the main checkout for each rule limited to it.
fn decide_at<'a>(
    event: &SteerEvent,
    tool_input: &Value,
    rules: impl IntoIterator<Item = (&'a str, &'a Steer, Option<&'a Here>)>,
) -> Decision {
    let mut decision = Decision::default();
    for (id, steer, main) in rules {
        let list = match effect(event, tool_input, steer, main) {
            None => continue,
            Some(Effect::Deny) => &mut decision.deny,
            Some(Effect::Ask) => &mut decision.ask,
            Some(Effect::Inform) => &mut decision.inform,
        };
        list.push(line(id, steer));
    }
    decision
}

/// What a rule does about `event` now; `None` for no match and for a rule
/// that waits for the stop.
fn effect(
    event: &SteerEvent,
    tool_input: &Value,
    steer: &Steer,
    main: Option<&Here>,
) -> Option<Effect> {
    if steer.at == At::Stop {
        return None;
    }
    let hit = Matcher::new(steer).ok()?.hit_at(event, tool_input, main)?;
    match (hit, steer.on_opaque, steer.action) {
        (Hit::Opaque, OnOpaque::Allow, _) => None,
        (Hit::Opaque, OnOpaque::Ask, _) => Some(Effect::Ask),
        (Hit::Opaque, OnOpaque::Deny, _) | (Hit::Plain, _, Action::Deny) => Some(Effect::Deny),
        (Hit::Plain, _, Action::Inform) => Some(Effect::Inform),
    }
}

/// The ids of the `at = "stop"` rules that `event` matches: their messages
/// wait for the session's next stop.
pub fn held<'a>(
    event: &SteerEvent,
    rules: impl IntoIterator<Item = (&'a str, &'a Steer)>,
) -> Vec<&'a str> {
    held_input(event, &Value::Null, rules)
}

/// [`held`] with the tool's raw input.
pub fn held_input<'a>(
    event: &SteerEvent,
    tool_input: &Value,
    rules: impl IntoIterator<Item = (&'a str, &'a Steer)>,
) -> Vec<&'a str> {
    rules
        .into_iter()
        .filter(|(_, steer)| {
            steer.at == At::Stop
                && Matcher::new(steer).is_ok_and(|matcher| matcher.matches_input(event, tool_input))
        })
        .map(|(id, _)| id)
        .collect()
}

/// The stop hook output that hands the agent the held messages of `rules`,
/// or `None` when there are none. Claude Code and Codex read the same shape.
pub fn render_stop<'a>(rules: impl IntoIterator<Item = (&'a str, &'a Steer)>) -> Option<String> {
    let lines: Vec<String> = rules
        .into_iter()
        .map(|(id, steer)| line(id, steer))
        .collect();
    (!lines.is_empty())
        .then(|| json!({ "decision": "block", "reason": lines.join("\n") }).to_string())
}

fn line(id: &str, steer: &Steer) -> String {
    format!("oncebitten {id}: {}", steer.message.trim())
}

/// The hook output `host` reads, or `None` when there is nothing to say or
/// the host has no way to say it (see docs/steer.md for each host).
pub fn render(host: Host, event: &SteerEvent, decision: &Decision) -> Option<String> {
    render_approved(host, event, decision, None)
}

/// `render`, with the tool input Claude Code runs instead when the person says yes.
fn render_approved(
    host: Host,
    event: &SteerEvent,
    decision: &Decision,
    approved: Option<Value>,
) -> Option<String> {
    if decision.is_empty() {
        return None;
    }
    let can_ask = can_ask(host);
    let mut denied = decision.deny.clone();
    if !can_ask {
        denied.extend(decision.ask.iter().cloned());
    }
    let deny = (!denied.is_empty()).then(|| denied.join("\n"));
    let ask = (can_ask && !decision.ask.is_empty()).then(|| decision.ask.join("\n"));
    let inform = (!decision.inform.is_empty()).then(|| decision.inform.join("\n"));
    let is_tool = matches!(event, SteerEvent::Tool { .. });
    let value = match host {
        Host::Claude | Host::Codex => {
            let mut output = Map::new();
            let event_name = if is_tool {
                "PreToolUse"
            } else {
                "UserPromptSubmit"
            };
            output.insert("hookEventName".into(), json!(event_name));
            match (is_tool, &deny, &ask) {
                (true, Some(reason), _) => {
                    output.insert("permissionDecision".into(), json!("deny"));
                    output.insert("permissionDecisionReason".into(), json!(reason));
                }
                (true, None, Some(reason)) => {
                    output.insert("permissionDecision".into(), json!("ask"));
                    output.insert("permissionDecisionReason".into(), json!(reason));
                    if let Some(input) = approved {
                        output.insert("updatedInput".into(), input);
                    }
                }
                _ => {}
            }
            if let Some(context) = &inform {
                output.insert("additionalContext".into(), json!(context));
            }
            if output.len() == 1 {
                return None;
            }
            json!({ "hookSpecificOutput": output })
        }
        Host::Cursor => {
            let reason = deny.filter(|_| is_tool)?;
            json!({ "permission": "deny", "user_message": reason, "agent_message": reason })
        }
        Host::Copilot => {
            let (decision, reason) = match (deny, ask) {
                (Some(reason), _) => ("deny", reason),
                (None, Some(reason)) => ("ask", reason),
                (None, None) => return None,
            };
            if !is_tool {
                return None;
            }
            json!({ "permissionDecision": decision, "permissionDecisionReason": reason })
        }
        // The plugin scripts in packaging/<host>/oncebitten-steer.js read this
        // shape and act through the host's plugin API.
        Host::OpenCode | Host::Pi => {
            let mut output = Map::new();
            if let (true, Some(reason)) = (is_tool, &deny) {
                output.insert("deny".into(), json!(reason));
            }
            if let Some(context) = &inform {
                output.insert("context".into(), json!(context));
            }
            if output.is_empty() {
                return None;
            }
            Value::Object(output)
        }
    };
    Some(value.to_string())
}

/// Codex parses but ignores "ask"; cursor, opencode and pi have no confirmed ask, so they deny.
fn can_ask(host: Host) -> bool {
    matches!(host, Host::Claude | Host::Copilot)
}

/// What a refused call is recorded as: its command, else the tool and its files.
fn call_text(event: &SteerEvent) -> Option<String> {
    match event {
        SteerEvent::Tool {
            command: Some(command),
            ..
        } => Some(command.clone()),
        SteerEvent::Tool { tool, paths, .. } => {
            Some(format!("{tool} {}", paths.join(" ")).trim_end().to_owned())
        }
        SteerEvent::Prompt { .. } => None,
    }
}

/// Runs the steer hook for one payload: normalizes it, loads the active steer
/// rules for the agent's working directory and renders the host's output.
pub fn run(host: Host, payload: &str, inputs: &Inputs) -> Result<Option<String>> {
    if has_boundaries(host) {
        if let Some(input) = host::normalize_boundary(payload)? {
            let inputs = at_cwd(inputs, input.cwd.as_deref());
            return match input.boundary {
                Boundary::SessionStart => session_start(host, &inputs, input.session.as_deref()),
                Boundary::Stop { continued } => stop(&inputs, input.session.as_deref(), continued),
            };
        }
    }
    let Some(input) = host::normalize_steer(payload)? else {
        return Ok(None);
    };
    let inputs = at_cwd(inputs, input.cwd.as_deref());
    let rules = load(&inputs)?;
    let main = Here::session(&inputs.cwd, &inputs.vars);
    let active = active(&rules, &main);
    let held = held_input(
        &input.event,
        &input.input,
        active.iter().map(|(id, steer, _)| (*id, *steer)),
    );
    if has_boundaries(host) && !held.is_empty() {
        // The other rules still answer when the store fails.
        if let Err(error) = hold(&inputs, input.session.as_deref(), &held) {
            eprintln!("oncebitten steer: stop reminder not held: {error:#}");
        }
    }
    let mut decision = decide_at(&input.event, &input.input, active.iter().copied());
    // `accept` itself refuses what this review missed, so the other rules still speak.
    let approved = approval::review(host, &input, &inputs, now_millis()?, &mut decision)
        .unwrap_or_else(|error| {
            eprintln!("oncebitten steer: {error:#}");
            None
        });
    if let SteerEvent::Prompt { prompt } = &input.event {
        decision
            .inform
            .extend(drafting::hint(prompt, &inputs).map(str::to_owned));
    }
    let output = render_approved(host, &input.event, &decision, approved);
    if output.is_some() {
        let effects: Vec<(&str, Effect)> = active
            .iter()
            .filter_map(|(id, steer, main)| {
                Some((*id, effect(&input.event, &input.input, steer, *main)?))
            })
            .collect();
        let fired: Vec<&str> = effects.iter().map(|(id, _)| *id).collect();
        let refusing: Vec<&str> = effects
            .iter()
            .filter(|(_, effect)| match effect {
                Effect::Deny => true,
                Effect::Ask => !can_ask(host),
                Effect::Inform => false,
            })
            .map(|(id, _)| *id)
            .collect();
        match call_text(&input.event) {
            Some(call) => fires::record_refusal(
                &inputs,
                &fired,
                &Refusal {
                    rules: &refusing,
                    session: input.session.as_deref(),
                    call: &call,
                },
            ),
            None => fires::record(&inputs.vars, &inputs.cwd, &fired),
        }
    }
    Ok(output)
}

fn hold(inputs: &Inputs, session: Option<&str>, rules: &[&str]) -> Result<()> {
    let session = session.context("hook payload has no session id")?;
    Store::open(&db_path(inputs)?)?.hold_steer(session, rules, now_millis()?)
}

/// Whether the steer hook is installed on the host's session-start and stop
/// events and their output contract is confirmed; see docs/steer.md.
fn has_boundaries(host: Host) -> bool {
    matches!(host, Host::Claude | Host::Codex)
}

fn stop(inputs: &Inputs, session: Option<&str>, continued: bool) -> Result<Option<String>> {
    let path = db_path(inputs)?;
    let Some(session) = session.filter(|_| path.is_file()) else {
        return Ok(None);
    };
    let held = Store::open(&path)?.take_held_steer(session)?;
    // A stop the hook already continued is let through, so no rule can loop the agent.
    if continued || held.is_empty() {
        return Ok(None);
    }
    let rules = load(inputs)?;
    let main = Here::session(&inputs.cwd, &inputs.vars);
    let due: Vec<(&str, &Steer)> = active(&rules, &main)
        .into_iter()
        .map(|(id, steer, _)| (id, steer))
        .filter(|(id, _)| held.iter().any(|rule| rule == id))
        .collect();
    let fired: Vec<&str> = due.iter().map(|(id, _)| *id).collect();
    fires::record(&inputs.vars, &inputs.cwd, &fired);
    Ok(render_stop(due))
}

fn session_start(host: Host, inputs: &Inputs, session: Option<&str>) -> Result<Option<String>> {
    let mut output = Map::new();
    let (_, broken) = rules::everywhere(&inputs.vars);
    let skipped = format!("skipped {} rule(s) that apply everywhere", broken.len());
    let problems: Vec<String> = [problem_line(&skipped, &broken), load_problem(inputs)]
        .into_iter()
        .flatten()
        .collect();
    if !problems.is_empty() {
        output.insert("systemMessage".into(), json!(problems.join("\n")));
    }
    // A resumed or compacted session starts again under the same id.
    let session = session.map(|id| format!("{host:?}:{id}"));
    match proposals::to_mention(inputs, session.as_deref()) {
        Ok(waiting) if waiting.is_empty() => {}
        Ok(waiting) => {
            output.insert(
                "hookSpecificOutput".into(),
                json!({
                    "hookEventName": "SessionStart",
                    "additionalContext": waiting_notice(&waiting),
                }),
            );
        }
        Err(error) => eprintln!("oncebitten steer: {error:#}"),
    }
    Ok((!output.is_empty()).then(|| Value::Object(output).to_string()))
}

/// One line for the user when this repository's rules do not all load.
fn load_problem(inputs: &Inputs) -> Option<String> {
    config::repo_root(&inputs.cwd)?;
    let (state, errors) = match rules::load_skipping_broken(inputs) {
        Ok((_, skipped)) if skipped.is_empty() => return None,
        Ok((_, skipped)) => (
            format!("skipped {} rule(s) or source(s)", skipped.len()),
            skipped,
        ),
        Err(Failure::Invalid(errors)) => ("no rule runs".to_owned(), errors),
        Err(Failure::CouldNotRun(error)) => ("no rule runs".to_owned(), vec![error]),
    };
    problem_line(&format!("{state} in this repository"), &errors)
}

/// What is wrong, with the first of `errors`; `None` when there is none.
fn problem_line(what: &str, errors: &[anyhow::Error]) -> Option<String> {
    let first = format!("{:#}", errors.first()?);
    Some(format!(
        "oncebitten {}: {what}: {}. Run `oncebitten doctor`.",
        env!("CARGO_PKG_VERSION"),
        first
            .lines()
            .next()
            .unwrap_or_default()
            .trim_end_matches('.')
    ))
}

fn waiting_notice(waiting: &[ProposalRow]) -> String {
    let ids: Vec<&str> = waiting.iter().map(|row| row.cluster.as_str()).collect();
    let name = hooks::command_name();
    format!(
        "oncebitten: {} rule suggestion(s) wait for review in this repository. Tell the user, \
         show each with `{name} proposals show <id>`, and ask whether to accept or reject it; \
         apply the answer with `{name} proposals accept <id>` or \
         `{name} proposals reject <id> --reason <text>`. Only the user can turn a rule on: \
         accept makes the host ask them, or names the command for their own terminal. \
         Bring this up once, not again in this session. If they want to leave it, run \
         `{name} proposals snooze <id>` and never mention that rule again. Ids: {}",
        ids.len(),
        ids.join(", ")
    )
}

fn at_cwd(inputs: &Inputs, cwd: Option<&str>) -> Inputs {
    let mut inputs = inputs.clone();
    if let Some(dir) = cwd.map(PathBuf::from) {
        if dir.is_dir() {
            inputs.cwd = dir;
        }
    }
    inputs
}

/// The rules that apply everywhere hold whatever is wrong with the repository's.
fn load(inputs: &Inputs) -> Result<Vec<Resolved>> {
    let (mut rules, skipped) = rules::everywhere(&inputs.vars);
    for error in skipped {
        eprintln!("oncebitten steer: skipped: {error:#}");
    }
    if config::repo_root(&inputs.cwd).is_none() {
        return Ok(rules);
    }
    match load_repo(inputs) {
        Ok(own) => rules.extend(own),
        Err(error) if rules.is_empty() => return Err(error),
        Err(error) => eprintln!("oncebitten steer: no rule of this repository runs: {error:#}"),
    }
    Ok(rules)
}

fn load_repo(inputs: &Inputs) -> Result<Vec<Resolved>> {
    match rules::load_skipping_broken(inputs) {
        Ok((rules, skipped)) => {
            for error in skipped {
                eprintln!("oncebitten steer: skipped: {error:#}");
            }
            Ok(rules)
        }
        Err(Failure::Invalid(errors)) => {
            let errors: Vec<String> = errors.iter().map(|error| format!("{error:#}")).collect();
            bail!("invalid rules: {}", errors.join("; "))
        }
        Err(Failure::CouldNotRun(error)) => Err(error),
    }
}

/// The active steer rules, with `main` for each one limited to the main checkout.
fn active<'a>(
    rules: &'a [Resolved],
    main: &'a Here,
) -> Vec<(&'a str, &'a Steer, Option<&'a Here>)> {
    rules
        .iter()
        .filter_map(|resolved| match &resolved.rule.check {
            Check::Steer(steer) if resolved.rule.status == Status::Active => Some((
                resolved.id.as_str(),
                steer,
                resolved.rule.checkout.map(|_| main),
            )),
            _ => None,
        })
        .collect()
}

fn db_path(inputs: &Inputs) -> Result<PathBuf> {
    store::events_db_path_for(&inputs.vars, Platform::current())
}

fn now_millis() -> Result<i64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .context("system clock is before the unix epoch")?
        .as_millis() as i64)
}

/// `oncebitten steer --host <host>`: reads the payload from stdin and prints
/// the host's output. Fails open: an error goes to stderr and the call exits 0
/// with no output, so the agent carries on unsteered.
pub fn run_from_process(host: &str) -> Result<()> {
    let mut payload = String::new();
    let read = std::io::stdin().read_to_string(&mut payload);
    if std::env::var(TRIAGE_ENV).as_deref() == Ok("1") {
        return Ok(());
    }
    read.context("cannot read hook payload from stdin")?;
    let host = Host::parse(host)?;
    let inputs = Inputs::from_process()?;
    if post_edit::supported(host) {
        if let Err(error) = shell_edits::begin(&inputs.vars, &payload) {
            eprintln!(
                "oncebitten steer: the files this command changes will not be checked: {error:#}"
            );
        }
    }
    if let Some(output) = run(host, &payload, &inputs)? {
        println!("{output}");
    }
    Ok(())
}
