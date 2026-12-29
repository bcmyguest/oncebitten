use std::collections::BTreeMap;
use std::fmt::Display;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};

use crate::engine::diff;
use crate::engine::native::FILES_PLACEHOLDER;

const RULE_FILE: &str = "rule.toml";
const CHECK_FILE: &str = "check.yml";
const FIXTURES_DIR: &str = "fixtures";
const EXAMPLE_SUFFIX: &str = ".txt";
const GLOBS_ONLY_FOR_DIFF: &str = "when_changed and require_changed are only for engine = \"diff\"";
const STEER_FIXTURE_EXTENSION: &str = "json";
pub const ON_OPAQUE_PLACE: &str =
    "on_opaque belongs in the rule's [steer] table, next to action; see docs/steer.md";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[default]
    Block,
    /// Runs and prints like `block`, and never fails `check` or the gate.
    Warn,
    Steer,
}

impl Mode {
    /// Whether `check` and the gate run rules of this mode.
    pub fn runs_in_gate(self) -> bool {
        matches!(self, Mode::Block | Mode::Warn)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Mode::Block => "block",
            Mode::Warn => "warn",
            Mode::Steer => "steer",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Proposed,
    Active,
    Retired,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Proposed => "proposed",
            Status::Active => "active",
            Status::Retired => "retired",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
enum Engine {
    #[serde(rename = "ast-grep")]
    AstGrep,
    #[serde(rename = "native")]
    Native,
    #[serde(rename = "diff")]
    Diff,
    #[serde(rename = "steer")]
    Steer,
    #[serde(rename = "judge")]
    Judge,
}

/// What a steer rule does when its trigger matches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    /// Adds the message to the agent's context.
    #[default]
    Inform,
    /// Refuses the tool call, with the message as the reason.
    Deny,
}

impl Action {
    pub fn as_str(self) -> &'static str {
        match self {
            Action::Inform => "inform",
            Action::Deny => "deny",
        }
    }
}

/// What a command trigger does with a command that hides its program
/// (`ssh host '...'`, `docker exec`, `python -c`, `eval "$x ..."`) when its
/// pattern appears in the hidden text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OnOpaque {
    /// Lets the call through.
    #[default]
    Allow,
    /// Asks the user to confirm the call, where the host can ask.
    Ask,
    /// Refuses the call.
    Deny,
}

/// When a prompt steer rule delivers its message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum At {
    /// With the prompt that matched.
    #[default]
    Prompt,
    /// When the agent tries to finish the turn the prompt started.
    Stop,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRule {
    id: String,
    description: String,
    #[serde(default)]
    mode: Mode,
    status: Status,
    engine: Engine,
    language: Option<String>,
    checkout: Option<Checkout>,
    overrides: Option<String>,
    reason: Option<String>,
    retired_reason: Option<String>,
    command: Option<Vec<String>>,
    fired_exit_codes: Option<Vec<i32>>,
    fired_output_contains: Option<String>,
    when_changed: Option<Vec<String>>,
    require_changed: Option<Vec<String>>,
    rubric: Option<String>,
    files: Option<Vec<String>>,
    bad_lines: Option<Vec<usize>>,
    needs: Option<RawNeeds>,
    steer: Option<RawSteer>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawNeeds {
    model: Option<String>,
    #[serde(default)]
    network: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSteer {
    #[serde(default)]
    action: Action,
    #[serde(default)]
    at: At,
    #[serde(default)]
    on_opaque: OnOpaque,
    message: String,
    trigger: RawTrigger,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTrigger {
    tool: Option<String>,
    command: Option<String>,
    contains: Option<String>,
    piped_into: Option<String>,
    input: Option<BTreeMap<String, serde_json::Value>>,
    paths: Option<Vec<String>>,
    prompt: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    pub id: String,
    pub description: String,
    pub mode: Mode,
    pub status: Status,
    pub language: Option<String>,
    /// `None` runs in every checkout.
    pub checkout: Option<Checkout>,
    pub overrides: Option<Override>,
    pub check: Check,
    pub fired_exit_codes: Vec<i32>,
    pub fired_output_contains: Option<String>,
    /// A native rule's `files` globs; `None` selects every changed path.
    pub files: Option<Vec<String>>,
    pub needs: Needs,
    /// A judge rule's lines of `fixtures/bad.*` that break the rubric; empty when not given.
    pub bad_lines: Vec<usize>,
    pub file: PathBuf,
}

/// What an active rule does on a hit, in the word that `accept`, `rules list` and `doctor` print.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Effect {
    Blocks,
    Warns,
    Reminds,
}

impl Effect {
    pub fn as_str(self) -> &'static str {
        match self {
            Effect::Blocks => "blocks",
            Effect::Warns => "warns",
            Effect::Reminds => "reminds",
        }
    }
}

impl Rule {
    /// What the rule does once it is active.
    pub fn effect(&self) -> Effect {
        match &self.check {
            Check::Steer(steer) if steer.action == Action::Deny => Effect::Blocks,
            Check::Steer(_) => Effect::Reminds,
            _ if self.mode == Mode::Warn => Effect::Warns,
            _ => Effect::Blocks,
        }
    }

    /// Whether the rule only reminds, and could block: only a tool call can be refused.
    pub fn may_block(&self) -> bool {
        self.effect() == Effect::Reminds
            && matches!(&self.check, Check::Steer(steer) if matches!(steer.trigger, Trigger::Tool { .. }))
    }
}

/// Where a rule runs when it does not run everywhere.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Checkout {
    /// Not in a linked worktree; a steer rule with a command trigger judges
    /// the directory each command acts on instead.
    Main,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Override {
    pub target: String,
    pub reason: String,
}

/// A rule's `[needs]` table: a model backend and network hosts it reaches.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Needs {
    pub model: Option<String>,
    /// `host:port` entries.
    pub network: Vec<String>,
}

impl Needs {
    pub fn is_empty(&self) -> bool {
        self.model.is_none() && self.network.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Check {
    AstGrep {
        file: PathBuf,
    },
    Native {
        command: Vec<String>,
    },
    Diff {
        when_changed: Vec<String>,
        require_changed: Vec<String>,
    },
    /// A model reads the files matching `files` against `rubric`.
    Judge {
        rubric: String,
        files: Vec<String>,
    },
    Steer(Steer),
}

/// A steer rule's `[steer]` table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Steer {
    pub trigger: Trigger,
    pub action: Action,
    pub at: At,
    pub on_opaque: OnOpaque,
    pub message: String,
}

/// What a steer rule matches in a normalized hook event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trigger {
    /// A tool call whose name matches the glob (case-insensitive) and, when
    /// given, whose command matches the regex.
    Tool {
        name: String,
        command: Option<String>,
        /// The command counts only when it, with its here-document bodies,
        /// matches this regex too.
        contains: Option<String>,
        /// The command counts only when its output goes down a pipe to a
        /// command that matches this regex.
        piped_into: Option<String>,
        /// Tool-input fields that must equal these scalars; a missing field
        /// equals `false` or null.
        input: BTreeMap<String, serde_json::Value>,
    },
    /// A tool call that edits or writes a file matching one of the globs.
    Path { globs: Vec<String> },
    /// A user prompt matching the regex.
    Prompt { pattern: String },
}

/// The name an example stands for: `bad.js` for `bad.js.txt`. The added
/// extension keeps the project's linters, type checkers and test runners off it.
pub fn example_name(file_name: &str) -> &str {
    match file_name.strip_suffix(EXAMPLE_SUFFIX) {
        Some(name) if Path::new(name).extension().is_some() => name,
        _ => file_name,
    }
}

/// The name a drafted example is stored under; [`example_name`] reads it back.
pub fn stored_name(name: &str) -> String {
    if name.ends_with(EXAMPLE_SUFFIX) || Path::new(name).extension().is_none() {
        return name.to_owned();
    }
    format!("{name}{EXAMPLE_SUFFIX}")
}

/// The file in `dir` that holds the example `name`, under either name.
pub fn stored_file(dir: &Path, name: &str) -> PathBuf {
    let stored = dir.join(stored_name(name));
    if stored.is_file() {
        return stored;
    }
    dir.join(name)
}

/// The first example of a rule directory whose name starts with `stem`.
pub fn fixture(dir: &Path, stem: &str) -> Result<PathBuf> {
    let fixtures = dir.join(FIXTURES_DIR);
    let entries =
        std::fs::read_dir(&fixtures).with_context(|| format!("reading {}", fixtures.display()))?;
    entries
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .find(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| is_fixture_named(name, stem))
        })
        .with_context(|| format!("no {stem} fixture in {}", fixtures.display()))
}

/// Whether a fixture file name is `stem` plus one extension, such as `bad.py`
/// or `bad.py.txt`. `bad.test.py` is not a `bad` fixture. Rule validation and
/// replay share it.
pub fn is_fixture_named(file_name: &str, stem: &str) -> bool {
    let name = Path::new(example_name(file_name));
    name.file_stem().and_then(|s| s.to_str()) == Some(stem)
}

pub fn is_kebab_case(name: &str) -> bool {
    !name.is_empty()
        && name.split('-').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        })
}

pub fn load_rule(dir: &Path) -> Result<Rule> {
    let file = dir.join(RULE_FILE);
    let text =
        std::fs::read_to_string(&file).with_context(|| format!("reading {}", file.display()))?;
    let raw: RawRule = toml::from_str(&text)
        .map_err(|error| misplaced_on_opaque(&text, error))
        .with_context(|| format!("parsing {}", file.display()))?;
    build_rule(dir, &file, raw)
}

/// `error`, named with where `on_opaque` goes when the rule sets it outside
/// its `[steer]` table.
fn misplaced_on_opaque(text: &str, error: toml::de::Error) -> anyhow::Error {
    let misplaced = toml::from_str::<toml::Table>(text).is_ok_and(|table| {
        table.contains_key("on_opaque")
            || table
                .get("steer")
                .and_then(|steer| steer.get("trigger"))
                .is_some_and(|trigger| trigger.get("on_opaque").is_some())
    });
    if misplaced {
        anyhow::Error::new(error).context(ON_OPAQUE_PLACE)
    } else {
        error.into()
    }
}

/// The parts of a diff rule that replay and the checker evaluate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffRule {
    pub id: String,
    pub when_changed: Vec<String>,
    pub require_changed: Vec<String>,
}

#[derive(Deserialize)]
struct DiffHead {
    id: String,
    engine: String,
    #[serde(default)]
    when_changed: Vec<String>,
    #[serde(default)]
    require_changed: Vec<String>,
}

/// Reads `file` as a diff rule. Returns `None` when it declares another engine.
/// Skips the directory-name and layout checks of `load_rule`, so a copy of
/// `rule.toml` in a sandbox directory reads the same.
pub fn read_diff_rule(file: &Path) -> Result<Option<DiffRule>> {
    let text =
        std::fs::read_to_string(file).with_context(|| format!("reading {}", file.display()))?;
    let head: DiffHead =
        toml::from_str(&text).with_context(|| format!("parsing {}", file.display()))?;
    if head.engine != "diff" {
        return Ok(None);
    }
    Ok(Some(DiffRule {
        id: head.id,
        when_changed: head.when_changed,
        require_changed: head.require_changed,
    }))
}

fn invalid(file: &Path, message: impl Display) -> anyhow::Error {
    anyhow!("{}: {message}", file.display())
}

fn is_qualified(target: &str) -> bool {
    target
        .split_once('/')
        .is_some_and(|(source, id)| is_kebab_case(source) && is_kebab_case(id))
}

fn build_rule(dir: &Path, file: &Path, raw: RawRule) -> Result<Rule> {
    let dir_name = dir
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    if raw.id != dir_name {
        return Err(invalid(
            file,
            format!("id `{}` must equal the directory name `{dir_name}`", raw.id),
        ));
    }
    if !is_kebab_case(&raw.id) {
        return Err(invalid(
            file,
            format!("id `{}` must be lowercase kebab-case", raw.id),
        ));
    }
    if raw.description.trim().is_empty() {
        return Err(invalid(file, "description is empty"));
    }
    if raw
        .retired_reason
        .as_ref()
        .is_some_and(|reason| reason.trim().is_empty())
    {
        return Err(invalid(file, "retired_reason is empty"));
    }
    let overrides = match (raw.overrides, raw.reason) {
        (None, None) => None,
        (None, Some(_)) => return Err(invalid(file, "reason needs overrides")),
        (Some(target), None) => {
            return Err(invalid(
                file,
                format!("overrides `{target}` needs a reason"),
            ))
        }
        (Some(target), Some(reason)) => {
            if !is_qualified(&target) {
                return Err(invalid(
                    file,
                    format!("overrides `{target}` must be <source>/<id>"),
                ));
            }
            if reason.trim().is_empty() {
                return Err(invalid(file, "reason is empty"));
            }
            Some(Override { target, reason })
        }
    };
    if raw.fired_exit_codes.is_some() && raw.engine != Engine::Native {
        return Err(invalid(
            file,
            "fired_exit_codes is only for engine = \"native\"",
        ));
    }
    let fired_exit_codes = raw.fired_exit_codes.unwrap_or_default();
    if fired_exit_codes.contains(&0) {
        return Err(invalid(file, "fired_exit_codes must not contain 0"));
    }
    if raw.fired_output_contains.is_some() && raw.engine != Engine::Native {
        return Err(invalid(
            file,
            "fired_output_contains is only for engine = \"native\"",
        ));
    }
    if raw.fired_output_contains.as_deref() == Some("") {
        return Err(invalid(file, "fired_output_contains is empty"));
    }
    if raw.fired_output_contains.is_some() && fired_exit_codes.is_empty() {
        return Err(invalid(
            file,
            "fired_output_contains needs fired_exit_codes",
        ));
    }
    let mut files = raw.files;
    if files.is_some() && !matches!(raw.engine, Engine::Native | Engine::Judge) {
        return Err(invalid(
            file,
            "files is only for engine = \"native\" or \"judge\"",
        ));
    }
    if files.as_ref().is_some_and(Vec::is_empty) {
        let engine = if raw.engine == Engine::Judge {
            "judge"
        } else {
            "native"
        };
        return Err(invalid(
            file,
            format!("engine = \"{engine}\" needs a non-empty files"),
        ));
    }
    if let Some(patterns) = &files {
        diff::check_globs(patterns).map_err(|error| invalid(file, error))?;
    }
    let globs_given = raw.when_changed.is_some() || raw.require_changed.is_some();
    if raw.steer.is_some() && raw.engine != Engine::Steer {
        return Err(invalid(file, "[steer] is only for engine = \"steer\""));
    }
    if raw.engine != Engine::Judge && raw.bad_lines.is_some() {
        return Err(invalid(file, "bad_lines is only for engine = \"judge\""));
    }
    let bad_lines = raw.bad_lines.unwrap_or_default();
    if raw.engine != Engine::Judge && raw.rubric.is_some() {
        return Err(invalid(file, "rubric is only for engine = \"judge\""));
    }
    let needs = build_needs(file, raw.needs, raw.engine)?;
    let check = match raw.engine {
        Engine::AstGrep => {
            if raw.command.is_some() {
                return Err(invalid(file, "command is only for engine = \"native\""));
            }
            if globs_given {
                return Err(invalid(file, GLOBS_ONLY_FOR_DIFF));
            }
            let check_file = dir.join(CHECK_FILE);
            if !check_file.is_file() {
                return Err(invalid(&check_file, "check file is missing"));
            }
            Check::AstGrep { file: check_file }
        }
        Engine::Native => {
            if globs_given {
                return Err(invalid(file, GLOBS_ONLY_FOR_DIFF));
            }
            match raw.command {
                Some(command) if !command.is_empty() => {
                    check_files_placeholder(file, &command, files.as_deref())?;
                    Check::Native { command }
                }
                _ => {
                    return Err(invalid(
                        file,
                        "engine = \"native\" needs a non-empty command",
                    ))
                }
            }
        }
        Engine::Diff => {
            if raw.command.is_some() {
                return Err(invalid(file, "command is only for engine = \"native\""));
            }
            let when_changed = non_empty_globs(file, "when_changed", raw.when_changed)?;
            let require_changed = non_empty_globs(file, "require_changed", raw.require_changed)?;
            Check::Diff {
                when_changed,
                require_changed,
            }
        }
        Engine::Judge => {
            if raw.command.is_some() {
                return Err(invalid(file, "command is only for engine = \"native\""));
            }
            if globs_given {
                return Err(invalid(file, GLOBS_ONLY_FOR_DIFF));
            }
            if raw.mode != Mode::Block {
                return Err(invalid(file, "engine = \"judge\" needs mode = \"block\""));
            }
            let rubric = match raw.rubric {
                Some(rubric) if !rubric.trim().is_empty() => rubric,
                _ => return Err(invalid(file, "engine = \"judge\" needs a non-empty rubric")),
            };
            let Some(files) = files.take() else {
                return Err(invalid(file, "engine = \"judge\" needs a non-empty files"));
            };
            if needs.model.is_none() {
                return Err(invalid(file, "engine = \"judge\" needs [needs].model"));
            }
            if bad_lines.contains(&0) {
                return Err(invalid(file, "bad_lines are 1-based line numbers"));
            }
            Check::Judge { rubric, files }
        }
        Engine::Steer => {
            if raw.mode != Mode::Steer {
                return Err(invalid(file, "engine = \"steer\" needs mode = \"steer\""));
            }
            if raw.command.is_some() {
                return Err(invalid(file, "command is only for engine = \"native\""));
            }
            if globs_given {
                return Err(invalid(file, GLOBS_ONLY_FOR_DIFF));
            }
            let raw_steer = raw
                .steer
                .ok_or_else(|| invalid(file, "engine = \"steer\" needs a [steer] table"))?;
            Check::Steer(build_steer(file, raw_steer)?)
        }
    };
    check_fixtures(&dir.join(FIXTURES_DIR))?;
    if matches!(check, Check::Steer(_)) {
        check_steer_fixtures(&dir.join(FIXTURES_DIR))?;
    }
    Ok(Rule {
        checkout: raw.checkout,
        id: raw.id,
        description: raw.description,
        mode: raw.mode,
        status: raw.status,
        language: raw.language,
        overrides,
        check,
        fired_exit_codes,
        fired_output_contains: raw.fired_output_contains,
        files,
        needs,
        bad_lines,
        file: file.to_path_buf(),
    })
}

fn build_needs(file: &Path, raw: Option<RawNeeds>, engine: Engine) -> Result<Needs> {
    let Some(raw) = raw else {
        return Ok(Needs::default());
    };
    if !matches!(engine, Engine::Judge | Engine::Native) {
        return Err(invalid(
            file,
            "[needs] is only for engine = \"judge\" or \"native\"",
        ));
    }
    if let Some(model) = &raw.model {
        if engine != Engine::Judge {
            return Err(invalid(
                file,
                "[needs].model is only for engine = \"judge\"",
            ));
        }
        if !crate::needs::MODELS.contains(&model.as_str()) {
            return Err(invalid(
                file,
                format!(
                    "[needs].model `{model}` is unknown; expected {}",
                    crate::needs::MODELS.join(", ")
                ),
            ));
        }
    }
    if let Some(entry) = raw.network.iter().find(|entry| !is_host_port(entry)) {
        return Err(invalid(
            file,
            format!("[needs].network `{entry}` must be host:port"),
        ));
    }
    Ok(Needs {
        model: raw.model,
        network: raw.network,
    })
}

fn is_host_port(entry: &str) -> bool {
    entry
        .rsplit_once(':')
        .is_some_and(|(host, port)| !host.is_empty() && port.parse::<u16>().is_ok())
}

/// `{files}` must be a whole argument after the program, and `files` needs it.
fn check_files_placeholder(
    file: &Path,
    command: &[String],
    scope: Option<&[String]>,
) -> Result<()> {
    for (index, arg) in command.iter().enumerate() {
        if index == 0 && arg.contains(FILES_PLACEHOLDER) {
            return Err(invalid(file, "the program in command cannot be `{files}`"));
        }
        if index > 0 && arg != FILES_PLACEHOLDER && arg.contains(FILES_PLACEHOLDER) {
            return Err(invalid(
                file,
                format!("`{FILES_PLACEHOLDER}` must be a whole argument; `{arg}` embeds it"),
            ));
        }
    }
    let used = command.iter().any(|arg| arg == FILES_PLACEHOLDER);
    if scope.is_some() && !used {
        return Err(invalid(file, "files is only used with {files} in command"));
    }
    Ok(())
}

fn build_steer(file: &Path, raw: RawSteer) -> Result<Steer> {
    if raw.message.trim().is_empty() {
        return Err(invalid(file, "[steer] message is empty"));
    }
    let RawTrigger {
        tool,
        command,
        contains,
        piped_into,
        input,
        paths,
        prompt,
    } = raw.trigger;
    if contains.is_some() && command.is_none() {
        return Err(invalid(file, "[steer.trigger] contains needs command"));
    }
    if piped_into.is_some() && command.is_none() {
        return Err(invalid(file, "[steer.trigger] piped_into needs command"));
    }
    if input.is_some() && tool.is_none() {
        return Err(invalid(file, "[steer.trigger] input needs tool"));
    }
    let input = input.unwrap_or_default();
    if let Some(key) = input
        .iter()
        .find(|(_, value)| value.is_array() || value.is_object())
        .map(|(key, _)| key)
    {
        return Err(invalid(
            file,
            format!("[steer.trigger] input.{key} must be a scalar (string, number or boolean)"),
        ));
    }
    let trigger = match (tool, command, paths, prompt) {
        (Some(name), command, None, None) => Trigger::Tool {
            name,
            command,
            contains,
            piped_into,
            input,
        },
        (None, None, Some(globs), None) if !globs.is_empty() => Trigger::Path { globs },
        (None, None, Some(_), None) => {
            return Err(invalid(file, "[steer.trigger] paths is empty"));
        }
        (None, None, None, Some(pattern)) => Trigger::Prompt { pattern },
        (None, Some(_), None, None) => {
            return Err(invalid(file, "[steer.trigger] command needs tool"));
        }
        _ => return Err(invalid(
            file,
            "[steer.trigger] needs exactly one of tool (with an optional command), paths or prompt",
        )),
    };
    if raw.action == Action::Deny && !matches!(trigger, Trigger::Tool { .. }) {
        return Err(invalid(
            file,
            "action = \"deny\" needs a tool trigger; path and prompt triggers can only inform",
        ));
    }
    if raw.at == At::Stop
        && !(matches!(trigger, Trigger::Prompt { .. }) && raw.action == Action::Inform)
    {
        return Err(invalid(
            file,
            "at = \"stop\" needs a prompt trigger and action = \"inform\"",
        ));
    }
    if raw.on_opaque != OnOpaque::Allow
        && !matches!(
            trigger,
            Trigger::Tool {
                command: Some(_),
                ..
            }
        )
    {
        return Err(invalid(
            file,
            "on_opaque needs a tool trigger with a command",
        ));
    }
    let steer = Steer {
        trigger,
        action: raw.action,
        at: raw.at,
        on_opaque: raw.on_opaque,
        message: raw.message,
    };
    crate::steer::Matcher::new(&steer).map_err(|error| invalid(file, error))?;
    Ok(steer)
}

/// Steer fixtures are recorded events, so both must be JSON.
fn check_steer_fixtures(dir: &Path) -> Result<()> {
    for stem in ["bad", "fixed"] {
        let name = format!("{stem}.{STEER_FIXTURE_EXTENSION}");
        if !stored_file(dir, &name).is_file() {
            return Err(invalid(
                dir,
                format!("a steer rule needs fixtures/{stem}.{STEER_FIXTURE_EXTENSION}"),
            ));
        }
    }
    Ok(())
}

fn non_empty_globs(file: &Path, key: &str, globs: Option<Vec<String>>) -> Result<Vec<String>> {
    match globs {
        Some(globs) if !globs.is_empty() => Ok(globs),
        _ => Err(invalid(
            file,
            format!("engine = \"diff\" needs a non-empty {key}"),
        )),
    }
}

fn check_fixtures(dir: &Path) -> Result<()> {
    if !dir.is_dir() {
        return Err(invalid(
            dir,
            "fixtures needs exactly one bad.* and one fixed.* file; the directory is missing",
        ));
    }
    let names = std::fs::read_dir(dir)
        .and_then(|entries| {
            entries
                .map(|entry| entry.map(|e| e.file_name().to_string_lossy().into_owned()))
                .collect::<std::io::Result<Vec<String>>>()
        })
        .with_context(|| format!("reading {}", dir.display()))?;
    let bad = names
        .iter()
        .filter(|name| is_fixture_named(name, "bad"))
        .count();
    let fixed = names
        .iter()
        .filter(|name| is_fixture_named(name, "fixed"))
        .count();
    if names.len() != 2 || bad != 1 || fixed != 1 {
        return Err(invalid(
            dir,
            format!(
                "fixtures needs exactly one bad.* and one fixed.* file; found [{}]",
                names.join(", ")
            ),
        ));
    }
    Ok(())
}
