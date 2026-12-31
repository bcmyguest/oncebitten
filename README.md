# <picture><source media="(prefers-color-scheme: dark)" srcset="docs/media/icon-dark.svg"><img src="docs/media/icon.svg" alt="" width="36" align="absmiddle"></picture> oncebitten

[![PyPI](https://img.shields.io/pypi/v/oncebitten)](https://pypi.org/project/oncebitten/) [![npm](https://img.shields.io/npm/v/oncebitten)](https://www.npmjs.com/package/oncebitten)

<img src="https://raw.githubusercontent.com/bcmyguest/oncebitten/main/docs/media/refused.png" alt="You say it once: never use git push --force, use git push --force-with-lease. Later the agent runs git push --force origin main. oncebitten refuses the command and tells the agent the rule." width="800">

**Stop your coding agent from repeating the same mistakes.** State a rule once, or turn on [background learning](docs/install.md#background-learning) and oncebitten drafts rules from your corrections, reverts and repeated failures. You approve each one. From then on the agent's own hook refuses the command before it runs.

It works with Claude Code, Codex, Cursor, Copilot, opencode and pi, and can also [refuse a push](#block-a-push) that adds code you ruled out.

- **Agent hooks:** `setup` puts them in your user settings, so they run in every repository.
- **Rules:** each covers one repository; a command rule drafted with `--everywhere` covers [all of them](docs/rules.md#rules-for-every-directory).
- **Records:** in every repository, the prompts in which you correct the agent, its commands, the paths of files it edits and the last lines of failed commands go in a [file on your machine](docs/capture.md), with known secret formats removed.

Website: https://oncebitten.dev/ · Docs: https://oncebitten.dev/docs/

## Is a line in CLAUDE.md enough?

Often. Start there.

| | Use it when | Does | Misses |
|---|---|---|---|
| Line in `CLAUDE.md` | a mistake costs little | gives Claude [context, not enforced configuration](https://code.claude.com/docs/en/memory) | it cannot stop a mistake |
| `permissions.deny` | you use only Claude Code, for one or two commands | Claude Code refuses matching commands | [other spellings](https://code.claude.com/docs/en/permissions#bash-rule-limits), such as `git -C . push`; names no alternative |
| Linter | it has a rule for your mistake | finds a code pattern in most spellings | commands |
| oncebitten | the agent broke a written rule, a mistake is expensive, or you use several agents | refuses matching commands, names the alternative, checks code at `git push` | forms the rule does not match |

In [one study](https://arxiv.org/abs/2612.09551), an agent broke rules in its `AGENTS.md` in 38.1% of 118 runs, and in 1.7% of 180 runs when the rules came right before the task. It was OpenClaw with gpt-oss-120b, not Claude, on tasks chosen to provoke this, so these are not everyday rates. We have not measured how much oncebitten changes them.

## Install

On macOS or Linux, inside your repository:

```sh
curl -fsSL https://raw.githubusercontent.com/bcmyguest/oncebitten/main/install.sh | sh
export PATH="$HOME/.local/bin:$PATH"
oncebitten setup
```

Add the `export` line to your shell profile too. `setup` shows its plan and asks before it writes. Windows, uv, npm, plugins, teams and CI: [docs/install.md](docs/install.md).

## Block a command

Say the rule to your agent, as above; with Cursor and Copilot, add "use `oncebitten draft`". Or run it yourself:

```sh
oncebitten draft command "Never use git push --force, use git push --force-with-lease" \
  --bad "git push --force origin main" --fixed "git push --force-with-lease origin main"
```

The draft shows which forms it stops (shortened):

```text
blocks `git push --force` however the line runs it: behind `&&`, `sudo`, `env`, `bash -c` or a path
tested: blocks your bad example, lets your fixed example through
also tried, blocked:
  git push -f origin main
  git push origin +main
also tried, NOT blocked:
  git push --mirror  (another command: needs a rule of its own)
not active yet; to turn it on (an agent shows it to the user first):
  oncebitten proposals accept 96f026dc5b9c
```

If Claude Code drafted the rule, say yes in its permission prompt. Otherwise, run the `accept` command that the draft printed in your own terminal. Until then the rule is off.

## Block a push

If your linter has a rule for the mistake, use that: it finds more spellings. Otherwise, in Python, Rust, JavaScript or TypeScript, tell your agent or draft an [ast-grep pattern](https://ast-grep.github.io/guide/pattern-syntax.html) yourself:

```sh
oncebitten draft code 'Never use open(path, "w"), use write_atomic(path, text)' --lang python \
  --pattern 'open($PATH, "w")' --bad 'open("a.txt", "w")' --fixed 'write_atomic("a.txt", text)'
```

Once you accept it, the agent is told right after it writes such code (not in Cursor and opencode), and the push is refused (shortened):

```text
$ git push
local/never-use-open-path: app.py:9: Never use open(path, "w"), use write_atomic(path, text)
error: failed to push some refs
```

Code that was there before does not block you. A rule can also say that [changing A needs a change to B](docs/proposals.md#changed-a-without-b).

## What it cannot do

- It is no sandbox. The agent runs as you, so it [can edit the rules or take the hooks out](docs/lifecycle.md#what-an-agent-can-still-turn-off). For code rules, a [required CI check](docs/gate.md#rules-come-from-the-base-branch) is out of its reach: it reads the rules from the base branch, so a change to them counts only after you merge it.
- It stops only the forms a rule matches. The rule above misses a git alias and a script that pushes.
- `git push --no-verify` skips the push check; the [CI gate](docs/gate.md) does not depend on it.
- It is new: commands and file formats can still change before 1.0. Blocking was tried with real runs of Claude Code, Codex and opencode; for Cursor, Copilot and pi it [follows their documentation](docs/steer.md#hosts).

## Remove

Run `oncebitten setup --remove` in each repository, then [remove the package](docs/install.md#uninstall). Your rules and records stay until you delete them; the command prints how.

## More

[All docs](docs/index.md) · [Commands](docs/index.md#commands) · [Rules drafted from your corrections](docs/triage.md) · [Example rules](examples/README.md) · [What changed in each version](https://github.com/bcmyguest/oncebitten/releases) · [Summary for agents](llms.txt) · [Contributing](AGENTS.md)

Apache-2.0. See [LICENSE](LICENSE).
