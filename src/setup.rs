//! `oncebitten setup`: detects agent hosts and their oncebitten plugins, plans
//! the hooks `hooks install` would add, the presets `init` would enable and
//! the pre-push gate, and applies that plan.

pub mod created;
pub mod left;
pub mod remove;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde_json::Value;

use crate::check;
use crate::codex_trust::{self, Skipped};
use crate::config::{Inputs, Platform};
use crate::doctor;
use crate::engine::native::{self, find_on_path};
use crate::engine::Outcome;
use crate::hooks::{self, HookKind, Scope, ALL_HOOK_KINDS};
use crate::host::Host;
use crate::init;
use crate::rule::Check;
use crate::rules;

pub const PLUGIN_ID_PREFIX: &str = "oncebitten@";
const PLUGIN_NAME: &str = "oncebitten";
const PI_PACKAGE_SOURCE: &str = "github.com/bcmyguest/oncebitten";
const CLAUDE_CONFIG_DIR_VAR: &str = "CLAUDE_CONFIG_DIR";
const CODEX_HOME_VAR: &str = "CODEX_HOME";
pub const PRE_COMMIT_CONFIG: &str = ".pre-commit-config.yaml";
const PRE_COMMIT_CONFIG_YML: &str = ".pre-commit-config.yml";
const PREK_TOML: &str = "prek.toml";
const GATE_REPO: &str = "https://github.com/bcmyguest/oncebitten";
const GATE_HOOK_SYSTEM: &str = "oncebitten-gate-system";
const GATE_HOOK_PYTHON: &str = "oncebitten-gate-python";
const BIN_NAME: &str = "oncebitten";
const PREK: &str = "prek";
const PRE_COMMIT: &str = "pre-commit";
const HOOK_TYPE_ARGS: [&str; 3] = ["install", "--hook-type", "pre-push"];
/// What a repository without the git hook means, as doctor and setup say it.
pub const PUSH_UNCHECKED: &str =
    "no git pre-push hook runs the gate: pushes from this machine are not checked";
/// Text in a pre-push script that runs the gate: what prek and pre-commit
/// install, or a hand-written call.
const RUNNER_MARKERS: [&str; 4] = ["prek", "pre-commit", "oncebitten gate", GATE_ARGS];
const CKSUM_POLYNOMIAL: u32 = 0x04C1_1DB7;
const GATE_ARGS: &str = "gate pre-push";
const PUSH_EVENT: &str = "pre-push";
/// Where prek lists the events it registered in a git config file.
const PREK_KEY: &str = "prek.managedHook";
/// Marks a git hook setup wrote itself.
const OWN_HOOK_LINE: &str = "# Written by `oncebitten setup`: checks what this push sends.";
/// The line of that hook that names the binary, up to its path.
const OWN_HOOK_EXE: &str = "exe='";
/// What an edited hook says then: it must not stop a push that only a person can fix.
const GONE_EDITED: &str = "oncebitten is no longer installed, so nothing checked this push. Delete its lines from this hook, or install it again: https://oncebitten.dev/docs/install/";
/// The line that holds the checksum of the others, up to its value.
const OWN_HOOK_SUM: &str = "sum='";
/// Where the install scripts are, up to the extension.
const INSTALLER: &str = "https://raw.githubusercontent.com/bcmyguest/oncebitten/main/install";
/// What a refused push says when the binary is gone.
const GONE: &str = "push refused: oncebitten is no longer installed, so nothing checked this push. Install it again: https://oncebitten.dev/docs/install/";

/// Presets whose check runs code of the repository, so setup never tries them, and why.
const UNTRIED_PRESETS: [(&str, &str); 2] = [
    (
        "rust-no-unwrap",
        "checking it builds this crate, which setup does not do",
    ),
    (
        "py-acyclic-siblings",
        "import-linter can load this repository's code, which setup does not do",
    ),
];

/// Project config text with presets added, and the ids added.
pub type MergedConfig = (String, Vec<String>);

/// What setup does with one hook of one host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HookState {
    /// Absent or stale in this file: setup writes it.
    Install(PathBuf),
    /// Already in this file, at the requested scope or the other one.
    Present(PathBuf),
    /// The host's oncebitten plugin runs this hook.
    Plugin,
    /// The host has no such hook.
    Unsupported,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostPlan {
    pub host: Host,
    pub detected: bool,
    pub plugin: bool,
    pub hooks: Vec<(HookKind, HookState)>,
    /// Hooks from `hooks install` that the plugin also runs, and their files.
    pub duplicates: Vec<(HookKind, PathBuf)>,
}

/// The settings one setup run plans against.
pub struct Target<'a> {
    pub scope: Scope,
    pub home: &'a Path,
    pub project: &'a Path,
    pub vars: &'a BTreeMap<String, String>,
    /// The executable user-scope hooks run; `None` writes the bare `oncebitten`.
    pub exe: Option<&'a Path>,
    pub platform: Platform,
}

/// A preset that fits the repository and would refuse pushes as things are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Held {
    pub id: &'static str,
    pub why: String,
    /// How to turn it on, or to get it to pass.
    pub next: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigStep {
    Present {
        path: PathBuf,
        id: String,
    },
    Write {
        path: PathBuf,
        text: String,
        id: String,
    },
    /// A config oncebitten does not edit; the user adds the hook by hand.
    Manual {
        path: PathBuf,
        id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PushStep {
    Present(PathBuf),
    Run(Vec<String>),
    /// No hook of anybody's at this path yet: setup writes one that runs the gate.
    Write {
        path: PathBuf,
        text: String,
    },
    /// The repository has its own hook, or a hooks directory setup does not own.
    Manual(PathBuf),
    /// Installing failed; the command to run by hand.
    Failed(String),
}

impl HostPlan {
    pub fn changes(&self) -> impl Iterator<Item = (HookKind, &Path)> {
        self.hooks.iter().filter_map(|(kind, state)| match state {
            HookState::Install(path) => Some((*kind, path.as_path())),
            _ => None,
        })
    }
}

/// A host's executable and user directory; either one marks it installed.
pub fn host_markers(host: Host, home: &Path) -> (&'static str, PathBuf) {
    match host {
        Host::Claude => ("claude", home.join(".claude")),
        Host::Codex => ("codex", home.join(".codex")),
        Host::Cursor => ("cursor-agent", home.join(".cursor")),
        Host::Copilot => ("copilot", home.join(".copilot")),
        Host::OpenCode => ("opencode", home.join(".config").join("opencode")),
        Host::Pi => ("pi", home.join(".pi")),
    }
}

/// Whether the host's binary is on `PATH` or its user directory exists.
pub fn host_detected(host: Host, home: &Path) -> bool {
    let (program, dir) = host_markers(host, home);
    find_on_path(program).is_some() || dir.is_dir()
}

/// The hooks the host's oncebitten plugin runs (packaging/<host>/hooks).
pub fn plugin_kinds(host: Host) -> &'static [HookKind] {
    match host {
        Host::Claude | Host::Codex => &ALL_HOOK_KINDS,
        Host::Copilot | Host::Cursor | Host::Pi => &[HookKind::Capture],
        Host::OpenCode => &[],
    }
}

/// Whether the oncebitten plugin is installed and enabled for `host`, read from
/// the host's own plugin records. A record that cannot be read counts as absent.
pub fn plugin_installed(
    host: Host,
    home: &Path,
    project: &Path,
    vars: &BTreeMap<String, String>,
) -> bool {
    match host {
        Host::Claude => claude_plugin(&claude_dir(vars, home), project).is_some(),
        Host::Codex => codex_plugin(&dir_var(vars, CODEX_HOME_VAR, home, ".codex")),
        Host::Copilot => copilot_plugin(&home.join(".copilot")),
        Host::Cursor => cursor_plugin(&home.join(".cursor")),
        Host::Pi => {
            let agent = hooks::install_target(Host::Pi, Scope::User, home, project, vars)
                .ok()
                .and_then(|path| path.parent()?.parent().map(Path::to_path_buf));
            agent.is_some_and(|dir| pi_plugin(&dir.join("settings.json")))
                || pi_plugin(&project.join(".pi").join("settings.json"))
        }
        Host::OpenCode => false,
    }
}

/// Claude Code's own folder.
pub(crate) fn claude_dir(vars: &BTreeMap<String, String>, home: &Path) -> PathBuf {
    dir_var(vars, CLAUDE_CONFIG_DIR_VAR, home, ".claude")
}

fn dir_var(vars: &BTreeMap<String, String>, name: &str, home: &Path, default: &str) -> PathBuf {
    match vars.get(name).filter(|value| !value.is_empty()) {
        Some(value) => PathBuf::from(value),
        None => home.join(default),
    }
}

fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_str(&fs::read_to_string(path).ok()?).ok()
}

/// The id and version of the Claude Code plugin; the other hosts' records name
/// no version.
pub fn claude_plugin_version(
    home: &Path,
    project: &Path,
    vars: &BTreeMap<String, String>,
) -> Option<(String, String)> {
    let dir = claude_dir(vars, home);
    let (id, entry) = claude_plugin(&dir, project)?;
    Some((id, entry["version"].as_str()?.to_owned()))
}

/// `plugins/installed_plugins.json` lists `oncebitten@<marketplace>` at user
/// scope or for this project, and `settings.json` does not disable it.
fn claude_plugin(dir: &Path, project: &Path) -> Option<(String, Value)> {
    let installed = read_json(&dir.join("plugins").join("installed_plugins.json"))?;
    let disabled = read_json(&dir.join("settings.json"))
        .and_then(|settings| settings["enabledPlugins"].as_object().cloned())
        .unwrap_or_default();
    installed["plugins"]
        .as_object()?
        .iter()
        .filter(|(id, _)| {
            id.starts_with(PLUGIN_ID_PREFIX) && disabled.get(*id) != Some(&Value::Bool(false))
        })
        .find_map(|(id, entries)| {
            let entry =
                entries
                    .as_array()?
                    .iter()
                    .find(|entry| match entry["projectPath"].as_str() {
                        Some(path) => Path::new(path) == project,
                        None => true,
                    })?;
            Some((id.clone(), entry.clone()))
        })
}

/// The `config.toml` that holds what the user trusted in Codex.
pub fn codex_config(home: &Path, vars: &BTreeMap<String, String>) -> PathBuf {
    dir_var(vars, CODEX_HOME_VAR, home, ".codex").join("config.toml")
}

/// The oncebitten hooks Codex skips, in the user's file and the project's.
pub fn codex_skips(
    home: &Path,
    project: &Path,
    vars: &BTreeMap<String, String>,
) -> Vec<(String, Skipped)> {
    let config = codex_config(home, vars);
    [Scope::User, Scope::Project]
        .into_iter()
        .map(|scope| hooks::target_path(Host::Codex, scope, home, project))
        .flat_map(|file| codex_trust::skipped(&config, &file))
        .collect()
}

/// `config.toml` has `[plugins."oncebitten@<marketplace>"]` without `enabled = false`.
fn codex_plugin(dir: &Path) -> bool {
    let Some(config) = fs::read_to_string(dir.join("config.toml"))
        .ok()
        .and_then(|text| toml::from_str::<toml::Table>(&text).ok())
    else {
        return false;
    };
    config
        .get("plugins")
        .and_then(toml::Value::as_table)
        .is_some_and(|plugins| {
            plugins.iter().any(|(id, plugin)| {
                id.starts_with(PLUGIN_ID_PREFIX)
                    && plugin.get("enabled").and_then(toml::Value::as_bool) != Some(false)
            })
        })
}

/// `config.json` `installedPlugins` has an enabled entry named `oncebitten`.
fn copilot_plugin(dir: &Path) -> bool {
    read_json(&dir.join("config.json")).is_some_and(|config| {
        config["installedPlugins"]
            .as_array()
            .is_some_and(|plugins| {
                plugins
                    .iter()
                    .any(|plugin| plugin["name"] == PLUGIN_NAME && plugin["enabled"] != false)
            })
    })
}

/// A plugin directory named `oncebitten` under `plugins/local` or a
/// marketplace's `plugins/cache/<marketplace>/`.
fn cursor_plugin(dir: &Path) -> bool {
    let plugins = dir.join("plugins");
    if plugins.join("local").join(PLUGIN_NAME).is_dir() {
        return true;
    }
    fs::read_dir(plugins.join("cache")).is_ok_and(|entries| {
        entries
            .flatten()
            .any(|entry| entry.path().join(PLUGIN_NAME).is_dir())
    })
}

/// pi `settings.json` `packages` holds this repository as a string or a `source`.
fn pi_plugin(path: &Path) -> bool {
    read_json(path).is_some_and(|settings| {
        settings["packages"].as_array().is_some_and(|packages| {
            packages.iter().any(|package| {
                package
                    .as_str()
                    .or_else(|| package["source"].as_str())
                    .is_some_and(|source| source.contains(PI_PACKAGE_SOURCE))
            })
        })
    })
}

/// What setup would do for `host`. Reads only: whether a hook would change is
/// found by running the `hooks install` code on a scratch copy of its file.
pub fn plan_host(host: Host, detected: bool, target: &Target) -> Result<HostPlan> {
    let plugin = plugin_installed(host, target.home, target.project, target.vars);
    let other = match target.scope {
        Scope::User => Scope::Project,
        Scope::Project => Scope::User,
    };
    let mut plan = HostPlan {
        host,
        detected,
        plugin,
        hooks: Vec::new(),
        duplicates: Vec::new(),
    };
    for kind in ALL_HOOK_KINDS {
        let at =
            |scope| hooks::hook_target(kind, host, scope, target.home, target.project, target.vars);
        let Some(path) = at(target.scope)? else {
            plan.hooks.push((kind, HookState::Unsupported));
            continue;
        };
        let elsewhere = at(other)?;
        if plugin && plugin_kinds(host).contains(&kind) {
            for found in [Some(path), elsewhere].into_iter().flatten() {
                if hooks::has_hook(kind, host, &found)? {
                    plan.duplicates.push((kind, found));
                }
            }
            plan.hooks.push((kind, HookState::Plugin));
            continue;
        }
        if let Some(found) = elsewhere
            .filter(|found| *found != path && hooks::has_hook(kind, host, found).unwrap_or(false))
        {
            plan.hooks.push((kind, HookState::Present(found)));
            continue;
        }
        let state = match would_change(kind, host, &path, target)? {
            true => HookState::Install(path),
            false => HookState::Present(path),
        };
        plan.hooks.push((kind, state));
    }
    Ok(plan)
}

fn would_change(kind: HookKind, host: Host, path: &Path, target: &Target) -> Result<bool> {
    let scratch = tempfile::tempdir().context("cannot create a scratch directory")?;
    let name = path.file_name().context("hook file has no name")?;
    let copy = scratch.path().join(name);
    if path.exists() {
        fs::copy(path, &copy).with_context(|| format!("cannot read {}", path.display()))?;
    }
    hooks::install_hook(kind, host, &copy, target.exe, target.platform)
        .with_context(|| format!("{} hook in {}", kind.name(), path.display()))
}

/// Writes every hook the plan marks `Install`.
pub fn apply_host(plan: &HostPlan, target: &Target) -> Result<()> {
    let files = hooks::shares_settings(plan.host);
    created::record(target.vars, plan.changes().map(|(_, path)| path), files)?;
    for (kind, path) in plan.changes() {
        hooks::install_hook(kind, plan.host, path, target.exe, target.platform)?;
    }
    Ok(())
}

/// The gate hook to add: the binary on `PATH` when there is one, else the
/// PyPI wheel, which needs no other install.
pub fn gate_hook_id() -> &'static str {
    match find_on_path(BIN_NAME) {
        Some(_) => GATE_HOOK_SYSTEM,
        None => GATE_HOOK_PYTHON,
    }
}

/// The pre-commit config step: present, a merged `.pre-commit-config.yaml`,
/// or a `prek.toml` left for the user to edit.
pub fn plan_config(root: &Path, id: &str, rev: &str) -> Result<ConfigStep> {
    let yaml = [PRE_COMMIT_CONFIG, PRE_COMMIT_CONFIG_YML]
        .into_iter()
        .map(|name| root.join(name))
        .find(|path| path.is_file());
    let prek = root.join(PREK_TOML);
    let path = match (yaml, prek.is_file()) {
        (Some(path), _) => path,
        (None, true) => {
            let text = fs::read_to_string(&prek)
                .with_context(|| format!("cannot read {}", prek.display()))?;
            return Ok(match doctor::gate_hook(&text) {
                Some(found) => ConfigStep::Present {
                    path: prek,
                    id: found,
                },
                None => ConfigStep::Manual {
                    path: prek,
                    id: id.to_owned(),
                },
            });
        }
        (None, false) => root.join(PRE_COMMIT_CONFIG),
    };
    let existing = match fs::read_to_string(&path) {
        Ok(text) => Some(text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error).context(format!("cannot read {}", path.display())),
    };
    if let Some(found) = existing.as_deref().and_then(doctor::gate_hook) {
        return Ok(ConfigStep::Present { path, id: found });
    }
    Ok(ConfigStep::Write {
        text: with_gate_hook(existing.as_deref(), id, rev),
        path,
        id: id.to_owned(),
    })
}

/// The repo entry for the gate hook, each line indented by `indent` spaces.
pub fn gate_entry(id: &str, rev: &str, indent: usize) -> String {
    let pad = " ".repeat(indent);
    format!("{pad}- repo: {GATE_REPO}\n{pad}  rev: {rev}\n{pad}  hooks:\n{pad}    - id: {id}\n")
}

/// `existing` pre-commit YAML with the gate repo appended to the top-level
/// `repos:` list, or a new config. Edited as text so comments and layout stay.
pub fn with_gate_hook(existing: Option<&str>, id: &str, rev: &str) -> String {
    let Some(text) = existing.filter(|text| !text.trim().is_empty()) else {
        return format!("repos:\n{}", gate_entry(id, rev, 2));
    };
    let lines: Vec<&str> = text.lines().collect();
    let content = |line: &str| !line.trim().is_empty() && !line.trim_start().starts_with('#');
    let Some(start) = lines.iter().position(|line| {
        line.strip_prefix("repos:")
            .is_some_and(|rest| rest.trim().is_empty() || rest.trim().starts_with('#'))
    }) else {
        let mut out = text.to_owned();
        if !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(&format!("repos:\n{}", gate_entry(id, rev, 2)));
        return out;
    };
    let block_end = lines[start + 1..]
        .iter()
        .position(|line| content(line) && !line.starts_with([' ', '-']))
        .map_or(lines.len(), |offset| start + 1 + offset);
    let last = lines[start + 1..block_end]
        .iter()
        .rposition(|line| content(line))
        .map_or(start, |offset| start + 1 + offset);
    let indent = lines[start + 1..block_end]
        .iter()
        .find(|line| content(line))
        .map_or(2, |line| line.len() - line.trim_start().len());
    let mut out = String::new();
    for line in &lines[..=last] {
        out.push_str(line);
        out.push('\n');
    }
    out.push_str(&gate_entry(id, rev, indent));
    for line in &lines[last + 1..] {
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// Whether git would run the hook at `path`: on Unix it ignores one without an execute bit.
#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path).is_ok_and(|meta| meta.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_executable(path: &Path) -> bool {
    path.is_file()
}

/// Whether a line of the script at `hook` that is not a comment holds a marker.
fn runs_any(hook: &Path, markers: &[&str]) -> bool {
    fs::read_to_string(hook).is_ok_and(|text| {
        text.lines()
            .filter(|line| !line.trim_start().starts_with('#'))
            .any(|line| markers.iter().any(|marker| line.contains(marker)))
    })
}

/// Whether the hook calls the gate itself, not through prek or pre-commit.
pub fn calls_gate(hook: &Path) -> bool {
    runs_any(hook, &[GATE_ARGS])
}

/// The repository's own pre-push hook path, and the one git uses.
fn push_paths(inputs: &Inputs, root: &Path) -> Result<(PathBuf, PathBuf)> {
    let lines = check::git_paths(
        inputs,
        root,
        &[
            "rev-parse",
            "--git-common-dir",
            "--git-path",
            "hooks/pre-push",
        ],
    )?;
    let [common, hook] = lines.as_slice() else {
        anyhow::bail!("git rev-parse did not print the git directory and the hook path");
    };
    let own = root.join(common).join("hooks").join("pre-push");
    Ok((own, root.join(hook)))
}

/// The git events prek registered in this repository's git config, each with
/// its file: from Git 2.54 on, `prek install` writes no hook file (prek 0.6).
fn prek_registered(inputs: &Inputs, root: &Path) -> Vec<(PathBuf, String)> {
    let paths = [
        "rev-parse",
        "--git-common-dir",
        "--git-path",
        "config.worktree",
    ];
    let Ok(lines) = check::git_paths(inputs, root, &paths) else {
        return Vec::new();
    };
    let [common, private] = lines.as_slice() else {
        return Vec::new();
    };
    [root.join(common).join("config"), root.join(private)]
        .into_iter()
        .filter(|file| file.is_file())
        .flat_map(|file| {
            let name = file.display().to_string();
            // Exit 1 means the key is not set.
            let events = check::git_paths(
                inputs,
                root,
                &["config", "--file", &name, "--get-all", PREK_KEY],
            );
            events
                .unwrap_or_default()
                .into_iter()
                .map(move |event| (file.clone(), event))
        })
        .collect()
}

/// Whether the pre-commit or prek config holds the gate, or `share` will add it.
fn gate_in_config(root: &Path, share: bool) -> Result<bool> {
    Ok(match plan_config(root, "", "")? {
        ConfigStep::Present { .. } => true,
        ConfigStep::Write { .. } => share,
        ConfigStep::Manual { .. } => false,
    })
}

fn runner_on_path() -> Option<&'static str> {
    [PREK, PRE_COMMIT]
        .into_iter()
        .find(|program| find_on_path(program).is_some())
}

/// Whether the file at `hook` is the script setup writes, unedited.
fn is_ours(hook: &Path) -> bool {
    fs::read_to_string(hook).is_ok_and(|text| is_push_script(&text))
}

/// Setup's own scripts that would run the gate a second time beside the config's.
pub fn replaced_by_config(inputs: &Inputs, root: &Path, share: bool) -> Result<Vec<PathBuf>> {
    if !gate_in_config(root, share)? {
        return Ok(Vec::new());
    }
    let (own, hook) = push_paths(inputs, root)?;
    let mut scripts = vec![own.with_extension(remove::LEGACY_SUFFIX)];
    if share && hook == own && runner_on_path().is_some() {
        scripts.push(own);
    }
    scripts.retain(|script| is_ours(script));
    Ok(scripts)
}

/// The pre-push hook step. With the gate in a pre-commit config, or `share`
/// about to put it there: the hook runner's own hook, installed if need be.
/// Otherwise a script of ours, in the place the runner keeps for an earlier
/// hook when it has one. A hook somebody else wrote is left alone.
pub fn plan_push(inputs: &Inputs, root: &Path, share: bool) -> Result<PushStep> {
    let (own, hook) = push_paths(inputs, root)?;
    let configured = gate_in_config(root, share)?;
    let runner = runner_on_path();
    let run = |program: &str| {
        PushStep::Run(
            std::iter::once(program)
                .chain(HOOK_TYPE_ARGS)
                .map(str::to_owned)
                .collect(),
        )
    };
    if is_executable(&hook) && calls_gate(&hook) {
        return Ok(match runner {
            Some(program) if share && configured && hook == own && is_ours(&hook) => run(program),
            _ => PushStep::Present(hook),
        });
    }
    let runs = is_executable(&hook) && runs_any(&hook, &RUNNER_MARKERS);
    if configured {
        if runs {
            return Ok(PushStep::Present(hook));
        }
        let mut registered = prek_registered(inputs, root).into_iter();
        if let Some((file, _)) = registered.find(|(_, event)| event == PUSH_EVENT) {
            return Ok(PushStep::Present(file));
        }
        if let Some(program) = runner {
            return Ok(run(program));
        }
    } else if runs && hook == own && remove::is_runner_hook(&hook) {
        let legacy = hook.with_extension(remove::LEGACY_SUFFIX);
        if is_executable(&legacy) && calls_gate(&legacy) {
            return Ok(PushStep::Present(legacy));
        }
        if fs::symlink_metadata(&legacy).is_ok() {
            return Ok(PushStep::Manual(legacy));
        }
        return Ok(PushStep::Write {
            path: legacy,
            text: push_script(&hooks::current_exe()?),
        });
    }
    // `core.hooksPath` may be a directory every repository shares.
    if hook != own || fs::symlink_metadata(&hook).is_ok() {
        return Ok(PushStep::Manual(hook));
    }
    Ok(PushStep::Write {
        path: hook,
        text: push_script(&hooks::current_exe()?),
    })
}

/// A git hook that runs the `oncebitten` on `PATH`, else the one that wrote it:
/// setup through `npx` leaves no command on `PATH`, only the launcher's cached binary.
/// It refuses the push when that binary does not know `--git-hook`, or is gone
/// and nobody edited the hook.
fn push_script(exe: &Path) -> String {
    let script = script_text(exe, true);
    let body: String = script
        .split_inclusive('\n')
        .filter(|line| !varies(line))
        .collect();
    let sum = cksum(body.as_bytes());
    script.replacen(
        &format!("\n{OWN_HOOK_SUM}"),
        &format!("\n{OWN_HOOK_SUM}{sum}"),
        1,
    )
}

/// Whether the hook's own checksum leaves out `line`: it differs per machine.
fn varies(line: &str) -> bool {
    [OWN_HOOK_EXE, OWN_HOOK_SUM]
        .iter()
        .any(|start| line.starts_with(start))
}

/// What the POSIX `cksum` prints for `bytes` on stdin.
fn cksum(bytes: &[u8]) -> String {
    let length = std::iter::successors(Some(bytes.len()), |left| Some(left >> 8))
        .take_while(|left| *left > 0)
        .map(|left| left as u8);
    let sum = bytes.iter().copied().chain(length).fold(0, |sum, byte| {
        (0..8).fold(sum ^ (u32::from(byte) << 24), |sum, _| {
            (sum << 1) ^ if sum >> 31 == 1 { CKSUM_POLYNOMIAL } else { 0 }
        })
    });
    format!("{} {}", !sum, bytes.len())
}

/// The hook without its checksum; `lenient` is false for the text up to 0.11.0,
/// which refuses the push even when somebody edited it.
fn script_text(exe: &Path, lenient: bool) -> String {
    let exe = exe.display().to_string().replace('\\', "/");
    let exe = exe.replace('\'', r"'\''");
    let needs = env!("CARGO_PKG_VERSION");
    let sum = if lenient {
        format!("{OWN_HOOK_SUM}'\n")
    } else {
        String::new()
    };
    let (when, end) = match lenient {
        true => (
            format!(
                "if [ \"$(grep -v -e \"^{OWN_HOOK_EXE}\" -e \"^{OWN_HOOK_SUM}\" \"$0\" | cksum)\" != \"$sum\" ]; then\n\
                 \x20   say '{GONE_EDITED}'\n\
                 else\n"
            ),
            "fi\n",
        ),
        false => (String::new(), ""),
    };
    let indent = if lenient { "    " } else { "" };
    format!(
        "#!/bin/sh\n\
         {OWN_HOOK_LINE} Delete this file to stop it.\n\
         {OWN_HOOK_EXE}{exe}' needs='{needs}'\n\
         {sum}\
         say() {{ printf '%s\\n' \"$*\" >&2; }}\n\
         folder() {{ (CDPATH= cd \"$(dirname \"$1\")\" && {{ pwd -W 2>/dev/null || pwd; }}); }}\n\
         quoted() {{ folder \"$1\" | sed \"s/'/$2/g\"; }}\n\
         found=$(command -v oncebitten) || found=$exe\n\
         if [ -x \"$found\" ]; then\n\
         \x20   \"$found\" {GATE_ARGS} --git-hook \"$1\" --help >/dev/null 2>&1 && exec \"$found\" {GATE_ARGS} --git-hook \"$1\"\n\
         \x20   version=$(\"$found\" --version 2>/dev/null)\n\
         \x20   say \"push refused: $(folder \"$found\")/$(basename \"$found\") is ${{version:-an oncebitten that does not start}}, and this hook needs $needs or later, so nothing checked this push.\"\n\
         \x20   if [ \"$(head -c 2 \"$found\")\" = '#!' ] && grep -q node \"$found\"; then\n\
         \x20       say \"To replace it, run: npm install -g oncebitten@latest\"\n\
         \x20       exit 1\n\
         \x20   fi\n\
         \x20   case \"$(uname -s)\" in\n\
         \x20       MINGW* | MSYS* | CYGWIN*) say \"To replace it, run in PowerShell: \\$env:ONCEBITTEN_INSTALL_DIR='$(quoted \"$found\" \"''\")'; irm {INSTALLER}.ps1 | iex\" ;;\n\
         \x20       *) say \"To replace it, run: curl -fsSL {INSTALLER}.sh | ONCEBITTEN_INSTALL_DIR='$(quoted \"$found\" \"'\\\\\\\\''\")' sh\" ;;\n\
         \x20   esac\n\
         \x20   exit 1\n\
         fi\n\
         {when}\
         {indent}say '{GONE}'\n\
         {indent}say \"To push without the check, remove this hook: rm '$(quoted \"$0\" \"'\\\\\\\\''\")/$(basename \"$0\")'\"\n\
         {indent}exit 1\n\
         {end}"
    )
}

/// Whether `text` is the hook this setup or one from 0.9.0 on writes, for any
/// binary path, and nothing more.
fn is_push_script(text: &str) -> bool {
    let text = text.replace("/pre-push'\"", "/$(basename \"$0\")'\"");
    let rest = |text: &str| -> Vec<String> {
        text.lines()
            .filter(|line| !varies(line))
            .map(str::to_owned)
            .collect()
    };
    [true, false]
        .into_iter()
        .any(|lenient| rest(&text) == rest(&script_text(Path::new(BIN_NAME), lenient)))
}

/// How a person adds the gate to a hook setup leaves alone: one line that finds
/// the binary the way `push_script` does.
pub fn push_by_hand(hook: &Path) -> String {
    let exe = hooks::current_exe().unwrap_or_else(|_| PathBuf::from(BIN_NAME));
    let quoted = |path: String| path.replace('\'', r"'\''");
    format!(
        "add this line to {}: ob=$(command -v oncebitten) || ob='{}'; [ -x \"$ob\" ] || echo 'oncebitten is no longer installed: install it again, or delete this line from {}' >&2; \"$ob\" {GATE_ARGS} || exit 1",
        hook.display(),
        quoted(exe.display().to_string().replace('\\', "/")),
        quoted(hook.display().to_string())
    )
}

/// Writes the git hook; an existing file is an error, never overwritten.
pub fn write_push(path: &Path, text: &str) -> Result<()> {
    use std::io::Write;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    }
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o755);
    options
        .open(path)
        .and_then(|mut file| file.write_all(text.as_bytes()))
        .with_context(|| format!("cannot write {}", path.display()))
}

/// Runs the hook runner's install command in `root`.
pub fn run_push(command: &[String], root: &Path) -> Result<()> {
    let (program, args) = command.split_first().context("empty command")?;
    let program = find_on_path(program).with_context(|| format!("{program} is not on PATH"))?;
    let status = std::process::Command::new(&program)
        .args(args)
        .current_dir(root)
        .status()
        .with_context(|| format!("cannot run {}", program.display()))?;
    anyhow::ensure!(
        status.success(),
        "`{}` exited with {status}",
        command.join(" ")
    );
    Ok(())
}

/// Why the preset `id` would refuse pushes as things are: its tool is missing,
/// or the tracked files break it. `None` when it passes.
pub fn try_preset(
    inputs: &Inputs,
    root: &Path,
    id: &'static str,
    listed: bool,
) -> Result<Option<Held>> {
    let held = |why: String, next: String| Ok(Some(Held { id, why, next }));
    let rule = rules::example(id)?.rule;
    let Check::Native { command } = &rule.check else {
        return Ok(None);
    };
    let program = command.first().context("empty command")?;
    if let Err(why) = native::find_program(program, root) {
        return held(
            format!("{program}: {why}"),
            format!(
                "get {program}: {}, then run oncebitten setup",
                doctor::install_hint(program)
            ),
        );
    }
    if let Some((_, why)) = UNTRIED_PRESETS.iter().find(|(preset, _)| *preset == id) {
        return match listed {
            true => Ok(None),
            false => held(
                (*why).to_owned(),
                format!("run oncebitten init --preset {id}"),
            ),
        };
    }
    let files: Vec<String> = check::git_names(inputs, root, &["ls-files", "-z"])?
        .into_iter()
        .filter(|name| root.join(name).is_file())
        .collect();
    let mut command = command.clone();
    // A dry run writes nothing, so ruff keeps no cache.
    command.push("--no-cache".to_owned());
    let outcome = native::run_scoped(
        &command,
        rule.files.as_deref(),
        &rule.fired_exit_codes,
        rule.fired_output_contains.as_deref(),
        &files,
        root,
    );
    match outcome {
        Outcome::Clean => Ok(None),
        Outcome::CouldNotRun(why) => held(why, "repair that, then run oncebitten setup".to_owned()),
        Outcome::Fired(findings) => {
            let first = findings
                .first()
                .and_then(|found| found.message.lines().next());
            held(
                format!("today's code breaks it: {}", first.unwrap_or_default()),
                "fix every hit, then run oncebitten setup".to_owned(),
            )
        }
    }
}

/// Whether the project config already lists the example `id`.
pub fn lists_preset(root: &Path, id: &str) -> bool {
    fs::read_to_string(init::config_path(root))
        .is_ok_and(|text| text.contains(&format!("\"{id}\"")))
}

/// The presets `init` would enable and the project config with them added;
/// `None` for the config when every preset is already listed. Presets in
/// `leave_off` are dropped unless the config already lists them.
pub fn plan_presets(
    root: &Path,
    leave_off: &[&str],
) -> Result<(init::Plan, PathBuf, Option<MergedConfig>)> {
    let mut plan = init::plan(root);
    let path = init::config_path(root);
    let existing = match fs::read_to_string(&path) {
        Ok(text) => Some(text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error).context(format!("reading {}", path.display())),
    };
    plan.presets
        .retain(|preset| !leave_off.contains(&preset.id) || lists_preset(root, preset.id));
    let ids: Vec<&str> = plan.presets.iter().map(|preset| preset.id).collect();
    let config = init::merged_config(existing.as_deref(), &ids)?;
    Ok((plan, path, config))
}
