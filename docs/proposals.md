# Proposals

Triage turns an evidence cluster into a queued result (see [triage.md](triage.md)). A verdict that names a rule-shaped mistake carries a drafted rule; oncebitten writes the draft as a proposed rule, replays it, and queues it for review. Proposals never become active by themselves.

## Write a rule yourself

`oncebitten draft` turns one sentence into a tested proposal. Your agent runs it for you, or you do; no model is called.

```sh
oncebitten draft code 'Never use open(path, "w"), use write_atomic(path, text)' \
  --lang python --pattern 'open($PATH, "w")' \
  --bad 'open("a.txt", "w")' --fixed 'write_atomic("a.txt", text)'

oncebitten draft command "Never run npm install, use pnpm add" \
  --bad 'npm install left-pad' --fixed 'pnpm add left-pad'

oncebitten draft diff "Changing src/api/** needs a line in CHANGELOG.md" \
  --changed 'src/api/**' --needs CHANGELOG.md
```

`draft diff` is there from 0.12.0.

| Part | Meaning |
|---|---|
| the sentence | The rule's description, and what the agent reads when it is blocked |
| `code` and `command`: `--bad`, `--fixed` | The mistake and the same thing done right. The rule must find the first and leave the second alone |
| `code` and `command`: `--clean <text>` | Similar code or a command that must stay allowed; repeatable |
| `--id <name>` | The rule's name. Default: the first words of the sentence |
| `command --everywhere` | Apply the rule in every directory you work in, not in this repository only (from 0.12.0); see [Rules for every directory](rules.md#rules-for-every-directory). A draft without it says how to add it, and prints the whole command when your sentence sounds like all your projects |
| `--replaces <rule>` | An active rule to change. It is retired when a person accepts this one; see [Change a rule](lifecycle.md#change-a-rule) |
| `code --lang <language>` | `python`, `rust`, `javascript`, `typescript` or `tsx`; see [JavaScript and TypeScript](#javascript-and-typescript) |
| `code --pattern <pattern>` | What to find, as an [ast-grep pattern](https://ast-grep.github.io/guide/pattern-syntax.html); repeatable, and any of them is the mistake. From 0.12.0 you can leave it out when the sentence names the one call that `--bad` makes and `--fixed` does not: `eval` gives `eval($$$ARGS)`, and the output shows it. Otherwise the error shows a pattern to start from |
| `code --renamed-imports` | Also find the pattern under other imported names (Python, from 0.14.0); see [Renamed imports](#renamed-imports) |
| `code --check <file>` | A full ast-grep rule file instead of a pattern |
| `code --paths <glob>` | Where the rule looks: a directory or a glob from the repository root, such as `lib/**`; repeatable. Default: every file |
| `code --ignore <glob>` | Where the rule does not look; repeatable. A `--check` file says both itself, with `files:` and `ignores:` |
| `command --regex <regex>` | What to match in each simple command. Default: the program, subcommand and first flag of `--bad`, so a rule from `npm install` leaves `npm run install` alone, and from 0.11.0 also the forms in [the table](#forms-a-draft-knows) that do the same |
| `command --exact` | Block only the program, subcommand and first flag of `--bad` (from 0.11.0) |
| `command --contains <regex>` | With `--regex`: block the command only when it also has text the regex matches, here-document bodies included, such as `(?i)co-authored-by:` in a commit message (from 0.14.0). See [steer.md](steer.md#text-in-a-command) |
| `command --piped-into <regex>` | Block the command only when its output is piped into a command the regex matches; `.` is any command (from 0.12.0). See [Pipes](#pipes) |
| `command --wider` | Add the forms to a `--regex` of your own, and the forms that do less than `--bad` where the draft lists them as not blocked |
| `diff --changed <glob>` | The files whose change needs another: a path, a directory or a glob from the repository root; repeatable |
| `diff --needs <glob>` | The file that must change in the same push; repeatable, and any one of them is enough |

The command tests the rule on the examples and exits 2 when one fails; nothing is queued then. The `--clean` examples become the rule's `corpus/`; without one, a code rule uses the fixed example. No file of the repository is copied. A passing rule is written to `.oncebitten/rules.local/<id>/` as `proposed` and queued; its example files end in `.txt`, so your linters and tests skip them ([rules.md](rules.md)). The output shows the rule, its examples, what it already finds in the repository and the `accept` command. Drafting the same id again replaces the waiting proposal; one that `proposals deliver` already sent is refused.

### Changed A without B

`draft diff` refuses a push that changes some files and not another. It makes the examples from your globs and the files git tracks:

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
not active yet; to turn it on (an agent shows it to the user first):
  oncebitten proposals accept 2b697bfcbe73
```

- It sees which files changed, not what changed in them. A space added to `CHANGELOG.md` passes.
- A push is judged as a whole: the changelog may come in a later commit of the same push. On Claude Code, Codex, Copilot and pi the agent also hears of it after the edit, and can change the other file next.
- The output counts the tracked files behind each `--changed`, and names a glob that matches none, which is often a typing error.
- It refuses globs with which the rule could never block, such as `--needs '**'`.

### Forms a draft knows

A rule against `pip install` that lets `pip3 install` through stops little, so from 0.11.0 `draft command` also blocks the forms it knows to do the same. It prints each form it tried, so you see what the rule stops before you say yes:

```text
blocks `pip install` however the line runs it: behind `&&`, `sudo`, `env`, `bash -c` or a path
tested: blocks your bad example, lets your fixed example through
also tried, blocked:
  pip3 install requests
  python -m pip install requests
  python3 -m pip install requests
also tried, NOT blocked:
  uv pip install requests  (another tool: needs a rule of its own)
to block only the form you typed, draft it again with --exact
```

- The first sentence appears in the draft, in `proposals show` and in the question that asks for your yes, and only when oncebitten ran the rule on each way it names. With `--remind` it says "finds". A rule about a pipe or about text inside the command has no such sentence.
- The rule never blocks the fixed example, a `--clean` example or another tool. When one of those is itself such a form, the rule keeps to what you typed and lists the rest as NOT blocked.
- A form that does more or less than `--bad` is listed and not blocked, such as `git push --mirror` for `git push --force`, or `git clean -fd` for `git clean -fdx`.
- A `--regex` is used as written. The output then lists the forms it misses and prints the `--wider` command that adds them.
- Rules drafted [in the background](#steer-drafts) follow the same table, and `oncebitten proposals show <id>` lists the forms of a waiting one. Rules you already have do not change.

A table holds the commands with a true alias: another name or flag for the same action. A command outside it is tried in its [general shapes](#commands-outside-the-table) instead:

| Command | Forms it tries |
|---|---|
| `pip`, `npm`, `npx`, `yarn`, `pnpm` | other names of the program and the subcommand (`pip3`, `npm i`); not the short or long form of a flag such as `-g`, and it says so |
| `git add .`, `-A`, `--all` | each other, `git stage .`, `./`, `:/`, `*`, `$PWD`, `$(pwd)`; `git add '*.rs'` and `git add src/*` stay allowed |
| `git push origin main`, when the rule names the branch | `-u`, `HEAD:main`, `+main`, `HEAD:refs/heads/main`, `--delete main`; not a plain `git push`, because a rule reads the command and not the branch you are on |
| `git push --force` | `-f`, `-f` in a cluster such as `-uf`, the flag last, `+ref` |
| `git reset --hard` | the flag before and after the commit; it has no short form |
| `git clean -f`, `-fd`, `-fx`, `-fdx` | `--force`, any order and cluster, and the same with more flags, so `-fd` also blocks `-fdx` but not the reverse; a dry run, `-nfd` or `-f -n`, stays allowed |
| `git commit --no-verify` | `-n`, `-nm`, `-anm`, the flag last |
| `chmod 777` | `-R`, `0777`, `a+rwx`, `ugo+rwx`, `a=rwx` |
| `curl … \| sh` | `wget`, other shells, `2>&1 \|`, `\|&`; not `bash <(curl …)` or a download that is run later |
| an edit of a file the rule names, such as `sed -i … .env` | `>`, `>>`, `tee`, `cp`, `mv`, `truncate`, an editor |
| `rm -rf` | `-fr`, `-r -f`, `-f -r`, `-Rf`, more letters, `--recursive --force` |
| `git checkout .`, `git restore .` | each other, `git checkout -- .`, `git checkout HEAD -- .` |
| `docker system prune` | with and without `-f`, `-af`, `--all --force --volumes`; from `-a`, only the forms with `-a` or `--all`; from `--volumes` or `--filter`, only what you typed |

`git push --force-with-lease` stays allowed on purpose, because it refuses to overwrite commits you have not fetched; the output says so. The table does not know abbreviated long flags (`git push --forc`), git aliases, or every other way to the same end; it lists the ones it knows, such as `find build -delete`, under NOT blocked. When the rule also blocks a look-alike, such as `git checkout main` for a rule against `git checkout .`, the output names it. Only `--exact` and a `--regex` of your own do that.

### Commands outside the table

For a command that is not in the table, the examples and the sentence say how much the rule blocks. Behind a runner (`uv run`, `poetry run`, `pnpm exec`, `bundle exec`, `npm run`, `npx`, `python -m`, `make`) the rule holds the program or script it starts, so a rule about `uv run pytest` lets `uv run mypy` through. The value of a runner's option is not the program: `bundle exec --gemfile x rake` is about `rake`, and `mise exec node@20 -- node` about the word after `--`. When oncebitten does not know whether an option takes a value, the draft says which word it took and how to say another. "Never run bare pytest" forbids the program as such, so the rule for `pytest -q` also blocks `pytest`. "Never use `systemctl --user restart X`" blocks `systemctl --user restart` of any unit and lets `systemctl --user show` through. A word the sentence names must be there: "Never delete the prod namespace" with `kubectl delete ns prod` lets `kubectl delete ns dev` through. The output lists nearby commands it tried (`other` stands for any word) and the shapes a line can give any command: a short flag, a long flag, a quoted argument and a path after `--`. These come from the parsed command, so no command needs a row in the table. They are syntax: `git stash -x` shows that the rule does not mind a flag, not what the flag does. For `git stash` the output says:

```text
blocks `git stash` however the line runs it: behind `&&`, `sudo`, `env`, `bash -c` or a path
tested: blocks your bad example, lets your fixed example through
also tried, blocked:
  git stash other
  git stash, followed by `-x`, `--long`, `'two words'` or `-- a/path`
also tried, NOT blocked:
  git other
not tried: other spellings of `git stash`, because oncebitten knows its syntax, not its meaning; one that must be blocked too needs a rule of its own
it blocks every `git stash`, whatever follows; if one of them must stay allowed, draft it again with that command: --clean 'git stash ...'
```

So this rule stops `git stash list` too. With `--clean 'git stash list'` it keeps to the bare `git stash`, and the shapes move under NOT blocked. A regex of your own that lists some forms shows there which shapes it misses.

When nothing tells the bad example from an allowed one, `draft` asks for another example.

### Pipes

From 0.12.0, `draft command` can block a pipe and leave the command itself alone:

```text
$ oncebitten draft command "Never pipe npm test" --bad 'npm test | tail -5' --fixed 'npm test'
never-pipe-npm-test: Never pipe npm test
effect: blocks the agent's command
matches: ^\s*(?:\S*/)?npm(?:\s+(?:-C|-w|--prefix|--workspace|--registry|--loglevel|--cache|--userconfig)\s+(?:'[^']*'|\S+)|\s+(?:'-[^']*'|-\S+))*\s+test(?:\s|$)
  piped into: any command
bad:
  npm test | tail -5
fixed:
  npm test
tested: blocks your bad example, lets your fixed example through
also tried, blocked:
  npm test 2>&1 | tail -5
  npm test |& tail -5
  bash -c 'npm test | tail -5'
  cd web && npm test | tail -5
  npm test | cat
  npm test | tee out.txt
  npm test other | tail -5
also tried, NOT blocked:
  npm test
  npm test > out.txt
  npm test > >(tail -5)
  npm other | tail -5
not tried: other spellings of `npm test`, because oncebitten knows its syntax, not its meaning; one that must be blocked too needs a rule of its own
to block only the form you typed, draft it again with --exact
not active yet; to turn it on (an agent shows it to the user first):
  oncebitten proposals accept a5213d2b44df --deny
```

A draft is about the pipe when the sentence says "pipe", "piped" or "piping", when a rule about the command alone would also block the fixed or a `--clean` example, or with `--piped-into`. The rule then blocks the program and subcommand before the pipe, whatever their flags. After the pipe it blocks:

| Given | Blocked after the pipe |
|---|---|
| nothing more | any command |
| a sentence with "into tail or head", when `--bad` pipes into one of them | those commands |
| a `--bad` that pipes into a shell | `sh`, `bash`, `dash`, `zsh`, `ksh` and `fish` |
| a fixed or `--clean` example with another pipe, such as `npm test \| tee log` | only the program in `--bad` |
| `--piped-into <regex>` | what the regex matches |
| `--exact` | the program, subcommand and first flag in `--bad` |

[steer.md](steer.md#pipes) has the rule format and what counts as a pipe.

`draft code` says what a pattern misses and which linter setting does the same job:

```text
tested: blocks your bad example, lets your fixed example through
not caught: `time.time` imported under another name, as after `import time as t` or `from time import time`
to catch those too, draft the rule with --renamed-imports in its place:
  oncebitten draft code 'Never use time.time(), use time.monotonic()' … --renamed-imports --pattern 'time.time()'
ruff covers this too, under any imported name: select TID251 and set lint.flake8-tidy-imports.banned-api."time.time".msg
```

A pattern matches the text of the code and does not follow imports, so oncebitten names the Python imports it misses. `--renamed-imports` finds those too; see [Renamed imports](#renamed-imports). One other form `draft` can write down itself: `Path.cwd()` after `from pathlib import Path` is `pathlib.Path.cwd()` after `import pathlib`. `draft` tries that form too. When the rule misses it, the output says `NOT caught` and prints the command that drafts the rule with both patterns. It knows the form from the import in your examples or files, and for `datetime`, `date`, `Path` and `Decimal` without one. The linter line appears for dotted names Python imports, `print`, `eval`, `exec` and a bare `except:` (ruff), and for imports, `object.property`, `name($$$)`, `new Name($$$)`, `$X as any`, `eval`, `alert` and `debugger` (ESLint). [`proposals linter`](#write-the-linters-own-setting) writes it.

A pattern that is one comment matches that comment alone: `# type: ignore` is not `# type: ignore[code]`. When a text search of the tracked files finds more lines, `draft` prints how many the pattern misses, the first of them, and a rule for `--check` that finds them all.

A pattern must be one whole statement or expression. For a part of one, such as `except:` or `.unwrap()`, the error prints a whole pattern that finds your bad example, when it knows one. When `--ignore`, or `files:` in a `--check` file, leaves out the bad example, the error names the path filter: examples are tested as `/corpus/0-bad.<ext>`, so `files:` needs `"/corpus/*"` next to your own globs. `--paths` adds it for you. When no tracked file is under `--paths`, the output says so.

When you type a prompt with a sentence that starts with "never", "always", "from now on", "going forward", "don't use", "do not use" or "stop using", or one that says a change needs another ("Changing the API needs a changelog line", "when the schema changes, docs/schema.md must change too"; from 0.12.0), the [steer hook](steer.md#the-steer-hook) tells the agent about this command. It says nothing for a question, for quoted text, for "don't use that", "don't use the …" or "don't use X for now", and for prompts relayed by another agent.

### Renamed imports

`draft code --renamed-imports` (from 0.14.0) also finds the call under any name that an import in the same file gives it. For `time.time()`:

| Found | Left alone |
|---|---|
| `t.time()` after `import time as t` | `t.time()` after `import clock as t` |
| `now()` after `from time import time as now` | `now()` after `from clock import time as now` |
| `time()` after `from time import time` | `time()` without that import |

It takes patterns such as `time.time()` or `os.path.join($$$ARGS)`: a dotted Python name, called with nothing or with any arguments. When neither the examples nor the repository's files show how the name is imported, the error asks for the import line in `--bad`. A draft without the flag prints the command that adds it, when the wider rule passes your examples.

The rule file ties each call to its import: ast-grep matches only when the same metavariable stands for the same text in both. The technique is [Marcelfedz's](https://github.com/ast-grep/ast-grep/discussions/3221). No ast-grep rule follows a value, as in `f = time.time` and then `f()`; use a linter or a type checker for that.

### Write the linter's own setting

When your project has a linter that can express the rule, one setting there does the job of a pattern rule. `draft` then prints a second command:

```sh
oncebitten proposals linter <id>
```

1. It shows the change to the configuration file and what the setting flags, which can be more than the pattern (`config.reload` without a call, say), and asks. An agent cannot answer for you ([who can accept](#who-can-accept)).
2. It writes the change and runs your linter on the bad and the fixed example, read as a file you already have. When the linter misses the bad one, or flags the fixed one or cannot read it, the file goes back to what it was and you get the setting to paste. Ctrl-C during that test puts the file back too.
3. It says how many places the setting finds today. The linter fails on those until you fix or excuse them. When the linter has no file to read, it says that nothing was counted. A linter skips the examples under `.oncebitten/`, because they end in `.txt`; those of a rule drafted with 0.10.0 or older do not, so when it flags one, add that directory to the paths your linter skips.

| Linter | Files it edits | What it writes |
|---|---|---|
| ruff | `.ruff.toml`, `ruff.toml`, `pyproject.toml` with `[tool.ruff]` | `TID251` with an entry in `lint.flake8-tidy-imports.banned-api`, or `T201`, `S102`, `S307`, `E722`, in `extend-select` |
| ESLint | `eslint.config.*` that exports a list, `defineConfig(…)` or `tseslint.config(…)` | one entry at the end with `no-restricted-properties`, `no-restricted-imports`, `no-restricted-syntax`, `no-eval`, `no-alert` or `no-debugger` |

It writes nothing and prints the setting to paste when the file has another shape, when ESLint already has options for that rule (a second entry would replace them), when a ruff file that `extend`s another has no bans of its own, when the rule has `--paths` or `--ignore`, and when the linter is not installed. It installs nothing. It looks only at the root of the repository, and it does not know Biome or `.eslintrc`.

The oncebitten rule stays in the queue. It adds two things to the setting: the agent hears of the mistake right after the edit, not in Cursor or opencode, and old places do not stop a push. It catches nothing that the linter misses, so where the linter runs in CI or a hook the setting is enough; `proposals reject <id>` drops the rule.

### JavaScript and TypeScript

A rule for `javascript`, `typescript` or `tsx` also covers the other two when each pattern reads as the same code there and the examples behave the same. The output counts the files: `also covers: 12 typescript files (.ts)`. Where the pattern is other code or none, as `$X as any` is in JavaScript, the output says `NOT covered` with the number of files and their endings. A `--check` file covers the languages it names; the output lists the rest.

## From cluster to proposal

<p align="center">
<picture>
<source media="(prefers-color-scheme: dark)" srcset="media/proposals-flow-dark.svg" />
<img src="media/proposals-flow.svg" alt="Flowchart: a cluster reaching its threshold, or oncebitten triage id, yields a verdict. A rule-shaped verdict with a valid draft is written to .oncebitten/rules.local/id/ as proposed and replayed: proven writes proof.json, while rejection or a failed run leaves it unproven. A verdict without a draft queues a finding." width="624" />
</picture>
</p>

- A verdict is rule-shaped when `repeatable` is true, `proposed_fix_kind` is not `none` and `generality` is not `one-off`. A draft beside any other verdict is dropped; the verdict queues as a finding.
- An invalid draft rejects the whole answer as "could not run": nothing is printed or written.
- The draft lands in the repo's local layer, `.oncebitten/rules.local/<id>/`, the repo being the git root of the triage working directory. The layer is gitignored (see [rules.md](rules.md#local-rules)): an accepted draft is an active rule on this machine only, until `proposals deliver` shares it. A draft whose id matches a loaded rule, or that breaks the rule set, is not written.
- Replay runs as `oncebitten replay` does: a proven verdict writes `proof.json`. By default it runs on this machine and needs nothing else installed; see [What a replay can run](rules.md#what-a-replay-can-run). When replay rejects the rule or cannot run, the proposal stays unproven and its reason is kept. In a project with `sandbox.runtime = "openshell"` the replay needs OpenShell; when `openshell` is not on `PATH`, `oncebitten triage <id>` adds one stderr line saying so; see [doctor.md](doctor.md).
- A cluster queues at most once, with one exception: a manual `oncebitten triage <id>` on a cluster whose row is a waiting finding asks the host again and, when the answer carries a valid draft, replaces the finding with the proposal in one transaction. Without a draft the finding stays. Background triage never replaces a row, and triage never replaces a queued proposal or a decided cluster. A rejected cluster is never queued.

## Draft

The draft is the optional `draft` key of the triage answer, `null` when no rule fits.

| Field | Meaning |
|---|---|
| `id` | lowercase kebab-case, at most 64 characters; the rule directory name |
| `description`, `rationale` | 1 to 1000 characters |
| `mode` | `block` or `steer`; a `block` draft is written as `warn` unless `suggest` (without `--fixes`) or `draft code` made it (see [lifecycle.md](lifecycle.md#warnings)) |
| `engine` | `ast-grep`, `diff`, `native` or `steer` |
| `language` | optional |
| `check` | ast-grep only: the `check.yml` text |
| `command`, `fired_exit_codes`, `fired_output_contains` | native only |
| `when_changed`, `require_changed` | diff only, non-empty glob arrays |
| `prompt` | prompt steer only: a regex on the user's prompt, at most 1000 characters |
| `bad`, `fixed` | `{name, content}`; named `bad.<ext>` and `fixed.<ext>` (diff: `.diff`), at most 64 KiB each; written with `.txt` added |
| `corpus` | up to 10 `{name, content}` files the check must pass; replay needs at least one |

Validation is as strict as for a hand-written rule: the written `rule.toml` must load, `check.yml` must compile, globs must parse, and file names must be plain names that Windows can also write (no `<>:"|?*` or control characters, no trailing dot or space, no reserved device names such as `nul`, `con` or `com1`). A write that fails midway removes the rule directory. Keys for another engine are rejected.

### Steer drafts

A draft with `engine = "steer"` must have `mode = "steer"`. The reverse is not refused: a steer-mode draft with another engine still parses. A steer draft is a command steer, or a prompt steer when `prompt` is set; see [Prompt steer drafts](#prompt-steer-drafts). A command steer's fixtures come from the cluster's evidence, not the model:

- `bad` is the cluster's latest recorded command, as a `{"event": "tool", "tool", "command"}` event.
- A user-correction cluster's evidence is a prompt, not a command. Its `bad` is the latest command in the corrected turns (see [triage.md](triage.md#call-contract)) that the model's own `bad` command matches once turned into the trigger below. With no such command nothing is written; triage warns `not queued` and, from 0.14.0, prints the `draft command` that writes the rule by hand.
- From 0.14.0 the draft may carry a `trigger`: `command`, and `contains` or `piped_into` when the text or the pipe is the mistake. It is used when it compiles, finds the recorded `bad` and leaves `fixed` alone; `bad` is then the latest command it finds.
- Without such a trigger it is `bad`'s tool plus a regex on its program (`python -m pip` counts as one) and its first subcommand (a word before any flag), with only options between the two. From 0.15.0 a flag is in the rule only when [the flag is the mistake](#which-part-of-the-command); before, the first flag always was. `git push --force origin main` also fires on `git -C repo push origin dev --force` but not on `git push origin main` or `git push --force-with-lease`. From 0.11.0 it also fires on the forms that do the same, such as `git push -f`, for the commands in [the table](#forms-a-draft-knows). Leading `NAME=value` assignments and a path on the program are ignored.
- The corpus is up to 5 other successful commands from the same repo in the store. A trigger with `contains` or `piped_into` leaves out those that make the same mistake; the proposal says how many of the last 50 the rule also blocks. Repo paths compare in canonical form, so a Windows `\\?\` prefix or a macOS `/private` symlink still matches. With none, the model's corpus is kept.
- A steer draft is proven when it is queued, with the matcher in the running binary.
- A steer draft is exempt from the rule that `bad` must quote the changed code sent to triage: its fixtures are recorded events.
- A command steer is drafted with `action = "deny"`: the draft, `proposals show` and the approval question all say it blocks, and a plain `accept` turns that on. A draft itself blocks nothing. The draft has no `action` key, so a model cannot choose it. `accept --remind` turns the rule on as a reminder.

#### Which part of the command

From 0.15.0 a drafted command rule looks for the program and its subcommand: `git stash push -q -m x file` gives a rule for every `git stash push`. It looks for something narrower in these cases:

| Case | The rule looks for |
|---|---|
| The verdict names a flag as the mistake, as in "it passed `-g`", or an argument, alone in backticks. Repeating the whole command names none. | that flag or argument |
| [The table](#forms-a-draft-knows) lists the flag as the danger, as in `git push --force` | that flag and its other forms |
| The allowed command has the same program and subcommand | the one word it lacks |
| The verdict says a wildcard is the mistake, as in `rtk ls -d a/* b/*` | the command with a wildcard; a quoted `*` counts too |
| The wider rule would block a command that succeeded in this repository, outside the corrected turns | the first flag |
| The program takes no subcommand, as in `grep -rn x`, or only runs another one, as in `rtk grep -rn x` | the first flag |

In the last two cases `proposals show` says so directly above `effect once accepted`:

```
it blocks `git stash push` only with `-q`: without `-q` it would also block `git stash push -m keep`, which succeeded here
it blocks `grep` only with `-rn`: without `-rn` it would block every `grep`
```

It prints the same line when the allowed command differs in more than one word and the verdict names none of them: the rule then needs the first flag, and may miss the mistake.

A trigger from the model that needs a flag the verdict does not name is replaced in the same way. When the allowed command has a wildcard too, no rule can tell the two apart: nothing is drafted, and triage says why.

#### The message

An agent reads a command steer's `rationale` at the moment the command is refused, so it says why and what to run instead. From 0.15.0 an answer whose command steer reads as a checklist for the end of a turn ("Before finishing, verify ...") is invalid, and nothing is written. A prompt steer keeps that wording, because the agent reads it when it tries to finish.

### Prompt steer drafts

A steer draft with `prompt` set triggers on the user's prompt and speaks when the agent tries to finish the turn. It covers agent behaviour that no check on changed files and no single command catches. The model supplies everything:

```json
{
  "id": "address-review-comments",
  "description": "check every review comment before finishing",
  "mode": "steer",
  "engine": "steer",
  "prompt": "(?i)review comments?|feedback",
  "bad": {"name": "bad.json", "content": "{\"event\": \"prompt\", \"prompt\": \"address the review comments on my PR\"}"},
  "fixed": {"name": "fixed.json", "content": "{\"event\": \"prompt\", \"prompt\": \"review this function for bugs\"}"},
  "corpus": [{"name": "tests.json", "content": "{\"event\": \"prompt\", \"prompt\": \"run the tests\"}"}],
  "rationale": "Before you finish, check that every review comment is addressed."
}
```

- The written rule has `mode = "steer"`, `engine = "steer"`, `[steer] action = "inform"`, `at = "stop"`, `message` set to the draft's `rationale`, and `[steer.trigger] prompt` set to the regex. See [steer.md](steer.md#at-stop).
- `bad` is one user prompt that must trigger, `fixed` one prompt on a nearby topic that must not, and `corpus` up to 10 ordinary prompts that must not. Each is a `{"event": "prompt", "prompt"}` event in a `.json` file. oncebitten keeps them as the model wrote them.
- The regex must compile with the Rust `regex` crate, must not match the empty string, must match `bad` and must match neither `fixed` nor any corpus prompt. The matcher replay checks this when the answer is parsed; a failure is "could not run" and nothing is written.
- A draft with `prompt` set whose fixture records a tool event is rejected: a draft is a command steer or a prompt steer, never both. `prompt` on another engine is rejected too.
- It is proven with the matcher when queued and exempt from quoting changed code, as a command steer is.
- `accept --deny` refuses it: deny needs a tool trigger.

## Commands

```
oncebitten proposals list [--all] [--held]
oncebitten proposals show <cluster-id>
oncebitten proposals accept <cluster-id> [--deny | --remind]
oncebitten proposals snooze <cluster-id>
oncebitten proposals linter <cluster-id>
oncebitten proposals reject <cluster-id> --reason <text>
oncebitten proposals reject <cluster-id> --duplicate-of <other-cluster-id>
```

Proposals are keyed by their evidence cluster id.

- `list` leaves out [held drafts](#held-drafts); `--held` prints only those.
- `list` prints `cluster  state  kind  rule  proof  hits  repo` per queued result of the current repository; `--all` adds every other repository's rows and triage failures. State is `waiting`, `accepted` or `rejected`; kind is `proposal` or `finding`; proof is `passes-own-examples` (the rule blocks its bad example and lets its allowed ones through; nothing else was tried), `unproven`, `rule-dir-missing` (the rule directory is gone, as when it was drafted in a deleted worktree; `accept` cannot load it) or `-`; hits is `N hits in M files` or `-`. Proven means only that the fixtures agree with the rule: read the hits too. Without `--all`, a closing line counts the rule proposals waiting here, the number the session-start notice and the gate report, and the findings waiting here; a second line counts the rows and triage failures it hid.
- `show` says what was tested: the rule's own examples, and for a command rule the commands listed with it. It adds the existing hits with up to three sample lines (`path:line: text`), `existing hits: N hits in M files (cited by suggest)` for a suggested convention's checked violations, or `existing hits: not measured` with the reason for the engine, then the rule directory and the text of its files (`rule.toml` and the check file; not fixtures or proof records), rationale, proof note, verdict JSON and the occurrence event ids that produced it. After a decision it prints the kept counts instead, because the events are gone.
- `accept` flips `status = "proposed"` to `status = "active"` only when the rule has a valid proof, or is a native-linter rule, which replay exempts from proofs as the gate does. Otherwise it exits 2 with the reason: no proof, a stale proof, or a finding. It refuses every judge rule until the rule passes its precision gate (roadmap step 16); [review-comments.md](review-comments.md) drafts such rules. A project draft is committed with its `proof.json`; a local draft is gitignored, so share it with `oncebitten proposals deliver`. On activation, `accept` also writes, in the proposal's own repo whatever the cwd, one baseline entry per existing hit of that rule (in `.oncebitten/baseline.local.json` as `local/<id>` for a local rule, else in `.oncebitten/baseline.json`), and keeps the entries of other rules. Later commits that touch those lines pass the gate; a new hit fails it.
- `accept` needs a person; see [Who can accept](#who-can-accept).
- `accept` ends by saying what the rule now does: it `blocks`, `warns` or `reminds`, the word `rules list` and `doctor` print too. `show` prints the same words before you decide, as `effect once accepted: ...`. For a rule that warns, or reminds about a command, it also prints the command that makes it block: `oncebitten rules promote <id>`.
- Without `--deny` or `--remind`, `accept` turns on the effect that the draft shows. In your own terminal it first asks about a command steer: `Block the command, or only remind the agent? [BLOCK/remind]`. It takes `block`, `b`, `remind` or `r`; Enter takes the one in capitals, which is the drafted effect, and any other answer exits 2 and leaves the proposal waiting. An agent, or an input that is no terminal, gets no question.
- `accept --remind` turns the rule on without blocking: a command steer gets `action = "inform"`, any other rule `mode = "warn"`. The rule is proven again with that setting.
- `accept --deny` sets a steer proposal's `[steer]` action to `deny`, re-proves it with the running binary, then activates it. Only a draft with `action = "inform"`, such as one queued before 0.12.0, needs it. It exits 2 for a non-steer proposal and for a prompt steer proposal, which can only inform.
- `snooze` stops every mention of a waiting proposal, at session start and at push. The proposal still waits: `list` shows it, and `accept` and `reject` work. An agent may run it.
- `reject` records the rejection in the evidence store (as `evidence reject` does) and removes the rule directory if it is still proposed. The cluster is never proposed again.
- `reject --duplicate-of <other>` rejects the cluster as a duplicate of `<other>`, which must be a queued or rejected proposal, not a finding, other than the cluster itself. It rejects the cluster with the reason `duplicate of <other>`, then stores the link in the `duplicate_of` column; a failed reject stores no link. It never merges or drops another proposal.
- `accept` and `reject` delete the cluster's captured events and keep one provenance record: outcome, rule, reason, occurrence and session counts, first and last seen, decision time. The `rejections` table, not the events, keeps a rejected cluster from returning.

Exit 0 on success, 2 on any error.

## Who can accept

An agent cannot turn on a rule by itself, turn one off with `rules retire` or `rules rollback`, add an exception ([lifecycle.md](lifecycle.md#what-an-agent-can-still-turn-off)), or write a linter setting with `proposals linter`. `accept` exits 2 unless one of these holds:

- You run it in your own terminal. A shell with `CLAUDECODE`, `AI_AGENT` or `CURSOR_AGENT` set counts as an agent's, terminal or not.
- Claude Code asked you. When its agent runs `proposals accept` with the `Bash` tool, the steer hook answers `ask`, and the permission prompt shows the rule, what it matches, where it applies, whether it blocks, its bad and fixed examples and its existing hits. From 0.16.0 it also shows the hash of the rule's contents, which `proposals show` prints too. Claude Code cuts a long question; `proposals show <id>` in your own terminal prints the whole rule. The hook adds a one-use secret to that command (`export ONCEBITTEN_APPROVAL=...`), so only the command you said yes to can accept; a no releases nothing. The approval covers the rule's files as shown, and the effect shown: a yes to a reminder does not turn on a block, nor the reverse. An edited rule asks again. The approval expires after an hour.

The hook asks only where you are there to answer:

| Claude Code session | `accept`, `rules promote` | `accept` of a draft made with `--replaces`, `rules retire`, `rules rollback`, `exception add`, `baseline update`, `proposals linter` |
| --- | --- | --- |
| `default`, `plan`, `acceptEdits`, `auto` | asks | asks |
| `bypassPermissions` | asks, from 0.16.0 | refuses |
| `dontAsk` | refuses | refuses |
| `claude -p` and the Agent SDK, in any mode | refuses | refuses |

`bypassPermissions` skips Claude Code's own prompts, but not one that a hook asks for. There the hook asks only when Claude Code says that a person attends the session (`CLAUDE_CODE_SESSION_ATTENDED=1`, seen in 2.1.353); an older version that does not say so gets the refusal. Everywhere else, and on every other host, the hook refuses the command and tells the agent to give you the command for your own terminal: Codex and Cursor accept an `ask` from a hook but do not ask you.

One command accepts one proposal. From 0.16.0 the hook refuses an `accept` or a `rules promote` that shares its command with anything else, such as `cd`, a pipe, a redirect, `bash -c`, `env` or an option like `--yes`, and tells the agent to run it alone. When another hook also rewrites the command, the secret can get lost; `accept` then refuses, and your own terminal still works.

The hook does not see an `accept` inside a script or behind an alias. `accept` itself refuses that one, because it carries no secret. The hook also cannot see a `PermissionRequest` hook, a mod or another program that you set up to answer Claude Code's prompts for you: a yes from it counts as yours.

This stops an agent from turning a rule on in passing. It does not stop an agent set on getting around it: an agent that runs a script in a terminal of its own with those variables unset passes for a person, and a process with your account can still edit files under `.oncebitten/` or call the hook itself. Review `.oncebitten/` changes as you review code.

## Possible duplicates

When a proposal is recorded, it is compared with every row in the `proposals` table except itself, whatever its state. Three checks run, and the first match wins:

1. Equal `mistake_class` (reason `same mistake_class`). Triage shows the host the classes already named, so the same mistake reuses one slug; see [triage.md](triage.md).
2. Text similarity of the rationale at or above 0.5 by normalised token Jaccard (reason `similar text`). Tokens are lowercase alphanumeric runs. The score is `|A ∩ B| / |A ∪ B|`. "never use unwrap in library code" and "stop using unwrap in library code" score 0.5 and match. "never use unwrap in code" and "never run clippy in code" score 0.43 and do not. When both rationales hold backtick code spans, only the spans are compared: generated rationales share a template, so "Avoid `.some()`: a later commit replaced it." and "Avoid `.deepEqual()`: a later commit replaced it." do not match.
3. Evidence text at or above 0.8 by the same Jaccard, with words that contain a digit dropped (reason `same evidence`). The occurrences' stored summaries are compared with those of each waiting row, because a decision deletes the row's evidence; prompt digests are skipped. One message sent to several sessions differs only in ids and times, so its findings match whatever class triage gave each.

A match is shown as `possible duplicate of <id> (<reason>)` in `proposals list`, `proposals show`, and the forge PR body. The match is advisory. Nothing merges or drops automatically. Confirm a duplicate with `proposals reject <id> --duplicate-of <other>`, which shows as `confirmed duplicate of <other>`.

## Gate notice

`gate pre-push` and `gate pr` print one line to stderr when proposals wait for the current repo:

```
2 rule proposals waiting: oncebitten proposals list
```

The notice leaves out snoozed proposals, and prints nothing in a shell that Claude Code or Codex runs (`CLAUDECODE` or `CODEX_THREAD_ID` set): there the session-start notice has said it. It never changes the gate's exit code, and the gate never creates the evidence store.

## Session-start notice

On claude and codex the steer hook answers `SessionStart` with the count and ids of the rule proposals waiting for the session's repository, and tells the agent to show each to the user, ask whether to accept or reject it, and run `proposals accept` or `proposals reject`. Findings do not count. The hook prints nothing when no proposal waits, and never creates the evidence store. It names a proposal once per session, so a resume or a compaction does not repeat it, and never after `proposals snooze <id>`. A proposal that appears during a session is first named when a session next starts or resumes. `oncebitten hooks install` and the claude and codex plugins install it. See [steer.md](steer.md#session-start-notice).

## Background triage

It runs only when [background learning](install.md#background-learning) is on: from 0.11.0 that needs your yes.

When `capture` records an event that brings a cluster to its threshold (see [evidence.md](evidence.md)), it starts `oncebitten triage <id> --queue` detached in the event's repository, or in the main checkout when the event ran in a linked worktree, and returns at once. A session in a worktree sees the main checkout's proposals. The capturing host is asked when it has a configured target; otherwise the `triage.default` target. Background triage:

- takes a per-cluster lock in the store, so one triage per cluster runs; a lock older than 30 minutes is taken over;
- skips a cluster that is already queued or rejected without asking the host;
- prints nothing and uses the triage timeout (120 seconds per host call);
- stores the error of a failed run, which `oncebitten proposals list` prints to stderr, for the current repository unless `--all`, as `triage failed for <id> (<host>): <error>; retry: oncebitten triage <id>` until a later run of that cluster or a queued proposal replaces it.

From 0.15.0 a run for one project sees only that project's evidence, mistake classes and rejection reasons. The runs that [`learn --history`](install.md#learn-from-past-sessions) starts count against the same daily limit.

Capture ignores events outside a git repository for this purpose and never fails the host's hook because of triage. `oncebitten setup --learn off` turns it off.

## Store

Two tables in the evidence database, created on open: `proposals` (one row per cluster: repo, kind, state, rule id and directory, proof flag and note, verdict JSON, rationale, occurrence ids, and after delivery the target, commit and PR URL) and `triage_locks`.

## Held drafts

A waiting draft is held back, so nobody has to review it, when any of these is true:

| Reason | Drafts it applies to |
|---|---|
| its rule folder is gone | all |
| it matches more than 20 places in the current code | those with counted [hits](#existing-hits): `ast-grep` drafts, and a suggested convention by its cited violations |
| the code it names is gone: the rule matched nothing, or a plain path in `when_changed` or `require_changed` does not exist | drafts mined from commits. A session's mistake may never have reached the code |
| it describes one change: all its evidence is one commit | drafts mined from commits |
| it has no extra example that must not fire: `corpus/` is empty | `ast-grep`, `native` and `diff`. Replay reads no corpus for `steer` and `judge` rules |

A rule written with `oncebitten draft` is held back only when its folder is gone.

- `proposals list` leaves held drafts out and prints how many there are. `proposals list --held` prints them with every reason, and `proposals show` adds a `held back:` line.
- The gate and session-start notices count only drafts that are not held back.
- Nothing is deleted or decided. `accept`, `reject` and `deliver` work on a held draft by its id, and `stats` still counts it as waiting.
- The reasons are worked out on each read; the hit count is the one stored with the draft. A useful rule about an old habit can match many places: read the held list before you reject it.

## Existing hits

When a proposal is recorded, its rule runs over the tracked files as they are on disk. The count is stored as `N hits in M files` with up to three sample lines. It informs reviewers, and a count above 20 [holds the draft back](#held-drafts).

- Only `ast-grep` rules are counted. Native rules and diff rules show `-`.
- A scan that fails leaves the proposal queued with no hits.
- `list` shows the count; `show` shows the count and samples. The delivered PR body adds `Hits:` and the line `existing hits will be baselined`, which `accept` makes true in the proposal's own repo. A `rules-repo` PR qualifies the line: only the proposal's repo is baselined, and other repos using the rule get no baseline.

## Delivery

`oncebitten proposals deliver <cluster-id> [--to pr|rules-repo] [--push [--yes]]` commits a proposed rule. It never sets the rule's status; `proposals accept` does.

<p align="center">
<picture>
<source media="(prefers-color-scheme: dark)" srcset="media/proposals-delivery-dark.svg" />
<img src="media/proposals-delivery.svg" alt="Flowchart of proposals deliver: a finding or rejected proposal exits 2. A rule with a missing or stale proof replays first, and an unproven rule still goes on. A possible secret in a rule file exits 2. With no --to, an open PR for the branch or a forge error with no writable source decides between pr and rules-repo. pr commits the rule directory on the current branch, and rules-repo copies it into the writable source clone on branch oncebitten/propose-id. deliver prints what a push sends. --push asks, then pushes and, for rules-repo, opens a PR; a no sends nothing: pr prints the push command, rules-repo takes the commit back. Without --push the rules-repo path prints the branch and push command." width="624" />
</picture>
</p>

- A stale or missing proof replays first, with the prover `triage` uses. A rule that stays unproven is still delivered; the commit message and PR body say `unproven: <reason>`.
- `pr` shares the rule with the team: a rule under `.oncebitten/rules.local/` moves to `.oncebitten/rules/<id>/` first, taking its `baseline.local.json` entries into `baseline.json` under the bare id and rewriting its `exceptions.toml` entries from `local/<id>` to `<id>`; both files are staged in the same commit when they changed. Everything moves back if the commit fails. `--to rules-repo` leaves both files alone. It commits only the rule directory and those files, each at its HEAD content plus the promoted rule's records, so other uncommitted edits to them stay out of the commit and in the working tree, with the message `chore(oncebitten): propose rule <id>` and a body that lists the cluster id, the rationale and the proof state. Nothing to commit exits 2. `--push` sends the commit to the ref that git's settings name for the branch, and stops before it commits when they name none.
- `rules-repo` shares the rule across repositories and keeps the local copy, which yields to the source rule once that is merged and synced; the local copy's `local/<id>` baseline entries and exceptions then no longer apply, so rerun `baseline update` or delete the local copy. It needs the one source with `writable = true` (`rules.sources[].writable`) and that source cloned by `rules sync`. It copies the rule directory into the clone, creates `oncebitten/propose-<id>` there and commits. The clone stays on that branch until the next `rules sync`. With `--push` it pushes the branch and opens a PR against the source's `rev`, or origin's default branch; without it prints the branch and the push command.
- **Look before you push.** `deliver` always prints what a push sends: every push address and the branch, the pull request's title, target and body, the commit with its author, message and patch, and the earlier unpushed commits of the branch that go with it (their subjects only, at most 50). `--push` sends that commit to that branch and nothing else: no tag, submodule or other branch, whatever git's push settings are. It asks `Send it?` first; a no sends nothing. For `pr` the commit stays on this machine and `deliver` prints the push command; for `rules-repo` the commit and its branch are taken back, so you can deliver again. A branch left by a delivery that was interrupted, not pushed or failed to push is replaced by the next one, unless you changed it. Without a terminal, `--push` needs `--yes`, or it exits 2 before it does anything; `--yes` prints the preview and sends without a pause. To read first, run it without `--push` and push the commit yourself.
- **Secrets.** The commit message and the pull request text pass through the redaction of [capture.md](capture.md#privacy) when they are written, whatever the store holds. The rule's own files are never rewritten, because the proof covers them: a possible secret in one, or in a baseline or exception line that moves with the rule, stops the delivery with exit 2 and the file and line. Replace it with a placeholder such as `<token>` and deliver again; the rule replays first. Redaction is best effort: it knows a list of formats and misses the rest, and it also stops at code that only looks like a secret, such as `token = next()`. Earlier commits are not checked. Read the preview.
- The forge is chosen as in [configuration.md](configuration.md) (`forge` key, else the `origin` remote). A forge CLI that is missing or exits non-zero is an error that carries its stderr.
- The store records the target, commit and PR URL; `proposals list` and `proposals show` print them. Older databases gain the three columns on open.
- The `Hits:` line and `existing hits will be baselined` line appear in the PR body when the proposal has hits. For `rules-repo` the line says that only the proposal's repo is baselined, by `oncebitten proposals accept <id>`.
- The rule gates in CI from the first pull request after this one merges: `gate pr` judges with the base branch's rules ([gate.md](gate.md#rules-come-from-the-base-branch)).
- Exit 0 delivered; 2 a finding, a rejected proposal, no target, a possible secret, or any failure.
