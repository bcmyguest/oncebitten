//! `oncebitten draft diff`: "changed A without B" as a rule. The examples are
//! paths, so they come from the globs and the tracked files.

use std::path::Path;

use anyhow::{bail, Context, Result};
use regex::Regex;

use crate::check;
use crate::config::{self, Inputs};
use crate::drafting::{self, Look, Request};
use crate::engine::diff;

const GLOB_CHARS: [char; 4] = ['*', '?', '[', '{'];
/// Glob syntax and what stands for it in a made-up path, in the order they are replaced.
const SAMPLES: [(&str, &str); 4] = [
    (r"\{([^,}]*)[^}]*\}", "$1"),
    (r"\[(.)[^\]]*\]", "$1"),
    (r"\*+", "example"),
    (r"\?", "x"),
];

/// What a person asks for: a change to `changed` needs one to any of `needs`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asked {
    pub sentence: String,
    pub changed: Vec<String>,
    pub needs: Vec<String>,
    pub id: Option<String>,
    pub replaces: Option<String>,
}

/// The request for `asked`, with a path of this repository as each example where one fits.
pub fn request(inputs: &Inputs, asked: Asked) -> Result<Request> {
    let repo = config::repo_root(&inputs.cwd).context("not inside a git repository")?;
    let globs = |given: &[String]| -> Result<Vec<String>> {
        given.iter().map(|given| glob(&repo, given)).collect()
    };
    let (changed, needs) = (globs(&asked.changed)?, globs(&asked.needs)?);
    let files = tracked(inputs, &repo);
    let is = |globs: &[String]| diff::glob_set(globs).map_err(anyhow::Error::msg);
    let (is_changed, is_needed) = (is(&changed)?, is(&needs)?);
    let blocked = |path: &String| is_changed.is_match(path) && !is_needed.is_match(path);
    let Some(bad) = files
        .iter()
        .cloned()
        .chain(changed.iter().map(|glob| sample(glob)))
        .find(blocked)
    else {
        bail!(
            "no path matches {} and not {}, so the rule could never block; correct --changed or --needs",
            changed.join(", "),
            needs.join(", ")
        );
    };
    let needed = files
        .iter()
        .filter(|path| !is_changed.is_match(path))
        .chain(&files)
        .cloned()
        .chain(needs.iter().map(|glob| sample(glob)))
        .find(|path| is_needed.is_match(path));
    let Some(needed) = needed else {
        bail!(
            "cannot think of a path that matches {}; write --needs as a plain path or a simpler glob",
            needs.join(", ")
        );
    };
    let other = files
        .iter()
        .find(|path| !is_changed.is_match(path) && !is_needed.is_match(path));
    Ok(Request {
        everywhere: false,
        sentence: asked.sentence,
        fixed: format!("{bad}\n{needed}"),
        bad,
        clean: std::iter::once(needed).chain(other.cloned()).collect(),
        look: Look::Change { changed, needs },
        id: asked.id,
        replaces: asked.replaces,
    })
}

/// What the test showed, what else passes, and where the globs look today.
pub fn notes(inputs: &Inputs, request: &Request) -> Vec<String> {
    let Look::Change { changed, needs } = &request.look else {
        return Vec::new();
    };
    let files = config::repo_root(&inputs.cwd).map_or(Vec::new(), |repo| tracked(inputs, &repo));
    let alone: Vec<String> = request
        .clean
        .iter()
        .map(|path| format!("{path} alone"))
        .collect();
    let mut notes = vec![format!("also lets through: {}", alone.join(", "))];
    for (glob, required) in changed
        .iter()
        .map(|glob| (glob, false))
        .chain(needs.iter().map(|glob| (glob, true)))
    {
        let set = diff::glob_set(std::slice::from_ref(glob));
        let count = set.map_or(0, |set| {
            files.iter().filter(|path| set.is_match(path)).count()
        });
        match count {
            0 => notes.push(format!(
                "no tracked file matches {glob} now; check the path"
            )),
            _ if required => {}
            1 => notes.push(format!("1 tracked file matches {glob}")),
            _ => notes.push(format!("{count} tracked files match {glob}")),
        }
    }
    notes.push(format!(
        "it sees which files a push changes, not what changed in them: any edit of {} is enough, in any commit of the push",
        needs.join(" or ")
    ));
    notes
}

fn tracked(inputs: &Inputs, repo: &Path) -> Vec<String> {
    let mut files = check::git_names(inputs, repo, &["ls-files", "-z"]).unwrap_or_default();
    // An example holds one path a line.
    files.retain(|path| path.trim() == path && !path.contains(char::is_control));
    check::without_rule_dirs(files)
}

/// `given` as a glob from the repository root; a path that exists stands for itself.
fn glob(repo: &Path, given: &str) -> Result<String> {
    let mut glob = drafting::repo_glob(repo, given);
    if glob.ends_with('/') {
        glob = format!("{}/**", glob.trim_end_matches('/'));
    }
    if glob.starts_with('/') || glob.contains(':') || glob.split('/').any(|part| part == "..") {
        bail!("`{given}`: give the path from the repository root, such as `src/api/**`");
    }
    let (path, rest) = match glob.strip_suffix("/**") {
        Some(dir) if repo.join(dir).is_dir() => (dir, "/**"),
        _ => (glob.as_str(), ""),
    };
    let plain = !path.contains(GLOB_CHARS) || !repo.join(path).exists();
    Ok(match plain {
        true => glob,
        false => format!("{}{rest}", globset::escape(path)),
    })
}

/// A path that `glob` is likely to match.
fn sample(glob: &str) -> String {
    SAMPLES
        .iter()
        .fold(glob.to_owned(), |path, (pattern, with)| {
            let pattern = Regex::new(pattern).expect("the pattern is a constant");
            pattern.replace_all(&path, *with).into_owned()
        })
}
