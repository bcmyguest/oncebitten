//! Forge backends behind one trait. Each backend shells out to the forge's CLI
//! (`gh`, `glab`, `az repos`) with an argument list, never a shell string.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};

use crate::harvest::search_bound;
use crate::redact::redact;

const CONFIG_KEY: &str = "forge";
const GITHUB_HOST: &str = "github.com";
const GITLAB_HOST_MARK: &str = "gitlab";
const GITLAB_HOST: &str = "gitlab.com";
const AZURE_HOST: &str = "dev.azure.com";
const AZURE_HOST_SUFFIX: &str = ".visualstudio.com";
const GH: &str = "gh";
const GLAB: &str = "glab";
const AZ: &str = "az";
/// The `gh api` endpoints that hold a pull request's review text: inline
/// review comments, top-level comments and review summaries.
const GH_REVIEW_ENDPOINTS: [&str; 3] = [
    "repos/{owner}/{repo}/pulls/{n}/comments",
    "repos/{owner}/{repo}/issues/{n}/comments",
    "repos/{owner}/{repo}/pulls/{n}/reviews",
];
/// `closed_prs` asks for this many pull requests and fails when it gets them
/// all, rather than drop the oldest.
pub const CLOSED_FETCH_CAP: usize = 1000;
const SECOND_MS: i64 = 1000;
/// Projects each comment to the fields `ReviewComment` reads, one JSON object
/// per line, so the rest of the payload never reaches oncebitten.
const GH_REVIEW_JQ: &str = ".[] | {id: (.id | tostring), body: (.body // \"\"), \
     path: .path, line: (.line // .original_line), hunk: .diff_hunk, \
     author: (.user.login // \"\"), bot: (.user.type == \"Bot\"), \
     author_id: .user.id, reply: (.in_reply_to_id != null), \
     pr: (.pull_request_url // \"0\" | split(\"/\") | last | tonumber? // 0), \
     created: (.created_at // \"\")}";
/// `recent_inline_comments` reads at most this many pages of 100.
const GH_RECENT_PAGES: usize = 3;
const GH_PAGE: usize = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Github,
    Gitlab,
    Azure,
}

impl Kind {
    pub fn cli(self) -> &'static str {
        match self {
            Kind::Github => GH,
            Kind::Gitlab => GLAB,
            Kind::Azure => AZ,
        }
    }

    pub fn config_value(self) -> &'static str {
        match self {
            Kind::Github => "github",
            Kind::Gitlab => "gitlab",
            Kind::Azure => "azure",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pr {
    pub number: u64,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewPr {
    pub head: String,
    pub base: String,
    pub title: String,
    pub body: String,
}

impl NewPr {
    /// The same request with known secret formats removed from its text.
    fn redacted(&self) -> NewPr {
        NewPr {
            title: redact(&self.title),
            body: redact(&self.body),
            ..self.clone()
        }
    }
}

/// A pull request's description and the text of its comments, in forge order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PrText {
    pub description: String,
    pub comments: Vec<String>,
}

/// One review comment as the forge returns it. `path`, `line` and `hunk` are
/// set on inline comments only; `hunk` is the diff hunk ending at `line`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct ReviewComment {
    pub id: String,
    pub body: String,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub line: Option<u64>,
    #[serde(default)]
    pub hunk: Option<String>,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub bot: bool,
    /// The account's numeric id: a login can be shared.
    #[serde(default)]
    pub author_id: Option<u64>,
    /// Whether it answers another inline comment.
    #[serde(default)]
    pub reply: bool,
    /// Its pull request, or 0 when the forge does not say.
    #[serde(default)]
    pub pr: u64,
    /// RFC 3339, or empty.
    #[serde(default)]
    pub created: String,
}

/// A merged or closed pull request and when it closed, as unix ms.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClosedPr {
    pub number: u64,
    pub closed_ms: i64,
}

/// A merged pull request. `commit` is what the merge put on the base branch.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MergedPr {
    pub number: u64,
    pub title: String,
    pub body: String,
    pub merged_ms: i64,
    pub commit: Option<String>,
}

pub trait Forge {
    /// The open pull request whose source branch is `branch`, if any.
    fn find_open(&self, branch: &str) -> Result<Option<Pr>>;
    fn open(&self, pr: &NewPr) -> Result<Pr>;
    fn read(&self, number: u64) -> Result<PrText>;
    /// Every review comment, top-level comment and review summary on pull
    /// request `number`.
    fn review_comments(&self, number: u64) -> Result<Vec<ReviewComment>> {
        let _ = number;
        bail!("reading review comments is implemented for GitHub (`gh`) only")
    }
    /// The newest inline review comments of the whole repository, newest first.
    fn recent_inline_comments(&self) -> Result<Vec<ReviewComment>> {
        bail!("reading review comments is implemented for GitHub (`gh`) only")
    }
    /// Every merged or closed pull request that closed at or after `since`,
    /// an RFC 3339 UTC timestamp in whole seconds.
    fn closed_prs(&self, since: &str) -> Result<Vec<ClosedPr>> {
        let _ = since;
        bail!("listing closed pull requests is implemented for GitHub (`gh`) only")
    }
    /// Every pull request merged from `from_ms` to `to_ms`, both in whole seconds.
    fn merged_prs(&self, from_ms: i64, to_ms: i64) -> Result<Vec<MergedPr>> {
        let _ = (from_ms, to_ms);
        bail!("listing merged pull requests is implemented for GitHub (`gh`) only")
    }
    /// The unified diff of pull request `number`.
    fn diff(&self, number: u64) -> Result<String> {
        let _ = number;
        bail!("reading a pull request's diff is implemented for GitHub (`gh`) only")
    }
}

/// The host part of a git remote URL: `https://host/...`, `ssh://user@host/...`
/// or scp-like `user@host:path`.
pub fn remote_host(remote: &str) -> Option<String> {
    let authority = match remote.split_once("://") {
        Some((_, rest)) => rest.split(['/', '?']).next()?,
        None => remote.split_once(':')?.0,
    };
    let host = authority
        .rsplit('@')
        .next()?
        .split(':')
        .next()?
        .trim_end_matches('.');
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
}

/// The forge a remote URL points at, or `None` when the host is unknown.
pub fn detect(remote: &str) -> Option<Kind> {
    let host = remote_host(remote)?;
    if host == GITHUB_HOST {
        Some(Kind::Github)
    } else if host == GITLAB_HOST || host.contains(GITLAB_HOST_MARK) {
        Some(Kind::Gitlab)
    } else if host == AZURE_HOST || host.ends_with(AZURE_HOST_SUFFIX) {
        Some(Kind::Azure)
    } else {
        None
    }
}

/// The forge for a repo: the configured `forge` key wins over the origin remote.
pub fn select(configured: Option<Kind>, remote: Option<&str>) -> Result<Kind> {
    if let Some(kind) = configured {
        return Ok(kind);
    }
    match remote {
        Some(url) => detect(url).ok_or_else(|| {
            anyhow!(
                "no forge for remote `{url}`; set `{CONFIG_KEY} = \"github\" | \"gitlab\" | \"azure\"` in the config"
            )
        }),
        None => Err(anyhow!(
            "no `origin` remote; set `{CONFIG_KEY} = \"github\" | \"gitlab\" | \"azure\"` in the config"
        )),
    }
}

/// The URL of the repo's `origin` remote, or `None` when it has none.
pub fn origin_url(repo: &Path) -> Result<Option<String>> {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["remote", "get-url", "origin"])
        .output()
        .context("running git remote get-url origin")?;
    if !output.status.success() {
        return Ok(None);
    }
    Ok(Some(
        String::from_utf8_lossy(&output.stdout).trim().to_owned(),
    ))
}

/// The backend for `kind`, running the CLI named by [`Kind::cli`] from `dir`.
pub fn backend(kind: Kind, dir: &Path) -> Box<dyn Forge> {
    backend_with(kind, PathBuf::from(kind.cli()), dir)
}

/// The backend for `kind` with an explicit program, for tests and tools that
/// keep the CLI outside `PATH`.
pub fn backend_with(kind: Kind, program: PathBuf, dir: &Path) -> Box<dyn Forge> {
    let cli = Cli {
        program,
        dir: dir.to_path_buf(),
    };
    match kind {
        Kind::Github => Box::new(GitHub(cli)),
        Kind::Gitlab => Box::new(GitLab(cli)),
        Kind::Azure => Box::new(Azure(cli)),
    }
}

struct Cli {
    program: PathBuf,
    dir: PathBuf,
}

impl Cli {
    fn run(&self, args: &[&str]) -> Result<String> {
        let output = Command::new(&self.program)
            .args(args)
            .current_dir(&self.dir)
            .output()
            .map_err(|error| match error.kind() {
                std::io::ErrorKind::NotFound => anyhow!(
                    "`{}` is not installed or not on PATH",
                    self.program.display()
                ),
                _ => anyhow!("starting `{}`: {error}", self.program.display()),
            })?;
        if !output.status.success() {
            bail!(
                "`{} {}` failed: {}",
                self.program.display(),
                args.first().copied().unwrap_or_default(),
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }
}

fn number_from_url(url: &str) -> Result<u64> {
    url.trim_end_matches('/')
        .rsplit('/')
        .next()
        .and_then(|tail| tail.parse().ok())
        .with_context(|| format!("no pull request number in `{url}`"))
}

fn last_line(text: &str) -> Result<&str> {
    text.lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .map(str::trim)
        .context("the CLI printed no pull request URL")
}

/// `gh`. Flags from `gh pr list --help`, `gh pr create --help` and
/// `gh pr view --help` (gh 2.97.0), run against the help text, not a live repo.
struct GitHub(Cli);

#[derive(Deserialize)]
struct GhPr {
    number: u64,
    url: String,
}

#[derive(Deserialize)]
struct GhClosed {
    number: u64,
    #[serde(rename = "closedAt")]
    closed_at: String,
}

#[derive(Deserialize)]
struct GhMerged {
    number: u64,
    title: String,
    body: String,
    #[serde(rename = "mergedAt")]
    merged_at: String,
    #[serde(rename = "mergeCommit")]
    merge_commit: Option<GhCommit>,
}

#[derive(Deserialize)]
struct GhCommit {
    oid: String,
}

#[derive(Deserialize)]
struct GhView {
    body: String,
    comments: Vec<GhComment>,
}

#[derive(Deserialize)]
struct GhComment {
    body: String,
}

/// The comments `gh api --jq` printed, one JSON object per line.
fn gh_comments(text: &str, endpoint: &str) -> Result<Vec<ReviewComment>> {
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            serde_json::from_str(line).with_context(|| format!("parsing gh api {endpoint}"))
        })
        .collect()
}

fn gh_time(number: u64, text: &str) -> Result<i64> {
    let time: jiff::Timestamp = text
        .parse()
        .with_context(|| format!("PR #{number}: `{text}` is not a timestamp"))?;
    Ok(time.as_millisecond())
}

impl Forge for GitHub {
    fn find_open(&self, branch: &str) -> Result<Option<Pr>> {
        let text = self.0.run(&[
            "pr",
            "list",
            "--head",
            branch,
            "--state",
            "open",
            "--json",
            "number,url",
        ])?;
        let prs: Vec<GhPr> = serde_json::from_str(&text).context("parsing gh pr list")?;
        Ok(prs.into_iter().next().map(|pr| Pr {
            number: pr.number,
            url: pr.url,
        }))
    }

    fn open(&self, pr: &NewPr) -> Result<Pr> {
        let pr = pr.redacted();
        let text = self.0.run(&[
            "pr", "create", "--head", &pr.head, "--base", &pr.base, "--title", &pr.title, "--body",
            &pr.body,
        ])?;
        let url = last_line(&text)?.to_owned();
        Ok(Pr {
            number: number_from_url(&url)?,
            url,
        })
    }

    fn read(&self, number: u64) -> Result<PrText> {
        let number = number.to_string();
        let text = self
            .0
            .run(&["pr", "view", &number, "--json", "body,comments"])?;
        let view: GhView = serde_json::from_str(&text).context("parsing gh pr view")?;
        Ok(PrText {
            description: view.body,
            comments: view.comments.into_iter().map(|c| c.body).collect(),
        })
    }

    fn review_comments(&self, number: u64) -> Result<Vec<ReviewComment>> {
        let mut out = Vec::new();
        for endpoint in GH_REVIEW_ENDPOINTS {
            let endpoint = endpoint.replace("{n}", &number.to_string());
            let text = self
                .0
                .run(&["api", "--paginate", &endpoint, "--jq", GH_REVIEW_JQ])?;
            out.extend(gh_comments(&text, &endpoint)?);
        }
        Ok(out)
    }

    fn recent_inline_comments(&self) -> Result<Vec<ReviewComment>> {
        let mut out = Vec::new();
        for page in 1..=GH_RECENT_PAGES {
            let endpoint = format!(
                "repos/{{owner}}/{{repo}}/pulls/comments?sort=created&direction=desc&per_page={GH_PAGE}&page={page}"
            );
            let text = self.0.run(&["api", &endpoint, "--jq", GH_REVIEW_JQ])?;
            let comments = gh_comments(&text, &endpoint)?;
            let last = comments.len() < GH_PAGE;
            out.extend(comments);
            if last {
                break;
            }
        }
        Ok(out)
    }

    fn closed_prs(&self, since: &str) -> Result<Vec<ClosedPr>> {
        let search = format!("closed:>={since}");
        let cap = CLOSED_FETCH_CAP.to_string();
        let text = self.0.run(&[
            "pr",
            "list",
            "--state",
            "closed",
            "--search",
            &search,
            "--json",
            "number,closedAt",
            "--limit",
            &cap,
        ])?;
        let prs: Vec<GhClosed> = serde_json::from_str(&text).context("parsing gh pr list")?;
        if prs.len() >= CLOSED_FETCH_CAP {
            bail!(
                "{CLOSED_FETCH_CAP} or more pull requests closed since {since}; pass a later --since"
            );
        }
        prs.into_iter()
            .map(|pr| {
                Ok(ClosedPr {
                    number: pr.number,
                    closed_ms: gh_time(pr.number, &pr.closed_at)?,
                })
            })
            .collect()
    }

    fn merged_prs(&self, from_ms: i64, to_ms: i64) -> Result<Vec<MergedPr>> {
        let (first, last) = (search_bound(from_ms)?, search_bound(to_ms)?);
        let search = format!("merged:{first}..{last}");
        let cap = CLOSED_FETCH_CAP.to_string();
        let text = self.0.run(&[
            "pr",
            "list",
            "--state",
            "merged",
            "--search",
            &search,
            "--json",
            "number,title,body,mergedAt,mergeCommit",
            "--limit",
            &cap,
        ])?;
        let prs: Vec<GhMerged> = serde_json::from_str(&text).context("parsing gh pr list")?;
        if prs.len() >= CLOSED_FETCH_CAP {
            // GitHub returns no more than this for one search, so search each half.
            if to_ms - from_ms < 2 * SECOND_MS {
                bail!("{CLOSED_FETCH_CAP} or more pull requests merged at {first}");
            }
            let middle = from_ms + (to_ms - from_ms) / 2;
            let mut halves = self.merged_prs(from_ms, middle)?;
            halves.extend(self.merged_prs(middle + SECOND_MS, to_ms)?);
            return Ok(halves);
        }
        prs.into_iter()
            .map(|pr| {
                Ok(MergedPr {
                    number: pr.number,
                    merged_ms: gh_time(pr.number, &pr.merged_at)?,
                    title: pr.title,
                    body: pr.body,
                    commit: pr.merge_commit.map(|commit| commit.oid),
                })
            })
            .collect()
    }

    fn diff(&self, number: u64) -> Result<String> {
        self.0
            .run(&["pr", "diff", &number.to_string(), "--color", "never"])
    }
}

/// `glab` (v1.130.0). Flags checked against `glab mr list|create|view --help` and
/// https://gitlab.com/gitlab-org/cli/-/tree/v1.130.0/internal/commands/mr.
/// - `mr list --output json` prints the `[]gitlab.BasicMergeRequest` array
///   (`list/mr_list.go`, `PrintJSON(mergeRequests)`); `iid`, `web_url`, `description`
///   come from `merge_requests.go` in gitlab.com/gitlab-org/api/client-go v3.46.1.
///   Without `--all`/`--closed`/`--merged` the list holds opened MRs only.
/// - `mr create` has no JSON output. It prints `mrutils.DisplayMR`: the bare
///   `web_url` when stdout is not a TTY, else `!iid title (branch)` then the URL
///   on the last line (`create/mr_create.go`, `mrutils/mrutils.go`).
/// - `mr view --output json` has no top-level `notes`. With `--comments` it prints
///   the merge request plus a `Discussions` array (`view/mr_view.go`,
///   `MRWithDiscussions`); each discussion has `notes[]` with `body` and `system`
///   (`discussions.go` in client-go). `read` keeps non-system notes. View fetches
///   one page of discussions (`--per-page`, default 20).
struct GitLab(Cli);

#[derive(Deserialize)]
struct GlabMr {
    iid: u64,
    web_url: String,
}

#[derive(Deserialize)]
struct GlabView {
    description: Option<String>,
    #[serde(default, rename = "Discussions")]
    discussions: Vec<GlabDiscussion>,
}

#[derive(Deserialize)]
struct GlabDiscussion {
    #[serde(default)]
    notes: Vec<GlabNote>,
}

#[derive(Deserialize)]
struct GlabNote {
    body: String,
    #[serde(default)]
    system: bool,
}

impl Forge for GitLab {
    fn find_open(&self, branch: &str) -> Result<Option<Pr>> {
        let text = self
            .0
            .run(&["mr", "list", "--source-branch", branch, "--output", "json"])?;
        let mrs: Vec<GlabMr> = serde_json::from_str(&text).context("parsing glab mr list")?;
        Ok(mrs.into_iter().next().map(|mr| Pr {
            number: mr.iid,
            url: mr.web_url,
        }))
    }

    fn open(&self, pr: &NewPr) -> Result<Pr> {
        let pr = pr.redacted();
        let text = self.0.run(&[
            "mr",
            "create",
            "--source-branch",
            &pr.head,
            "--target-branch",
            &pr.base,
            "--title",
            &pr.title,
            "--description",
            &pr.body,
            "--yes",
        ])?;
        let url = last_line(&text)?.to_owned();
        Ok(Pr {
            number: number_from_url(&url)?,
            url,
        })
    }

    fn read(&self, number: u64) -> Result<PrText> {
        let number = number.to_string();
        let text = self
            .0
            .run(&["mr", "view", &number, "--output", "json", "--comments"])?;
        let view: GlabView = serde_json::from_str(&text).context("parsing glab mr view")?;
        Ok(PrText {
            description: view.description.unwrap_or_default(),
            comments: view
                .discussions
                .into_iter()
                .flat_map(|discussion| discussion.notes)
                .filter(|note| !note.system)
                .map(|note| note.body)
                .collect(),
        })
    }
}

/// `az repos pr` (azure-cli 2.92.0, azure-devops extension 1.0.10). Flags checked
/// against `az repos pr list|create|show --help`; behavior against the extension
/// source `azext_devops/dev/repos/pull_request.py`. `az repos pr` has no comment
/// listing, so `read` returns the description only.
///
/// The PR URL comes from `repository.remoteUrl` with any `user@` userinfo
/// dropped, plus `/pullrequest/<id>`, as the extension's `_open_pull_request`
/// builds it. `_links` carries no `web` link
/// (https://learn.microsoft.com/en-us/rest/api/azure/devops/git/pull-requests/create?view=azure-devops-rest-7.1),
/// and `pr list` omits `_links` unless `--include-links` is set.
struct Azure(Cli);

#[derive(Deserialize)]
struct AzPr {
    #[serde(rename = "pullRequestId")]
    pull_request_id: u64,
    repository: AzRepository,
    description: Option<String>,
}

#[derive(Deserialize)]
struct AzRepository {
    #[serde(rename = "remoteUrl")]
    remote_url: String,
}

impl AzPr {
    fn pr(&self) -> Pr {
        let repo = without_userinfo(&self.repository.remote_url);
        Pr {
            number: self.pull_request_id,
            url: format!(
                "{}/pullrequest/{}",
                repo.trim_end_matches('/'),
                self.pull_request_id
            ),
        }
    }
}

/// `https://user@host/path` to `https://host/path`.
fn without_userinfo(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.to_owned();
    };
    let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    let host = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    format!("{scheme}://{host}{path}")
}

impl Forge for Azure {
    fn find_open(&self, branch: &str) -> Result<Option<Pr>> {
        let text = self.0.run(&[
            "repos",
            "pr",
            "list",
            "--source-branch",
            branch,
            "--status",
            "active",
            "--output",
            "json",
        ])?;
        let prs: Vec<AzPr> = serde_json::from_str(&text).context("parsing az repos pr list")?;
        Ok(prs.first().map(AzPr::pr))
    }

    fn open(&self, pr: &NewPr) -> Result<Pr> {
        let pr = pr.redacted();
        let text = self.0.run(&[
            "repos",
            "pr",
            "create",
            "--source-branch",
            &pr.head,
            "--target-branch",
            &pr.base,
            "--title",
            &pr.title,
            "--description",
            &pr.body,
            "--output",
            "json",
        ])?;
        let created: AzPr = serde_json::from_str(&text).context("parsing az repos pr create")?;
        Ok(created.pr())
    }

    fn read(&self, number: u64) -> Result<PrText> {
        let number = number.to_string();
        let text = self
            .0
            .run(&["repos", "pr", "show", "--id", &number, "--output", "json"])?;
        let shown: AzPr = serde_json::from_str(&text).context("parsing az repos pr show")?;
        Ok(PrText {
            description: shown.description.unwrap_or_default(),
            comments: Vec::new(),
        })
    }
}
