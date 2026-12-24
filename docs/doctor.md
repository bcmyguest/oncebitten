# Doctor

```sh
oncebitten doctor [--gateway <endpoint>]
```

`doctor` checks the installation and the repository the current directory is in. It writes nothing: it reads files, opens the evidence store read-only, opens a TCP connection to each `[needs].network` entry (3-second limit), runs `git rev-parse`, and runs `pre-commit --version`, `prek --version`, `openshell status` and `--version` of the binary each user hook names, each of these four with a 10-second limit. It reports missing tools with their install command and installs none of them. It prints one line per check:

```text
ok    config: loads
fail  pre-commit: version 3.1.0 lacks the pre-push stage name ; prek: No such file or directory (os error 2); uvx not on PATH (fix: install pre-commit 3.2.0 or later (pip install pre-commit; https://pre-commit.com/#install), or prek (uv tool install prek), or run it through uv with uvx prek install --hook-type pre-push (uv: https://docs.astral.sh/uv/getting-started/installation/))
warn  capture codex: host found, capture hook not installed (fix: oncebitten hooks install --host codex --scope user)
```

Every `warn` and `fail` line ends with a fix. Exit 0 when no check fails, 1 when any check fails. Warnings never change the exit code.

## Checks

| Check | ok | warn | fail |
|---|---|---|---|
| `config` | the layered configuration loads | a configuration warning: an unknown `ONCEBITTEN_*` variable, or a value in the project file that [only your own file may set](configuration.md#what-a-project-file-may-not-set) | the configuration does not load |
| `pre-commit` | `pre-commit --version` reports 3.2.0 or later, else `prek --version` reports 0.1.5 or later, else `uvx` is on `PATH`, else the git hook runs the gate itself | | none of these holds |
| `gate config` | `.pre-commit-config.yaml` lists `oncebitten-gate`, `oncebitten-gate-system` or `oncebitten-gate-python`, or a hook whose `entry:` runs `oncebitten gate` (for example `cargo run -q --bin oncebitten -- gate pre-push`), or the git hook on this machine runs the gate itself | | no file, or neither a published id nor a gate entry |
| `git pre-push` | the `pre-push` hook git runs here calls `oncebitten gate`, itself or in the `pre-push.legacy` that prek and pre-commit run, or calls prek or pre-commit and their config holds the gate, judged by the lines that are not comments, and on Linux and macOS is executable (git ignores it otherwise); `core.hooksPath` and linked worktrees are followed. A husky or lefthook hook that runs the gate from its own config gets the warning too | there is no such hook, so pushes from this machine are not checked; the fix is the command to run or the line to add. Not a failure, because a CI checkout has no git hook | |
| `rules.lock` | every configured source has a lock entry with the same URL, and the lock names no other source | the file is missing | a source lacks an entry, an entry names an unknown source, or a URL differs |
| `rules` | every rule loads and resolves; the line counts the active rules that block, warn and remind | | a rule error or a source that is not cloned |
| `rules everywhere` | printed only when there are [rules for every directory](rules.md#rules-for-every-directory) (from 0.12.0): how many are active and their folder | a `proof everywhere/<id>` line when a proof is missing, stale or not proven | one of them does not load; the others still run |
| `proof <id>` | the proof of an active ast-grep, diff or steer rule is valid, by the same test as `gate pr` (including the rerun of its fixtures) | the proof of a non-`block` ast-grep or diff rule is missing, stale or not proven | the proof of a `block` or `steer` rule is missing, stale or not proven; `gate pr` exits 2 on the same rules |
| `exceptions` | the file loads and no exception has expired | one line per expired exception | the file does not load |
| `baseline` | printed only on a problem | one line per entry with `rule` only, which the gate ignores | a baseline file does not load |
| `capture <host>` | the host's oncebitten plugin runs capture, the capture hook is in the user or project file, or the host is not installed | the host is installed without the hook | |
| `post-edit <host>` | printed only for an installed host: the plugin runs post-edit (claude, codex), the hook is in the user or project file, or the host has no post-edit hook (cursor, opencode) | the host is installed without the hook, or the hook is from before 0.12.0 and does not run after shell commands | |
| `hooks <host>` | | | printed only on a problem: a hook runs from more than one place (the plugin, the user file, the project file), so each event runs it more than once |
| `hook version <host>` | | printed only on a problem: the Claude Code plugin, or a binary the user file's hooks name, is older than this command, or that binary does not run. Codex, Cursor, Copilot and pi record no plugin version, so their plugins are not checked | |
| `signals <host>` | printed only for an installed host: the signals it produces, and those it cannot (codex and opencode record no tool outcomes, so they produce only `user-correction`). Derived from `Host::capabilities` | | |
| `evidence store` | the store opens, is absent (the first capture creates it), or has an older schema the next capture upgrades | other accounts can read the file (Linux and macOS); the next capture sets mode 600 | the file is not a readable store, or a newer oncebitten wrote it |
| `refused calls` | how many calls the active rules refused here within `evidence.ttl_days`, and the command that shows them ([stats.md](stats.md#refused-calls)); not printed without a store | | |
| `replay` | `sandbox.runtime` is `local`: replays run on this machine | | |
| `openshell` | `sandbox.runtime` is `openshell` (or `--gateway` is given) and `openshell status` exits 0 | the CLI is not on `PATH`, or the gateway does not answer | |
| `<program>` | the first word of an active `native` rule's `command` is on `PATH`, in `.venv/bin` (Windows: `.venv\Scripts`) or in `node_modules/.bin` | it is not, and the rule only warns or a push skips it | it is not, and an active block rule runs it: every push it applies to is refused |
| `needs <id>` | every need of an active rule with `[needs]` is met: `model` program on `PATH`, each `network` entry accepts a TCP connection | a need is unmet; pre-push and check skip the rule, and `gate pr` exits 2 while it is unmet | |
| `docker` | `docker` is on `PATH`; checked only when a proof needs a replay | it is not | |
| `background learning` | whether oncebitten may draft rules in the background, and the command that changes it (from 0.11.0) | it is on and the agent it runs is not on `PATH`, its last runs failed, or the store cannot be read. It shows up to 3 failed runs, each with its time, agent, cluster and reason, until the cluster runs again, is rejected or expires, or a later run of that agent gives an answer. It reads what the runs recorded and calls no model | |
| `triage <host>` | the host program is on `PATH`; checked only for hosts that `triage.default` or a `triage.<host>` key names in a config layer or the environment | it is not | |

`rules.lock`, `rules`, the native-rule programs, `docker` and `triage <host>` run only when the configuration loads. A native command whose program contains a path separator, such as `./scripts/lint`, gets no check. Outside a git repository, `doctor` prints one `repository` failure in place of the repository checks.

A host counts as installed when its executable is on `PATH` or its user directory exists:

| Host | Executable | Directory |
|---|---|---|
| claude | `claude` | `~/.claude` |
| codex | `codex` | `~/.codex` |
| cursor | `cursor-agent` | `~/.cursor` |
| copilot | `copilot` | `~/.copilot` |
| opencode | `opencode` | `~/.config/opencode` |
| pi | `pi` | `~/.pi` |

`--gateway` passes `--gateway-endpoint <endpoint>` to `openshell status`; without it the CLI uses its own gateway. OpenShell runs on Windows only inside WSL 2, so on Windows the `openshell` fix says to install WSL 2 and run OpenShell and oncebitten inside it. Only a project with `sandbox.runtime = "openshell"` needs OpenShell, and only to replay; `check` and `gate` never do.

In a project with `sandbox.runtime = "openshell"`, `oncebitten triage <id>` reports a missing OpenShell without `doctor`: when it drafts an unproven rule that replays in OpenShell (any engine but `steer`) and `openshell` is not on `PATH`, it prints one line on stderr, `openshell is not on PATH: sandbox.runtime = "openshell", so this rule stays unproven until oncebitten replay runs it in OpenShell; see oncebitten doctor`. The check is a `PATH` lookup; it starts no process and capture does not run it.

On Windows, `doctor` finds `pre-commit` and `openshell` through `PATH` and `PATHEXT`, so `.cmd` and `.exe` shims resolve.
