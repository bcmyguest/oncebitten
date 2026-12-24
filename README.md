# <picture><source media="(prefers-color-scheme: dark)" srcset="docs/media/icon-dark.svg"><img src="docs/media/icon.svg" alt="" width="36" align="absmiddle"></picture> oncebitten

[![PyPI](https://img.shields.io/pypi/v/oncebitten)](https://pypi.org/project/oncebitten/) [![npm](https://img.shields.io/npm/v/oncebitten)](https://www.npmjs.com/package/oncebitten)

Tell your coding agent "never use X, use Y" once. oncebitten turns the sentence into a tested rule and shows it to you. When you say yes, the next violation is caught in the agent and refused at `git push`.

It also reads your sessions: one correction such as "never do that", or the same mistake in two sessions, can make it draft a rule, and you decide. If a review agent such as CodeRabbit comments on your pull requests, oncebitten can also learn from [what it repeats](docs/review-comments.md#your-review-agent).

<p align="center">
<picture>
<source media="(prefers-color-scheme: dark)" srcset="docs/media/oncebitten-dark.svg" />
<img src="docs/media/oncebitten.svg" alt="Caught: a Claude correction, a Codex revert and a failing Cursor test each count as evidence. Rule: oncebitten proposes the strongest rule that fits (a check, then an instruction, then nothing) and you approve it. Enforced: agent edits, git push and pull requests are checked for py-utcnow: use datetime.now(UTC)." width="720" />
</picture>
</p>

Website: https://oncebitten.dev/ · Docs: https://oncebitten.dev/docs/

## Install

On macOS or Linux, inside your repository:

```sh
curl -fsSL https://raw.githubusercontent.com/bcmyguest/oncebitten/main/install.sh | sh
export PATH="$HOME/.local/bin:$PATH"
oncebitten setup
```

Add the `export` line to your shell profile too, so that new terminals and your agent find `oncebitten`.

`setup` shows its plan and asks before it writes. It installs the hooks of the agents it finds and a pre-push check, then lists what a few starter rules find in your code and gives one next step. It changes no file that git tracks, and it turns on a linter rule only when the linter runs and your code passes. `oncebitten setup --share` [sets the repository up for your team](docs/install.md#teams).

Windows, uv, npm, agent plugins, teams and CI: [docs/install.md](docs/install.md).

To stop using it, run `oncebitten setup --remove` in each repository, then [remove the package](docs/install.md#uninstall): the command ends with the lines to run. Your rules and records stay until you add `--purge`, which deletes the records.

## Your first rule

Say it to your agent:

> Never use datetime.utcnow(), use datetime.now(UTC).

The agent runs `oncebitten draft`, which tests the rule and prints it. Cursor and Copilot give oncebitten no way to prompt the agent for this: there, add "use `oncebitten draft`" to your sentence.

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
```

Say yes. In Claude Code you confirm in its permission prompt; with any other agent you run the printed `oncebitten proposals accept <id>` in your own terminal. From then on:

```text
$ git push
local/no-utcnow: mistake.py:3: Never use datetime.utcnow(), use datetime.now(UTC)
error: failed to push some refs
```

The hit that was already there does not block you, wherever you move it in its file. A second one like it in the same file does, and so does the old one after you rename the file, until you run `oncebitten baseline update`. A rule that runs a linter is different: the linter reads the whole of each changed file, so an old finding in it does refuse the push ([docs/gate.md](docs/gate.md#old-findings)). Every refused push prints how to get past it. To write a rule without an agent, see [docs/proposals.md](docs/proposals.md#write-a-rule-yourself).

## What a rule needs before you can accept it

- A bad example that the rule finds and a fixed one that it leaves alone. oncebitten tests both on your machine; Docker is not needed.
- You. An agent needs your yes to accept, replace, retire or roll back a rule, to add an exception and to put findings in the baseline; only you can promote one ([who can accept](docs/proposals.md#who-can-accept)). It works with your account's rights, though: it can still edit or delete the files under `.oncebitten/` or take the hooks out. The [CI gate](docs/lifecycle.md#what-an-agent-can-still-turn-off) counts such a change only after its merge.

## Limits

- Pre-alpha: commands and file formats can still change.
- `draft` handles code patterns in Python, Rust, JavaScript and TypeScript, and shell commands. Rules built on a linter or on "changed A without B" are [written by hand](docs/rules.md).
- A command rule stops the command before it runs; one that oncebitten drafts in the background only reminds the agent, unless you accept it with `--deny` or answer `block` when `accept` asks. `oncebitten rules list` shows which rules block. A code rule made with `oncebitten draft` tells the agent right after the edit, except in Cursor and opencode, and the push is refused. A code rule that oncebitten drafts in the background only warns until you run [`oncebitten rules promote <id>`](docs/lifecycle.md#warnings). What each agent supports: [commands and prompts](docs/steer.md), [edits](docs/lsp.md).
- `git push --no-verify` skips the local check. The [CI gate](docs/gate.md) does not depend on it.
- A new rule works on your machine only. `oncebitten proposals deliver <id> --to pr` commits it to your current branch, to share it; from then on git shows `.oncebitten/`, which `setup` had hidden.
- Commands, the prompts in which you correct the agent, and the last lines of failed commands go into a [local file](docs/capture.md), with known secret formats removed. If you say yes when `setup` asks (from 0.11.0; 0.10.0 does it without asking), oncebitten also sends excerpts to Claude Code after one correction, or the same mistake in two sessions, to draft a rule in the background, on your account, in at most 10 runs a day. Only a day's [first 3 failed runs](docs/triage.md#daily-budget) do not count. `oncebitten setup --learn off` turns that off ([docs/install.md](docs/install.md#background-learning)); on 0.10.0, set [`triage.background = false`](docs/configuration.md).

## More

[All docs](docs/index.md) · [Commands](docs/index.md#commands) · [Example rules](examples/README.md) · [Summary for agents](llms.txt) · [Status and roadmap](docs/roadmap.md) · [Contributing](AGENTS.md)

Apache-2.0. See [LICENSE](LICENSE).
