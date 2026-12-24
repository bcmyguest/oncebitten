use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context, Result};
use include_dir::{include_dir, Dir};

use crate::baseline::LOCAL_PREFIX;
use crate::config::{self, Config, Inputs, Platform, Source};
use crate::hooks;
use crate::lockfile::{self, LockedSource, Lockfile};
use crate::registry::{
    resolve_everywhere, resolve_with, Layer, Layers, Resolved, EVERYWHERE_PREFIX,
};
use crate::rule::Status;
use crate::sources::{checkout_locked, git, is_cloned, sources_root, sync_source};

const PROJECT_DIR: &str = ".oncebitten";
const PROJECT_RULES: &str = "rules";
const LOCAL_RULES: &str = "rules.local";
/// Beside the user config file.
const EVERYWHERE_RULES: &str = "rules";
const LOCAL_IGNORE_LINES: [&str; 2] = ["rules.local/", crate::baseline::LOCAL_BASELINE_FILE];
/// Under the sources root; a leading dot keeps it apart from source names.
const SHIPPED_DIR: &str = ".shipped-examples";
static EXAMPLES: Dir<'static> = include_dir!("$CARGO_MANIFEST_DIR/examples");

#[derive(Debug)]
pub enum Failure {
    Invalid(Vec<anyhow::Error>),
    CouldNotRun(anyhow::Error),
}

/// What a drafted rule covers: one repository, or every directory of this account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Home {
    Repo(PathBuf),
    /// The person's config folder.
    Everywhere(PathBuf),
}

impl Home {
    pub fn everywhere(vars: &BTreeMap<String, String>) -> Result<Home> {
        let file = config::user_config_path(vars)?;
        let dir = file.parent().context("the user config has no folder")?;
        Ok(Home::Everywhere(dir.to_path_buf()))
    }

    pub fn path(&self) -> &Path {
        match self {
            Home::Repo(dir) | Home::Everywhere(dir) => dir,
        }
    }

    /// The home of a rule drafted here.
    pub fn of_draft(inputs: &Inputs, everywhere: bool) -> Result<Home> {
        match everywhere {
            true => Home::everywhere(&inputs.vars),
            false => repo_root(inputs).map(Home::Repo),
        }
    }

    /// Where its drafts and accepted rules lie.
    pub fn rules_dir(&self) -> PathBuf {
        match self {
            Home::Repo(repo) => repo.join(PROJECT_DIR).join(LOCAL_RULES),
            Home::Everywhere(dir) => dir.join(EVERYWHERE_RULES),
        }
    }

    /// The rules a new one must fit in with.
    pub fn load(&self, inputs: &Inputs) -> Result<Vec<Resolved>, Failure> {
        match self {
            Home::Repo(_) => load(inputs, false),
            Home::Everywhere(_) => strict(everywhere(&inputs.vars)),
        }
    }
}

/// Whether the rule directory `dir` is of a rule that applies everywhere.
pub fn is_everywhere(vars: &BTreeMap<String, String>, dir: &Path) -> bool {
    let real = |dir: &Path| std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    let of = dir.parent().map(real);
    Home::everywhere(vars).is_ok_and(|home| of == Some(real(&home.rules_dir())))
}

/// The rules that apply everywhere, and what is wrong with those that do not load.
pub fn everywhere(vars: &BTreeMap<String, String>) -> (Vec<Resolved>, Vec<anyhow::Error>) {
    match Home::everywhere(vars) {
        Ok(home) => resolve_everywhere(&home.rules_dir()),
        Err(error) => (Vec::new(), vec![error]),
    }
}

fn strict((rules, errors): (Vec<Resolved>, Vec<anyhow::Error>)) -> Result<Vec<Resolved>, Failure> {
    match errors.is_empty() {
        true => Ok(rules),
        false => Err(Failure::Invalid(errors)),
    }
}

pub fn sync(inputs: &Inputs) -> Result<()> {
    let loaded = config::load(inputs)?;
    let repo = repo_root(inputs)?;
    let root = sources_root(&inputs.vars, Platform::current())?;
    let mut lock = Lockfile::default();
    for source in &loaded.config.rules.sources {
        let commit = sync_source(
            &inputs.vars,
            &root,
            &source.name,
            &source.url,
            source.rev.as_deref(),
        )?;
        lock.source.push(LockedSource {
            name: source.name.clone(),
            url: source.url.clone(),
            commit,
        });
    }
    ensure_local_ignored(&repo)?;
    lockfile::write(&repo, &lock)
}

/// Keeps `<repo>/.oncebitten/.gitignore` ignoring `rules.local/` and
/// `baseline.local.json`. Creates the file, or appends the lines that are
/// missing; existing lines stay.
pub fn ensure_local_ignored(repo: &Path) -> Result<()> {
    let dir = repo.join(PROJECT_DIR);
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    let path = dir.join(".gitignore");
    let mut text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(error).with_context(|| format!("reading {}", path.display())),
    };
    for line in LOCAL_IGNORE_LINES {
        if text.lines().any(|have| have.trim_end_matches('\r') == line) {
            continue;
        }
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(line);
        text.push('\n');
    }
    std::fs::write(&path, text).with_context(|| format!("writing {}", path.display()))
}

/// Whether the file holds only the lines `ensure_local_ignored` writes.
pub fn is_local_ignore(path: &Path) -> bool {
    std::fs::read_to_string(path)
        .is_ok_and(|text| text.lines().all(|line| LOCAL_IGNORE_LINES.contains(&line)))
}

/// Checks out each source at its `rules.lock` commit. Never fetches, never writes the lock.
pub fn sync_frozen(inputs: &Inputs) -> Result<(), Failure> {
    let loaded = config::load(inputs).map_err(Failure::CouldNotRun)?;
    let repo = repo_root(inputs).map_err(Failure::CouldNotRun)?;
    let root = sources_root(&inputs.vars, Platform::current()).map_err(Failure::CouldNotRun)?;
    let lock = lockfile::read(&repo).map_err(|error| {
        Failure::CouldNotRun(error.context("--frozen needs rules.lock; run oncebitten rules sync"))
    })?;
    let pinned = pair_locked(&loaded.config.rules.sources, &lock).map_err(Failure::CouldNotRun)?;
    for (source, LockedSource { commit, .. }) in pinned {
        checkout_locked(&inputs.vars, &root, &source.name, &source.url, commit).map_err(
            |error| {
                Failure::CouldNotRun(error.context(format!(
                    "source `{}` cannot be checked out at {commit}",
                    source.name
                )))
            },
        )?;
    }
    Ok(())
}

/// Pairs each configured source with its `rules.lock` entry. Fails when one
/// side names a source the other lacks, or when the URLs differ.
pub fn pair_locked<'a>(
    sources: &'a [Source],
    lock: &'a Lockfile,
) -> Result<Vec<(&'a Source, &'a LockedSource)>> {
    for entry in &lock.source {
        if !sources.iter().any(|source| source.name == entry.name) {
            bail!(
                "rules.lock pins source `{}`, which the config does not name",
                entry.name
            );
        }
    }
    let mut pinned = Vec::new();
    for source in sources {
        let Some(entry) = lock.source.iter().find(|entry| entry.name == source.name) else {
            bail!("rules.lock has no entry for source `{}`", source.name);
        };
        if entry.url != source.url {
            bail!(
                "rules.lock pins `{}` for source `{}`, but the config names `{}`",
                entry.url,
                source.name,
                source.url
            );
        }
        pinned.push((source, entry));
    }
    Ok(pinned)
}

pub fn is_shipped_example(id: &str) -> bool {
    EXAMPLES
        .dirs()
        .any(|dir| dir.path() == std::path::Path::new(id))
}

/// A file of a shipped example, such as its `check.yml`.
pub fn example_text(id: &str, name: &str) -> Option<&'static str> {
    EXAMPLES
        .get_file(std::path::Path::new(id).join(name))?
        .contents_utf8()
}

/// The shipped example `id` as an active rule, whether or not a config lists it.
pub fn example(id: &str) -> Result<Resolved> {
    let scratch = tempfile::tempdir().context("creating a scratch directory")?;
    let dir = examples_dir(scratch.path(), &[id.to_owned()])?.context("no example")?;
    let mut rule = crate::rule::load_rule(&dir.join(id))?;
    rule.status = Status::Active;
    Ok(Resolved {
        id: rule.id.clone(),
        layer: Layer::Example,
        rule,
    })
}

pub fn load(inputs: &Inputs, ci: bool) -> Result<Vec<Resolved>, Failure> {
    load_with(inputs, ci, false).map(|(rules, _)| rules)
}

/// Every rule that applies in `inputs.cwd`: those that apply everywhere, then the
/// repository's, if there is one.
pub fn load_here(inputs: &Inputs) -> Result<Vec<Resolved>, Failure> {
    let mut rules = strict(everywhere(&inputs.vars))?;
    if rules.is_empty() || config::repo_root(&inputs.cwd).is_some() {
        rules.extend(load(inputs, false)?);
    }
    Ok(rules)
}

/// The rules of `load_here` that load, for a summary.
pub fn known_here(inputs: &Inputs) -> Vec<Resolved> {
    let (mut rules, _) = everywhere(&inputs.vars);
    if let Ok((own, _)) = load_skipping_broken(inputs) {
        rules.extend(own);
    }
    rules
}

/// The rule that `name` means here. One that applies everywhere is found
/// whatever is wrong with the repository or its neighbours.
pub fn find(inputs: &Inputs, name: &str) -> Result<Resolved, Failure> {
    let (rules, errors) = everywhere(&inputs.vars);
    if name.starts_with(EVERYWHERE_PREFIX) {
        return match named(&rules, name) {
            Err(_) if !errors.is_empty() => Err(Failure::Invalid(errors)),
            found => found.cloned(),
        };
    }
    let anywhere = || named(&rules, &format!("{EVERYWHERE_PREFIX}{name}")).cloned();
    if !rules.is_empty() && config::repo_root(&inputs.cwd).is_none() {
        return anywhere();
    }
    named(&load(inputs, false)?, name)
        .cloned()
        .or_else(|error| anywhere().map_err(|_| error))
}

/// The rules among which `id`, a full id, is looked up.
pub fn beside(inputs: &Inputs, id: &str) -> Result<Vec<Resolved>, Failure> {
    match id.starts_with(EVERYWHERE_PREFIX) {
        true => Ok(everywhere(&inputs.vars).0),
        false => load(inputs, false),
    }
}

/// The rule a person means by `name`: its id, or a local rule's name as `draft` prints it.
pub fn named<'a>(rules: &'a [Resolved], name: &str) -> Result<&'a Resolved, Failure> {
    let local = format!("{LOCAL_PREFIX}{name}");
    let by_id = |id: &str| rules.iter().find(|entry| entry.id == id);
    by_id(name).or_else(|| by_id(&local)).ok_or_else(|| {
        Failure::CouldNotRun(anyhow!("no rule named `{name}`; see oncebitten rules list"))
    })
}

/// Loads like `load`, but a rule that fails to load, a source that is not cloned, or a
/// listed example this version does not ship, is dropped and reported in the second element.
pub fn load_skipping_broken(
    inputs: &Inputs,
) -> Result<(Vec<Resolved>, Vec<anyhow::Error>), Failure> {
    load_with(inputs, false, true)
}

/// Loads the shared rules of a commit written to `project`, with each source at
/// the directory `sources` names. `root` is the sources root. The local layer is
/// that of the checkout `machine`, if any.
pub fn load_exported(
    config: &Config,
    project: &Path,
    sources: Vec<(String, PathBuf)>,
    root: &Path,
    machine: Option<&Path>,
) -> Result<Vec<Resolved>, Failure> {
    let (local, main_local) = machine.map(local_layers).unwrap_or_default();
    let rules = project.join(PROJECT_DIR).join(PROJECT_RULES);
    let layers = Layers {
        local,
        project: rules.is_dir().then_some(rules),
        sources,
        examples: examples_dir(root, &config.rules.use_examples).map_err(Failure::CouldNotRun)?,
    };
    let (mut rules, _) =
        resolve_with(&layers, main_local.as_deref(), false).map_err(Failure::Invalid)?;
    activate_examples(&mut rules);
    Ok(rules)
}

/// The local rules of the checkout at `repo` and, in a linked worktree, the main checkout's.
fn local_layers(repo: &Path) -> (Option<PathBuf>, Option<PathBuf>) {
    let layer = |repo: &Path| repo.join(PROJECT_DIR).join(LOCAL_RULES);
    let own = layer(repo);
    let main = config::main_repo(repo);
    (
        own.is_dir().then_some(own),
        (main != repo).then(|| layer(&main)),
    )
}

/// The clone of each configured source as it is on this machine.
pub fn cloned(config: &Config, root: &Path) -> Result<Vec<(String, PathBuf)>> {
    config
        .rules
        .sources
        .iter()
        .map(|source| clone_of(source, root))
        .collect()
}

fn clone_of(source: &Source, root: &Path) -> Result<(String, PathBuf)> {
    let dir = root.join(&source.name);
    if !is_cloned(&dir) {
        bail!(
            "source `{}` is not cloned; run {} rules sync",
            source.name,
            hooks::command_name()
        );
    }
    Ok((source.name.clone(), dir))
}

/// Listing a shipped example in the config is what approves it.
fn activate_examples(rules: &mut [Resolved]) {
    for resolved in rules {
        if resolved.layer == Layer::Example {
            resolved.rule.status = Status::Active;
        }
    }
}

fn load_with(
    inputs: &Inputs,
    ci: bool,
    skip_broken: bool,
) -> Result<(Vec<Resolved>, Vec<anyhow::Error>), Failure> {
    let loaded = if skip_broken {
        config::load_for_hook(inputs)
    } else {
        config::load(inputs)
    }
    .map_err(Failure::CouldNotRun)?;
    let repo = repo_root(inputs).map_err(Failure::CouldNotRun)?;
    let root = sources_root(&inputs.vars, Platform::current()).map_err(Failure::CouldNotRun)?;
    let lock = if ci {
        Some(lockfile::read(&repo).map_err(|error| {
            Failure::CouldNotRun(error.context("--ci needs rules.lock; run oncebitten rules sync"))
        })?)
    } else {
        None
    };
    if let Some(lock) = &lock {
        for source in &loaded.config.rules.sources {
            let dir = root.join(&source.name);
            check_locked(inputs, lock, &source.name, &source.url, &dir)
                .map_err(Failure::CouldNotRun)?;
        }
    }
    let mut missing = Vec::new();
    let sources = if skip_broken {
        let listed = loaded.config.rules.sources.iter();
        let found = listed.map(|source| clone_of(source, &root));
        found
            .filter_map(|found| found.map_err(|error| missing.push(error)).ok())
            .collect()
    } else {
        cloned(&loaded.config, &root).map_err(Failure::CouldNotRun)?
    };
    let project = repo.join(PROJECT_DIR).join(PROJECT_RULES);
    let (local, main_local) = if ci {
        (None, None)
    } else {
        local_layers(&repo)
    };
    let examples =
        examples_dir(&root, &loaded.config.rules.use_examples).map_err(Failure::CouldNotRun)?;
    let layers = Layers {
        local,
        project: project.is_dir().then_some(project),
        sources,
        examples,
    };
    let (mut rules, broken) =
        resolve_with(&layers, main_local.as_deref(), skip_broken).map_err(Failure::Invalid)?;
    activate_examples(&mut rules);
    let mut skipped = missing;
    skipped.extend(broken);
    skipped.extend(loaded.skipped.into_iter().map(anyhow::Error::msg));
    Ok((rules, skipped))
}

/// Extracts the listed shipped examples to a directory that outlives `load`,
/// so the rule files stay readable for `check` and `replay`. The directory
/// is keyed by the listed ids, so it holds only the examples this config
/// lists, even when other projects share `root`.
fn examples_dir(root: &std::path::Path, listed: &[String]) -> Result<Option<PathBuf>> {
    if listed.is_empty() {
        return Ok(None);
    }
    let dir = root
        .join(SHIPPED_DIR)
        .join(crate::proof::text_sha256(&listed.join("\n")));
    for id in listed {
        let Some(example) = EXAMPLES
            .dirs()
            .find(|d| d.path() == std::path::Path::new(id))
        else {
            bail!("`{id}` names no shipped example");
        };
        std::fs::create_dir_all(dir.join(id))
            .with_context(|| format!("creating the directory for `{id}`"))?;
        example
            .extract(&dir)
            .with_context(|| format!("extracting the shipped example `{id}`"))?;
    }
    Ok(Some(dir))
}

fn check_locked(
    inputs: &Inputs,
    lock: &Lockfile,
    name: &str,
    url: &str,
    dir: &std::path::Path,
) -> Result<()> {
    let Some(entry) = lock.source.iter().find(|entry| entry.name == name) else {
        return Err(anyhow!("rules.lock has no entry for source `{name}`"));
    };
    if entry.url != url {
        return Err(anyhow!(
            "rules.lock pins `{}` for source `{name}`, but the config names `{url}`",
            entry.url
        ));
    }
    if !is_cloned(dir) {
        return Err(anyhow!(
            "source `{name}` is not cloned; run oncebitten rules sync"
        ));
    }
    let head = git(&inputs.vars, dir, &["rev-parse", "HEAD"])?;
    if head != entry.commit {
        return Err(anyhow!(
            "source `{name}` is at {head}, but rules.lock pins {}",
            entry.commit
        ));
    }
    Ok(())
}

fn repo_root(inputs: &Inputs) -> Result<PathBuf> {
    config::repo_root(&inputs.cwd).context("not inside a git repository")
}
