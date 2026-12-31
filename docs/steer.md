# Steer rules

Git enforces block rules. Some lessons leave no trace in git: running `sudo`, `git push --force` to main, editing a generated file. A steer rule covers them. It watches the agent's tool calls and prompts through the agent's own hooks and either adds its message to the agent's context (`inform`) or refuses the tool call (`deny`). A prompt rule can hold its message until the agent tries to finish the turn (`at = "stop"`).

`check`, `gate` and `baseline update` never run a steer rule. `gate pr` still requires a valid proof for each active steer rule.

## Try one

The rule below ships with oncebitten as `no-sudo`. List it in `.oncebitten/config.toml`, and the agent's next `sudo` is refused:

```toml
[rules]
use_examples = ["no-sudo"]
```

For a command of your own, let [`oncebitten draft command`](proposals.md#write-a-rule-yourself) write the rule and its fixtures.

## Rule format

A rule is a folder, `.oncebitten/rules/<id>/`, with this `rule.toml` and two recorded events, `fixtures/bad.json` and `fixtures/fixed.json` (see [Fixtures and proofs](#fixtures-and-proofs)). Copying the `rule.toml` alone protects nothing: without the fixtures the hook prints an error on stderr, skips the rule and lets the command run. `oncebitten rules validate` shows what is missing.

```toml
id = "no-sudo"
description = "Agents never run sudo; the user runs privileged commands."
mode = "steer"
status = "active"
engine = "steer"

[steer]
action = "deny"
message = "Do not run sudo. Print the command and ask the user to run it."

[steer.trigger]
tool = "{bash,shell,run_shell_command}"
command = '^sudo(\s|$)'
```

| Key | Required | Values |
|---|---|---|
| `mode` | yes | `steer`; `engine = "steer"` needs it |
| `engine` | yes | `steer` |
| `[steer] action` | no | `inform` (default) or `deny`. `deny` needs a `tool` trigger. |
| `[steer] at` | no | `prompt` (default) or `stop`. `stop` needs a `prompt` trigger and `action = "inform"`; see [At stop](#at-stop). |
| `[steer] on_opaque` | no | `allow` (default), `ask` or `deny`. Needs a `tool` trigger with `command`; see [Opaque commands](#opaque-commands). |
| `[steer] message` | yes | non-empty text, sent as `oncebitten <id>: <message>` |
| `[steer.trigger]` | yes | exactly one of the three triggers below |

Triggers:

| Trigger | Matches |
|---|---|
| `tool = "<glob>"`, optional `command = "<regex>"`, with it optional `contains = "<regex>"` and `piped_into = "<regex>"`, optional `input = { <field> = <scalar>, ... }` | a tool call whose tool name matches the glob (case-insensitive), with `command`, one of whose simple commands matches the regex (see [Command lines](#command-lines)), with `contains`, only when that command also [contains such text](#text-in-a-command), with `piped_into`, only when that command's output goes [down a pipe](#pipes), and with `input`, whose tool-input fields equal the given values |
| `paths = ["<glob>", ...]` | an edit or write tool call touching a file that matches a glob. Paths are repo-relative with `/` separators; `*` stays within one directory, `**` crosses directories. Read tools never match. |
| `prompt = "<regex>"` | a prompt the user submits |

Tool names differ per host: Claude Code and Codex say `Bash`, Cursor `Shell`, opencode `shell`, pi and Copilot `bash`. A glob such as `{bash,shell}` covers them all. Regexes use Rust `regex` syntax.

`input` compares top-level fields of the tool's input object, as the host sends it, with strings, numbers or booleans. A field the call leaves out counts as `false`. Claude Code's `Bash` tool sets `run_in_background`, so this trigger denies a CI watch in the foreground and lets the same command run in the background (the shipped example `no-foreground-wait`):

```toml
[steer.trigger]
tool = "{bash,shell,run_shell_command}"
command = '\bgh\s+(pr\s+checks\b[^\n;&|]*\s--watch\b|run\s+watch\b)'
input = { run_in_background = false }
```

A fixture carries the input beside the event: `{"event": "tool", "tool": "Bash", "command": "gh run watch 1", "input": {"run_in_background": true}}`.

Edit paths come from `file_path`, `filePath`, `path` or `notebook_path` in the tool input. Codex `apply_patch` and opencode `patch` carry patch text instead; the paths are read from its `*** Add File:`, `*** Update File:`, `*** Delete File:` and `*** Move to:` lines.

## Command lines

A `command` regex never sees the raw command line. oncebitten splits the line into simple commands and matches the regex against each one, once as written and once for each wrapper it peels off. `sudo -u ci env CI=1 timeout 60 npm ci` is matched as `sudo -u ci env CI=1 timeout 60 npm ci`, `env CI=1 timeout 60 npm ci`, `timeout 60 npm ci` and `npm ci`, so `^npm\s+ci` and `^sudo(\s|$)` both match it. Anchor a pattern with `^` to name the program; an unanchored pattern also matches quoted arguments (`echo 'npm ci'`).

| Form | Read as |
|---|---|
| `;`, `&&`, `\|\|`, `\|`, `\|&`, `&`, newlines | separate commands |
| `( ... )`, `{ ...; }` | the commands inside, each on its own |
| `$( ... )`, backticks, `<( ... )`, `>( ... )`, also inside double quotes and nested | the commands inside, each on its own; the outer command is matched both ways: with `'$()'` in its place (`kill '$()'`) and with the substitution as written (`kill $(pgrep -f x)`, `` kill `pgrep x` ``), minus its comments and here-document bodies; a word with other quoted text is double-quoted (`echo "a b $(date)"`) |
| `if`, `then`, `else`, `elif`, `while`, `until`, `do`, `!` before a command | the command after them |
| `# comment` | skipped |
| here-document bodies (`<<EOF ... EOF`, `<<'EOF'`, `<<-EOF`) | skipped by `command`, read by [`contains`](#text-in-a-command), except as a shell's script or an interpreter's input (below) |
| `NAME=value` before the program | dropped; the command is also matched with them |
| redirections (`>out`, `2>&1`, `< in`, `<<EOF`, `<<< word`) | matched both ways: the command without them, and with them at the end (`echo x > out.json`); every peeled form keeps them (`sudo echo x > f` is also `echo x > f`) |
| `/usr/bin/npm` | also matched as `npm` |
| launchers: `env`, `sudo`, `doas`, `timeout`, `nice`, `nohup`, `time`, `command`, `exec`, `xargs`, `flock`, `strace`, `systemd-run`, `setpriv`, `chroot`, `taskset`, `prlimit`, `busybox`, `toybox`, `stdbuf`, `ionice`, `setsid`, `unshare`, `nsenter`, `pkexec`, `run0`, `runuser`, `fakeroot`, `caffeinate`, `chronic`, `unbuffer`, `builtin`, `wsl` | the command they start, after their options and positional arguments (`timeout 5m`, `chroot /srv`) |
| `sh`, `bash`, `zsh`, `dash`, `ksh`, `ash`, `mksh`, `yash` and their kind with `-c`, `-lc`, `--command` | the script, parsed again |
| a shell with no script file or with `-s`, fed by `<<EOF` or `<<< 'script'` | the here-document body or here-string, parsed again |
| an interpreter fed by `<<EOF` (`python3 - <<'EOF'`) | the command, its redirections and the body as written; the body is also opaque |
| `fish`, `nu`, `elvish`, `xonsh`, `csh`, `tcsh` with `-c` | the script, parsed as POSIX; also opaque |
| `./x.sh`, `bash x.sh`, `source x.sh`, `. x.sh`, `npm run x` | in the steer hook also the commands in the file: see [Scripts](#scripts) |
| `eval 'script'`, `su -c 'script'`, `script -c 'script'`, `flock file -c 'script'`, `watch 'script'` | the script, parsed again |
| `find ... -exec cmd {} \;` (`-execdir`, `-ok`, `-okdir`) | `cmd {}` |
| `git -C dir push`, `git -c k=v --no-pager push` | also matched as `git push` |
| `command -v npm`, `command -V npm` | nothing: the program is looked up, not run |

Scripts nest up to 8 levels (`sudo bash -c "env X=1 sh -c 'npm i'"`); deeper text is opaque. Words are matched re-quoted (a commit message stays one quoted argument), so text inside a quoted argument never starts a command. A command whose quotes do not close is matched as written. A script piped into a shell (`echo 'npm i' | sh`) is not read; a rule can refuse [the pipe](#pipes) itself.

Known gaps:

- A relative path after `cd` keeps its relative form (a `git` command under `checkout = "main"` excepted): `cd ~/.local/share/temmo/tasks && sed -i s/a/b/ a.json` is matched as `cd ~/.local/share/temmo/tasks` and `sed -i s/a/b/ a.json`, so a pattern naming `temmo/tasks/a.json` misses it. Match on the file name alone, or on `cd` into the directory, to cover it.
- A pattern never spans two commands of a pipeline: `pgrep -f x | xargs kill` is matched as `pgrep -f x`, `xargs kill` and `kill`, so `kill\b.*pgrep` misses it. To cover it, match the `pgrep` alone (`^pgrep\b.*temmo`), or from 0.12.0 say what it is [piped into](#pipes).
- A redirection written inside a word without a space before it (`echo x>out`) stays part of that word, quoted: `'x>out'`.

### Text in a command

From 0.14.0, `contains` makes the text inside a command the mistake. This rule refuses a commit whose message has a co-author line and leaves other commits alone:

```toml
[steer.trigger]
tool = "{bash,shell,run_shell_command}"
command = '^git\s+commit\b'
contains = '(?i)co-authored-by:'
```

The rule matches when one command matches both regexes. `command` sees it as the table above says. `contains` sees the same command with its redirections and every here-document body, those inside its `$( ... )` included, so it reads the message in both forms:

| Command line | the rule above |
|---|---|
| `git commit -m "x` ⏎ `Co-Authored-By: A"` | matches |
| `git add . && git commit -m "$(cat <<'EOF'` ⏎ `x` ⏎ `Co-Authored-By: A` ⏎ `EOF` ⏎ `)"` | matches |
| `git commit -F - <<'EOF'` ⏎ `x` ⏎ `Co-Authored-By: A` ⏎ `EOF` | matches |
| `git commit -m x && git log --grep Co-Authored-By:` | no: the text is in another command |
| `git commit -F message.txt` | no: the text is in a file |

- `.` stops at the end of a line; start the regex with `(?s)` to cross lines.
- With `piped_into` too, the command must match all three.
- oncebitten 0.13.0 and older do not know the key and do not load a rule file that has it, as with [`piped_into`](#pipes): upgrade everyone who shares the rules, and CI, first.

### Pipes

From 0.12.0, `piped_into` makes the pipe the mistake. This rule refuses `npm test | tail -5` and leaves `npm test` alone:

```toml
[steer.trigger]
tool = "{bash,shell,run_shell_command}"
command = '^npm\s+test(\s|$)'
piped_into = '.'
```

The rule matches when a command that matches `command` sends its output down a pipe to a command that matches `piped_into`, in the next stage or a later one. `.` is any command; `'^(tail|head)\b'` names two. Both regexes see the simple commands of the table above.

| Command line | `npm test` piped into `^tail\b` |
|---|---|
| `npm test 2>&1 \| tail`, `npm test \|& tail`, `npm test \| grep x \| tail` | yes |
| `bash -c 'npm test \| tail'`, `bash -c 'npm test' \| tail`, `cd web && npm test \| tail` | yes |
| `(cd web && npm test) \| tail`, `{ npm test; } \| tail`, `for d in a b; do npm test; done \| tail` | yes |
| `npm test`, `npm test \| cat`, `npm test && tail log` | no |
| `npm test > out.txt; tail out.txt` | no: a file, not a pipe |
| `echo $(npm test) \| tail`, `npm test > >(tail)` | no: a substitution, not a pipe |
| `ssh host 'npm test \| tail'` | `on_opaque` decides |

- A rule without `piped_into` matches as it did before: `^npm test` finds `npm test` with and without a pipe.
- oncebitten 0.11.0 and older do not know the key. They do not load a rule file that has it (``unknown field `piped_into` ``). In the agent the rule then stops nothing and the others still run; `rules validate` fails, and `gate` refuses each push until oncebitten is upgraded. Upgrade everyone who shares the rules, and CI, before you commit such a rule.

### Scripts

When a command line runs a script, the steer hook reads the file at that moment and matches its commands like those of the line. The message names the place:

```text
oncebitten no-stash: blocked: scripts/clean.sh:12 runs `git stash`. Commit instead.
```

| Form | Read |
|---|---|
| `bash x.sh`, `sh`, `zsh`, `dash` and their kind, with options | the file |
| `source x.sh`, `. x.sh` | the file; a `cd` in it moves the rest of the line |
| `./x.sh`, `scripts/x.sh`, `/srv/x.sh` | the file, when its `#!` line names such a shell or it has none |
| `npm run x`, `npm run-script x`, the same with `pnpm` and `yarn` | `prex`, `x` and `postx` in the nearest `package.json`, from the command's directory upwards |

A script that runs another is followed, within the same 8 levels. Each file is read from disk once per line. For each script a line starts, a file that runs again from the same directory is not judged again; its commands are listed already. A path starts at the session's directory or where a `cd` earlier on the line leads.

Oncebitten cannot read a script that is missing, over 256 KiB, not a regular file, binary or in another language, whose path holds an expansion (`"$DIR/x.sh"`), or that an earlier command of the line writes (`curl -o x.sh ... && bash x.sh`). The command's text then counts as [opaque](#opaque-commands). A compiled program run by its path is not a script and is matched as typed.

The scripts of one line share these limits:

| Limit | Value |
|---|---|
| scripts run | 256 |
| text parsed | 1 MiB |
| memory for the commands found | 32 MiB |
| time, for a slow disk or machine | 1 second |

At a limit, oncebitten judges the commands found so far, counts each script it did not finish as opaque and prints the limit to stderr. Text that nests more than 100 parentheses or substitutions deep is opaque, on the line and in a script.

Every command in the file counts, also one in a branch that would not run or in a function that nothing calls, as on the line itself. To let one through, write an [ignore comment](lifecycle.md#ignore-a-rule-at-one-place) at it:

```sh
# oncebitten-ignore no-stash: this checkout is thrown away afterwards
git stash
```

Nothing in the file is stored or sent to a model: the store keeps the command line as typed, as before. The message, which the agent reads, quotes the one command that matched, up to 120 characters and without the secrets oncebitten recognizes.

Only the live hook reads scripts. Fixtures, `replay`, `learn` and `at = "stop"` rules see the line as typed, because the file may have changed since.

Not followed: a script found on `PATH` (`clean.sh`), one fed to a shell (`bash < x.sh`, `cat x.sh | sh`), shorthands (`npm test`, `yarn build`), a script of another package (`npm --prefix web run x`, which is opaque), and the arguments a script gets (`$1`). The file is read before the line runs, so `git pull && ./x.sh` is judged by the file before the pull.

### Opaque commands

Some commands hide the program they run: `ssh host 'npm ci'`, `docker exec web npm i`, `podman`, `nerdctl`, `kubectl`, `oc`, an interpreter (`python`, `python3`, `node`, `deno`, `bun`, `perl`, `ruby`, `php`, `lua`, `osascript`, `pwsh`, `powershell`, `cmd`), a program that is an expansion (`$PM install`, `eval "$PREFIX npm ci"`), a [script file](#scripts) that cannot be read and a script beyond the depth limit. The regex then runs against the text after the program, starting at each word (after whitespace or one of `` ' " ` ( ; & | = ``), so `^npm\s+i` finds `npm i` in `python3 -c "os.system('npm i')"`. `on_opaque`, set in the rule's `[steer]` table next to `action`, decides what such a hit does:

| `on_opaque` | A hit behind an opaque program |
|---|---|
| `allow` (default) | does nothing; the rule does not match |
| `ask` | asks the user to confirm the call, whatever the `action` |
| `deny` | refuses the call, whatever the `action` |

A plain match always takes the rule's `action`. Claude Code and Copilot get `permissionDecision = "ask"` (Copilot's cloud agent and autopilot mode treat it as deny). Codex parses `ask` but does not support it, and no ask is confirmed for cursor, opencode and pi, so on those hosts `ask` denies. A fixture counts as triggered by an opaque hit when `on_opaque` is `ask` or `deny`.

```toml
[steer]
action = "deny"
on_opaque = "ask"
message = "Use pnpm, not npm install."

[steer.trigger]
tool = "{bash,shell,run_shell_command}"
command = '^npm\s+(i|install|ci)\b'
```

`tests/it/steer_shell.rs` holds the forms above as fixtures.

### Rules for the main checkout

A rule with a `command` and the top-level key `checkout = "main"` applies to a command only when the directory it acts on is in the main checkout of the session's repository, wherever the session runs. A checkout of another repository does not count. With the pattern `^git\s+merge\b`:

| Command | Session in the main checkout | Session in a linked worktree |
|---|---|---|
| `git merge x` | applies | does not apply |
| `git -C <worktree> merge x`, `cd <worktree> && git merge x` | does not apply | does not apply |
| `git -C <main> merge x`, `cd <main> && git merge x` | applies | applies |
| `git -C <worktree> merge x && git -C <main> merge x` | applies | applies |
| `git -C "$DIR" merge x`, `cd "$(cmd)" && git merge x`, a directory that does not exist | applies | applies |

oncebitten reads the directory from the text, starting at the session's:

- `cd`, `pushd`, and the options `env -C`, `sudo -D`, `run0 -D`, `systemd-run --working-directory`, `unshare --wd`, `nsenter --wd` and `wsl --cd`. A `cd` in a subshell, a pipe or a background job ends with it. After a `cd` that may not have run (`git fetch && cd <worktree>; git merge x`), both directories count; join the commands with `&&`.
- For `git`: `-C`, repeated ones added up, then `--git-dir`, `--work-tree`, `GIT_DIR=` and `GIT_WORK_TREE=`. The command acts on its work tree and on the checkout its git directory belongs to; either one in the main checkout is enough.
- When more than 16 directories are possible, or a path is longer than 4096 characters, the directory is unknown.
- `~`, `$HOME` and `${HOME}` are your home directory. Any other expansion, `cd -` and `popd` leave the directory unknown, and the rule applies.
- A path that `git worktree add` creates earlier on the line is a worktree.

A pattern may name the checkout by its path: a `git` command that runs in another directory than the session's is also matched as `git -C <that directory> <subcommand>`, so `^git\s+-C\s+~/app\s+merge\b` matches `cd ~/app && git merge x`. Text behind an opaque program acts where that program starts. A `cd` inside a sourced file (`. ./env.sh`) counts in the hook, which [reads the file](#scripts); `replay` does not read it.

Refs are shared by all worktrees. A rule against `git branch -f main` or `git push --force origin main` must not carry the key: from a worktree those commands move the same `main`.

`replay` reads the fixtures as if the session ran in the main checkout that holds the rule. A fixture path that does not exist on this machine counts as the main checkout in `bad.json` and as another directory in `fixed.json` and `corpus/`.

## At stop

Some lessons go wrong at the end of a turn: "address every review comment before saying done". A prompt rule with `at = "stop"` delivers its message when the agent tries to finish the turn that the prompt started.

```toml
[steer]
at = "stop"
message = "Before you finish, check that every review comment is addressed."

[steer.trigger]
prompt = '(?i)review comments?'
```

1. On a matching prompt the hook prints nothing and records `(session, rule)` in the `steer_pending` table of the evidence store (`session TEXT, rule TEXT, ts INTEGER`, primary key `(session, rule)`). A rule is recorded once per session; rows accumulate until the stop.
2. On the host's `Stop` event the hook reads the session's rows, deletes them all, drops each rule that is no longer active, and prints `{"decision": "block", "reason": "oncebitten <id>: <message>"}` with one line per rule. The host keeps the agent going with the reason as its instruction.
3. The next `Stop` of that turn carries `stop_hook_active: true`. The hook then prints nothing and deletes the session's rows, so a rule holds the agent back once per turn.

Rows that never meet a stop expire with the events (`evidence.ttl_days`). The hook opens the store only for a prompt that matches an `at = "stop"` rule and for a `Stop` event; a `Stop` without a store prints nothing and creates none. A store error goes to stderr and holds nothing; other rules that match the prompt still print their messages.

`at = "stop"` works on claude and codex. On cursor, copilot, opencode and pi such a rule does nothing: no message with the prompt, none at the stop.

The fixtures of an `at = "stop"` rule are prompt events, as for any prompt rule.

## Fixtures and proofs

A steer rule's fixtures are recorded events in the normalized shape:

```json
{"event": "tool", "tool": "Bash", "command": "sudo apt-get install -y jq"}
{"event": "tool", "tool": "Write", "paths": ["src/gen/api.rs"]}
{"event": "prompt", "prompt": "deploy to production"}
```

`fixtures/bad.json` must trigger the rule; `fixtures/fixed.json` and every `corpus/*.json` must not. `oncebitten replay <id>` checks this with the matcher in the running binary. The matcher reads only the fixture files, so `sandbox.runtime`, `--local` and `--gateway` are ignored. A proven replay writes `proof.json` with `"backend": "matcher"` and `checker_sha256` naming the `oncebitten` binary. Commit it. `gate pr` and `doctor` replay the fixtures again with their own matcher and fail when it does not prove. The recorded hash is not compared, so a proof from another build of `oncebitten` stays accepted while the replay proves.

## Drafted by triage

Triage drafts a steer rule when a cluster's evidence is a command, or when a user corrected a command the agent ran. It writes `action = "deny"` and fixtures built from the recorded command (`bad`) and the same repo's other successful commands (corpus). From 0.14.0 the model may name the trigger: the command, the [text in it](#text-in-a-command) that is the mistake, or [the pipe](#pipes). oncebitten uses that trigger only when it finds the recorded command and not the fixed one; otherwise the recorded command gives one: its program and subcommand, with a flag only when [the flag is the mistake](proposals.md#which-part-of-the-command). The message says why the command is refused and what to run instead. Triage proves the draft with the matcher when it queues it. The draft blocks nothing until you accept it. `oncebitten proposals accept <id>` makes it block; with `--remind` it only reminds the agent, and `oncebitten rules promote <id>` makes such a rule block later. See [proposals.md](proposals.md#steer-drafts).

For agent behaviour that no command and no check on changed files catches, triage drafts a prompt rule with `at = "stop"` and `action = "inform"`. The model writes the prompt regex, the message and the prompt-event fixtures; triage accepts the draft only when the regex matches `bad`, misses `fixed` and every corpus prompt, and does not match the empty string. `accept --deny` refuses such a rule. See [proposals.md](proposals.md#prompt-steer-drafts).

## The steer hook

```sh
oncebitten steer --host <claude|codex|cursor|copilot|opencode|pi>
```

The hook reads the host's payload from stdin, maps a pre-tool or prompt event to the normalized shape, loads rules as `check` does (project, sources, examples) from the payload's working directory, matches every active steer rule and prints the host's output. On claude and codex it also answers `Stop` (see [At stop](#at-stop)) and `SessionStart` (see [Session-start notice](#session-start-notice)). It prints nothing when no rule matches or the event is of another kind. It always exits 0: a bad payload goes to stderr and the agent carries on unsteered. A rule that fails to load, or a `rules.use_examples` id this version does not ship, disables only itself: its error goes to stderr and the valid rules still match. A clash between valid rules (duplicate id, bad override) still fails the whole load and the agent carries on unsteered. With `ONCEBITTEN_TRIAGE=1` it drains stdin and exits 0.

`oncebitten hooks install` writes the steer hook beside the capture hook for the same host and scope, and `hooks uninstall` removes both. It also writes the post-edit hook, which returns rule findings after a file write or a shell command; see [lsp.md](lsp.md#post-edit-hook). The claude and codex plugin packages in `packaging/` install the steer hook on `UserPromptSubmit`, `PreToolUse`, `Stop` and `SessionStart`, beside the capture hook. The cursor and copilot plugins install only the capture hook. While a plugin's release binary is still downloading, its launcher drops the steer event and exits 0.

## Stated rules

When a prompt has a sentence that starts with "never", "always", "from now on", "going forward", "don't use", "do not use" or "stop using", or says that one change needs another (from 0.12.0), the hook tells the agent to offer `oncebitten draft`. See [Write a rule yourself](proposals.md#write-a-rule-yourself).

## Accepting a proposal

When an agent runs `oncebitten proposals accept`, the hook answers `ask` on Claude Code, so its permission prompt shows you the rule. It refuses the command on the other hosts, in a session nobody attends, and when the command does anything else too. See [Who can accept](proposals.md#who-can-accept).

## Session-start notice

On `SessionStart` the hook looks for rule proposals (kind `proposal`, state `waiting`) queued for the repository of the payload's `cwd`, or, from 0.12.0, for [every directory](rules.md#rules-for-every-directory). When any wait, it prints:

```json
{"hookSpecificOutput": {"hookEventName": "SessionStart", "additionalContext": "oncebitten: 2 rule suggestion(s) wait for review in this repository. Tell the user, show each with `oncebitten proposals show <id>`, and ask whether to accept or reject it; apply the answer with `oncebitten proposals accept <id>` or `oncebitten proposals reject <id> --reason <text>`. Only the user can turn a rule on: accept makes the host ask them, or names the command for their own terminal. Bring this up once, not again in this session. If they want to leave it, run `oncebitten proposals snooze <id>` and never mention that rule again. Ids: <id>, <id>"}}
```

When a rule, a source or an example id was skipped, or no rule can run, the hook adds one line under `systemMessage`, which Claude Code and Codex show to the user:

```json
{"systemMessage": "oncebitten 0.8.3: no rule runs in this repository: parsing <path>/.oncebitten/config.toml: TOML parse error at line 1, column 7. Run `oncebitten doctor`."}
```

Findings do not count. With no waiting proposal and every rule loaded, the hook prints nothing; it never creates the store. The host sends `SessionStart` on startup, resume, clear and compaction, but the notice names each proposal once per session, and never after `oncebitten proposals snooze <id>`. It works on claude and codex. See [proposals.md](proposals.md#session-start-notice).

## Hosts

| Host | Hook | Deny a tool call | Inform before a tool call | Inform on a prompt | Inform at stop (`at = "stop"`) | Session-start notice | Verified |
|---|---|---|---|---|---|---|---|
| claude | `PreToolUse`, `UserPromptSubmit`, `Stop`, `SessionStart` in `.claude/settings.json` | `hookSpecificOutput.permissionDecision = "deny"` with `permissionDecisionReason` | `hookSpecificOutput.additionalContext` | `hookSpecificOutput.additionalContext` | `{"decision": "block", "reason"}` | `hookSpecificOutput.additionalContext` | deny, by a real `claude -p` run; `scripts/e2e-live.sh` repeats it with the shipped `no-sudo` rule. Stop and session start: from docs. |
| codex | `PreToolUse`, `UserPromptSubmit`, `Stop`, `SessionStart` in `.codex/hooks.json` | as claude | as claude | as claude | as claude; Codex sends the reason as a new user prompt | as claude | deny, by a real `codex exec` run. Stop and session start: from docs. Codex runs a new hook only after you trust it (or with `--dangerously-bypass-hook-trust`). |
| cursor | `preToolUse` in `.cursor/hooks.json` | `{"permission": "deny", "user_message", "agent_message"}` | no | no | no | no | from docs |
| copilot | `preToolUse` in `oncebitten-steer.json` beside the capture file | `{"permissionDecision": "deny", "permissionDecisionReason"}` | no | no | no | no | from docs |
| opencode | `oncebitten-steer.js` plugin beside the capture plugin: `tool.hook("execute.before")`, `session.hook("prompt")` | the plugin throws, which fails the tool call | no | appends the message to the prompt text | no | no | deny, by a real `opencode run` |
| pi | `oncebitten-steer.js` extension beside the capture extension: `tool_call`, `before_agent_start` | `{block: true, reason}` | late: `pi.sendMessage(..., {deliverAs: "steer"})` lands after the turn's tool calls run | `before_agent_start` returns `message` | no | no | script driven by a stub `pi` object; no live run |

Where a cell says no, the host's hooks have no field for it or oncebitten installs no hook on that event. `hooks install` prints a `note:` line for cursor, copilot, opencode and pi naming what does not work. An `inform` rule does nothing on cursor and copilot. An `at = "stop"` rule does nothing on cursor, copilot, opencode and pi.

- Cursor `beforeSubmitPrompt` can only allow or block, and only `sessionStart`, `postToolUse` and `postToolUseFailure` take `additional_context`, so no steer hook is installed for prompts.
- Copilot drops the output of file-based `userPromptSubmitted` hooks, and its file-based `preToolUse` has no `additionalContext` (only the SDK's `onPreToolUse` has it). A copilot hook that exits non-zero denies the call; `oncebitten steer` always exits 0.
- The opencode and pi scripts run `oncebitten steer` with a 10 s timeout and ignore every error. The binary's output for these hosts is `{"deny": "...", "context": "..."}`, which only the scripts read.

Sources:

- Claude Code: <https://code.claude.com/docs/en/hooks> ("JSON output": `systemMessage` is shown to the user; "Stop decision control": `decision: "block"` with `reason`; "Stop input": `stop_hook_active`; "SessionStart decision control": `additionalContext`; "PreToolUse decision control": `permissionDecision` `allow`, `deny`, `ask`, `defer`)
- Codex: <https://learn.chatgpt.com/docs/hooks> (`systemMessage` is surfaced as a warning in the UI; "Stop": `stop_hook_active`, `decision: "block"` with `reason`, JSON only on stdout; "SessionStart": `hookSpecificOutput.additionalContext`; "PreToolUse": `permissionDecision: "ask"` is parsed but not supported)
- Cursor: <https://cursor.com/docs/agent/hooks>
- Copilot: <https://docs.github.com/en/copilot/reference/hooks-reference> ("`preToolUse` decision control": `permissionDecision` `allow`, `deny`, `ask`; cloud agent and autopilot treat `ask` as `deny`)
- opencode v2.2.5: the plugin adapter in the opencode binary (`ctx.tool.hook`, `ctx.session.hook`); the v1 `tool.execute.before` docs on opencode.ai do not apply.
- pi 0.73.1: `docs/extensions.md` and `dist/core/extensions/types.d.ts` in the `@mariozechner/pi-coding-agent` package.
