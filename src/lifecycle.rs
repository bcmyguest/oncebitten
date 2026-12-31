//! `rules retire`, `rules rollback` and `rules promote`: status and mode
//! changes to the `rule.toml` of a project, local or everywhere rule, made in place so
//! its comments and layout survive.

use std::path::{Component, Path, PathBuf};

use anyhow::{anyhow, bail, Context, Result};

use crate::config::{self, Inputs};
use crate::proof::{self, Replayed};
use crate::proposals;
use crate::registry::{Layer, Resolved, EVERYWHERE_PREFIX};
use crate::rule::{self, Action, Mode, Rule, Status};
use crate::rules::{self, Failure};

pub const RETIRED_REASON: &str = "retired_reason";
const STATUS: &str = "status";
const MODE: &str = "mode";
const STEER: &str = "steer";
const ACTION: &str = "action";

/// The rule.toml a rollback changed, and the git commands that restore an
/// earlier version of its directory.
pub struct RolledBack {
    pub file: PathBuf,
    pub restore: Vec<String>,
}

/// Sets `status = "retired"` and `retired_reason` on a project or local rule.
pub fn retire(inputs: &Inputs, id: &str, reason: &str) -> Result<PathBuf, Failure> {
    if reason.trim().is_empty() {
        return Err(Failure::CouldNotRun(anyhow!("--reason is empty")));
    }
    let resolved = editable_rule(inputs, id, "retire it")?;
    if resolved.rule.status == Status::Retired {
        return Err(Failure::CouldNotRun(anyhow!("`{id}` is already retired")));
    }
    edit(&resolved.rule.file, |document| {
        document[STATUS] = toml_edit::value(Status::Retired.as_str());
        document[RETIRED_REASON] = toml_edit::value(reason);
    })
    .map_err(Failure::CouldNotRun)?;
    Ok(resolved.rule.file)
}

/// The qualified id of `name`, an active rule that a draft with the same reach can replace.
pub fn replaceable(inputs: &Inputs, name: &str, everywhere: bool) -> Result<String, Failure> {
    let of_everywhere = format!("{EVERYWHERE_PREFIX}{name}");
    let named = match everywhere && !name.contains('/') {
        true => &of_everywhere,
        false => name,
    };
    let resolved = editable_rule(inputs, named, "change it")?;
    match (everywhere, resolved.layer == Layer::Everywhere) {
        (false, true) => {
            return Err(Failure::CouldNotRun(anyhow!(
                "`{}` applies everywhere; add --everywhere to change it",
                resolved.id
            )))
        }
        (true, false) => {
            return Err(Failure::CouldNotRun(anyhow!(
                "`{}` covers one repository; draft the new rule without --replaces, then retire the old one there",
                resolved.id
            )))
        }
        _ => {}
    }
    if resolved.rule.status != Status::Active {
        return Err(Failure::CouldNotRun(anyhow!(
            "`{name}` is {}; only an active rule can be replaced",
            resolved.rule.status.as_str()
        )));
    }
    Ok(resolved.id)
}

/// The active rule that retiring or rolling back `id` would turn off; `None` when there is none.
pub fn turns_off(inputs: &Inputs, id: &str) -> Option<Resolved> {
    editable_rule(inputs, id, "turn it off")
        .ok()
        .filter(|found| found.rule.status == Status::Active)
}

/// The rule that promoting `id` would make block; `None` when it would refuse.
pub fn promotable(inputs: &Inputs, id: &str) -> Option<Resolved> {
    turns_off(inputs, id).filter(|found| found.rule.may_block() || found.rule.mode == Mode::Warn)
}

/// Retires `old` because `new` took its place; `None` when it is not on any more.
pub fn replace(inputs: &Inputs, old: &str, new: &str) -> Result<Option<PathBuf>, Failure> {
    let on = rules::beside(inputs, old)?
        .iter()
        .any(|entry| entry.id == old && entry.rule.status == Status::Active);
    if !on {
        return Ok(None);
    }
    retire(inputs, old, &format!("replaced by {new}")).map(Some)
}

/// Returns an active project or local rule to `proposed`. Its files and proof stay.
pub fn rollback(inputs: &Inputs, id: &str) -> Result<RolledBack, Failure> {
    let resolved = editable_rule(inputs, id, "roll it back")?;
    if resolved.rule.status != Status::Active {
        return Err(Failure::CouldNotRun(anyhow!(
            "`{id}` is {}; only an active rule rolls back",
            resolved.rule.status.as_str()
        )));
    }
    edit(&resolved.rule.file, |document| {
        document[STATUS] = toml_edit::value(Status::Proposed.as_str());
    })
    .map_err(Failure::CouldNotRun)?;
    // Neither a gitignored local rule nor one's own has a history to restore from.
    if matches!(resolved.layer, Layer::Local | Layer::Everywhere) {
        return Ok(RolledBack {
            file: resolved.rule.file,
            restore: Vec::new(),
        });
    }
    let repo = config::repo_root(&inputs.cwd)
        .ok_or_else(|| Failure::CouldNotRun(anyhow!("not inside a git repository")))?;
    let dir = resolved
        .rule
        .file
        .parent()
        .and_then(|dir| dir.strip_prefix(&repo).ok())
        .map(slashed)
        .ok_or_else(|| Failure::CouldNotRun(anyhow!("`{id}` lies outside the repository")))?;
    Ok(RolledBack {
        file: resolved.rule.file,
        restore: vec![
            format!("git log --oneline -- {dir}"),
            format!("git restore --source <commit> -- {dir}"),
        ],
    })
}

/// Turns an active `warn` rule into a `block` rule. Its proof stays valid.
/// A reminder on a tool call becomes a refusal and is proved again with this binary.
pub fn promote(inputs: &Inputs, id: &str) -> Result<PathBuf, Failure> {
    let resolved = editable_rule(inputs, id, "promote it")?;
    let rule = resolved.rule;
    if rule.status == Status::Active && rule.may_block() {
        return deny(&rule, |rule| {
            let exe = std::env::current_exe().context("locating the oncebitten binary")?;
            Ok(proof::replay_steer(rule, &exe))
        })
        .map_err(Failure::CouldNotRun);
    }
    if rule.status != Status::Active || rule.mode != Mode::Warn {
        return Err(Failure::CouldNotRun(anyhow!(
            "`{id}` is {} with mode = \"{}\"; only an active rule that warns, or reminds about a command, is promoted",
            rule.status.as_str(),
            rule.mode.as_str()
        )));
    }
    edit(&rule.file, |document| {
        document[MODE] = toml_edit::value(Mode::Block.as_str());
    })
    .map_err(Failure::CouldNotRun)?;
    Ok(rule.file)
}

/// Sets `action = "deny"` on a steer rule; without a new proof the files go back.
pub fn deny<F>(rule: &Rule, prove: F) -> Result<PathBuf>
where
    F: Fn(&Rule) -> Result<Replayed>,
{
    let dir = rule.file.parent().context("the rule has no directory")?;
    let proof_file = dir.join(proof::PROOF_FILE);
    let read = |file: &Path| -> Result<Option<Vec<u8>>> {
        match std::fs::read(file) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error).with_context(|| format!("reading {}", file.display())),
        }
    };
    let before = [
        (rule.file.as_path(), read(&rule.file)?),
        (proof_file.as_path(), read(&proof_file)?),
    ];
    let change = || -> Result<()> {
        edit(&rule.file, |document| {
            document[STEER][ACTION] = toml_edit::value(Action::Deny.as_str());
        })?;
        let denied = rule::load_rule(dir)?;
        match proposals::proven(&denied, &prove(&denied)?) {
            (true, _) => Ok(()),
            (false, note) => bail!(
                "`{}` did not prove as a rule that blocks, so it still reminds: {}",
                rule.id,
                note.unwrap_or_else(|| "no valid proof".to_owned())
            ),
        }
    };
    if let Err(error) = change() {
        for (file, bytes) in before {
            match bytes {
                Some(bytes) => std::fs::write(file, bytes),
                None if file.exists() => std::fs::remove_file(file),
                None => Ok(()),
            }
            .with_context(|| format!("restoring {} after: {error:#}", file.display()))?;
        }
        return Err(error);
    }
    Ok(rule.file.clone())
}

/// `action` reads as an instruction, such as "retire it".
fn editable_rule(inputs: &Inputs, id: &str, action: &str) -> Result<Resolved, Failure> {
    let found = rules::find(inputs, id)?;
    match &found.layer {
        Layer::Local | Layer::Project | Layer::Everywhere => Ok(found),
        Layer::Source(name) => Err(Failure::CouldNotRun(anyhow!(
            "`{id}` comes from rules source `{name}`; {action} in that rules repo, \
             or override it with a project rule that sets overrides = \"{id}\""
        ))),
        Layer::Example => Err(Failure::CouldNotRun(anyhow!(
            "`{id}` is a shipped example; remove it from [rules] use_examples"
        ))),
    }
}

fn edit(file: &Path, change: impl FnOnce(&mut toml_edit::DocumentMut)) -> Result<()> {
    let text =
        std::fs::read_to_string(file).with_context(|| format!("reading {}", file.display()))?;
    let mut document: toml_edit::DocumentMut = text
        .parse()
        .with_context(|| format!("parsing {}", file.display()))?;
    change(&mut document);
    if !document.contains_key(STATUS) {
        bail!("{} lost its status key", file.display());
    }
    std::fs::write(file, document.to_string())
        .with_context(|| format!("writing {}", file.display()))
}

fn slashed(path: &Path) -> String {
    path.components()
        .filter_map(|part| match part {
            Component::Normal(name) => Some(name.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}
