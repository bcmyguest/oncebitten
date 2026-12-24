# <picture><source media="(prefers-color-scheme: dark)" srcset="docs/media/icon-dark.svg"><img src="docs/media/icon.svg" alt="" width="36" align="absmiddle"></picture> oncebitten

[![PyPI](https://img.shields.io/pypi/v/oncebitten)](https://pypi.org/project/oncebitten/) [![npm](https://img.shields.io/npm/v/oncebitten)](https://www.npmjs.com/package/oncebitten)

**oncebitten turns repeated agent mistakes into rules enforced in the agent and in git.** When the same mistake shows up in two sessions, or you state a rule once, it proposes a check. You approve it, and the rule then acts through the agent's hooks, at pre-push and in CI.

<p align="center">
<picture>
<source media="(prefers-color-scheme: dark)" srcset="docs/media/oncebitten-dark.svg" />
<img src="docs/media/oncebitten.svg" alt="Caught: a Claude correction, a Codex revert and a failing Cursor test each count as evidence. Rule: oncebitten proposes the strongest rule that fits (a check, then an instruction, then nothing) and you approve it. Enforced: agent edits, git push and pull requests are checked for py-utcnow: use datetime.now(UTC)." width="720" />
</picture>
</p>

Website: https://oncebitten.dev/ · Docs: https://oncebitten.dev/docs/

Status: pre-alpha. Capture, evidence clustering, `check`, `replay`, the gate, steer rules, exceptions, retire, rollback and `doctor` work; triage is implemented for claude, codex and opencode ([docs/triage.md](docs/triage.md)): the claude path runs end to end against real Claude Code sessions (`scripts/e2e-live.sh`), codex 0.167.2 fails the hooks-off proof and is refused, and opencode has fake-host tests only; triage drafts proposed rules that wait for review in `oncebitten proposals` ([docs/proposals.md](docs/proposals.md)) and `proposals deliver` sends an accepted rule to a pull request.

## Install

Put `oncebitten` on your `PATH` ([Command line](#command-line)), then run one command, inside your repository:

```sh
uv tool install oncebitten   # or npm install -g oncebitten, or install.sh below
oncebitten setup             # hooks for every agent host found, presets, pre-push gate
```

`setup` prints its plan and asks once before writing; `--dry-run` writes nothing and `--yes` skips the question. For each agent host it finds (claude, codex, copilot, cursor, opencode, pi) it installs the capture, steer and post-edit hooks that the host's oncebitten plugin does not already run, at user scope. Inside a git repository it also enables the presets `oncebitten init` picks, adds the oncebitten gate hook to `.pre-commit-config.yaml` and installs the pre-push hook with prek or pre-commit. A second run changes nothing. Details: [docs/install.md](docs/install.md#setup).

### Learn from your review agent

If CodeRabbit, Claude, Codex, Cursor Bugbot or GitHub Copilot reviews your pull requests, oncebitten can turn what it keeps repeating into rules. `setup` finds the agent by its past comments. To choose it yourself:

```sh
oncebitten review-agent coderabbit   # or claude, codex, bugbot, copilot, none
```

It shows how many past comments it found and which of them repeat. No model runs, and no rule is active until you accept it. It needs GitHub and a signed-in `gh`. Review agents seldom use the same words twice, so many repositories get no draft this way; `oncebitten review-agent --draft` asks a model once instead, after it shows you the size of the call. Details: [docs/review-comments.md](docs/review-comments.md#your-review-agent).

### Agent plugins

The plugins are the other route: each downloads the release binary on first use and checks its SHA-256. Install one per host; `oncebitten setup` then adds only the hooks it lacks.

#### Claude Code

```
/plugin marketplace add bcmyguest/oncebitten
/plugin install oncebitten@oncebitten
```

#### Codex

```sh
codex plugin marketplace add bcmyguest/oncebitten
```

Then install `oncebitten` from `/plugins`.

#### Copilot CLI

```sh
copilot plugin marketplace add bcmyguest/oncebitten
copilot plugin install oncebitten@oncebitten
```

#### Cursor

Import `https://github.com/bcmyguest/oncebitten` as a team marketplace (Dashboard, Settings, Plugins).

#### pi

```sh
pi install git:github.com/bcmyguest/oncebitten
```

#### opencode

opencode loads plugins from npm or local files only and has no oncebitten plugin: `oncebitten setup` installs its hooks.

Do not run `hooks install` for a hook a plugin already runs: each event would be captured twice. `setup` reads each host's plugin records and skips those hooks.

### Command line

Any one of these puts `oncebitten` and `oncebitten-checker` on your `PATH`. None needs a Rust toolchain except the last.

```sh
uvx oncebitten --version               # run once, no install (PyPI)
uv tool install oncebitten             # install (PyPI)
npx oncebitten --version               # run once (npm)
npm install -g oncebitten              # install (npm)
curl -fsSL https://raw.githubusercontent.com/bcmyguest/oncebitten/main/install.sh | sh   # macOS, Linux
irm https://raw.githubusercontent.com/bcmyguest/oncebitten/main/install.ps1 | iex        # Windows PowerShell
cargo install --locked --git https://github.com/bcmyguest/oncebitten oncebitten          # from source; needs a C compiler
```

`install.sh` and `install.ps1` verify the release's SHA-256 before installing. Pinning, mirrors and variables: [docs/install.md](docs/install.md).

### Teams

Pin one version for everyone so the gate behaves the same on every machine and in CI.

```toml
# pyproject.toml
[dependency-groups]
dev = ["oncebitten==0.8.3"]
```

```json
{ "devDependencies": { "oncebitten": "0.8.3" } }
```

```yaml
# .pre-commit-config.yaml: prebuilt binary from PyPI, no Rust toolchain
repos:
  - repo: https://github.com/bcmyguest/oncebitten
    rev: v0.8.3
    hooks:
      - id: oncebitten-gate-python
```

## Usage

```sh
oncebitten config show            # merged configuration as TOML
oncebitten config show --origin   # annotate each value with its layer
oncebitten config path            # configuration files it reads
oncebitten check                  # run active rules against changes since HEAD
oncebitten post-edit --host claude  # hook: rule findings back to the agent after each edit (hooks install adds it)
oncebitten lsp                    # opt-in language server: rule violations as diagnostics
oncebitten replay <rule-id>       # prove a rule on its fixtures; writes proof.json
oncebitten gate pr --base origin/main   # CI gate: new violations of the base branch's active block rules
oncebitten baseline update        # accept today's violations in .oncebitten/baseline.json
oncebitten setup [--dry-run] [--yes]   # hooks for every host found, presets, pre-push gate
oncebitten hooks install --host claude --scope user   # capture, steer and post-edit hooks; also codex, cursor, copilot, opencode, pi, or all
oncebitten hooks uninstall --host claude --scope user
oncebitten evidence list          # mistake clusters seen in 2+ sessions, or stated once
oncebitten evidence reject <id> --reason "one-off"
oncebitten review-agent [name]    # learn from the review agent you already use
oncebitten review-comments <pr>   # recurring review comment themes become proposals
oncebitten review-comments [--since 30d] [--limit N]   # harvest closed PRs (comments and commit corrections) since the last harvest
oncebitten suggest --fixes [--dry-run]  # reads merged fix pull requests once a week and drafts at most 3 rules; off by default
oncebitten suggest [--dry-run]    # a read-only agent proposes rules for guidance and code conventions no rule enforces
oncebitten stats [--since <days>] [--json]   # read-only funnel: signals to clusters to drafts to decisions
```

Rules: [docs/rules.md](docs/rules.md). Example rules: [examples/](examples/README.md). Gate, proofs and baseline: [docs/gate.md](docs/gate.md). Live checks after each edit (post-edit hook, language server): [docs/lsp.md](docs/lsp.md). Agent-facing summary: [llms.txt](llms.txt).

Funnel counts per mistake class: [docs/stats.md](docs/stats.md).

Hooks record prompts and tool outcomes locally: [docs/capture.md](docs/capture.md) lists what each host reports and how each was verified. [docs/evidence.md](docs/evidence.md) covers clustering and rejections.

Steer rules cover lessons git cannot see, such as running `sudo`: they inform or deny the agent at the tool call. [docs/steer.md](docs/steer.md) lists what each host supports.

Settings and their precedence: [docs/configuration.md](docs/configuration.md).

## Gate

```yaml
# .pre-commit-config.yaml
repos:
  - repo: https://github.com/bcmyguest/oncebitten
    rev: <commit or tag>
    hooks:
      - id: oncebitten-gate-python   # prebuilt wheel; or oncebitten-gate (builds from source), oncebitten-gate-system (installed binary)
```

```sh
pre-commit install --hook-type pre-push
oncebitten rules sync             # writes .oncebitten/rules.lock; commit it
```

The gate needs [pre-commit](https://pre-commit.com) 3.2.0 or later, [prek](https://github.com/j178/prek) 0.1.5 or later, or [uv](https://docs.astral.sh/uv/)'s `uvx` to run either. CI templates for GitHub Actions, GitLab CI and Azure Pipelines: [templates/](templates/). In CI, run `oncebitten rules sync --frozen` before the gate.

## Development

Build and test with `cargo test`, which CI runs on Linux, macOS and Windows; CI also runs `cargo fmt --check` and `cargo clippy --all-targets -- -D warnings` on Linux. The build order and open steps live in [PLAN.md](PLAN.md).

This repository gates itself with the shipped `rust-no-unwrap` example, enabled in [`.oncebitten/config.toml`](.oncebitten/config.toml). It has no baseline: the gate fails on any non-test `.unwrap()` in the crate, and test code is exempt.

## License

Apache-2.0. See [LICENSE](LICENSE).
