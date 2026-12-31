---
name: new-rule
description: Turn a sentence such as "never do X, do Y" into a tested oncebitten rule, in this session. Use when the user states a rule to enforce ("never do X", "always do Y when Z changes"), asks to add or draft an oncebitten rule, or wants a mistake blocked at push or in the agent.
---

# New oncebitten rule

You write the rule; the user turns it on. Take the first row that fits.

| The mistake is | Use |
|---|---|
| a code pattern in Python, Rust, JavaScript or TypeScript (a call, an import, a cast) | `oncebitten draft code` |
| a shell command the agent runs | `oncebitten draft command` |
| "changed A without B": a change to some files needs a change to another, such as a changelog, tests or docs | `oncebitten draft diff` (from 0.12.0) |
| something only a linter or test sees, a file or prompt to watch, a judgement | [Write it by hand](#write-it-by-hand) |

## Draft it

Keep the user's sentence. Say what to do instead: the agent reads it when it is blocked.

```sh
oncebitten draft code 'Never use open(path, "w"), use write_atomic(path, text)' \
  --lang python --pattern 'open($PATH, "w")' \
  --bad 'open("a.txt", "w")' --fixed 'write_atomic("a.txt", text)'

oncebitten draft command "Never run npm install, use pnpm add" \
  --bad 'npm install left-pad' --fixed 'pnpm add left-pad'

oncebitten draft diff "Changing src/api/** needs a line in CHANGELOG.md" \
  --changed 'src/api/**' --needs CHANGELOG.md
```

- `--pattern` is an ast-grep pattern: `$X` matches one node, `$$$ARGS` any number. Repeat `--pattern` for each form of the same mistake; when patterns are not enough, write an ast-grep rule file and pass `--check <file>`. A pattern is one whole statement or expression, not a part such as `except:`. Give one: without it (from 0.12.0) the draft takes the call that the sentence names, `name($$$ARGS)`, or refuses.
- `--paths <glob>` and `--ignore <glob>` say where a code rule looks, such as `--paths 'lib/**'`.
- When the output says `NOT caught`, run the command it prints: it drafts the rule with both forms. When it offers `--renamed-imports` (Python, from 0.14.0), run that command if the user means every use of the function. It may also name `.js` or `.ts` files the rule does not cover, and a ruff or ESLint setting that covers the rule. Show these; the user chooses. `oncebitten proposals linter <id>`, when the output prints it, writes that setting after the user's yes.
- `--regex` sees each simple command of a line, with wrappers such as `sudo`, `env` and `bash -c` also peeled off. Without it the regex comes from `--bad`: its program, subcommand and first flag, and from 0.11.0 the forms known to do the same, such as `npm i` for `npm install` and `-f` or `+ref` for `git push --force`.
- `--exact` blocks only what `--bad` says. Use it when the user wants that one form and no other.
- When the pipe is the mistake ("never pipe npm test"), give the piped command as `--bad` and the plain one as `--fixed`: the rule blocks the command piped into any command and leaves it alone otherwise. `--piped-into '^(tail|head)\b'` names the commands after the pipe (from 0.12.0; the gate of an older oncebitten refuses each push while such a rule is there).
- When text inside the command is the mistake ("no co-author line in commits"), use `--regex '^git\s+commit\b' --contains '(?i)co-authored-by:'`: it blocks only commands with that text, here-document bodies included (from 0.14.0; the gate of an older oncebitten refuses each push while such a rule is there).
- `--wider` adds the known forms to a `--regex` of yours. When the output prints a command with `--wider`, run it if the user's sentence clearly means every spelling, and say so; otherwise ask.
- `--everywhere` (from 0.12.0) makes a command rule hold in every directory, not in this repository only. Use it when the user says "in all my projects" or states a habit of their own; when you cannot tell, show the `applies:` line and ask. A code or diff rule covers one repository.
- `--clean` adds similar code or a command that must stay allowed. Repeat it for the look-alikes you can think of.
- `draft diff` makes its own examples. `--changed` and `--needs` take a path, a directory or a glob from the repository root, and both repeat; any one `--needs` is enough. It sees which files changed, not what changed in them: any edit of `CHANGELOG.md` passes. Say so to the user. When it says that no tracked file matches a glob, check the path.

The command tests the rule on the examples and refuses one that fails; correct it and run it again. A second run of the same rule replaces the waiting draft. To change a rule that is already on, draft the new version with `--replaces <rule>`: the user's yes turns it on and retires the old one.

Done when it prints the rule and `oncebitten proposals accept <id>`.

## Ask

Show the user what the command printed: the sentence, how far the rule reaches ("blocks `git stash` however the line runs it"), both examples, the other forms it blocks, what is NOT blocked, and what it already finds in the repository. Ask whether to turn it on.

- On yes, run the `accept` command it printed, alone: no `cd`, pipe or second command. Claude Code asks the user to confirm; on another host, or when `accept` is refused, give the user the command for their own terminal.
- On no, run `oncebitten proposals reject <id> --reason "<their reason>"`.

Never set `status = "active"` yourself or answer for the user.

Done when the rule is active, or rejected. It lives in `.oncebitten/rules.local/`, or with `--everywhere` in the user's config folder, on this machine only. To share it with the team, offer `oncebitten proposals deliver <id> --to pr`, which commits it to the current branch.

## Write it by hand

Create `.oncebitten/rules/<id>/`. Field reference: <https://bcmyguest.github.io/oncebitten/rules/> and, for steer rules, <https://bcmyguest.github.io/oncebitten/steer/>.

```
rule.toml              # id (the directory name), description, mode, status = "proposed", engine
fixtures/bad.<ext>.txt     # the mistake, minimal; .txt keeps the project's linters away from it
fixtures/fixed.<ext>.txt   # the same thing done right
corpus/                    # similar files that must stay clean, such as clean.py.txt
```

- `diff` (`draft diff` writes it for you): `mode = "block"`, or `"warn"` to report a finding without failing the check, with `when_changed` and `require_changed` glob arrays. Fixtures are `bad.diff` and `fixed.diff`: changed paths, one per line. The corpus needs at least one such file.
- `native`: `mode = "block"` or `"warn"`, with `command` (array), `fired_exit_codes`, and `fired_output_contains` when the tool uses the same exit code for a crash. To lint only changed files, put `{files}` as a whole argument in `command` and add `files` globs. It has no replay.
- `steer`: `mode = "steer"`, with a `[steer]` table: `message`, `action` (`inform`, or `deny` to refuse the tool call) and one `[steer.trigger]`: `paths` for a file the agent must leave alone, `prompt` for the user's prompt (with `at = "stop"` the message comes when the agent finishes its turn), or `tool` with `command`, `input` or `on_opaque`. Fixtures are `bad.json` and `fixed.json`, one event each, such as `{"event": "tool", "tool": "Bash", "command": "sudo apt-get install jq"}`. Tool names differ per host; write the glob `{bash,shell,run_shell_command}`.
- `judge`: a judgement no linter can express, checked by a model on changed lines in `gate pr`. Add `rubric`, `files`, `bad_lines` and `[needs]` with `model = "claude-p"` or `"hs-decide"`. It has no replay; `oncebitten judge eval <rule dir>` must reach `judge.min_precision_percent` first. Use it only when nothing above fits.

Run `oncebitten rules validate`, then `oncebitten replay <id>` (not for `native` and `judge`). On `rejected`, fix the rule, not the examples.

Show the user the files and ask them to set `status = "active"`; the proof stays valid. Then run `oncebitten check --base <default branch>` and report what it finds in the existing code. Where the rule is right but wrong at one place, write a comment there: `oncebitten-ignore <id>: <reason>`, on that line or the line above; it needs no yes, and a check or push of that file shows it as a warning. For other findings the user wants to keep, offer `oncebitten baseline update` (say how many findings it allowed and where) or `oncebitten exception add <id> --paths '<glob>' --reason '<why>' --expires <YYYY-MM-DD>`. The user is asked for a yes before findings enter the baseline or an exception is added; where the host cannot ask, give them the command for their own terminal.

Done when the user has turned it on or said no.
