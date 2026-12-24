use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::{anyhow, Result};

use crate::rule::{load_rule, Check, Rule, Trigger};

const EXAMPLES_SOURCE: &str = "examples";
const LOCAL_SOURCE: &str = "local";
pub const EVERYWHERE_SOURCE: &str = "everywhere";
pub const EVERYWHERE_PREFIX: &str = "everywhere/";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Layers {
    pub local: Option<PathBuf>,
    pub project: Option<PathBuf>,
    pub sources: Vec<(String, PathBuf)>,
    pub examples: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Layer {
    Local,
    Project,
    Source(String),
    Example,
    /// A person's own, for every directory; no other layer replaces it.
    Everywhere,
}

impl Layer {
    pub fn label(&self) -> &str {
        match self {
            Layer::Local => LOCAL_SOURCE,
            Layer::Project => "project",
            Layer::Source(name) => name,
            Layer::Example => EXAMPLES_SOURCE,
            Layer::Everywhere => EVERYWHERE_SOURCE,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    pub id: String,
    pub layer: Layer,
    pub rule: Rule,
}

pub fn resolve(layers: &Layers) -> Result<Vec<Resolved>, Vec<anyhow::Error>> {
    resolve_with(layers, None, false).map(|(rules, _)| rules)
}

/// Resolves like `resolve`, but a rule directory that fails to load drops only
/// that rule. Returns the valid rules and the load errors of the dropped ones.
/// Clashes among the valid rules still fail.
pub fn resolve_skipping_broken(
    layers: &Layers,
) -> Result<(Vec<Resolved>, Vec<anyhow::Error>), Vec<anyhow::Error>> {
    resolve_with(layers, None, true)
}

/// The rules in `dir` that apply everywhere, and what is wrong with the others.
/// They resolve apart from the layers of a repository, so nothing there touches them.
pub fn resolve_everywhere(dir: &Path) -> (Vec<Resolved>, Vec<anyhow::Error>) {
    if !dir.exists() {
        return (Vec::new(), Vec::new());
    }
    let (loaded, mut errors) = load_dir(dir);
    let (rules, others): (Vec<Rule>, Vec<Rule>) = loaded
        .into_iter()
        .partition(|rule| matches!(rule.check, Check::Steer(_)));
    errors.extend(others.iter().map(|rule| {
        anyhow!(
            "{}: only a rule about commands, tool calls or prompts applies everywhere; put this one in a repository",
            rule.file.display()
        )
    }));
    let rules = rules.into_iter().map(|rule| Resolved {
        id: format!("{EVERYWHERE_SOURCE}/{}", rule.id),
        layer: Layer::Everywhere,
        rule,
    });
    (rules.collect(), errors)
}

/// `main_local` is the local layer of the main checkout, given in a linked
/// worktree: its rules join the worktree's own, which win a shared id, and rules
/// for the main checkout only are left out unless they judge commands.
pub fn resolve_with(
    layers: &Layers,
    main_local: Option<&Path>,
    skip_broken: bool,
) -> Result<(Vec<Resolved>, Vec<anyhow::Error>), Vec<anyhow::Error>> {
    let mut errors = Vec::new();
    let mut broken = Vec::new();
    let mut load = |dir: &Path| take(load_dir(dir), &mut broken);
    let mut local = layers.local.as_deref().map(&mut load).unwrap_or_default();
    if let Some(dir) = main_local.filter(|dir| dir.is_dir()) {
        for rule in load(dir) {
            if !local.iter().any(|own| own.id == rule.id) {
                local.push(rule);
            }
        }
    }
    let project = layers.project.as_deref().map(&mut load).unwrap_or_default();
    let mut candidates = Vec::new();
    for (name, dir) in &layers.sources {
        for rule in load(dir) {
            candidates.push(Resolved {
                id: format!("{name}/{}", rule.id),
                layer: Layer::Source(name.clone()),
                rule,
            });
        }
    }
    for rule in layers
        .examples
        .as_deref()
        .map(&mut load)
        .unwrap_or_default()
    {
        candidates.push(Resolved {
            id: format!("{EXAMPLES_SOURCE}/{}", rule.id),
            layer: Layer::Example,
            rule,
        });
    }
    let locals: Vec<Resolved> = local
        .into_iter()
        .map(|rule| Resolved {
            id: format!("{LOCAL_SOURCE}/{}", rule.id),
            layer: Layer::Local,
            rule,
        })
        .collect();
    let mut skipped = if skip_broken {
        broken
    } else {
        errors = broken;
        Vec::new()
    };
    if !errors.is_empty() {
        return Err(errors);
    }

    let mut owners: BTreeMap<&str, &Resolved> = BTreeMap::new();
    for candidate in locals.iter().chain(&candidates) {
        if let Some(first) = owners.insert(candidate.id.as_str(), candidate) {
            errors.push(anyhow!(
                "`{}` is defined twice: {} and {}",
                candidate.id,
                first.rule.file.display(),
                candidate.rule.file.display()
            ));
        }
    }

    let project_ids: BTreeSet<String> = project.iter().map(|rule| rule.id.clone()).collect();
    let source_ids: BTreeSet<String> = candidates
        .iter()
        .filter(|c| c.layer != Layer::Example)
        .map(|c| c.rule.id.clone())
        .collect();
    // A local rule that repeats a shared rule's bare id yields to it, unless
    // it overrides a rule with that same bare id on purpose.
    let kept: Vec<Resolved> = locals
        .into_iter()
        .filter(|resolved| {
            let id = resolved.rule.id.as_str();
            let clashes = project_ids.contains(id) || source_ids.contains(id);
            let overrides_same_id = resolved
                .rule
                .overrides
                .as_ref()
                .and_then(|o| o.target.split_once('/'))
                .is_some_and(|(_, bare)| bare == id);
            !clashes || overrides_same_id
        })
        .collect();
    let local_ids: BTreeSet<String> = kept.iter().map(|r| r.rule.id.clone()).collect();

    let mut replaced: BTreeSet<String> = BTreeSet::new();
    for rule in kept.iter().map(|l| &l.rule).chain(&project) {
        let Some(overrides) = &rule.overrides else {
            continue;
        };
        let why = if overrides.target.starts_with(EVERYWHERE_PREFIX) {
            "a person's own rule for every directory; a repository cannot change it, so it still applies"
        } else if !candidates.iter().any(|c| c.id == overrides.target) {
            "which names no source or example rule"
        } else {
            replaced.insert(overrides.target.clone());
            continue;
        };
        let error = anyhow!(
            "{}: overrides `{}`, {why}",
            rule.file.display(),
            overrides.target
        );
        // The target may lie in a source that did not load; the rule itself is sound.
        match skip_broken {
            true => skipped.push(error),
            false => errors.push(error),
        }
    }
    for rule in &project {
        let target = rule.overrides.as_ref().map(|o| o.target.as_str());
        for candidate in candidates
            .iter()
            .filter(|c| c.layer != Layer::Example && c.rule.id == rule.id)
        {
            if target != Some(candidate.id.as_str()) {
                errors.push(anyhow!(
                    "{}: project rule `{}` clashes with `{}`; add overrides = \"{}\" and a reason",
                    rule.file.display(),
                    rule.id,
                    candidate.id,
                    candidate.id
                ));
            }
        }
    }
    if !errors.is_empty() {
        return Err(errors);
    }

    let mut out = kept;
    out.extend(project.into_iter().map(|rule| Resolved {
        id: rule.id.clone(),
        layer: Layer::Project,
        rule,
    }));
    for candidate in candidates {
        if replaced.contains(candidate.id.as_str()) {
            continue;
        }
        let shadowed = candidate.layer == Layer::Example
            && (project_ids.contains(candidate.rule.id.as_str())
                || local_ids.contains(candidate.rule.id.as_str())
                || source_ids.contains(candidate.rule.id.as_str()));
        if !shadowed {
            out.push(candidate);
        }
    }
    // Last, so that a rule left out here still replaces the one it overrides.
    out.retain(|r| main_local.is_none() || r.rule.checkout.is_none() || judges_commands(&r.rule));
    Ok((out, skipped))
}

/// Whether the rule reads command lines: `checkout` then judges the directory
/// each command acts on, not the session's.
fn judges_commands(rule: &Rule) -> bool {
    matches!(
        &rule.check,
        Check::Steer(steer) if matches!(steer.trigger, Trigger::Tool { command: Some(_), .. })
    )
}

fn take(loaded: (Vec<Rule>, Vec<anyhow::Error>), errors: &mut Vec<anyhow::Error>) -> Vec<Rule> {
    errors.extend(loaded.1);
    loaded.0
}

fn load_dir(dir: &Path) -> (Vec<Rule>, Vec<anyhow::Error>) {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) => {
            return (
                Vec::new(),
                vec![anyhow!("reading {}: {error}", dir.display())],
            )
        }
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.is_dir() && !is_hidden(path))
        .collect();
    paths.sort();
    let mut rules = Vec::new();
    let mut errors = Vec::new();
    for path in paths {
        match load_rule(&path) {
            Ok(rule) => rules.push(rule),
            Err(error) => errors.push(error),
        }
    }
    (rules, errors)
}

fn is_hidden(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.starts_with('.'))
}
