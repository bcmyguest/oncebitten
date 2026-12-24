# <picture><source media="(prefers-color-scheme: dark)" srcset="docs/media/icon-dark.svg"><img src="docs/media/icon.svg" alt="" width="36" align="absmiddle"></picture> oncebitten

[![PyPI](https://img.shields.io/pypi/v/oncebitten)](https://pypi.org/project/oncebitten/) [![npm](https://img.shields.io/npm/v/oncebitten)](https://www.npmjs.com/package/oncebitten)

oncebitten stops a coding agent from running a command you have ruled out. You say the rule once, in a sentence, and approve it. From then on the agent's own hook refuses the command before it runs.

```text
you say:          Never use git push --force, use git push --force-with-lease
the agent drafts the rule, shows it to you, and you say yes

the agent runs:   git push --force origin main
the hook refuses: oncebitten local/never-use-git-push-force: Never use git push --force, use git push --force-with-lease
```

**Who it is for:** people who let Claude Code, Codex, Cursor, Copilot, opencode or pi run commands in a git repository.

**What it does:** checks each shell command the agent is about to run against the rules you approved. It can also check [code](#code-rules), after an edit and at `git push`.

**What it does not do:**

- It is no sandbox. It catches a mistake, not an agent that sets out to get round it: the agent has your account's rights and [can edit the rules or take the hooks out](docs/lifecycle.md#what-an-agent-can-still-turn-off).
- A rule stops the forms it matches, and the draft lists them before you say yes. From 0.11.0 the rule above also stops `git push -f`, `git push origin +main` and [other forms that do the same](#your-first-rule). It misses a git alias for the push and a script that pushes. 0.10.0 lets `git push -f` through.
- It is pre-alpha: commands and file formats can still change. Blocking was tried with real runs of Claude Code, Codex and opencode. For Cursor, Copilot and pi it [follows their documentation](docs/steer.md#hosts).

**Do you need it?** [Two built-in ways](#compared-with-claude-codes-own-settings) are enough for many people.

Website: https://oncebitten.dev/ · Docs: https://oncebitten.dev/docs/

## Install

On macOS or Linux, inside your repository:

```sh
curl -fsSL https://raw.githubusercontent.com/bcmyguest/oncebitten/main/install.sh | sh
export PATH="$HOME/.local/bin:$PATH"
oncebitten setup
```

Add the `export` line to your shell profile too, so that new terminals and your agent find `oncebitten`. Windows, uv, npm, agent plugins, teams and CI: [docs/install.md](docs/install.md).

`setup` shows its plan and asks before it writes. It installs the hooks of the agents it finds and a pre-push check, and changes no file that git tracks. From 0.11.0 it then asks a second question: whether oncebitten may [draft rules in the background](#rules-from-your-corrections).

## Your first rule

Say it to your agent, as in the example above. The agent runs `oncebitten draft`, which tests the rule on a bad and a fixed example. With Cursor and Copilot, add "use `oncebitten draft`" to your sentence. To do it yourself:

```sh
oncebitten draft command "Never use git push --force, use git push --force-with-lease" \
  --bad "git push --force origin main" --fixed "git push --force-with-lease origin main"
```

It prints the rule, the forms it tried, and the command that turns it on. The part about the forms, from 0.11.0:

```text
tested: blocks your bad example, lets your fixed example through
also tried, blocked:
  the same after sudo, env, cd … &&, bash -c, a path
  git push -f origin main
  git push -uf origin main
  git push origin main --force
  git push origin +main
also tried, NOT blocked:
  git push --mirror  (another command: needs a rule of its own)
NOT blocked, on purpose: git push --force-with-lease origin main (it refuses to overwrite commits you have not fetched); to block it too, add a --regex
to block only the form you typed, draft it again with --exact
```

In Claude Code you say yes in the permission prompt. With any other agent you run that command in your own terminal: an agent's shell is refused.

```text
$ oncebitten proposals accept 9c1c833b039b
accepted 9c1c833b039b: /home/dev/p/.oncebitten/rules.local/never-use-git-push-force is active and blocks the agent's command
$ oncebitten rules list
local/never-use-git-push-force  steer  active  local  blocks
```

The rule works on your machine, in this repository. From 0.12.0, `oncebitten draft command … --everywhere` makes it hold in [every directory you work in](docs/rules.md#rules-for-every-directory). To share it, see [docs/proposals.md](docs/proposals.md#delivery).

| Command | What it does |
|---|---|
| `oncebitten setup` | installs the hooks; `setup --remove` takes them out |
| `oncebitten draft` | turns a sentence into a tested rule that waits for your yes |
| `oncebitten proposals accept <id>` | turns the rule on; `--remind` makes it a reminder that blocks nothing |
| `oncebitten rules list` | shows which rules are on, and which block |
| `oncebitten doctor` | checks the installation and changes nothing |

[All commands](docs/index.md#commands). To stop using it, run `oncebitten setup --remove` in each repository, then [remove the package](docs/install.md#uninstall).

## Compared with Claude Code's own settings

| | A line in `CLAUDE.md` | `permissions.deny` | An oncebitten rule |
|---|---|---|---|
| To set up | one sentence | one line of JSON | an install, then a sentence and your yes |
| What it does | Claude reads it as [context, not enforced configuration](https://code.claude.com/docs/en/memory) | refuses a command whose text matches | refuses the forms the draft lists |
| Tells Claude what to do instead | yes | no | yes |
| Checks code at `git push` | no | no | yes |
| Works in | Claude Code | Claude Code | Claude Code, Codex, Cursor, Copilot, opencode, pi |

With `"deny": ["Bash(git push --force *)"]`, Claude Code 2.1.353 refused the first two of these. The rule did not match the other four, so Claude Code asked for approval, as it does for any command that no rule names. The oncebitten rule at the top of this page, drafted with 0.11.0, matches all six:

```text
git push --force origin main
cd . && git push --force origin main
git -C . push --force origin main
bash -c 'git push --force origin main'
git push origin main --force
git push -f origin main
```

More deny lines cover more forms. Claude Code's documentation says [what such a rule does not match](https://code.claude.com/docs/en/permissions#bash-rule-limits).

- **`CLAUDE.md` is enough** for a preference, where a slip now and then costs little. Start there.
- **`permissions.deny` is enough** when you use only Claude Code, approve its commands yourself, and want one or two commands gone. It needs no other program.
- **oncebitten is worth the install** when Claude breaks a written rule again, when one slip is expensive and nobody watches each command, when you use several agents, or when the rule is about code.

## Code rules

If ESLint or Ruff has a rule for it, turn that rule on instead: it covers more spellings. Ruff follows imports, for example, and an oncebitten pattern does not. Use a code rule for what your linter has no rule for. It covers Python, Rust, JavaScript and TypeScript. The draft says when Ruff or ESLint can do it, as it does here (output from 0.11.0):

> Never use datetime.utcnow(), use datetime.now(UTC).

```text
no-utcnow: Never use datetime.utcnow(), use datetime.now(UTC)
effect: blocks new hits in the agent and at git push
bad:
  created = datetime.utcnow()
fixed:
  created = datetime.now(UTC)
already here: 1 hit in 1 file
  app.py:3: datetime.utcnow()
tested: blocks your bad example, lets your fixed example through
also caught: `datetime.datetime.utcnow()`, as after `import datetime`
not caught: `datetime.utcnow` imported under another name, as after `from datetime import datetime as d`
ruff covers this too, under any imported name: select TID251 and set lint.flake8-tidy-imports.banned-api."datetime.datetime.utcnow".msg
```

From 0.11.0 `oncebitten proposals linter <id>` writes that setting into your Ruff or ESLint configuration. It shows the change, asks you first, and [puts the file back](docs/proposals.md#write-the-linters-own-setting) if your linter then misses the bad example or flags the fixed one.

Once you accept it, the agent is told right after the edit (not in Cursor and opencode), from 0.12.0 also when it [writes the file through the shell](docs/lsp.md#shell-commands), and the push is refused:

```text
$ git push
local/no-utcnow: mistake.py:3: Never use datetime.utcnow(), use datetime.now(UTC)
error: failed to push some refs
```

The hit that was already there does not block you, until you [rename its file](docs/gate.md#baseline). Every refused push prints how to get past it. `git push --no-verify` skips this check; the [CI gate](docs/gate.md) does not depend on it. Rules that run a linter are [written by hand](docs/rules.md).

## Changed A without B

From 0.12.0, one sentence also makes a rule for files that must change together:

> Changing src/api/** needs a line in CHANGELOG.md.

```text
changing-src-api-needs-a-line: Changing src/api/** needs a line in CHANGELOG.md
effect: blocks the push, and tells the agent after the edit
matches: a change to src/api/** without one to CHANGELOG.md
bad:
  src/api/teams.js
fixed:
  src/api/teams.js
  CHANGELOG.md
tested: blocks a push that changes src/api/teams.js, lets it through with CHANGELOG.md
also lets through: CHANGELOG.md alone, README.md alone
2 tracked files match src/api/**
it sees which files a push changes, not what changed in them: any edit of CHANGELOG.md is enough, in any commit of the push
not active yet; show it to the user, and when they agree run:
  oncebitten proposals accept 2b697bfcbe73
```

It sees [which files changed, not what changed in them](docs/proposals.md#changed-a-without-b).

## Rules from your corrections

oncebitten records the prompts in which you correct the agent, its commands and the last lines of failed ones, in a [file on your machine](docs/capture.md), with known secret formats removed. That calls no model.

If you say yes when `setup` asks, it also runs your own Claude Code in the background, on your account, to draft a rule after one correction or the same mistake in two sessions: at most 10 runs a day, and a day's [first 3 failed runs](docs/triage.md#daily-budget) do not count. A drafted rule does nothing until you accept it; then a command rule reminds the agent and a code rule warns, unless you [make it block](docs/lifecycle.md#warnings). `oncebitten setup --learn off` stops the drafting.

The question and `--learn` are there from 0.11.0. On 0.10.0 drafting is on after `setup`; to stop it, set [`triage.background = false`](docs/configuration.md).

It can also learn from [what your review agent repeats](docs/review-comments.md#your-review-agent).

<p align="center">
<picture>
<source media="(prefers-color-scheme: dark)" srcset="docs/media/oncebitten-dark.svg" />
<img src="docs/media/oncebitten.svg" alt="Caught: a Claude correction, a Codex revert and a failing Cursor test each count as evidence. Rule: oncebitten proposes the strongest rule that fits (a check, then an instruction, then nothing) and you approve it. Enforced: agent edits, git push and pull requests are checked for py-utcnow: use datetime.now(UTC)." width="720" />
</picture>
</p>

## More

[All docs](docs/index.md) · [Commands](docs/index.md#commands) · [Example rules](examples/README.md) · [Summary for agents](llms.txt) · [Status and roadmap](docs/roadmap.md) · [Contributing](AGENTS.md)

Apache-2.0. See [LICENSE](LICENSE).
