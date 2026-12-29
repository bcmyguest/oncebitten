use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use anyhow::{bail, Context, Result};
use serde_json::{json, Map, Value};

use crate::config::Platform;
use crate::engine::native;
use crate::host::{Host, ALL_HOSTS};

const SETTINGS_DIR: &str = ".claude";
const SETTINGS_FILE: &str = "settings.json";
const BIN_NAME: &str = "oncebitten";
const CLAUDE_EVENTS: &[&str] = &["UserPromptSubmit", "PostToolUse", "PostToolUseFailure"];
// Codex PostToolUse carries no outcome, so only prompts are worth a process spawn.
const CODEX_EVENTS: &[&str] = &["UserPromptSubmit"];
const CURSOR_EVENTS: &[&str] = &["beforeSubmitPrompt", "postToolUse", "postToolUseFailure"];
const COPILOT_EVENTS: &[&str] = &["userPromptSubmitted", "postToolUse"];
const CURSOR_VERSION: u64 = 1;
const COPILOT_VERSION: u64 = 1;
const HOOK_TIMEOUT_SECS: u64 = 10;
const SCRIPT_MARKER: &str = "oncebitten-managed";
const OPENCODE_TEMPLATE: &str = include_str!("../packaging/opencode/oncebitten.js");
const PI_TEMPLATE: &str = include_str!("../packaging/pi/oncebitten.js");
const OPENCODE_STEER_TEMPLATE: &str = include_str!("../packaging/opencode/oncebitten-steer.js");
const PI_STEER_TEMPLATE: &str = include_str!("../packaging/pi/oncebitten-steer.js");
// Steer hooks run before a tool call or prompt; on Claude Code and Codex also
// when the turn stops (`at = "stop"` rules) and the session starts (waiting
// proposals). Cursor's beforeSubmitPrompt and Copilot's userPromptSubmitted
// cannot add context, so those hosts get only the pre-tool hook; see
// docs/steer.md.
const CLAUDE_STEER_EVENTS: &[&str] = &["PreToolUse", "UserPromptSubmit", "Stop", "SessionStart"];
const CODEX_STEER_EVENTS: &[&str] = &["PreToolUse", "UserPromptSubmit", "Stop", "SessionStart"];
const CURSOR_STEER_EVENTS: &[&str] = &["preToolUse"];
const COPILOT_STEER_EVENTS: &[&str] = &["preToolUse"];
const STEER_JSON_FILE: &str = "oncebitten-steer.json";
const STEER_SCRIPT_FILE: &str = "oncebitten-steer.js";
// The post-edit hook runs after a tool that can write files; matchers keep other tools from spawning it.
const CLAUDE_POST_EDIT_MATCHER: &str = "Edit|Write|MultiEdit|Bash|PowerShell";
// Claude Code reports a command with a non-zero exit status as a failed tool; it may still have written files.
const CLAUDE_POST_FAILURE_MATCHER: &str = "Bash|PowerShell";
const CODEX_POST_EDIT_MATCHER: &str = "apply_patch|Edit|Write|Bash";
const CLAUDE_POST_EDIT: &[(&str, &str)] = &[
    ("PostToolUse", CLAUDE_POST_EDIT_MATCHER),
    ("PostToolUseFailure", CLAUDE_POST_FAILURE_MATCHER),
];
const CODEX_POST_EDIT: &[(&str, &str)] = &[("PostToolUse", CODEX_POST_EDIT_MATCHER)];
// The pi extensions written since 0.12.0 pass the call id, which ties a shell command to its start.
const PI_CALL_ID: &str = "tool_use_id";
const COPILOT_POST_EDIT_EVENTS: &[&str] = &["postToolUse"];
const POST_EDIT_JSON_FILE: &str = "oncebitten-post-edit.json";
const POST_EDIT_SCRIPT_FILE: &str = "oncebitten-post-edit.js";
const PI_POST_EDIT_TEMPLATE: &str = include_str!("../packaging/pi/oncebitten-post-edit.js");
const COMMAND_PLACEHOLDER: &str = "__ONCEBITTEN_COMMAND__";
const PI_AGENT_DIR_VAR: &str = "PI_CODING_AGENT_DIR";
const NPM_BIN_DIR: &str = "node_modules/.bin";
static COMMAND_NAME: OnceLock<String> = OnceLock::new();
pub const ALL_HOOK_KINDS: [HookKind; 3] = [HookKind::Capture, HookKind::Steer, HookKind::PostEdit];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shell {
    Posix,
    Cmd,
    PowerShell,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Scope {
    User,
    Project,
}

/// The three hooks `hooks install` writes for a host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookKind {
    Capture,
    Steer,
    PostEdit,
}

impl HookKind {
    pub fn name(self) -> &'static str {
        match self {
            HookKind::Capture => "capture",
            HookKind::Steer => "steer",
            HookKind::PostEdit => "post-edit",
        }
    }
}

pub fn settings_path(scope: Scope, home: &Path, project: &Path) -> PathBuf {
    target_path(Host::Claude, scope, home, project)
}

/// The file `hooks install` edits (or, for opencode, pi and copilot, owns).
pub fn target_path(host: Host, scope: Scope, home: &Path, project: &Path) -> PathBuf {
    let base = match scope {
        Scope::User => home,
        Scope::Project => project,
    };
    match (host, scope) {
        (Host::Claude, _) => base.join(SETTINGS_DIR).join(SETTINGS_FILE),
        (Host::Codex, _) => base.join(".codex").join("hooks.json"),
        (Host::Cursor, _) => base.join(".cursor").join("hooks.json"),
        (Host::Copilot, Scope::User) => base.join(".copilot").join("hooks").join("oncebitten.json"),
        (Host::Copilot, Scope::Project) => {
            base.join(".github").join("hooks").join("oncebitten.json")
        }
        (Host::OpenCode, Scope::User) => base
            .join(".config")
            .join("opencode")
            .join("plugins")
            .join("oncebitten.js"),
        (Host::OpenCode, Scope::Project) => {
            base.join(".opencode").join("plugins").join("oncebitten.js")
        }
        (Host::Pi, Scope::User) => base
            .join(".pi")
            .join("agent")
            .join("extensions")
            .join("oncebitten.js"),
        (Host::Pi, Scope::Project) => base.join(".pi").join("extensions").join("oncebitten.js"),
    }
}

/// `target_path`, except that a user-scope pi install follows
/// `PI_CODING_AGENT_DIR` the way pi does: a non-empty value replaces
/// `~/.pi/agent`, with a leading `~` or `~/` expanded to `home`.
pub fn install_target(
    host: Host,
    scope: Scope,
    home: &Path,
    project: &Path,
    vars: &BTreeMap<String, String>,
) -> Result<PathBuf> {
    let agent_dir = vars.get(PI_AGENT_DIR_VAR).filter(|value| !value.is_empty());
    let (Host::Pi, Scope::User, Some(value)) = (host, scope, agent_dir) else {
        return Ok(target_path(host, scope, home, project));
    };
    let dir = match value.as_str() {
        "~" => home.to_path_buf(),
        value => match value.strip_prefix("~/") {
            Some(rest) => home.join(rest),
            None => PathBuf::from(value),
        },
    };
    if !dir.is_absolute() {
        bail!(
            "{PI_AGENT_DIR_VAR}=`{value}` is relative; pi resolves it against its own working directory, so set an absolute path"
        );
    }
    Ok(dir.join("extensions").join("oncebitten.js"))
}

pub fn current_exe() -> Result<PathBuf> {
    let exe = std::env::current_exe().context("cannot locate the oncebitten executable")?;
    dunce::canonicalize(&exe).with_context(|| format!("cannot resolve {}", exe.display()))
}

/// How the commands this run prints name oncebitten: `oncebitten`, or the full
/// path of this binary when a person's own terminal has none on `PATH`.
pub fn command_name() -> &'static str {
    COMMAND_NAME.get().map_or(BIN_NAME, String::as_str)
}

/// Makes the printed commands run for a person who has no `oncebitten` on
/// `PATH`, as after `npx oncebitten setup`.
pub fn name_for_person() {
    if native::find_in(BIN_NAME, &own_path_dirs()).is_some() {
        return;
    }
    if let Ok(exe) = current_exe() {
        COMMAND_NAME.get_or_init(|| pasteable(&exe.display().to_string(), Platform::current()));
    }
}

/// The `PATH` of a person's own terminal: npx puts `node_modules/.bin` folders
/// in front of it for the one command it runs.
fn own_path_dirs() -> Vec<PathBuf> {
    native::path_dirs()
        .into_iter()
        .filter(|dir| !dir.ends_with(NPM_BIN_DIR))
        .collect()
}

/// `exe` as the first word of a command, quoted only when it must be: no
/// quoting serves both PowerShell and Git Bash.
pub fn pasteable(exe: &str, platform: Platform) -> String {
    let exe = match platform {
        Platform::Unix => exe.to_owned(),
        Platform::Windows => exe.replace('\\', "/"),
    };
    let plain = |c: char| c.is_ascii_alphanumeric() || "/._-:~+@".contains(c);
    match platform {
        _ if exe.chars().all(plain) => exe,
        Platform::Unix => format!("'{}'", exe.replace('\'', r"'\''")),
        Platform::Windows => format!("& '{}'", exe.replace('\'', "''")),
    }
}

pub fn capture_command(exe: &Path, host: Host, shell: Shell) -> String {
    let exe = exe.display().to_string();
    let quoted = match shell {
        Shell::Posix => format!("'{}'", exe.replace('\'', r"'\''")),
        Shell::Cmd => format!("\"{exe}\""),
        Shell::PowerShell => format!("& '{}'", exe.replace('\'', "''")),
    };
    format!("{quoted} {}", capture_args(host))
}

pub fn default_shell(platform: Platform) -> Shell {
    match platform {
        Platform::Unix => Shell::Posix,
        Platform::Windows => Shell::Cmd,
    }
}

/// Bare command resolved through `PATH`. `hooks install` writes it for project scope.
pub fn path_command(host: Host) -> String {
    format!("{BIN_NAME} {}", capture_args(host))
}

fn capture_args(host: Host) -> String {
    format!("capture --host {}", host.name())
}

pub fn install(host: Host, path: &Path) -> Result<bool> {
    install_with(host, path, &path_command(host))
}

/// Installs the hooks with the absolute path of the running executable.
pub fn install_exe(host: Host, path: &Path, exe: &Path, platform: Platform) -> Result<bool> {
    let shell = default_shell(platform);
    let command = capture_command(exe, host, shell);
    match host {
        Host::Copilot => {
            let posix = capture_command(exe, host, Shell::Posix);
            let powershell = capture_command(exe, host, Shell::PowerShell);
            install_copilot(path, &posix, &powershell)
        }
        _ => install_with(host, path, &command),
    }
}

pub fn install_with(host: Host, path: &Path, command: &str) -> Result<bool> {
    match host {
        Host::Claude => install_nested(path, command, CLAUDE_EVENTS),
        Host::Codex => install_nested(path, command, CODEX_EVENTS),
        Host::Cursor => install_cursor(path, command),
        Host::Copilot => install_copilot(path, command, command),
        Host::OpenCode => install_script(path, OPENCODE_TEMPLATE, command),
        Host::Pi => install_script(path, PI_TEMPLATE, command),
    }
}

fn install_script(path: &Path, template: &str, command: &str) -> Result<bool> {
    let body = template.replace(
        COMMAND_PLACEHOLDER,
        &serde_json::to_string(command).context("cannot encode the command")?,
    );
    if path.exists() {
        let existing =
            fs::read_to_string(path).with_context(|| format!("cannot read {}", path.display()))?;
        if !existing.contains(SCRIPT_MARKER) {
            bail!("{} exists and is not managed by oncebitten", path.display());
        }
        if existing == body {
            return Ok(false);
        }
    }
    write_text(path, &body)?;
    Ok(true)
}

fn install_copilot(path: &Path, posix: &str, powershell: &str) -> Result<bool> {
    install_copilot_events(path, posix, powershell, COPILOT_EVENTS, is_capture_command)
}

fn install_copilot_events(
    path: &Path,
    posix: &str,
    powershell: &str,
    events: &[&str],
    owned: fn(&str) -> bool,
) -> Result<bool> {
    let entry = json!({
        "type": "command",
        "bash": posix,
        "powershell": powershell,
        "timeoutSec": HOOK_TIMEOUT_SECS,
    });
    let mut hooks = Map::new();
    for event in events {
        hooks.insert((*event).to_string(), json!([entry]));
    }
    let wanted = json!({"version": COPILOT_VERSION, "hooks": hooks});
    if path.exists() {
        let existing = load(path)?;
        let ours = existing["hooks"].as_object().is_some_and(|map| {
            map.values()
                .flat_map(|v| v.as_array().into_iter().flatten())
                .all(|entry| entry["bash"].as_str().is_some_and(owned))
        });
        if !ours {
            bail!(
                "{} exists and holds hooks not written by oncebitten",
                path.display()
            );
        }
        if existing == wanted {
            return Ok(false);
        }
    }
    save(path, &wanted)?;
    Ok(true)
}

fn is_ours_copilot(entry: &Value) -> bool {
    entry["bash"].as_str().is_some_and(is_capture_command)
}

fn install_cursor(path: &Path, command: &str) -> Result<bool> {
    install_cursor_events(path, command, CURSOR_EVENTS, is_ours)
}

fn install_cursor_events(
    path: &Path,
    command: &str,
    events: &[&str],
    mine: fn(&Value) -> bool,
) -> Result<bool> {
    let mut value = load(path)?;
    let root = value
        .as_object_mut()
        .with_context(|| format!("{} is not a JSON object", path.display()))?;
    let mut changed = false;
    if !root.contains_key("version") {
        root.insert("version".into(), json!(CURSOR_VERSION));
        changed = true;
    }
    let hooks = root
        .entry("hooks")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .with_context(|| format!("`hooks` in {} is not an object", path.display()))?;
    for event in events {
        let entries = hooks
            .entry(*event)
            .or_insert_with(|| json!([]))
            .as_array_mut()
            .with_context(|| format!("`hooks.{event}` in {} is not an array", path.display()))?;
        match entries.iter_mut().find(|entry| mine(entry)) {
            Some(entry) if entry["command"] == command => {}
            Some(entry) => {
                entry["command"] = json!(command);
                changed = true;
            }
            None => {
                entries.push(json!({"command": command}));
                changed = true;
            }
        }
    }
    if changed {
        save(path, &value)?;
    }
    Ok(changed)
}

fn uninstall_cursor(path: &Path) -> Result<bool> {
    uninstall_cursor_with(path, is_ours)
}

fn uninstall_cursor_with(path: &Path, mine: fn(&Value) -> bool) -> Result<bool> {
    let mut value = load(path)?;
    let Some(hooks) = value["hooks"].as_object_mut() else {
        return Ok(false);
    };
    let mut changed = false;
    for entries in hooks.values_mut().filter_map(Value::as_array_mut) {
        let before = entries.len();
        entries.retain(|entry| !mine(entry));
        changed |= entries.len() != before;
    }
    hooks.retain(|_, entries| entries.as_array().is_none_or(|list| !list.is_empty()));
    if changed {
        save(path, &value)?;
    }
    Ok(changed)
}

fn remove_owned_file(path: &Path, owned: impl Fn(&str) -> bool) -> Result<bool> {
    if !path.exists() {
        return Ok(false);
    }
    let text =
        fs::read_to_string(path).with_context(|| format!("cannot read {}", path.display()))?;
    if !owned(&text) {
        bail!(
            "{} is not managed by oncebitten; left alone",
            path.display()
        );
    }
    fs::remove_file(path).with_context(|| format!("cannot remove {}", path.display()))?;
    Ok(true)
}

fn install_nested(path: &Path, command: &str, events: &[&str]) -> Result<bool> {
    install_nested_with(path, command, events, is_ours, None)
}

fn install_nested_with(
    path: &Path,
    command: &str,
    events: &[&str],
    mine: fn(&Value) -> bool,
    matcher: Option<&str>,
) -> Result<bool> {
    let mut value = load(path)?;
    let root = value
        .as_object_mut()
        .with_context(|| format!("{} is not a JSON object", path.display()))?;
    let hooks = root
        .entry("hooks")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .with_context(|| format!("`hooks` in {} is not an object", path.display()))?;
    let mut changed = false;
    for event in events {
        let groups = hooks
            .entry(*event)
            .or_insert_with(|| json!([]))
            .as_array_mut()
            .with_context(|| format!("`hooks.{event}` in {} is not an array", path.display()))?;
        if groups.iter().any(|group| holds(group, mine)) {
            changed |= refresh_ours(groups, command, mine);
        } else {
            let mut group = json!({"hooks": [{"type": "command", "command": command}]});
            if let Some(matcher) = matcher {
                group["matcher"] = json!(matcher);
            }
            groups.push(group);
            changed = true;
        }
    }
    if changed {
        save(path, &value)?;
    }
    Ok(changed)
}

pub fn uninstall(host: Host, path: &Path) -> Result<bool> {
    match host {
        Host::Claude | Host::Codex => uninstall_nested(path),
        Host::Cursor => {
            if path.exists() {
                uninstall_cursor(path)
            } else {
                Ok(false)
            }
        }
        Host::Copilot => remove_owned_file(path, |text| {
            serde_json::from_str::<Value>(text).is_ok_and(|value| {
                value["hooks"].as_object().is_some_and(|map| {
                    map.values()
                        .flat_map(|v| v.as_array().into_iter().flatten())
                        .all(is_ours_copilot)
                })
            })
        }),
        Host::OpenCode | Host::Pi => remove_owned_file(path, |text| text.contains(SCRIPT_MARKER)),
    }
}

/// Whether `path` holds oncebitten's capture hook for `host`. Reads only.
pub fn is_installed(host: Host, path: &Path) -> Result<bool> {
    has_hook(HookKind::Capture, host, path)
}

/// Whether `path` holds oncebitten's `kind` hook for `host`. Reads only.
pub fn has_hook(kind: HookKind, host: Host, path: &Path) -> Result<bool> {
    if !path.exists() {
        return Ok(false);
    }
    if matches!(host, Host::OpenCode | Host::Pi) {
        let text =
            fs::read_to_string(path).with_context(|| format!("cannot read {}", path.display()))?;
        return Ok(text.contains(SCRIPT_MARKER));
    }
    Ok(hook_command(kind, host, path)?.is_some())
}

/// The program oncebitten's `kind` hook in `path` runs, without its quotes and
/// arguments. `None` when absent, or on a host whose hook is a script.
pub fn hook_program(kind: HookKind, host: Host, path: &Path) -> Result<Option<String>> {
    if !path.exists() || matches!(host, Host::OpenCode | Host::Pi) {
        return Ok(None);
    }
    let Some(command) = hook_command(kind, host, path)? else {
        return Ok(None);
    };
    let head = command
        .rsplit_once(" --host ")
        .and_then(|(head, _)| head.trim_end().rsplit_once(' '))
        .map_or(command.as_str(), |(head, _)| head);
    let quoted = head.trim().trim_start_matches("& ");
    let program = match quoted.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')) {
        Some(inner) => inner.replace(r"'\''", "'").replace("''", "'"),
        None => quoted.trim_matches('"').to_owned(),
    };
    Ok(Some(program))
}

fn hook_command(kind: HookKind, host: Host, path: &Path) -> Result<Option<String>> {
    let command: fn(&str) -> bool = match kind {
        HookKind::Capture => is_capture_command,
        HookKind::Steer => is_steer_command,
        HookKind::PostEdit => is_post_edit_command,
    };
    let field = |entry: &Value, key: &str| {
        entry[key]
            .as_str()
            .filter(|text| command(text))
            .map(str::to_owned)
    };
    let value = load(path)?;
    let mut entries = value["hooks"]
        .as_object()
        .into_iter()
        .flat_map(|map| map.values())
        .filter_map(Value::as_array)
        .flatten();
    Ok(match host {
        Host::Claude | Host::Codex => entries.find_map(|group| {
            group["hooks"]
                .as_array()?
                .iter()
                .find_map(|hook| field(hook, "command"))
        }),
        Host::Cursor => entries.find_map(|entry| field(entry, "command")),
        Host::Copilot => entries.find_map(|entry| field(entry, "bash")),
        Host::OpenCode | Host::Pi => None,
    })
}

/// The file `kind` lives in for `host`; `None` when the host has no such hook.
pub fn hook_target(
    kind: HookKind,
    host: Host,
    scope: Scope,
    home: &Path,
    project: &Path,
    vars: &BTreeMap<String, String>,
) -> Result<Option<PathBuf>> {
    match kind {
        HookKind::Capture => install_target(host, scope, home, project, vars).map(Some),
        HookKind::Steer => steer_target(host, scope, home, project, vars).map(Some),
        HookKind::PostEdit => post_edit_target(host, scope, home, project, vars),
    }
}

/// Installs `kind` the way `hooks install` does: with the absolute path of
/// `exe` (user scope), or as a bare command resolved through `PATH` (project scope).
pub fn install_hook(
    kind: HookKind,
    host: Host,
    path: &Path,
    exe: Option<&Path>,
    platform: Platform,
) -> Result<bool> {
    match (kind, exe) {
        (HookKind::Capture, None) => install(host, path),
        (HookKind::Capture, Some(exe)) => install_exe(host, path, exe, platform),
        (HookKind::Steer, None) => install_steer(host, path),
        (HookKind::Steer, Some(exe)) => install_steer_exe(host, path, exe, platform),
        (HookKind::PostEdit, None) => install_post_edit(host, path),
        (HookKind::PostEdit, Some(exe)) => install_post_edit_exe(host, path, exe, platform),
    }
}

fn uninstall_nested(path: &Path) -> Result<bool> {
    uninstall_nested_with(path, is_ours)
}

fn uninstall_nested_with(path: &Path, mine: fn(&Value) -> bool) -> Result<bool> {
    if !path.exists() {
        return Ok(false);
    }
    let mut value = load(path)?;
    let root = value
        .as_object_mut()
        .with_context(|| format!("{} is not a JSON object", path.display()))?;
    let Some(hooks) = root.get_mut("hooks") else {
        return Ok(false);
    };
    let hooks = hooks
        .as_object_mut()
        .with_context(|| format!("`hooks` in {} is not an object", path.display()))?;
    let had_hooks = !hooks.is_empty();
    let changed = remove_ours(hooks, mine);
    if changed && had_hooks && hooks.is_empty() {
        root.remove("hooks");
    }
    if changed {
        save(path, &value)?;
    }
    Ok(changed)
}

fn holds(group: &Value, mine: fn(&Value) -> bool) -> bool {
    group["hooks"]
        .as_array()
        .is_some_and(|hooks| hooks.iter().any(mine))
}

fn refresh_ours(groups: &mut [Value], command: &str, mine: fn(&Value) -> bool) -> bool {
    let mut changed = false;
    for hook in groups
        .iter_mut()
        .filter_map(|group| group["hooks"].as_array_mut())
        .flatten()
        .filter(|hook| mine(hook))
    {
        if hook["command"] != command {
            hook["command"] = json!(command);
            changed = true;
        }
    }
    changed
}

/// Matches any command `capture_command` or `path_command` writes, whatever the
/// host, quoting or executable path (a moved or renamed binary still counts as ours).
fn is_ours(hook: &Value) -> bool {
    hook["command"].as_str().is_some_and(is_capture_command)
}

/// Whether `hook` is any of the hooks oncebitten installs.
pub fn is_any(hook: &Value) -> bool {
    is_ours(hook) || is_steer(hook) || is_post_edit(hook)
}

fn is_capture_command(command: &str) -> bool {
    ALL_HOSTS.into_iter().any(|host| {
        command
            .strip_suffix(&capture_args(host))
            .is_some_and(|head| !head.trim().is_empty())
    })
}

fn remove_ours(hooks: &mut Map<String, Value>, mine: fn(&Value) -> bool) -> bool {
    let mut changed = false;
    let mut emptied = Vec::new();
    for (event, groups) in hooks.iter_mut() {
        let Some(groups) = groups.as_array_mut() else {
            continue;
        };
        let before = groups.len();
        groups.retain_mut(|group| {
            let Some(entries) = group["hooks"].as_array_mut() else {
                return true;
            };
            let entry_count = entries.len();
            entries.retain(|hook| !mine(hook));
            if entries.len() == entry_count {
                return true;
            }
            changed = true;
            !entries.is_empty()
        });
        if before > 0 && groups.is_empty() {
            emptied.push(event.clone());
        }
    }
    for event in emptied {
        hooks.remove(&event);
    }
    changed
}

/// The file the steer hook lives in. Claude, Codex and Cursor share the capture
/// hooks' settings file; Copilot, opencode and pi get a second owned file beside
/// the capture one.
pub fn steer_target(
    host: Host,
    scope: Scope,
    home: &Path,
    project: &Path,
    vars: &BTreeMap<String, String>,
) -> Result<PathBuf> {
    let path = install_target(host, scope, home, project, vars)?;
    Ok(match host {
        Host::Claude | Host::Codex | Host::Cursor => path,
        Host::Copilot => path.with_file_name(STEER_JSON_FILE),
        Host::OpenCode | Host::Pi => path.with_file_name(STEER_SCRIPT_FILE),
    })
}

/// What the host's hooks cannot do with a steer rule, for `hooks install` to
/// print. `None` when the host supports deny and inform on tools and prompts,
/// and `at = "stop"`.
pub fn steer_limits(host: Host) -> Option<&'static str> {
    match host {
        Host::Claude | Host::Codex => None,
        Host::OpenCode => Some(
            "the opencode steer plugin has no stop hook: steer rules with at = \"stop\" do nothing",
        ),
        Host::Cursor => Some(
            "cursor hooks cannot add context before a tool call or prompt: steer rules with action = \"inform\" or at = \"stop\" do nothing; deny works on tool calls",
        ),
        Host::Copilot => Some(
            "copilot file hooks cannot add context before a tool call and drop userPromptSubmitted output: steer rules with action = \"inform\" or at = \"stop\" do nothing; deny works on tool calls",
        ),
        Host::Pi => Some(
            "pi cannot add context to a pending tool call: inform on a tool call arrives after the turn's tool calls run; the pi steer extension has no stop hook, so steer rules with at = \"stop\" do nothing",
        ),
    }
}

pub fn steer_command(exe: &Path, host: Host, shell: Shell) -> String {
    let capture = capture_command(exe, host, shell);
    let head = capture
        .strip_suffix(&capture_args(host))
        .unwrap_or(&capture);
    format!("{head}{}", steer_args(host))
}

fn steer_args(host: Host) -> String {
    format!("steer --host {}", host.name())
}

/// Installs the steer hook as a bare command resolved through `PATH`.
pub fn install_steer(host: Host, path: &Path) -> Result<bool> {
    install_steer_with(host, path, &format!("{BIN_NAME} {}", steer_args(host)))
}

/// Installs the steer hook with the absolute path of the running executable.
pub fn install_steer_exe(host: Host, path: &Path, exe: &Path, platform: Platform) -> Result<bool> {
    match host {
        Host::Copilot => install_copilot_events(
            path,
            &steer_command(exe, host, Shell::Posix),
            &steer_command(exe, host, Shell::PowerShell),
            COPILOT_STEER_EVENTS,
            is_steer_command,
        ),
        _ => install_steer_with(
            host,
            path,
            &steer_command(exe, host, default_shell(platform)),
        ),
    }
}

pub fn install_steer_with(host: Host, path: &Path, command: &str) -> Result<bool> {
    match host {
        Host::Claude => install_nested_with(path, command, CLAUDE_STEER_EVENTS, is_steer, None),
        Host::Codex => install_nested_with(path, command, CODEX_STEER_EVENTS, is_steer, None),
        Host::Cursor => install_cursor_events(path, command, CURSOR_STEER_EVENTS, is_steer),
        Host::Copilot => install_copilot_events(
            path,
            command,
            command,
            COPILOT_STEER_EVENTS,
            is_steer_command,
        ),
        Host::OpenCode => install_script(path, OPENCODE_STEER_TEMPLATE, command),
        Host::Pi => install_script(path, PI_STEER_TEMPLATE, command),
    }
}

pub fn uninstall_steer(host: Host, path: &Path) -> Result<bool> {
    match host {
        Host::Claude | Host::Codex => uninstall_nested_with(path, is_steer),
        Host::Cursor => {
            if path.exists() {
                uninstall_cursor_with(path, is_steer)
            } else {
                Ok(false)
            }
        }
        Host::Copilot => remove_owned_file(path, |text| {
            serde_json::from_str::<Value>(text).is_ok_and(|value| {
                value["hooks"].as_object().is_some_and(|map| {
                    map.values()
                        .flat_map(|v| v.as_array().into_iter().flatten())
                        .all(|entry| entry["bash"].as_str().is_some_and(is_steer_command))
                })
            })
        }),
        Host::OpenCode | Host::Pi => remove_owned_file(path, |text| text.contains(SCRIPT_MARKER)),
    }
}

fn is_steer(hook: &Value) -> bool {
    hook["command"].as_str().is_some_and(is_steer_command)
}

fn is_steer_command(command: &str) -> bool {
    ALL_HOSTS.into_iter().any(|host| {
        command
            .strip_suffix(&steer_args(host))
            .is_some_and(|head| !head.trim().is_empty())
    })
}

/// The file the post-edit hook lives in: the capture hooks' settings file on
/// Claude Code and Codex, a second owned file on Copilot and pi. `None` for
/// Cursor and opencode, whose post-tool output reaching the model is not
/// documented; see docs/lsp.md.
pub fn post_edit_target(
    host: Host,
    scope: Scope,
    home: &Path,
    project: &Path,
    vars: &BTreeMap<String, String>,
) -> Result<Option<PathBuf>> {
    let path = install_target(host, scope, home, project, vars)?;
    Ok(match host {
        Host::Claude | Host::Codex => Some(path),
        Host::Copilot => Some(path.with_file_name(POST_EDIT_JSON_FILE)),
        Host::Pi => Some(path.with_file_name(POST_EDIT_SCRIPT_FILE)),
        Host::Cursor | Host::OpenCode => None,
    })
}

/// Why the host gets no post-edit hook, for `hooks install` to print.
pub fn post_edit_limits(host: Host) -> Option<&'static str> {
    match host {
        Host::Cursor => Some(
            "no post-edit hook on cursor: oncebitten found no Cursor documentation of post-tool output reaching the model, so rule findings arrive at check or push time",
        ),
        Host::OpenCode => Some(
            "no post-edit hook on opencode: its docs do not say what tool.execute.after output the model sees; add `oncebitten lsp` under `lsp` in opencode.json instead (docs/lsp.md)",
        ),
        _ => None,
    }
}

pub fn post_edit_command(exe: &Path, host: Host, shell: Shell) -> String {
    let capture = capture_command(exe, host, shell);
    let head = capture
        .strip_suffix(&capture_args(host))
        .unwrap_or(&capture);
    format!("{head}{}", post_edit_args(host))
}

fn post_edit_args(host: Host) -> String {
    format!("post-edit --host {}", host.name())
}

/// Installs the post-edit hook as a bare command resolved through `PATH`.
pub fn install_post_edit(host: Host, path: &Path) -> Result<bool> {
    install_post_edit_with(host, path, &format!("{BIN_NAME} {}", post_edit_args(host)))
}

/// Installs the post-edit hook with the absolute path of the running executable.
pub fn install_post_edit_exe(
    host: Host,
    path: &Path,
    exe: &Path,
    platform: Platform,
) -> Result<bool> {
    match host {
        Host::Copilot => install_copilot_events(
            path,
            &post_edit_command(exe, host, Shell::Posix),
            &post_edit_command(exe, host, Shell::PowerShell),
            COPILOT_POST_EDIT_EVENTS,
            is_post_edit_command,
        ),
        _ => install_post_edit_with(
            host,
            path,
            &post_edit_command(exe, host, default_shell(platform)),
        ),
    }
}

pub fn install_post_edit_with(host: Host, path: &Path, command: &str) -> Result<bool> {
    match host {
        Host::Claude => install_post_edit_events(path, command, CLAUDE_POST_EDIT),
        Host::Codex => install_post_edit_events(path, command, CODEX_POST_EDIT),
        Host::Copilot => install_copilot_events(
            path,
            command,
            command,
            COPILOT_POST_EDIT_EVENTS,
            is_post_edit_command,
        ),
        Host::Pi => install_script(path, PI_POST_EDIT_TEMPLATE, command),
        Host::Cursor | Host::OpenCode => {
            bail!("{} has no post-edit hook", host.name())
        }
    }
}

fn install_post_edit_events(path: &Path, command: &str, events: &[(&str, &str)]) -> Result<bool> {
    let mut changed = false;
    for (event, matcher) in events {
        changed |= drop_narrow(path, event, matcher)?;
        changed |= install_nested_with(path, command, &[*event], is_post_edit, Some(matcher))?;
    }
    Ok(changed)
}

/// Takes the post-edit hook out of the groups of `event` whose matcher misses
/// a tool of `wanted`, as an older version wrote them. A hook that shares the group stays.
fn drop_narrow(path: &Path, event: &str, wanted: &str) -> Result<bool> {
    let mut value = load(path)?;
    let Some(groups) = value["hooks"][event].as_array_mut() else {
        return Ok(false);
    };
    let mut changed = false;
    for group in groups.iter_mut() {
        if holds(group, is_post_edit) && !covers(group, wanted) {
            if let Some(hooks) = group["hooks"].as_array_mut() {
                hooks.retain(|hook| !is_post_edit(hook));
                changed = true;
            }
        }
    }
    groups.retain(|group| {
        group["hooks"]
            .as_array()
            .is_none_or(|hooks| !hooks.is_empty())
    });
    if changed {
        save(path, &value)?;
    }
    Ok(changed)
}

fn covers(group: &Value, wanted: &str) -> bool {
    match group["matcher"].as_str() {
        None | Some("" | "*") => true,
        Some(matcher) => wanted
            .split('|')
            .all(|tool| matcher.split('|').any(|name| name == tool)),
    }
}

/// Whether the post-edit hook in `path` runs after shell commands too; one an
/// older version installed does not.
pub fn sees_shell(host: Host, path: &Path) -> Result<bool> {
    let events = match host {
        Host::Claude => CLAUDE_POST_EDIT,
        Host::Codex => CODEX_POST_EDIT,
        Host::Pi => {
            let text = fs::read_to_string(path)
                .with_context(|| format!("cannot read {}", path.display()))?;
            return Ok(text.contains(PI_CALL_ID));
        }
        Host::Copilot | Host::Cursor | Host::OpenCode => return Ok(true),
    };
    let value = load(path)?;
    Ok(events.iter().all(|(event, matcher)| {
        value["hooks"][*event].as_array().is_some_and(|groups| {
            groups
                .iter()
                .any(|group| holds(group, is_post_edit) && covers(group, matcher))
        })
    }))
}

pub fn uninstall_post_edit(host: Host, path: &Path) -> Result<bool> {
    match host {
        Host::Claude | Host::Codex => uninstall_nested_with(path, is_post_edit),
        Host::Copilot => remove_owned_file(path, |text| {
            serde_json::from_str::<Value>(text).is_ok_and(|value| {
                value["hooks"].as_object().is_some_and(|map| {
                    map.values()
                        .flat_map(|v| v.as_array().into_iter().flatten())
                        .all(|entry| entry["bash"].as_str().is_some_and(is_post_edit_command))
                })
            })
        }),
        Host::Pi => remove_owned_file(path, |text| text.contains(SCRIPT_MARKER)),
        Host::Cursor | Host::OpenCode => Ok(false),
    }
}

fn is_post_edit(hook: &Value) -> bool {
    hook["command"].as_str().is_some_and(is_post_edit_command)
}

fn is_post_edit_command(command: &str) -> bool {
    ALL_HOSTS.into_iter().any(|host| {
        command
            .strip_suffix(&post_edit_args(host))
            .is_some_and(|head| !head.trim().is_empty())
    })
}

/// Whether `host` keeps its hooks in a JSON file that may hold other settings.
pub fn shares_settings(host: Host) -> bool {
    matches!(host, Host::Claude | Host::Codex | Host::Cursor)
}

/// Whether the settings file at `path` holds nothing but what an install starts from.
pub fn is_bare(path: &Path) -> Result<bool> {
    let value = load(path)?;
    Ok(value == json!({}) || value == json!({"version": CURSOR_VERSION, "hooks": {}}))
}

fn load(path: &Path) -> Result<Value> {
    if !path.exists() {
        return Ok(json!({}));
    }
    let text =
        fs::read_to_string(path).with_context(|| format!("cannot read {}", path.display()))?;
    serde_json::from_str(&text).with_context(|| format!("{} is not valid JSON", path.display()))
}

fn save(path: &Path, value: &Value) -> Result<()> {
    let mut text = serde_json::to_string_pretty(value)?;
    text.push('\n');
    write_text(path, &text)
}

fn write_text(path: &Path, text: &str) -> Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    }
    fs::write(path, text).with_context(|| format!("cannot write {}", path.display()))
}
