//! The agent settings files and folders that setup created, recorded beside the
//! store, so that `setup --remove` deletes one that ends up empty and no other.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::config::Platform;
use crate::init;
use crate::store;

const FILE: &str = "created-settings.json";

pub fn record_path(vars: &BTreeMap<String, String>) -> Result<PathBuf> {
    Ok(store::events_db_path_for(vars, Platform::current())?.with_file_name(FILE))
}

/// Empty when setup recorded nothing.
pub fn read(vars: &BTreeMap<String, String>) -> Result<BTreeSet<PathBuf>> {
    let path = record_path(vars)?;
    match fs::read_to_string(&path) {
        Ok(text) => {
            serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(BTreeSet::new()),
        Err(error) => Err(error).with_context(|| format!("reading {}", path.display())),
    }
}

/// Records each folder above `paths` that does not exist yet, and with `files`
/// each absent path itself.
pub fn record<'a>(
    vars: &BTreeMap<String, String>,
    paths: impl Iterator<Item = &'a Path>,
    files: bool,
) -> Result<()> {
    let absent: Vec<PathBuf> = paths
        .flat_map(|path| path.ancestors().skip(usize::from(!files)))
        .filter(|path| !path.as_os_str().is_empty() && path.symlink_metadata().is_err())
        .map(Path::to_owned)
        .collect();
    if absent.is_empty() {
        return Ok(());
    }
    let mut all = read(vars)?;
    all.extend(absent);
    init::write(&record_path(vars)?, &serde_json::to_string_pretty(&all)?)
}

/// Drops `path` from the record, and the record with its last path.
pub fn forget(record: &Path, path: &Path) -> Result<()> {
    let Ok(text) = fs::read_to_string(record) else {
        return Ok(());
    };
    let mut all: BTreeSet<PathBuf> = serde_json::from_str(&text)?;
    all.remove(path);
    if !all.is_empty() {
        return init::write(record, &serde_json::to_string_pretty(&all)?);
    }
    fs::remove_file(record).with_context(|| format!("cannot delete {}", record.display()))
}
