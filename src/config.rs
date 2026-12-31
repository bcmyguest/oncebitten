use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

use crate::registry::EVERYWHERE_SOURCE;
use crate::rule::is_kebab_case;
use crate::signal::DEFAULT_CORRECTION_LEXICON;

/// Read by the install scripts and the npm launcher, not by this program.
const INSTALLER_VARS: [&str; 4] = [
    "ONCEBITTEN_VERSION",
    "ONCEBITTEN_INSTALL_DIR",
    "ONCEBITTEN_RELEASE_URL",
    "ONCEBITTEN_CACHE_DIR",
];

const PROJECT_DIR: &str = ".oncebitten";
const CONFIG_FILE: &str = "config.toml";
pub const GIT_MARKER: &str = ".git";
const ENV_PREFIX: &str = "ONCEBITTEN_";
const DEFAULT_TTL_DAYS: u32 = 30;
const DEFAULT_MAX_CODE_BYTES: usize = 16 * 1024;
const DEFAULT_DECIDE_URL: &str = "http://127.0.0.1:8000";
const DEFAULT_MIN_PRECISION_PERCENT: u8 = 90;
const DEFAULT_CHURN_DAYS: u32 = 14;
const DEFAULT_CHURN_COMMITS: u32 = 20;
const DEFAULT_MIN_CO_CHANGE_PERCENT: u8 = 50;
const DEFAULT_SUGGEST_MAX_CANDIDATES: usize = 10;
const DEFAULT_GUIDANCE_FILES: &[&str] = &[
    "AGENTS.md",
    "AGENTS.local.md",
    "CLAUDE.md",
    ".ai-collab/memory/*.md",
];
const DEFAULT_CORRECTION_SUBJECTS: &[&str] = &[
    "address review",
    "review feedback",
    "review follow-up",
    "fix lint",
    "fix clippy",
    "fix fmt",
    "fix typo",
    "fix tests",
    "fix ci",
    "nit",
];
const DEFAULT_IGNORED_PATHS: &[&str] = &[
    "**/*.lock",
    "**/package-lock.json",
    "**/pnpm-lock.yaml",
    "**/yarn.lock",
    "**/go.sum",
    "**/*.min.js",
    "**/*.snap",
    "**/*.svg",
    "**/dist/**",
    "**/generated/**",
    "**/vendor/**",
];
const DEFAULT_EMBEDDED_PHRASES: &[&str] = &[
    "fix",
    "fixes",
    "fixed",
    "bug",
    "was wrong",
    "regression",
    "broke",
    "no longer",
];
/// Limited like every `triage` key: see `on_the_persons_account`.
const LIMITED_KEYS: &[&str] = &[
    "capture.error_output",
    "judge.decide_url",
    "suggest.host",
    "suggest.max_candidates",
    "triggers.session",
];
const PATH_VARS: &[&str] = &[
    "HOME",
    "USERPROFILE",
    "HOMEDRIVE",
    "HOMEPATH",
    "APPDATA",
    "XDG_CONFIG_HOME",
];
const ENV_VARS: &[(&str, &str, bool)] = &[
    ("ONCEBITTEN_TRIAGE_DEFAULT", "triage.default", false),
    ("ONCEBITTEN_TRIAGE_CLAUDE", "triage.claude", false),
    ("ONCEBITTEN_TRIAGE_CODEX", "triage.codex", false),
    ("ONCEBITTEN_TRIAGE_PI", "triage.pi", false),
    ("ONCEBITTEN_TRIAGE_OPENCODE", "triage.opencode", false),
    ("ONCEBITTEN_TRIGGERS_SESSION", "triggers.session", true),
    ("ONCEBITTEN_TRIGGERS_GATE", "triggers.gate", true),
    ("ONCEBITTEN_SANDBOX_RUNTIME", "sandbox.runtime", false),
    ("ONCEBITTEN_FORGE", "forge", false),
    ("ONCEBITTEN_JUDGE_DECIDE_URL", "judge.decide_url", false),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Host {
    Claude,
    Codex,
    Pi,
    Opencode,
}

impl Host {
    pub fn as_str(self) -> &'static str {
        match self {
            Host::Claude => "claude",
            Host::Codex => "codex",
            Host::Pi => "pi",
            Host::Opencode => "opencode",
        }
    }

    pub fn parse(name: &str) -> Option<Host> {
        match name {
            "claude" => Some(Host::Claude),
            "codex" => Some(Host::Codex),
            "pi" => Some(Host::Pi),
            "opencode" => Some(Host::Opencode),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct TriageTarget {
    pub host: Host,
    pub agent: String,
}

impl TryFrom<String> for TriageTarget {
    type Error = anyhow::Error;

    fn try_from(value: String) -> Result<Self> {
        let Some((host, agent)) = value.split_once(':') else {
            bail!("triage target `{value}` must be <host>:<agent>");
        };
        let Some(host) = Host::parse(host) else {
            bail!("triage target `{value}` names an unknown host; expected claude, codex, pi or opencode");
        };
        if agent.is_empty() {
            bail!("triage target `{value}` has an empty agent");
        }
        Ok(TriageTarget {
            host,
            agent: agent.to_owned(),
        })
    }
}

impl From<TriageTarget> for String {
    fn from(target: TriageTarget) -> String {
        format!("{}:{}", target.host.as_str(), target.agent)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Triage {
    pub default: TriageTarget,
    pub claude: Option<TriageTarget>,
    pub codex: Option<TriageTarget>,
    pub pi: Option<TriageTarget>,
    pub opencode: Option<TriageTarget>,
    /// The person's yes to background triage. `learning::state` decides: only
    /// their own file says yes, and a store from before setup asked needs none.
    pub background: bool,
    /// Send the code hunks a session changed to the triage host.
    pub send_code: bool,
    /// Byte cap on the diff text sent to the triage host.
    pub max_code_bytes: usize,
    /// Triage runs per local calendar day. Capture skips a background run
    /// once the day's runs reach this; a manual `triage` still runs.
    pub max_per_day: u32,
}

impl Default for Triage {
    fn default() -> Self {
        Triage {
            default: TriageTarget {
                host: Host::Claude,
                agent: "haiku".to_owned(),
            },
            claude: None,
            codex: None,
            pi: None,
            opencode: None,
            background: false,
            send_code: true,
            max_code_bytes: DEFAULT_MAX_CODE_BYTES,
            max_per_day: 10,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SessionTrigger {
    UserCorrection,
    TestFailThenPass,
    RepeatFailure,
    Revert,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GateTrigger {
    PrePush,
    PrCreate,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Triggers {
    pub session: Vec<SessionTrigger>,
    pub gate: Vec<GateTrigger>,
}

impl Default for Triggers {
    fn default() -> Self {
        Triggers {
            session: vec![
                SessionTrigger::UserCorrection,
                SessionTrigger::TestFailThenPass,
                SessionTrigger::RepeatFailure,
                SessionTrigger::Revert,
            ],
            gate: vec![GateTrigger::PrePush, GateTrigger::PrCreate],
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Runtime {
    /// Replay on this machine; accept local and OpenShell proofs.
    #[default]
    Local,
    /// Replay in OpenShell; accept OpenShell proofs only.
    Openshell,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Sandbox {
    pub runtime: Runtime,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Source {
    pub name: String,
    pub url: String,
    #[serde(default)]
    pub writable: bool,
    #[serde(default)]
    pub rev: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Rules {
    pub sources: Vec<Source>,
    pub use_examples: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Capture {
    pub correction_phrases: Vec<String>,
    pub extra_correction_phrases: Vec<String>,
    /// Command prefixes that count as test runs, next to the built-in runners.
    pub test_commands: Vec<String>,
    /// Prompt prefixes that mark text another agent or tool relayed, never a user correction.
    pub relayed_prompt_markers: Vec<String>,
    /// Line prefixes a relay puts before a person's own message inside its frame.
    pub person_markers: Vec<String>,
    /// Stores the end of a failed tool call's error output, secrets removed.
    pub error_output: bool,
}

impl Default for Capture {
    fn default() -> Self {
        Capture {
            correction_phrases: DEFAULT_CORRECTION_LEXICON
                .iter()
                .map(|phrase| (*phrase).to_owned())
                .collect(),
            extra_correction_phrases: Vec::new(),
            test_commands: Vec::new(),
            relayed_prompt_markers: crate::signal::DEFAULT_RELAY_MARKERS
                .iter()
                .map(|marker| (*marker).to_owned())
                .collect(),
            person_markers: Vec::new(),
            error_output: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Evidence {
    /// Days a captured event lives unless a waiting proposal names it.
    pub ttl_days: u32,
}

impl Default for Evidence {
    fn default() -> Self {
        Evidence {
            ttl_days: DEFAULT_TTL_DAYS,
        }
    }
}

/// `oncebitten corrections`: what counts as a correction in commit history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Corrections {
    /// Subject phrases that mark a branch commit as a correction.
    pub lexicon: Vec<String>,
    /// Globs of paths whose changes never count: lockfiles, generated code.
    pub ignore: Vec<String>,
    /// Record `embedded-fix`: fixes inside feat, chore or refactor commits.
    pub embedded: bool,
    /// Body phrases that mark a non-fix main-line commit as also fixing.
    pub embedded_phrases: Vec<String>,
    /// Fresh-code churn: rewriting lines younger than this many days...
    pub churn_days: u32,
    /// ...and at most this many commits back counts as an embedded fix.
    pub churn_commits: u32,
    /// "When A changes, update B" needs B in at least this share of A's commits.
    pub min_co_change_percent: u8,
}

fn owned(list: &[&str]) -> Vec<String> {
    list.iter().map(|item| (*item).to_owned()).collect()
}

impl Default for Corrections {
    fn default() -> Self {
        Corrections {
            lexicon: owned(DEFAULT_CORRECTION_SUBJECTS),
            ignore: owned(DEFAULT_IGNORED_PATHS),
            embedded: true,
            embedded_phrases: owned(DEFAULT_EMBEDDED_PHRASES),
            churn_days: DEFAULT_CHURN_DAYS,
            churn_commits: DEFAULT_CHURN_COMMITS,
            min_co_change_percent: DEFAULT_MIN_CO_CHANGE_PERCENT,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Judge {
    /// Base URL of the hs-decide server, which answers `POST /v1/systemone`.
    pub decide_url: String,
    /// Least precision, in percent, a judge rule's precision record must show before `gate pr` runs it.
    pub min_precision_percent: u8,
}

impl Default for Judge {
    fn default() -> Self {
        Judge {
            decide_url: DEFAULT_DECIDE_URL.to_owned(),
            min_precision_percent: DEFAULT_MIN_PRECISION_PERCENT,
        }
    }
}

/// `oncebitten suggest`: the read-only agent call that proposes rules from the repo's guidance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Suggest {
    /// Host and agent to ask; unset uses the triage target.
    pub host: Option<TriageTarget>,
    /// Candidates queued per run, at most.
    pub max_candidates: usize,
    /// Lets `suggest --fixes` send merged fix pull requests to the host.
    pub fixes: bool,
    /// Repo-relative guidance files; a `*` matches file names in one directory.
    pub guidance: Vec<String>,
}

impl Default for Suggest {
    fn default() -> Self {
        Suggest {
            host: None,
            max_candidates: DEFAULT_SUGGEST_MAX_CANDIDATES,
            fixes: false,
            guidance: owned(DEFAULT_GUIDANCE_FILES),
        }
    }
}

/// Whose review comments become rule drafts, next to people's.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Reviews {
    pub agents: Vec<crate::review_agent::Agent>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Config {
    pub forge: Option<crate::forge::Kind>,
    pub triage: Triage,
    pub triggers: Triggers,
    pub sandbox: Sandbox,
    pub rules: Rules,
    pub capture: Capture,
    pub evidence: Evidence,
    pub judge: Judge,
    pub corrections: Corrections,
    pub suggest: Suggest,
    pub reviews: Reviews,
}

impl Config {
    fn validate(&self) -> Result<()> {
        if self.suggest.max_candidates == 0 {
            bail!("suggest.max_candidates must be at least 1");
        }
        if self.suggest.guidance.iter().any(|g| g.trim().is_empty()) {
            bail!("suggest.guidance must not hold a blank path");
        }
        if self.triage.send_code && self.triage.max_code_bytes == 0 {
            bail!("triage.max_code_bytes must be at least 1");
        }
        if self
            .corrections
            .lexicon
            .iter()
            .chain(&self.corrections.embedded_phrases)
            .any(|p| p.trim().is_empty())
        {
            bail!("corrections phrases must not be blank");
        }
        if self.evidence.ttl_days == 0 {
            bail!("evidence.ttl_days must be at least 1");
        }
        if self.judge.min_precision_percent > 100 {
            bail!("judge.min_precision_percent must be at most 100");
        }
        if !self.judge.decide_url.starts_with("http://") {
            bail!("judge.decide_url must start with http://");
        }
        if self.corrections.min_co_change_percent > 100 {
            bail!("corrections.min_co_change_percent must be at most 100");
        }
        if self.capture.correction_phrases.is_empty() {
            bail!("capture.correction_phrases must list at least one phrase");
        }
        for phrase in self
            .capture
            .correction_phrases
            .iter()
            .chain(&self.capture.extra_correction_phrases)
        {
            if phrase.trim().is_empty() {
                bail!("capture correction phrases must not be blank");
            }
        }
        if self
            .capture
            .test_commands
            .iter()
            .any(|c| c.trim().is_empty())
        {
            bail!("capture.test_commands must not hold a blank command");
        }
        if self
            .capture
            .relayed_prompt_markers
            .iter()
            .any(|m| m.trim().is_empty())
        {
            bail!("capture.relayed_prompt_markers must not hold a blank marker");
        }
        if self
            .capture
            .person_markers
            .iter()
            .any(|m| m.trim().is_empty())
        {
            bail!("capture.person_markers must not hold a blank marker");
        }
        let per_host = [
            (Host::Claude, &self.triage.claude),
            (Host::Codex, &self.triage.codex),
            (Host::Pi, &self.triage.pi),
            (Host::Opencode, &self.triage.opencode),
        ];
        for (host, target) in per_host {
            if let Some(target) = target {
                if target.host != host {
                    bail!(
                        "triage.{} names host `{}`; a per-host key must name its own host",
                        host.as_str(),
                        target.host.as_str()
                    );
                }
            }
        }
        let writable = self.rules.sources.iter().filter(|s| s.writable).count();
        if writable > 1 {
            bail!("rules.sources: {writable} sources are writable; at most one may be");
        }
        let mut examples = BTreeSet::new();
        for example in &self.rules.use_examples {
            if !crate::rules::is_shipped_example(example) {
                bail!("rules.use_examples: `{example}` names no shipped example");
            }
            if !examples.insert(example.as_str()) {
                bail!("rules.use_examples: duplicate example `{example}`");
            }
        }
        let mut names = BTreeSet::new();
        for source in &self.rules.sources {
            if !is_kebab_case(&source.name) {
                bail!(
                    "rules.sources: source name `{}` must be lowercase kebab-case",
                    source.name
                );
            }
            if source.name == "local" {
                bail!("rules.sources: source name `local` is reserved for the local rule layer");
            }
            if source.name == EVERYWHERE_SOURCE {
                bail!("rules.sources: source name `{EVERYWHERE_SOURCE}` is reserved for a person's own rules");
            }
            if !names.insert(source.name.as_str()) {
                bail!("rules.sources: duplicate source name `{}`", source.name);
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    Env,
    Project,
    User,
    Default,
    /// Not in any file: a store from before 0.11.0 keeps background learning on.
    Upgrade,
}

impl fmt::Display for Origin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self {
            Origin::Env => "env",
            Origin::Project => "project",
            Origin::User => "user",
            Origin::Default => "default",
            Origin::Upgrade => "kept by the upgrade",
        };
        f.write_str(name)
    }
}

#[derive(Debug, Clone)]
pub struct Inputs {
    pub cwd: PathBuf,
    pub vars: BTreeMap<String, String>,
}

impl Inputs {
    pub fn from_process() -> Result<Self> {
        Ok(Inputs {
            cwd: std::env::current_dir().context("reading the working directory")?,
            vars: collect_vars(std::env::vars_os())?,
        })
    }
}

/// Keeps Unicode variables. Skips non-Unicode ones unless oncebitten reads them,
/// in which case loading fails with the variable's name.
pub fn collect_vars(
    vars: impl IntoIterator<Item = (OsString, OsString)>,
) -> Result<BTreeMap<String, String>> {
    let mut out = BTreeMap::new();
    for (name, value) in vars {
        let lossy = name.to_string_lossy().into_owned();
        match (name.into_string(), value.into_string()) {
            (Ok(name), Ok(value)) => {
                out.insert(name, value);
            }
            _ if lossy.starts_with(ENV_PREFIX) || PATH_VARS.contains(&lossy.as_str()) => {
                bail!("environment variable {lossy} is not valid Unicode");
            }
            _ => {}
        }
    }
    Ok(out)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigPaths {
    pub user: PathBuf,
    pub project: Option<PathBuf>,
}

#[derive(Debug, Clone)]
pub struct Loaded {
    pub config: Config,
    pub origins: BTreeMap<String, Origin>,
    /// `triage.background` in the person's own file, which a project's cannot answer for.
    pub user_background: Option<bool>,
    pub warnings: Vec<String>,
    /// Entries `load_for_hook` dropped; always empty from `load`.
    pub skipped: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    Windows,
    Unix,
}

impl Platform {
    pub fn current() -> Self {
        if cfg!(windows) {
            Platform::Windows
        } else {
            Platform::Unix
        }
    }

    pub(crate) fn is_absolute(self, path: &str) -> bool {
        match self {
            Platform::Unix => path.starts_with('/'),
            Platform::Windows => {
                let bytes = path.as_bytes();
                let drive = bytes.len() >= 3
                    && bytes[0].is_ascii_alphabetic()
                    && bytes[1] == b':'
                    && matches!(bytes[2], b'\\' | b'/');
                drive || path.starts_with(r"\\")
            }
        }
    }
}

/// `HOME` first. On Windows, which sets no `HOME` by default, fall back to
/// `USERPROFILE`, then `HOMEDRIVE` + `HOMEPATH`. Relative values count as unset.
pub fn home_dir(vars: &BTreeMap<String, String>, platform: Platform) -> Option<PathBuf> {
    let absolute = |value: String| platform.is_absolute(&value).then(|| PathBuf::from(value));
    let var = |name: &str| vars.get(name).cloned();
    let drive_path = || match (var("HOMEDRIVE"), var("HOMEPATH")) {
        (Some(drive), Some(path)) => Some(format!("{drive}{path}")),
        _ => None,
    };
    let mut candidates = vec![var("HOME")];
    if platform == Platform::Windows {
        candidates.push(var("USERPROFILE"));
        candidates.push(drive_path());
    }
    candidates.into_iter().flatten().find_map(absolute)
}

/// `APPDATA` or `LOCALAPPDATA` when absolute, else `<home>\AppData\<sub>`.
pub fn windows_app_dir(vars: &BTreeMap<String, String>, var: &str, sub: &str) -> Option<PathBuf> {
    vars.get(var)
        .filter(|dir| Platform::Windows.is_absolute(dir))
        .map(PathBuf::from)
        .or_else(|| home_dir(vars, Platform::Windows).map(|home| home.join("AppData").join(sub)))
}

pub fn user_config_path(vars: &BTreeMap<String, String>) -> Result<PathBuf> {
    user_config_path_for(vars, Platform::current())
}

pub fn user_config_path_for(
    vars: &BTreeMap<String, String>,
    platform: Platform,
) -> Result<PathBuf> {
    let base = match vars
        .get("XDG_CONFIG_HOME")
        .filter(|dir| platform.is_absolute(dir))
    {
        Some(dir) => PathBuf::from(dir),
        None => match platform {
            Platform::Windows => windows_app_dir(vars, "APPDATA", "Roaming").context(
                "none of XDG_CONFIG_HOME, APPDATA or a home directory is an absolute path",
            )?,
            Platform::Unix => home_dir(vars, platform)
                .context("neither XDG_CONFIG_HOME nor HOME is an absolute path")?
                .join(".config"),
        },
    };
    Ok(base.join("oncebitten").join(CONFIG_FILE))
}

pub fn repo_root(cwd: &Path) -> Option<PathBuf> {
    cwd.ancestors()
        .find(|dir| dir.join(GIT_MARKER).exists())
        .map(Path::to_path_buf)
}

/// The main checkout of the linked worktree at `root`; `root` itself for any
/// other repository, a submodule and a worktree of a bare repository included.
pub fn main_repo(root: &Path) -> PathBuf {
    linked_main(root).unwrap_or_else(|| root.to_path_buf())
}

/// Reads `gitdir: <main>/.git/worktrees/<name>` from a worktree's `.git` file.
fn linked_main(root: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(root.join(GIT_MARKER)).ok()?;
    let gitdir = root.join(text.strip_prefix("gitdir:")?.trim());
    let worktrees = gitdir.parent().filter(|dir| dir.ends_with("worktrees"))?;
    let git = worktrees.parent().filter(|dir| dir.ends_with(GIT_MARKER))?;
    let main = git.parent()?;
    holds_checkout(main).then(|| main.to_path_buf())
}

/// Whether `dir` is a main checkout, with its own repository in `.git`.
pub(crate) fn holds_checkout(dir: &Path) -> bool {
    let git = dir.join(GIT_MARKER);
    // A bare repository can also be named `.git`; its parent holds no checkout.
    let config = std::fs::read_to_string(git.join("config")).unwrap_or_default();
    git.is_dir() && !config.lines().any(|line| line.trim() == "bare = true")
}

pub fn project_config_path(cwd: &Path) -> Option<PathBuf> {
    let root_depth = cwd
        .ancestors()
        .position(|dir| dir.join(GIT_MARKER).exists())?;
    cwd.ancestors()
        .take(root_depth + 1)
        .map(|dir| dir.join(PROJECT_DIR).join(CONFIG_FILE))
        .find(|path| path.is_file())
}

pub fn config_paths(inputs: &Inputs) -> Result<ConfigPaths> {
    Ok(ConfigPaths {
        user: user_config_path(&inputs.vars)?,
        project: project_config_path(&inputs.cwd),
    })
}

/// `sandbox.runtime` as the repository holding `dir` sees it.
pub fn runtime_at(vars: &BTreeMap<String, String>, dir: &Path) -> Result<Runtime> {
    let inputs = Inputs {
        cwd: dir.to_path_buf(),
        vars: vars.clone(),
    };
    Ok(load(&inputs)?.config.sandbox.runtime)
}

pub fn load(inputs: &Inputs) -> Result<Loaded> {
    load_with(inputs, false)
}

/// Loads like `load`, but drops and reports a shipped example this version does
/// not have, so a hook older than the config keeps every other rule running.
pub fn load_for_hook(inputs: &Inputs) -> Result<Loaded> {
    load_with(inputs, true)
}

/// Loads like `load`, with `project` in place of the checkout's project config.
pub fn load_with_project(inputs: &Inputs, project: Option<PathBuf>) -> Result<Loaded> {
    let paths = ConfigPaths {
        user: user_config_path(&inputs.vars)?,
        project,
    };
    load_from(inputs, paths, false)
}

fn load_with(inputs: &Inputs, skip_unknown_examples: bool) -> Result<Loaded> {
    load_from(inputs, config_paths(inputs)?, skip_unknown_examples)
}

fn load_from(inputs: &Inputs, paths: ConfigPaths, skip_unknown_examples: bool) -> Result<Loaded> {
    let mut skipped = Vec::new();
    let mut unknown = skip_unknown_examples.then_some(&mut skipped);
    let mut merged: BTreeMap<String, (toml::Value, Origin)> = BTreeMap::new();

    let defaults = toml::Value::try_from(Config::default())?;
    let defaults = defaults
        .as_table()
        .context("built-in defaults are not a table")?;
    merge(&mut merged, defaults, Origin::Default);

    let mut user_background = None;
    if let Some(table) = read_layer(&paths.user, unknown.as_deref_mut())? {
        user_background = table
            .get("triage")
            .and_then(|triage| triage.get("background")?.as_bool());
        merge(&mut merged, &table, Origin::User);
    }
    let mut warnings = Vec::new();
    if let Some(path) = &paths.project {
        if let Some(table) = read_layer(path, unknown)? {
            for ignored in merge_project(&mut merged, &table) {
                warnings.push(format!(
                    "{}: {ignored} is ignored; a repository may only lower what runs on your account or leaves your machine. To use it, set it in {}",
                    path.display(),
                    paths.user.display()
                ));
            }
        }
    }
    let env = env_table(&inputs.vars);
    check(&env).context("invalid ONCEBITTEN_* environment variables")?;
    merge(&mut merged, &env, Origin::Env);
    warnings.extend(
        unknown_env_vars(&inputs.vars)
            .map(|name| format!("unknown environment variable {name} is ignored")),
    );

    let mut table = toml::Table::new();
    let mut origins = BTreeMap::new();
    for (key, (value, origin)) in merged {
        set_leaf(&mut table, &key, value);
        origins.insert(key, origin);
    }
    let config: Config = toml::Value::Table(table)
        .try_into()
        .context("merged configuration is invalid")?;
    config.validate()?;
    Ok(Loaded {
        config,
        origins,
        user_background,
        warnings,
        skipped,
    })
}

pub fn render(loaded: &Loaded, with_origin: bool) -> Result<String> {
    let text = toml::to_string(&loaded.config)?;
    if !with_origin {
        return Ok(text);
    }
    let mut section = String::new();
    let mut out = String::new();
    for line in text.lines() {
        if line.starts_with('[') {
            section = line.trim_matches(['[', ']']).to_owned();
            match loaded.origins.get(&section) {
                Some(origin) => out.push_str(&format!("{line}  # origin: {origin}\n")),
                None => out.push_str(&format!("{line}\n")),
            }
            continue;
        }
        let origin = line.split_once(" = ").and_then(|(key, _)| {
            let path = if section.is_empty() {
                key.to_owned()
            } else {
                format!("{section}.{key}")
            };
            loaded.origins.get(&path)
        });
        match origin {
            Some(origin) => out.push_str(&format!("{line}  # origin: {origin}\n")),
            None => out.push_str(&format!("{line}\n")),
        }
    }
    Ok(out)
}

fn read_layer(path: &Path, unknown: Option<&mut Vec<String>>) -> Result<Option<toml::Table>> {
    if !path.is_file() {
        return Ok(None);
    }
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let mut table: toml::Table =
        toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
    if let Some(unknown) = unknown {
        drop_unknown_examples(&mut table, path, unknown);
    }
    check(&table).with_context(|| format!("invalid {}", path.display()))?;
    Ok(Some(table))
}

fn drop_unknown_examples(table: &mut toml::Table, path: &Path, dropped: &mut Vec<String>) {
    let Some(listed) = table
        .get_mut("rules")
        .and_then(|rules| rules.get_mut("use_examples"))
        .and_then(toml::Value::as_array_mut)
    else {
        return;
    };
    listed.retain(|value| match value.as_str() {
        Some(id) if !crate::rules::is_shipped_example(id) => {
            dropped.push(format!(
                "{}: rules.use_examples: `{id}` names no shipped example",
                path.display()
            ));
            false
        }
        _ => true,
    });
}

fn check(table: &toml::Table) -> Result<()> {
    let config: Config =
        toml::Value::Table(table.clone())
            .try_into()
            .map_err(|error: toml::de::Error| {
                let on_opaque = table
                    .get("steer")
                    .is_some_and(|steer| steer.get("on_opaque").is_some());
                if on_opaque {
                    anyhow::Error::new(error).context(crate::rule::ON_OPAQUE_PLACE)
                } else {
                    error.into()
                }
            })?;
    config.validate()
}

fn env_table(vars: &BTreeMap<String, String>) -> toml::Table {
    let mut table = toml::Table::new();
    for (name, key, is_list) in ENV_VARS {
        let Some(raw) = vars.get(*name).map(|v| v.trim()).filter(|v| !v.is_empty()) else {
            continue;
        };
        let value = if *is_list {
            toml::Value::Array(
                raw.split(',')
                    .map(|item| toml::Value::String(item.trim().to_owned()))
                    .collect(),
            )
        } else {
            toml::Value::String(raw.to_owned())
        };
        set_leaf(&mut table, key, value);
    }
    table
}

fn unknown_env_vars(vars: &BTreeMap<String, String>) -> impl Iterator<Item = &str> {
    vars.keys()
        .map(String::as_str)
        .filter(|name| name.starts_with(ENV_PREFIX))
        .filter(|name| !ENV_VARS.iter().any(|(known, _, _)| known == name))
        .filter(|name| !INSTALLER_VARS.contains(name))
}

fn merge(
    merged: &mut BTreeMap<String, (toml::Value, Origin)>,
    table: &toml::Table,
    origin: Origin,
) {
    let mut leaves = Vec::new();
    flatten("", table, &mut leaves);
    for (key, value) in leaves {
        merged.insert(key, (value, origin));
    }
}

/// Merges a repository's table and returns the values it may not set.
fn merge_project(
    merged: &mut BTreeMap<String, (toml::Value, Origin)>,
    table: &toml::Table,
) -> Vec<String> {
    let mut leaves = Vec::new();
    flatten("", table, &mut leaves);
    let mut ignored = Vec::new();
    for (key, theirs) in leaves {
        if !on_the_persons_account(&key) {
            merged.insert(key, (theirs, Origin::Project));
            continue;
        }
        let own = merged.get(&key).map(|(value, _)| value.clone());
        let kept = lowered(own.as_ref(), &theirs);
        if kept.as_ref() != Some(&theirs) {
            ignored.push(format!("{key}: {}", excess(kept.as_ref(), &theirs)));
            if kept == own {
                continue;
            }
        }
        if let Some(kept) = kept {
            merged.insert(key, (kept, Origin::Project));
        }
    }
    ignored
}

/// Keys that decide which agent runs on the person's account, how often and on
/// what, and which server gets their code. A new `triage` key counts until someone decides otherwise.
fn on_the_persons_account(key: &str) -> bool {
    key.starts_with("triage.") || LIMITED_KEYS.contains(&key)
}

/// `theirs` as far as it only takes away from `own`; else `own`.
fn lowered(own: Option<&toml::Value>, theirs: &toml::Value) -> Option<toml::Value> {
    use toml::Value::{Array, Boolean, Integer};
    match (own?, theirs) {
        (Boolean(own), Boolean(theirs)) => Some(Boolean(*own && *theirs)),
        (Integer(own), Integer(theirs)) => Some(Integer(*own.min(theirs))),
        (Array(own), Array(theirs)) => {
            let both = theirs.iter().filter(|item| own.contains(item));
            Some(Array(both.cloned().collect()))
        }
        (own, _) => Some(own.clone()),
    }
}

/// What `theirs` holds beyond `kept`: a list's extra entries, else the value.
fn excess(kept: Option<&toml::Value>, theirs: &toml::Value) -> toml::Value {
    match (kept, theirs) {
        (Some(toml::Value::Array(kept)), toml::Value::Array(theirs)) => {
            let extra = theirs.iter().filter(|item| !kept.contains(item));
            toml::Value::Array(extra.cloned().collect())
        }
        _ => theirs.clone(),
    }
}

fn flatten(prefix: &str, table: &toml::Table, leaves: &mut Vec<(String, toml::Value)>) {
    for (name, value) in table {
        let path = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}.{name}")
        };
        match value {
            toml::Value::Table(inner) => flatten(&path, inner, leaves),
            leaf => leaves.push((path, leaf.clone())),
        }
    }
}

fn set_leaf(table: &mut toml::Table, key: &str, value: toml::Value) {
    let Some((section, field)) = key.split_once('.') else {
        table.insert(key.to_owned(), value);
        return;
    };
    let entry = table
        .entry(section.to_owned())
        .or_insert_with(|| toml::Value::Table(toml::Table::new()));
    if let toml::Value::Table(inner) = entry {
        inner.insert(field.to_owned(), value);
    }
}
