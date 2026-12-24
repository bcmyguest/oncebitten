# Configuration

Every setting has a key in a TOML file and an environment variable, except `forge` and the `capture` lists, which are TOML only. The **Env variable** column names the variable. Keys marked *stored only* are parsed and validated; no command reads them yet.

## Precedence

1. Environment variables `ONCEBITTEN_*`.
2. Project file `.oncebitten/config.toml`. The loader checks the working directory, then each parent up to and including the git root (the first directory holding `.git`). Outside a git repository, no project file is read.
3. User file `$XDG_CONFIG_HOME/oncebitten/config.toml` when `XDG_CONFIG_HOME` is an absolute path, on every OS. Otherwise on Windows `%APPDATA%\oncebitten\config.toml`, and on Linux and macOS `~/.config/oncebitten/config.toml`.
4. Built-in defaults.

The loader merges per key. A key set in a higher layer replaces only that key. A `rules.sources` list replaces the whole list; its entries never merge across layers.

An empty environment variable counts as unset. `ONCEBITTEN_TRIGGERS_*` takes a comma-separated list.

Unknown keys and invalid values fail the load. The error names the file, or the environment layer for a bad variable. An unknown `ONCEBITTEN_*` variable, such as a misspelling, is ignored with a warning on stderr.

`HOME`, `USERPROFILE`, `HOMEDRIVE`, `HOMEPATH`, `APPDATA` and `XDG_CONFIG_HOME` count only when they hold an absolute path. A non-Unicode value in one of them, or in any `ONCEBITTEN_*` variable, fails the load; other non-Unicode variables are ignored.

The home directory is `HOME`. On Windows, which sets no `HOME` by default, it falls back to `USERPROFILE`, then to `HOMEDRIVE` plus `HOMEPATH`. `oncebitten hooks` uses it for user scope. On Windows the user config lives under `APPDATA` and the event database under `LOCALAPPDATA`; when either is unset or relative, the home directory's `AppData\Roaming` or `AppData\Local` is used instead.

### What a project file may not set

A project file comes with a repository, and background runs spend your account. From 0.11.0 a project file can lower what runs there, never raise it or pick the agent:

| Key | From a project file |
| --- | --- |
| `triage.background` | `false` counts, `true` does not |
| `triage.max_per_day`, `triage.max_code_bytes`, `suggest.max_candidates` | only a lower number counts |
| `triage.send_code`, `capture.error_output` | `false` counts; `true` does not turn it on again after your `false` |
| `triggers.session` | can remove a trigger, not add one that you removed |
| `triage.default`, `triage.claude`, `triage.codex`, `triage.pi`, `triage.opencode`, `suggest.host` | ignored |
| `judge.decide_url` (from 0.12.0) | ignored: it decides where a judge rule sends your changed code |

This also holds for commands you run by hand, such as `oncebitten triage <id>` and `oncebitten suggest`: they run on the same account. Set these keys in your user file, or use the environment variable or `--host` where there is one. `oncebitten config show` (on stderr) and `oncebitten doctor` name each value they ignore. The load does not fail.

`oncebitten config show --origin` prints the merged result and tags each key with its layer. `kept by the upgrade` marks a `triage.background` that no file sets and an [older install](install.md#background-learning) keeps on. `oncebitten config path` prints the user file and the project file it reads.

## Settings

| Key | Env variable | Default | Effect |
| --- | --- | --- | --- |
| `forge` | none (TOML only) | unset | Forge CLI for pull requests: `github` (`gh`), `gitlab` (`glab`) or `azure` (`az repos`). Unset, oncebitten picks one from the `origin` remote host: `github.com` is GitHub; `gitlab.com` or a host containing `gitlab` is GitLab; `dev.azure.com` or `*.visualstudio.com` is Azure DevOps. An unknown host with no `forge` is an error that names this key. Other values are rejected. |
| `triage.default` | `ONCEBITTEN_TRIAGE_DEFAULT` | `claude:haiku` | Host and agent for triage. A project file [cannot set it](#what-a-project-file-may-not-set). |
| `triage.claude`, `triage.codex`, `triage.pi`, `triage.opencode` | `ONCEBITTEN_TRIAGE_CLAUDE`, `_CODEX`, `_PI`, `_OPENCODE` | unset | Triage target for that host. A project file [cannot set it](#what-a-project-file-may-not-set). The value must name the same host as the key. Background triage asks the capturing host through this target when set. |
| `triage.send_code` | none (TOML only) | `true` | Sends the code hunks that a session changed to the triage host, and requires an ast-grep or native draft's `bad` fixture to quote a consecutive run of one hunk's post-image that includes a substantive (not blank, not lone-brace) added line. Diff drafts are exempt. Off leaves out the hunks only: the prompt still holds short tool-call summaries, which can include commands. Code hunks go to the configured triage host, and the user is responsible for that host's data handling. See [triage.md](triage.md#code-hunks). |
| `triage.max_code_bytes` | none (TOML only) | `16384` | Byte cap on the code hunks in a triage prompt. Must be at least 1 while `send_code` is on. |
| `triage.background` | none (TOML only) | `false` (`true` up to 0.10.0) | `capture` starts triage in the background when a cluster reaches its threshold. `oncebitten setup` asks, and `setup --learn on\|off` writes it. Only your user file can turn it on; a project file can turn it off. Without a value, an install that recorded events before 0.11.0 keeps it on. See [install.md](install.md#background-learning). |
| `triage.max_per_day` | none (TOML only) | `10` | Triage runs per local calendar day. Each background run spends one; a failed background run gives its slot back, except past the day's first 3 failures; `capture` records `skipped: budget` and starts nothing once the day's runs reach the cap. Manual `triage <id>` still runs and warns on stderr. A project file can only [lower it](#what-a-project-file-may-not-set). Must be a whole number; `0` skips every background run. See [triage.md](triage.md#daily-budget). |
| `suggest.host` | none (TOML only) | unset | Host and agent for `oncebitten suggest`, as `<host>:<agent>`; `claude` or `codex`. Unset uses the triage target. A project file [cannot set it](#what-a-project-file-may-not-set). See [suggest.md](suggest.md). |
| `suggest.fixes` | none (TOML only) | `false` | Lets `suggest --fixes` send merged fix pull requests to the host, once a week. See [suggest.md](suggest.md#learn-from-merged-fixes). |
| `suggest.max_candidates` | none (TOML only) | `10` | Candidates one `suggest` run asks for and queues, at most. Must be at least 1. A project file can only [lower it](#what-a-project-file-may-not-set). |
| `suggest.guidance` | none (TOML only) | `AGENTS.md`, `AGENTS.local.md`, `CLAUDE.md`, `.ai-collab/memory/*.md` | Repo-relative guidance files `suggest` puts in its prompt; a `*` matches file names in one directory. Blank entries fail the load. |
| `triggers.session` | `ONCEBITTEN_TRIGGERS_SESSION` | `user-correction`, `test-fail-then-pass`, `repeat-failure`, `revert` | Session signals that start background triage. A cluster whose class has no entry here starts nothing; the cluster stays captured. `tool-failure` clusters use the `repeat-failure` entry. An empty list turns background triage off. Other values are rejected. |
| `capture.correction_phrases` | none (TOML only) | the built-in list in `src/signal.rs` | Replaces the correction lexicon that `user-correction` matches. Must list at least one phrase. Blank phrases fail the load. |
| `capture.extra_correction_phrases` | none (TOML only) | `[]` | Adds phrases to the lexicon in effect. Same validation as above. |
| `capture.test_commands` | none (TOML only) | `[]` | Command prefixes that count as test runs for `test-fail-then-pass`, next to `cargo test`, `pytest`, `npm test`, `vitest`, `jest` and `go test`. Blank entries fail the load. |
| `capture.relayed_prompt_markers` | none (TOML only) | `["[ai-collab]", "[temmo]"]` | Prompt prefixes that mark a frame another agent or tool relayed; such a prompt never raises `user-correction`. A later line that starts with one ends the user's words. Blank entries fail the load. See [capture.md](capture.md). |
| `capture.person_markers` | none (TOML only) | `[]` | Line prefixes a relay puts before a person's own message inside its frame. The person's words are then judged and stored in place of the frame. Blank entries fail the load. See [capture.md](capture.md). |
| `capture.error_output` | none (TOML only) | `true` | Stores the last 20 lines, at most 2048 bytes, of a failed tool call's error output, known secrets removed, for triage. `false` stores and sends none. See [capture.md](capture.md#privacy). |
| `evidence.ttl_days` | none (TOML only) | `30` | Days a captured event lives. `capture` deletes older events unless a waiting proposal names them. Must be at least 1. Evidence is temporary; see [evidence.md](evidence.md). |
| `corrections.lexicon` | none (TOML only) | `address review`, `review feedback`, `review follow-up`, `fix lint`, `fix clippy`, `fix fmt`, `fix typo`, `fix tests`, `fix ci`, `nit` | Subject phrases (whole words, any case) that mark a pull request or range commit as a correction. Blank phrases fail the load. See [corrections.md](corrections.md). |
| `corrections.ignore` | none (TOML only) | lockfiles, `*.min.js`, `*.snap`, `*.svg`, `dist/`, `generated/`, `vendor/` | Globs of paths whose rewrites never count. |
| `corrections.embedded` | none (TOML only) | `true` | Records `embedded-fix` pairs: fixes inside main-line commits that are not fix commits. Off drops them as `embedded-off`. |
| `corrections.embedded_phrases` | none (TOML only) | `fix`, `fixes`, `fixed`, `bug`, `was wrong`, `regression`, `broke`, `no longer` | Body phrases that mark a non-fix commit as also fixing. Blank phrases fail the load. |
| `corrections.churn_days`, `corrections.churn_commits` | none (TOML only) | `14`, `20` | A non-fix commit that rewrites lines younger than both limits counts as an embedded fix. |
| `corrections.min_co_change_percent` | none (TOML only) | `50` | A "when A changes, also update B" theme needs A at `HEAD` and B changed in at least this share of the commits that changed A. At most 100. |
| `reviews.agents` | none (TOML only) | `[]` | Review agents whose line comments the harvest reads next to people's: `coderabbit`, `claude`, `codex`, `bugbot` (or `cursor`), `copilot`. Set it with `oncebitten review-agent <name>`. Other values are rejected. See [review-comments.md](review-comments.md#your-review-agent). |
| `judge.decide_url` | `ONCEBITTEN_JUDGE_DECIDE_URL` | `http://127.0.0.1:8000` | Base URL of the hs-decide server for judge rules with `[needs].model = "hs-decide"`; oncebitten posts to `<url>/v1/systemone`. Must start with `http://`. See [rules.md](rules.md#serve-hs-decide). A project file [cannot set it](#what-a-project-file-may-not-set). |
| `judge.min_precision_percent` | none (TOML only) | `90` | Least precision, in percent, a judge rule's `precision.json` must show before `gate pr` runs it. Must be at most 100. See [rules.md](rules.md#precision-gate). |
| `triggers.gate` | `ONCEBITTEN_TRIGGERS_GATE` | `pre-push`, `pr-create` | Git points that run the gate. Stored only: `oncebitten gate` runs wherever its pre-commit hook or CI job is installed (see [gate.md](gate.md)). Other values are rejected. |
| `sandbox.runtime` | `ONCEBITTEN_SANDBOX_RUNTIME` | `local` | Where a rule replays and which proofs count. `local`: on this machine, within limits; accepts `local` and `openshell` proofs, whether or not OpenShell is installed. `openshell`: in an [OpenShell](https://docs.nvidia.com/openshell/latest/about/installation) sandbox; refuses `local` proofs. A team that wants every rule proven in the sandbox sets `openshell` in `.oncebitten/config.toml`. See [rules.md](rules.md#replay). |
| `rules.use_examples` | none (file only) | empty list | Shipped example rules to load, by directory name, which equals the rule id (e.g. `rust-no-unwrap`). Each listed example is active. An unknown name is an error. Agent hooks skip it and say so, at session start in Claude Code and Codex and on stderr elsewhere, so a hook older than the config keeps the other rules. Like other lists, a higher layer replaces the whole list. |
| `rules.sources` | none (file only) | empty list | Rule repositories. Each entry has `name` (required; lowercase kebab-case, unique across entries; `local` and `everywhere` are reserved for your own rule layers), `url` (required), `writable` (default `false`) and `rev` (optional). At most one entry may set `writable = true`. Stored only. |

A triage target has the form `<host>:<agent>`. The host is `claude`, `codex`, `pi` or `opencode`. The agent is any non-empty string.

## Example

```toml
forge = "github"

[triage]
max_per_day = 5

[triggers]
gate = ["pr-create"]

[[rules.sources]]
name = "team"
url = "https://github.com/example/team-rules.git"
writable = true
rev = "v1"
```
