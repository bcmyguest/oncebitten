//! Which waiting drafts are held back from a person, and why. The reasons are
//! worked out on each read, so an old draft is judged as a new one is and a
//! repaired one comes back.

use std::path::Path;

use anyhow::Result;

use crate::corrections::learn;
use crate::drafting;
use crate::proposals::{Kind, ProposalRow, State};
use crate::replay::CORPUS_DIR;
use crate::rule::{self, Check};
use crate::store::Store;

/// Places in the current code a draft may match and still be shown.
pub const MAX_PLACES: i64 = 20;
const GLOB_CHARS: [char; 6] = ['*', '?', '[', ']', '{', '}'];

/// Why `row` is held back, or `None` when a person should see it. Findings,
/// decided and delivered rows never are; nor is a draft a person asked for by
/// name, unless its rule folder is gone.
pub fn reason(store: &Store, row: &ProposalRow) -> Result<Option<String>> {
    if row.kind != Kind::Proposal || row.state != State::Waiting || row.target.is_some() {
        return Ok(None);
    }
    let mut why = Vec::new();
    let dir = row.dir.as_deref().filter(|dir| dir.is_dir());
    if dir.is_none() {
        why.push("its rule folder is gone".to_owned());
    }
    let origins = store.event_origins(&row.occurrences)?;
    if origins.iter().any(|(host, _)| host == drafting::HOST) {
        return Ok(why.pop());
    }
    let check = dir
        .and_then(|dir| rule::load_rule(dir).ok())
        .map(|rule| rule.check);
    let mined = !origins.is_empty() && origins.iter().all(|(host, _)| host == learn::HOST);
    match &row.hits {
        Some(hits) if hits.count > MAX_PLACES => why.push(format!(
            "it matches {} places, more than {MAX_PLACES}",
            hits.count
        )),
        Some(hits) if hits.count == 0 && mined => {
            why.push("the code it names is gone: it matches nothing".to_owned());
        }
        _ => {}
    }
    // A path no commit is known to have held may be one the rule asks for.
    if let Some(path) = check
        .as_ref()
        .filter(|_| mined)
        .and_then(|check| missing_path(Path::new(&row.repo), check))
    {
        why.push(format!("the code it names is gone: no `{path}`"));
    }
    if mined && one_commit(&origins) {
        why.push("it describes one change: all its evidence is one commit".to_owned());
    }
    // Replay reads no corpus for steer and judge rules.
    let replayed = !matches!(check, None | Some(Check::Steer(_) | Check::Judge { .. }));
    if replayed && !dir.is_some_and(|dir| has_files(&dir.join(CORPUS_DIR))) {
        why.push("it has no extra example that must not fire".to_owned());
    }
    Ok((!why.is_empty()).then(|| why.join("; ")))
}

fn one_commit(origins: &[(String, Option<String>)]) -> bool {
    let first = &origins[0].1;
    first.is_some() && origins.iter().all(|(_, commit)| commit == first)
}

/// The first plain path a diff rule names that `repo` no longer holds.
fn missing_path(repo: &Path, check: &Check) -> Option<String> {
    let Check::Diff {
        when_changed,
        require_changed,
    } = check
    else {
        return None;
    };
    when_changed
        .iter()
        .chain(require_changed)
        .find(|path| !path.contains(GLOB_CHARS) && !repo.join(path).exists())
        .cloned()
}

fn has_files(dir: &Path) -> bool {
    std::fs::read_dir(dir).is_ok_and(|mut entries| entries.next().is_some())
}
