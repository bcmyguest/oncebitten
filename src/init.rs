//! `oncebitten init`: detects a repository's tools and enables the shipped presets that wrap them.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use toml_edit::{Array, DocumentMut, Item, Table};

use crate::check;
use crate::config::Inputs;

pub const PROJECT_DIR: &str = ".oncebitten";
pub const CONFIG_FILE: &str = "config.toml";
/// The `.git/info/exclude` line of personal mode.
pub const PERSONAL_EXCLUDE: &str = ".oncebitten/";

/// The same line as setup writes it, marked so `setup --remove` knows it.
const SETUP_EXCLUDE: &str =
    "# From `oncebitten setup`; `oncebitten setup --share` takes this and the next line out.\n.oncebitten/\n";

const CONFIG_TEMPLATE: &str =
    "# oncebitten project config; settings: docs/configuration.md\n\n[rules]\nuse_examples = []\n";
const PRE_COMMIT_CONFIGS: [&str; 3] = [
    ".pre-commit-config.yaml",
    ".pre-commit-config.yml",
    "prek.toml",
];
const RUFF_CONFIGS: [&str; 2] = ["ruff.toml", ".ruff.toml"];
const ESLINT_CONFIGS: [&str; 10] = [
    "eslint.config.js",
    "eslint.config.mjs",
    "eslint.config.cjs",
    "eslint.config.ts",
    ".eslintrc",
    ".eslintrc.js",
    ".eslintrc.cjs",
    ".eslintrc.json",
    ".eslintrc.yml",
    ".eslintrc.yaml",
];
const CLIPPY_CONFIGS: [&str; 2] = ["clippy.toml", ".clippy.toml"];
const ACYCLIC_CONTRACT: &str = "acyclic-siblings";
const GATE_HOOK: &str = "oncebitten-gate";
/// Tools `tooling` reports beside the ones `plan` detects; no preset wraps them.
const EXTRA_TOOLS: [(&str, &[&str]); 4] = [
    ("tsc", &["tsconfig.json"]),
    ("biome", &["biome.json", "biome.jsonc"]),
    ("danger", &["dangerfile.ts", "dangerfile.js", "Dangerfile"]),
    ("cargo", &["Cargo.toml"]),
];

/// A tool the repository uses and the file that shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tool {
    pub name: &'static str,
    pub evidence: String,
}

/// A shipped example to enable and the tool that justifies it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Preset {
    pub id: &'static str,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub tools: Vec<Tool>,
    pub presets: Vec<Preset>,
    pub notes: Vec<String>,
}

/// Reads the repository root and returns what it uses and the presets that fit.
pub fn plan(root: &Path) -> Plan {
    let read = |name: &str| fs::read_to_string(root.join(name)).ok();
    let pyproject = read("pyproject.toml");
    let pyproject_tool = |key: &str| {
        pyproject
            .as_deref()
            .and_then(|text| toml::from_str::<toml::Table>(text).ok())
            .is_some_and(|table| table.get("tool").and_then(|tool| tool.get(key)).is_some())
    };
    let package_json = read("package.json");
    let pre_commit = PRE_COMMIT_CONFIGS
        .iter()
        .find_map(|name| read(name).map(|text| (*name, text)));

    let mut tools = Vec::new();
    let mut found = |name: &'static str, evidence: Option<&str>| {
        if let Some(evidence) = evidence {
            tools.push(Tool {
                name,
                evidence: evidence.to_owned(),
            });
        }
    };
    let first_file =
        |names: &[&'static str]| names.iter().copied().find(|name| root.join(name).is_file());

    found(
        "ruff",
        first_file(&RUFF_CONFIGS)
            .or(pyproject_tool("ruff").then_some("pyproject.toml"))
            .or(pre_commit
                .as_ref()
                .filter(|(_, text)| text.contains("ruff"))
                .map(|(name, _)| *name)),
    );
    let import_linter = [
        (".importlinter", read(".importlinter")),
        (
            "setup.cfg",
            read("setup.cfg").filter(|text| text.contains("[importlinter")),
        ),
        (
            "pyproject.toml",
            pyproject.clone().filter(|_| pyproject_tool("importlinter")),
        ),
    ]
    .into_iter()
    .find_map(|(name, text)| text.map(|text| (name, text)));
    found(
        "import-linter",
        import_linter.as_ref().map(|(name, _)| *name),
    );
    found(
        "clippy",
        first_file(&["Cargo.toml"]).or(first_file(&CLIPPY_CONFIGS)),
    );
    found(
        "eslint",
        first_file(&ESLINT_CONFIGS).or(package_json
            .as_deref()
            .filter(|text| text.contains("\"eslint\""))
            .map(|_| "package.json")),
    );
    found("pre-commit", pre_commit.as_ref().map(|(name, _)| *name));
    found("python", first_file(&["pyproject.toml"]));
    found("node", first_file(&["package.json"]));

    let mut presets = Vec::new();
    let mut notes = Vec::new();
    for tool in &tools {
        let reason = format!("{} ({})", tool.name, tool.evidence);
        let ids: &[&'static str] = match tool.name {
            "ruff" => &["py-complexity", "py-banned-api"],
            "clippy" => &["rust-no-unwrap"],
            "import-linter" => match &import_linter {
                Some((_, text)) if text.contains(ACYCLIC_CONTRACT) => &["py-acyclic-siblings"],
                _ => {
                    notes.push(format!(
                        "import-linter: add a contract with id `{ACYCLIC_CONTRACT}` to use py-acyclic-siblings (docs/rules.md#python-presets)"
                    ));
                    &[]
                }
            },
            "eslint" => {
                notes.push("eslint: no shipped preset".to_owned());
                &[]
            }
            _ => &[],
        };
        presets.extend(ids.iter().map(|id| Preset {
            id,
            reason: reason.clone(),
        }));
    }
    if let Some((name, text)) = &pre_commit {
        if !text.contains(GATE_HOOK) {
            notes.push(format!(
                "{name}: add the `{GATE_HOOK}` pre-push hook (docs/gate.md#pre-push-hook)"
            ));
        }
    }
    Plan {
        tools,
        presets,
        notes,
    }
}

/// One line per tool the repository uses, `package.json` script and
/// pre-commit hook id, so an agent can propose a native rule that runs one.
pub fn tooling(root: &Path) -> Vec<String> {
    let mut lines: Vec<String> = plan(root)
        .tools
        .iter()
        .map(|tool| format!("tool: {} ({})", tool.name, tool.evidence))
        .collect();
    for (name, files) in EXTRA_TOOLS {
        if let Some(file) = files.iter().find(|file| root.join(file).is_file()) {
            lines.push(format!("tool: {name} ({file})"));
        }
    }
    let package = fs::read_to_string(root.join("package.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok());
    if let Some(scripts) = package.as_ref().and_then(|p| p["scripts"].as_object()) {
        for (name, command) in scripts {
            let command = command.as_str().unwrap_or_default();
            lines.push(format!("package.json script {name}: {command}"));
        }
    }
    if let Some((name, text)) = PRE_COMMIT_CONFIGS
        .iter()
        .find_map(|name| fs::read_to_string(root.join(name)).ok().map(|t| (*name, t)))
    {
        for id in hook_ids(&text) {
            lines.push(format!("{name} hook: {id}"));
        }
    }
    lines
}

/// Hook ids in a pre-commit YAML (`- id: x`, `id: x`) or prek TOML (`id = "x"`) file.
fn hook_ids(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|line| {
            let line = line.trim().trim_start_matches("- ").trim();
            let rest = line
                .strip_prefix("id:")
                .or_else(|| line.strip_prefix("id ="))?;
            let id = rest.trim().trim_matches(['"', '\'']);
            (!id.is_empty()).then(|| id.to_owned())
        })
        .collect()
}

pub fn config_path(root: &Path) -> PathBuf {
    root.join(PROJECT_DIR).join(CONFIG_FILE)
}

/// `existing` config text with the unlisted `ids` appended to `rules.use_examples`, and those ids; `None` when all are listed.
pub fn merged_config(
    existing: Option<&str>,
    ids: &[&str],
) -> Result<Option<(String, Vec<String>)>> {
    let mut doc: DocumentMut = match existing {
        Some(text) => text.parse().context("parsing the project config")?,
        None => CONFIG_TEMPLATE
            .parse()
            .context("parsing the config template")?,
    };
    let rules = doc
        .entry("rules")
        .or_insert_with(|| Item::Table(Table::new()))
        .as_table_like_mut()
        .context("`rules` in the project config is not a table")?;
    let Some(list) = rules
        .entry("use_examples")
        .or_insert(Item::Value(Array::new().into()))
        .as_array_mut()
    else {
        bail!("`rules.use_examples` in the project config is not an array");
    };
    let mut added = Vec::new();
    for id in ids {
        if !list.iter().any(|value| value.as_str() == Some(id)) {
            list.push(*id);
            added.push((*id).to_owned());
        }
    }
    Ok((!added.is_empty()).then(|| (doc.to_string(), added)))
}

/// `existing` exclude text with the personal-mode line appended, or `None` when present.
pub fn excluded(existing: &str) -> Option<String> {
    excluded_with(existing, &format!("{PERSONAL_EXCLUDE}\n"))
}

/// As `excluded`, with the mark that lets `unexcluded` take it out again.
pub fn excluded_by_setup(existing: &str) -> Option<String> {
    excluded_with(existing, SETUP_EXCLUDE)
}

/// `existing` without the lines setup wrote, or `None` when they are not there.
pub fn unexcluded(existing: &str) -> Option<String> {
    existing
        .contains(SETUP_EXCLUDE)
        .then(|| existing.replacen(SETUP_EXCLUDE, "", 1))
}

fn excluded_with(existing: &str, line: &str) -> Option<String> {
    let covered = existing.lines().map(str::trim).any(|line| {
        matches!(
            line,
            ".oncebitten" | ".oncebitten/" | "/.oncebitten" | "/.oncebitten/"
        )
    });
    if covered {
        return None;
    }
    let mut text = existing.to_owned();
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(line);
    Some(text)
}

/// The repository's `info/exclude`, which a linked worktree shares with its main checkout.
pub fn exclude_path(inputs: &Inputs, root: &Path) -> Result<PathBuf> {
    let path = check::git_paths(inputs, root, &["rev-parse", "--git-path", "info/exclude"])?
        .into_iter()
        .next()
        .context("git rev-parse printed no path")?;
    Ok(root.join(path))
}

/// Whether git already tracks files under `.oncebitten/`, which an exclude line does not untrack.
pub fn project_dir_tracked(inputs: &Inputs, root: &Path) -> Result<bool> {
    Ok(!check::git_names(inputs, root, &["ls-files", "-z", "--", PROJECT_DIR])?.is_empty())
}

/// Writes `text` to `path`, creating its parent directories.
pub fn write(path: &Path, text: &str) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    }
    fs::write(path, text).with_context(|| format!("writing {}", path.display()))
}
