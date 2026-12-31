# Install

No route needs a Rust toolchain. Every release on GitHub carries `oncebitten-<target>.tar.gz` (holding `oncebitten` and `oncebitten-checker`) and a `.sha256` file for:

| Target | Platform |
| --- | --- |
| `x86_64-unknown-linux-musl`, `aarch64-unknown-linux-musl` | Linux (static) |
| `x86_64-apple-darwin`, `aarch64-apple-darwin` | macOS |
| `x86_64-pc-windows-msvc` | Windows |

## Setup

Once `oncebitten` is on `PATH` ([Command line](#command-line)), one command installs everything else:

```sh
oncebitten setup [--dry-run] [--yes] [--host <host>]... [--review-agent <name>]... [--scope user|project] [--share] [--learn on|off]
```

| Step | What `setup` does |
| --- | --- |
| Hosts | Finds claude, codex, copilot, cursor, opencode and pi by their binary on `PATH` (`claude`, `codex`, `copilot`, `cursor-agent`, `opencode`, `pi`) or their user directory (`~/.claude`, `~/.codex`, `~/.copilot`, `~/.cursor`, `~/.config/opencode`, `~/.pi`), as `doctor` does. `--host` (repeatable) picks hosts, found or not. |
| Plugins | Reads each host's plugin records. A hook the plugin runs is left to it, and `setup` warns when `hooks install` also wrote it. |
| Hooks | Installs the capture, steer and post-edit hooks the plugin lacks, with the same code as `hooks install`, at user scope unless `--scope project`. A hook already present at either scope is left alone. |
| Presets | Inside a git repository, tries each preset `oncebitten init` picks on the tracked files, and enables in `.oncebitten/config.toml` those that pass. A preset stays off when its tool is not on `PATH`, in `.venv/bin` (Windows: `.venv\Scripts`) or in `node_modules/.bin`, when the tool fails, when today's code breaks the rule, or when git tracks files in that directory. The plan then names the rule, the reason and the command that turns it on. The trial runs `ruff`, also with `--dry-run`. `rust-no-unwrap` and `py-acyclic-siblings` always stay off, because trying them can run the repository's own code: cargo runs build scripts, and import-linter loads the contract types that its config names. `oncebitten init --preset <id>` turns one on. A preset that the config already lists stays on, with a warning when it would refuse a push. |
| `git status` | Adds `.oncebitten/` to the repository's `info/exclude`, unless git tracks files there or the gate is in a shared config. `--share` takes the line out, and so does `oncebitten proposals deliver <id> --to pr`. |
| Gate hook | Only with `--share`: adds `oncebitten-gate-system` (when `oncebitten` is on `PATH`) or `oncebitten-gate-python` at `rev: v<version>` to the `repos:` list of `.pre-commit-config.yaml`, keeping its comments and layout. A config that already runs the gate (any `oncebitten-gate*` id, or an `entry:` that runs `oncebitten gate`) is left alone. A `prek.toml` is not edited: `setup` prints the entry to add. |
| Pre-push hook | Writes `.git/hooks/pre-push`, or `pre-push.legacy` beside the hook of prek or pre-commit, which run that file too. It is a short script that runs the gate on the commits the push sends; delete the file to stop it. It runs the `oncebitten` on `PATH`, else the binary that ran `setup`: after `npx oncebitten setup` that is the one in the launcher's cache. The commands that the hook and a refusal print then start with its full path, so they work in your own terminal (refusals: from 0.11.0). When the copy on `PATH` is older than the script needs, the push is refused, and the message names the copy, its version, the version needed and the command that replaces it. When no copy is left, the hook refuses the push and prints the command that deletes it; a hook that somebody edited says in one line that nothing checked the push, and lets it through (from 0.12.0; an older hook keeps refusing until `setup --remove` or you take the lines out). With `--share`, or when the shared config already holds the gate, `setup` runs `prek install --hook-type pre-push` instead, else `pre-commit install --hook-type pre-push`, whichever is on `PATH`; they rename a hook you already have to `pre-push.legacy` and still run it. Otherwise `setup` leaves your hook as it is and writes no file into a `core.hooksPath` directory: the last line of the output then says that pushes from this machine are not checked and gives the line to add, which finds the binary the same way. A pre-push hook that calls `oncebitten gate` counts as installed, and so does the hook of prek or pre-commit when their config holds the gate. |
| Review agent | Looks for CodeRabbit, Claude, Codex, Cursor Bugbot or GitHub Copilot among the newest 300 line comments on GitHub, and sets `reviews.agents` in `.oncebitten/config.toml` to those it finds. `--review-agent <name>` picks one, `--review-agent none` declines. A config that already sets the key is left alone. Without a GitHub remote there is nothing to do, and the line says so; for your own GitHub server set `forge = "github"` in the config. Without a signed-in `gh` it says so and the other steps go on. See [review-comments.md](review-comments.md#your-review-agent). |

`--learn` needs 0.11.0; see [Background learning](#background-learning).

Outside a git repository `setup` does the host steps only and says so. It ends with what the shipped starter rules find in the repository, and one next step:

```text
starter rules, run on 2 tracked file(s):
  py-utcnow      1 hit in 1 file
                   app.py:2: datetime.utcnow()
  js-moment      finds nothing
  py-no-print    finds nothing
next: tell your agent one rule in one sentence: "Never use datetime.utcnow(), use datetime.now(UTC)"
```

When the repository has a `CLAUDE.md` or another [guidance file](suggest.md#what-the-prompt-holds), and the agent that `suggest` calls (`claude` unless you [set another](suggest.md)) is on `PATH`, one more line offers `oncebitten suggest --focus guidance`, which drafts rules from that file. It runs your agent once, on your account; `setup` never starts it. When `setup` finds no agent, the next step is to install one.

Only rules for languages the repository uses are listed: Python, JavaScript, TypeScript and Rust. The scan reads tracked files of at most 1 MiB, runs none of your code, turns no rule on, and stops after 3 seconds; it then says how many files it read. It finds Rust `.unwrap()` calls by their text and skips test code, where the `rust-no-unwrap` rule itself asks clippy.

Other ways to find rules: `oncebitten corrections --history` reads your commit history and `oncebitten review-comments` reads closed pull requests ([proposals.md](proposals.md)). `oncebitten doctor` checks the installation.

It prints one line per host: the hooks it installed (or would install), those already present, those the plugin covers and those the host does not support (post-edit on cursor and opencode):

```text
agent hosts (user scope):
  claude    plugin covers capture, steer, post-edit
  copilot   would install steer, post-edit; plugin covers capture
            /home/me/.copilot/hooks/oncebitten-steer.json
            /home/me/.copilot/hooks/oncebitten-post-edit.json
```

- `--dry-run` prints the plan and writes nothing. Whether a hook would change is found by running the install code on a scratch copy of its file.
- Without `--yes`, `setup` prints the plan and asks before it writes. When stdin is not a terminal it refuses and exits 2; rerun with `--yes`.
- A second run prints `nothing to change: already set up` and writes nothing.
- Exit 0 when done, declined or already set up; 1 when a host or the hook runner failed; 2 on a refusal or an error.

### Background learning

From 0.11.0, `setup` asks about this apart from the plan, and never asks again once you answered:

```text
May oncebitten draft rules for you in the background?
  What you get: after one correction, or the same mistake in two sessions, it tries to draft a rule against it. A draft does nothing until you accept it.
  What it reads: the message in which you corrected the agent, your rules here and why you rejected earlier drafts, the agent's commands and file names, the code it changed and the end of failed commands' output. It removes known secret formats first.
  What it uses: it runs your own claude (haiku) on your account, at most 10 runs a day, not counting the day's first 3 that fail. Each run makes two calls.
  To stop: oncebitten setup --learn off
  If you say no, oncebitten still records corrections in a file on this machine. That calls no model and spends nothing.
Draft rules in the background? [y/N]
```

- `y` writes `background = true` under `[triage]` in [your own config file](configuration.md). Enter, or any other answer, writes `background = false`.
- Nothing asks, and it stays off, with `--yes`, without a terminal, in an agent's shell, or when `claude` (the agent `triage.default` names) is not on `PATH`. The output then names the command that turns it on.
- `oncebitten setup --learn on` or `--learn off` changes only this setting, at any time. With `--yes` as well, `setup` also installs. An agent's shell can turn it off and is refused `--learn on`.
- A repository's `.oncebitten/config.toml` can turn it off there. It cannot turn it on, raise the number of runs or pick another agent: [only your own file can](configuration.md#what-a-project-file-may-not-set).
- An upgrade from 0.10.0 or older changes nothing: if oncebitten has recorded anything on this machine, background learning stays on without a question, unless your config turned it off.
- `oncebitten doctor` shows where it stands, and the last runs that failed with their reason.
- A background run starts from a hook of your agent and gets the environment that the agent gives its hooks. Claude Code (seen with 2.1.353) leaves out `CLAUDE_CODE_OAUTH_TOKEN`, so with only that variable every background run fails with `Not logged in`. Sign in once with `claude` and `/login`, or run `oncebitten triage <id>` in your terminal. `ANTHROPIC_API_KEY` and `ANTHROPIC_AUTH_TOKEN` do reach hooks.

Turning it on covers later corrections. For earlier ones, see [Learn from past sessions](#learn-from-past-sessions); for one already recorded, run `oncebitten triage <id>` with an id from `oncebitten evidence list`. [triage.md](triage.md#daily-budget) has the exact limits.

On 0.10.0 and older it is on after `setup`. To turn it off there, put `background = false` under `[triage]` in your config file.

### Learn from past sessions

From 0.15.0, oncebitten can start from the sessions you already had with Claude Code. When you turned background learning on and Claude Code wrote a session in the last 30 days, `setup` asks once:

```text
Learn from your past Claude Code sessions? It reads them on this machine and shows what it found first.
  1  This project
  2  All projects
  3  Not now
Choose a number [3]
```

`--scope project` leaves out the second choice, and outside a git repository the first is missing. After 1 or 2 it reads the sessions, shows what it found and asks a second time. Until you answer that with `y`, it stores nothing and sends nothing to a model. `setup --yes` reads nothing; it prints the command to run instead:

```bash
oncebitten learn --history                # this project, the last 30 days
oncebitten learn --history --all          # every project
oncebitten learn --history --dry-run      # show what it finds and stop
oncebitten learn --history --since 7d     # also <N>w, a date or an RFC 3339 timestamp
```

- It reads the transcripts in `projects` under `~/.claude`, or under `CLAUDE_CONFIG_DIR`, and never changes them. It does not read sessions of Codex, Cursor, Copilot, opencode or Pi.
- The rules are those of [capture](capture.md): the same signals, the same removal of secrets, the same prompts ignored. It also leaves out, and counts by reason, what no person typed (subagents, compaction summaries, slash commands, notifications, prompts of programs) and what it cannot read.
- A session belongs to the project of its working folder; a git worktree counts as its main checkout. A session in no git repository is left out and counted.
- A session whose folder is gone counts for the repository that the folder was a git worktree of, when one of these proves it: capture saw the worktree while it existed; `git worktree list` in a repository oncebitten knows still names it; or a past session, or a subagent of one, ran the `git worktree add` that made it. The command counts only from its own time on, and only when git answered `HEAD is now at …` or a session in the folder was on the branch that the command created. The summary says how many sessions were read this way.
- Otherwise the session is left out and counted: a matching name or remote is no proof. That includes a folder that two repositories fit, a folder that a past session named in `git clone` or `git init`, and a subfolder that the main checkout does not have or that is a repository of its own there. oncebitten cannot see a clone you made in your own terminal at the path of an earlier worktree.
- `--dry-run` reads a copy of the events database in memory, so it does not change the file, not even to bring one from an older version up to date.
- `--since` goes back at most [`evidence.ttl_days`](configuration.md) (30 unless you raise it), because oncebitten deletes older evidence. That includes mistakes from past sessions that still wait for a run. A mistake older than 30 days needs a second session before it is drafted.
- After your `y` it stores the sessions that hold a mistake, with their original times, and starts [background runs](proposals.md#background-triage) for the strongest mistakes: first corrections that name a command, file or tool of the turn they correct, then repeated mistakes, then other corrections. The daily limit of runs holds, and the output says how many mistakes wait. A draft does nothing until you accept it.
- A mistake in one project is drafted there, and the agent that drafts it sees nothing from your other projects. With `--all`, a mistake in two or more projects is drafted once, as a [rule for every directory](rules.md#rules-for-every-directory); `proposals show` names the projects. Only a rule on a command can apply everywhere, so any other draft of such a mistake is listed as a finding.
- Running it again stores nothing twice, and nothing that capture already recorded. Mistakes left out for that reason are counted; `oncebitten evidence list` shows them.
- With each correction it stores what the agent [said before it](capture.md#agent-messages). After your `y`, corrections recorded earlier without that text get it too, when their session was read.
- Without a terminal it stops after the count, unless you pass `--yes`. An agent's shell is refused `--yes`: exit 2.

Plugin records read:

| Host | Plugin installed when |
| --- | --- |
| claude | `~/.claude/plugins/installed_plugins.json` (`$CLAUDE_CONFIG_DIR` if set) lists `oncebitten@<marketplace>` at user scope or for this project, and `settings.json` `enabledPlugins` does not set it to `false` |
| codex | `~/.codex/config.toml` (`$CODEX_HOME` if set) has `[plugins."oncebitten@<marketplace>"]` without `enabled = false` |
| copilot | `~/.copilot/config.json` `installedPlugins` has an entry named `oncebitten` without `enabled: false` |
| cursor | a directory `~/.cursor/plugins/local/oncebitten` or `~/.cursor/plugins/cache/<marketplace>/oncebitten`; inferred from the plugin directory layout, not from a live team-marketplace install |
| pi | `packages` in `~/.pi/agent/settings.json` (`$PI_CODING_AGENT_DIR`) or `.pi/settings.json` names `github.com/bcmyguest/oncebitten` |
| opencode | never: it has no oncebitten plugin |

The claude and codex plugins run all three hooks; the copilot, cursor and pi plugins run capture only.

`oncebitten hooks install --host all --scope user` installs the hooks for every host found, plugin or not.

## Agent plugins

The repository is a plugin marketplace for four hosts and a pi package. Each host below has its own steps.

### Claude Code

```
/plugin marketplace add bcmyguest/oncebitten
/plugin install oncebitten@oncebitten
```

Marketplace file `.claude-plugin/marketplace.json`, plugin `packaging/claude`. In Claude Code the plugin's `bin/` is on the agent's Bash `PATH`, so the agent can run `oncebitten evidence list` and the other commands. The plugin ships two skills. `/oncebitten:new-rule` (`packaging/claude/skills/new-rule/SKILL.md`) turns a sentence into a tested rule with `oncebitten draft` and asks you to turn it on. `/oncebitten:harvest-reviews` (`packaging/claude/skills/harvest-reviews/SKILL.md`) harvests review comments and commit corrections from closed pull requests and reviews the queued proposals with the user ([review-comments.md](review-comments.md#harvest-closed-pull-requests)). The other hosts' plugins ship no skill.

### Codex

```sh
codex plugin marketplace add bcmyguest/oncebitten
```

Then install `oncebitten` from `/plugins`. Marketplace file `.agents/plugins/marketplace.json`, plugin `packaging/codex`.

Codex runs a new or changed hook only after you trust it: start `codex` and trust the oncebitten hooks when it asks, or open `/hooks`. Until then no rule acts in Codex, also after `oncebitten setup`. `oncebitten doctor` shows it as `hook trust codex` and names the hooks that are new, changed since you trusted them, or turned off (from 0.14.0).

### Copilot CLI

```sh
copilot plugin marketplace add bcmyguest/oncebitten
copilot plugin install oncebitten@oncebitten
```

Marketplace file `.github/plugin/marketplace.json`, plugin `packaging/copilot`.

### Cursor

Import `https://github.com/bcmyguest/oncebitten` as a team marketplace (Dashboard, Settings, Plugins). Marketplace file `.cursor-plugin/marketplace.json`, plugin `packaging/cursor`.

### pi

```sh
pi install git:github.com/bcmyguest/oncebitten
```

`package.json` (`pi.extensions`) loads `packaging/pi/package.js`. pi has no session-start hook: its first event starts the download in the background and is dropped.

### opencode

opencode loads plugins from npm or local files only, and oncebitten is not an opencode plugin: install the binary from [Command line](#command-line), then run `oncebitten setup`, or:

```sh
oncebitten hooks install --host opencode --scope user
```

### How the plugins work

- Each plugin ships the same `bin/oncebitten` launcher and `scripts/install.sh`. The launcher runs the release binary that matches its version from `<data>/bin/<version>/`, where `<data>` is `$CLAUDE_PLUGIN_DATA`, else `$PLUGIN_DATA` (Codex), else `$XDG_DATA_HOME/oncebitten` or `~/.local/share/oncebitten`. A missing binary is installed with SHA-256 verification.
- A `SessionStart` hook (cursor `sessionStart`) runs the launcher once with `--version`, so the download happens before any capture.
- The claude and codex plugins also run `oncebitten steer --host <host>` on `UserPromptSubmit`, `PreToolUse`, `Stop` and `SessionStart` with a 10 s timeout: steer rules work without `hooks install`, and a session start announces waiting rule proposals (see [steer.md](steer.md)). The cursor and copilot plugins ship capture only; `oncebitten setup` adds their steer hook and leaves capture to the plugin.
- A `capture` or `steer` call that finds no binary yet drains stdin, starts the download in the background and exits 0, so a hook never waits on a download and never blocks the agent.
- The launcher is a POSIX `sh` script. On Windows it needs Git Bash (or another `sh` on `PATH`); otherwise use `install.ps1` and `oncebitten hooks install`.
- Verified here: `claude plugin validate` on the marketplace and plugin; the launcher and the pi package against a local release with the real Linux binary. The Codex, Copilot and Cursor marketplace formats come from their CLIs and docs, not from a live install.
- Do not also run `oncebitten hooks install` for a host whose plugin is installed: each event would then be captured twice, and the store drops a duplicate only when both captures land in the same millisecond. On claude and codex the steer hook would run twice as well and repeat each message. `oncebitten setup` skips the hooks a plugin runs. Plugins and the command line share one events database.


## Command line

One route per tool. Each installs `oncebitten` and `oncebitten-checker`.

### Python (PyPI)

```sh
uvx oncebitten --version        # run once, no install
uv tool install oncebitten      # install into an isolated environment
```

The wheels are built per platform with maturin (`bindings = "bin"`): Linux x86_64 and aarch64 (manylinux and musllinux), macOS x86_64 and arm64, Windows x86_64.

### Node (npm)

```sh
npx oncebitten --version        # run once
npm install -g oncebitten       # install
```

`oncebitten` is one package holding a small launcher. On first run it downloads the release tarball for your platform from the GitHub Release, verifies its SHA-256, caches it under `~/.cache/oncebitten/<version>/` (`$XDG_CACHE_HOME/oncebitten`, `%LOCALAPPDATA%\oncebitten\cache` on Windows) and runs it. Nothing runs at install time, so `--ignore-scripts` works; the first run needs network access. Capture and steer hooks never wait on that download: they exit 0 and fetch in the background.

- `ONCEBITTEN_RELEASE_URL`: releases base URL, `https://` or `file://` (default: the GitHub releases page).
- `ONCEBITTEN_CACHE_DIR`: cache directory.

### Shell scripts

```sh
curl -fsSL https://raw.githubusercontent.com/bcmyguest/oncebitten/main/install.sh | sh
```

```powershell
irm https://raw.githubusercontent.com/bcmyguest/oncebitten/main/install.ps1 | iex
```

| Variable | Default | Meaning |
| --- | --- | --- |
| `ONCEBITTEN_VERSION` | `latest` | Release to install, such as `0.1.0` |
| `ONCEBITTEN_INSTALL_DIR` | `~/.local/bin`; Windows `%LOCALAPPDATA%\oncebitten\bin` | Where the binaries go |
| `ONCEBITTEN_RELEASE_URL` | `https://github.com/bcmyguest/oncebitten/releases` | Releases base URL, for a mirror |

`install.sh` needs `curl` or `wget`, `tar`, and `sha256sum` or `shasum`. It prints the line to run when `~/.local/bin` is not on your `PATH`. `install.ps1` needs Windows 10 1803 or later for `tar.exe`, and adds the install dir to the user `PATH`. Both refuse an archive whose checksum does not match.

Then run `oncebitten setup` ([Setup](#setup)), or install hooks one host at a time: `oncebitten hooks install --host <claude|codex|cursor|copilot|opencode|pi|all> --scope user`.

## Teams

`oncebitten setup --share` prepares the files your team needs: it adds the gate to `.pre-commit-config.yaml`, installs the hook of prek or pre-commit when one is on `PATH`, and lets git show `.oncebitten/`. Then commit both. A team mate runs `oncebitten setup` after pulling. A plain `setup` shares nothing.

Pin one version so every machine and CI run behaves the same.

```toml
# pyproject.toml
[dependency-groups]
dev = ["oncebitten==0.17.0"]
```

```sh
uv add --dev oncebitten==0.17.0 && uv run oncebitten --version
```

```sh
npm install --save-dev --save-exact oncebitten@0.17.0 && npx oncebitten --version
```

```yaml
# .pre-commit-config.yaml
repos:
  - repo: https://github.com/bcmyguest/oncebitten
    rev: v0.17.0
    hooks:
      - id: oncebitten-gate-python
```

`oncebitten-gate-python` installs the prebuilt wheel into the hook's virtualenv. The `==` pin in `.pre-commit-hooks.yaml` follows the release; `rev` selects it. The other hooks stay: `oncebitten-gate` builds from source, `oncebitten-gate-system` runs the binary on `PATH`.

## CI and pre-commit

The templates in `templates/` install a pinned release with `install.sh`. The pre-commit hook `oncebitten-gate-system` runs the installed binary; `oncebitten-gate` builds from source instead (see [gate.md](gate.md)).

## Uninstall

```sh
oncebitten setup --remove [--purge] [--dry-run] [--yes]
```

Run it in each repository you set up, then remove the package, then for npm the cache folder. It prints what it will take out and asks once:

| Part | What `--remove` does |
| --- | --- |
| Push hook | Deletes the hook that `setup` wrote. When somebody added lines to it, takes out only the lines of `setup`; when somebody changed those, names the file and the line numbers to delete (both from 0.12.0). A hook that prek or pre-commit installed goes when no other hook is configured, or when `setup` installed it and no other hook names the pre-push stage; the hook you had before (`pre-push.legacy`) comes back. A script of `setup` in `pre-push.legacy` goes, and the runner's hook stays. All worktrees of a repository share this hook. Otherwise it stays, with a line that says so. |
| Gate entry | Takes this repository's entry out of `.pre-commit-config.yaml`, other lines unchanged, and deletes the file when nothing else is in it (it keeps `repos: []` when another pre-commit hook still reads the file). Commit the change: it turns the push check off for everybody who pulls it. |
| Project files | Takes the line that `setup` wrote out of `info/exclude`. Deletes `.oncebitten/config.toml` when `setup` created it and nobody changed it, and `.oncebitten/` when nothing else is in it. Files that git tracks stay. |
| Agent hooks | Removes the capture, steer and post-edit hooks of every agent, from your user settings and from the project's. Deletes a settings file of Claude Code, Codex or Cursor when `setup` created it (0.10.0 and older did not record that) and nothing else is in it. Deletes a folder that `setup` made for hooks, such as `~/.codex`, when nothing is left in it (0.11.0 and older did not record that). |
| Not edited | A line you added to your own hook, a `prek.toml`, another git hook of prek that is left without any configured hook, a hook in a shared `core.hooksPath`, an agent plugin: it names each one, and exits 1 for those you still have to remove. |
| Stays | Your rules and every other setting in `.oncebitten/`, your user config with your [rules for every directory](rules.md#rules-for-every-directory), and the recorded prompts and tool outcomes. It prints where they are. |
| Records | Only with `--purge`: deletes the recorded events and proposals, the questions about turning a rule on, the notes on [shell commands](lsp.md#shell-commands), and the copies of shared and shipped rules (with any commit there that you did not push), for every repository on this machine, and their folder when nothing else is in it. |

It ends with what is left and the command for each part. When git tracks files in `.oncebitten/`, it says that the folder belongs to the team and prints no command for it:

```text
still there: /home/you/api/.oncebitten
  your rules, drafts and baseline of this repository; to delete it: rm -r '/home/you/api/.oncebitten'
still there: /home/you/.config/oncebitten/config.toml (your settings, for every repository)
still there: /home/you/.local/share/oncebitten/events.db (recorded prompts, commands and proposals of every repository)
still there: /home/you/.local/share/oncebitten/approvals (questions about turning a rule on)
to remove the rest, in this order:
  in /home/you/api, whose pushes still run oncebitten: oncebitten setup --remove
  in any other repository you set up: oncebitten setup --remove
  the records, of every repository: oncebitten setup --remove --purge
  your settings and your rules for every directory: rm -r '/home/you/.config/oncebitten'
  what Claude Code kept of 3 background runs: rm -r '/tmp/claude-1000'/*-oncebitten-triage-??????
  the programs: rm '/home/you/.local/bin/oncebitten' '/home/you/.local/bin/oncebitten-checker'
```

The lines about your settings and the background runs are new in 0.12.0. Your rules for every directory belong to no repository, so removal in one names them and leaves them, also with `--purge`. They act through the agent hooks, so they stop nothing until `setup` brings those back.

Claude Code makes a folder for each background run in the folder for temporary files (`CLAUDE_CODE_TMPDIR`, `TMPDIR` or `/tmp`) and leaves it there. oncebitten did not make it, so it only names it.

It names the repositories that its records mention, and does not search the disk. `--purge` deletes those records, so use it last.

A second run finds nothing to remove. Exit 0 when done or declined, 1 when something is left for you or failed, 2 on a refusal or an error.

Then remove the package the way it came; the lines `the programs` name the command when oncebitten can tell: `npm rm -g oncebitten`, `uv tool uninstall oncebitten`, `cargo uninstall oncebitten`, or delete `oncebitten` and `oncebitten-checker` from `~/.local/bin` (Windows: `%LOCALAPPDATA%\oncebitten\bin`, also in your user `PATH`).

With npm or `npx`, delete the binaries that the launcher downloaded last: `npm rm` leaves them, and a push hook can still run one. When there are any, the last `the programs` line deletes their version folders, and nothing else in the cache folder. By hand:

```sh
rm -r "${XDG_CACHE_HOME:-$HOME/.cache}/oncebitten"
```

On Windows the folder is `%LOCALAPPDATA%\oncebitten\cache`. If you set `ONCEBITTEN_CACHE_DIR`, delete the version folders, such as `0.9.0`, in that directory.

Removed the package first? What happens depends on how you installed it:

- npm: the hooks that `setup` wrote still check pushes and still run in your agents, because they use the binary in the cache folder. A gate shared with `oncebitten-gate-system` refuses pushes instead. Run `npx oncebitten setup --remove` in each repository, then delete the cache folder.
- Any other way, or npm with the cache folder deleted: pushes are refused, and the message names the hook and how to remove it. To take out the rest as well, install oncebitten again and run `setup --remove`.

A hook entry whose `rev` is v0.8.3 or older only says that `oncebitten` was not found.

## From source

```sh
cargo install --locked --git https://github.com/bcmyguest/oncebitten oncebitten
```

The build compiles tree-sitter grammars and SQLite, so it needs a C compiler.

## Releasing

1. Run the **Prepare release** workflow (Actions tab) on `main`. `git-cliff` picks the next version from the Conventional Commits since the last tag; `scripts/set-version.sh` pins it in `Cargo.toml`, `pyproject.toml`, `package.json`, the `packaging/*` manifests, the launcher, `templates/` and `.pre-commit-hooks.yaml`; the workflow commits, tags `v<version>` and dispatches **Release**. Tick `dry_run` to see the version only.
2. **Release** builds the five targets once (`build.yml`) and feeds the GitHub Release (tarballs and checksums), PyPI (trusted publishing) and npm (one launcher package, trusted publishing with provenance), then installs the published packages on Linux, macOS and Windows (`smoke.yml`). It fails if the tag does not match `Cargo.toml`.

The npm package is published last, after the GitHub Release exists, because its launcher downloads the binary from that release. Rerun **Release** on the tag to publish a version npm lacks.

`tests/it/packaging.rs` and `tests/it/gate.rs` fail if the pinned versions differ. `scripts/fresh-project.sh` is the install smoke test: `scripts/fresh-project.sh artifacts <dir>` for the local wheel, npm tarball and release tarball, `scripts/fresh-project.sh published <version>` for the registries. `scripts/first-run.sh <dir>` walks a newcomer's first run from the release tarball in a clean container (needs Docker): install, `setup`, draft a rule, accept it, break it, see the agent hook report it and `git push` refuse it. It prints the time of each step, and CI runs it on every pull request.
