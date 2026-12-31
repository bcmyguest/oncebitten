# Signal capture

`oncebitten capture --host <host>` reads one hook payload from stdin, derives signals with no model call and no network, and records them in SQLite.

- Database: `<data dir>/oncebitten/events.db`. The data dir is `$XDG_DATA_HOME` when absolute, else `~/.local/share` on Unix, else `%LOCALAPPDATA%` on Windows, falling back to `<home>\AppData\Local`.
- Exits 0 on every path, prints nothing to stdout, writes one line to stderr on error.
- `ONCEBITTEN_TRIAGE=1` makes it exit 0 without reading stdin or writing.
- An event that brings a cluster to its threshold starts `oncebitten triage <id> --queue` detached, when [background learning](install.md#background-learning) is on. Recording itself calls no model. Capture does not wait for it, and a failure to start it is one stderr line, not a failed hook. See [proposals.md](proposals.md#background-triage).
- 100 captures finish in under 5 s (test `one_hundred_captures_finish_in_under_five_seconds`).
- A hook payload with a `tool_use_id` is one event: a redelivery of the same id stores nothing. Without one, the event is deduplicated on its whole content, and a prompt is also deduplicated against the same prompt in the same session within 2000 ms. See [evidence.md](evidence.md#provenance-and-dedupe).
- From 0.15.0, `oncebitten learn --history` runs past Claude Code sessions through the same code, after you say yes. See [install.md](install.md#learn-from-past-sessions).

## Signals

| Kind | Fires when |
| --- | --- |
| `tool-failure` | A tool run reports failure (`PostToolUseFailure`). |
| `repeat-failure` | A second failure with the same tool and normalized command in one session. Normalization collapses whitespace and replaces digits, paths and hex with `<n>`, `<path>` and `<hex>`. |
| `test-fail-then-pass` | A test runner (`cargo test`, `pytest`, `npm test`, `vitest`, `jest`, `go test`, or a `[capture] test_commands` entry) passes after the session's previous test run failed. |
| `user-correction` | A prompt contains a phrase from the correction lexicon and [answers the agent](#correction-or-task). Its detail lists the matched phrases, comma-separated and lowercased. |
| `revert` | A shell-tool `git revert` (Bash, Shell, shell, bash), or `git checkout --` / `git restore` of a file the session edited. Edited and command paths match when one is a path-component suffix of the other. |

`user-correction` counts only words the user typed. Capture ignores:

- text inside harness blocks such as `<system-reminder>`, `<agent-message>`, `<cross-session-message>` and `<pasted_content>`, inside fenced code blocks, and on `>` quoted lines;
- a prompt that opens with a relay tag (`<cross-session-message>`, `<agent-message>`, `<task-notification>`), even when its close tag was cut off;
- a prompt that opens with a marker from `capture.relayed_prompt_markers` (default `[ai-collab]` and `[temmo]`, the frames temmo, formerly ai-collab, wraps peer messages in). Add the opening text of any other tool that sends prompts into your sessions; the list replaces the default, for example `relayed_prompt_markers = ["[ai-collab]", "[my-bot]"]`. A marker at the start of a later line ends the prompt there: the lines above it are the user's. oncebitten drops such a frame whole, unless `capture.person_markers` names how the relay marks a person's own message (default: none). With `person_markers = ["[from-human]"]`, this frame counts as the prompt `no, use uv`:

  ```text
  [my-bot] 1 new message
  - [from-human] id=7 body="no, use uv"
  ```

  The marker counts only on the lines directly after the frame's opening lines, which all start with the relay marker, and the message must be a JSON string after ` body=`. A marked line further down is ignored, because an agent may have written it. oncebitten cannot check who wrote the frame, so list only a marker that the relay itself writes;
- the prompt that opens a session, unless it contains `from now on`, `going forward` or `the rule is` (`STATED_RULE_PHRASES` in `src/signal.rs`). An opening prompt sets a task, and a task that says `do not push` corrects nothing;
- every prompt when the host process runs with `ONCEBITTEN_PROMPT_SOURCE=agent`, and the session's first prompt, stated rule or not, with `ONCEBITTEN_PROMPT_SOURCE=agent-brief`. A launcher that starts an agent with a task brief sets it.

Such a prompt is still recorded, as a digest.

### Hosts and signals

Tool names match without regard to case, so `Bash`, `Shell`, `shell` and `bash` all run commands, and `Edit`, `Write`, `MultiEdit`, `edit` and `write` all edit files. `revert` and `test-fail-then-pass` fire the same way on claude, cursor, copilot and pi. codex and opencode report no tool outcomes (`Host::capabilities` in `src/host.rs`), so capture records only their prompts and they produce only `user-correction`. `oncebitten doctor` prints this per installed host, derived from the same capabilities.

### Test commands

`[capture] test_commands` adds command prefixes to the built-in runners. A command counts as a test run when it contains an entry, matched without regard to case and only at word boundaries, like the built-ins. Blank entries fail the load.

```toml
[capture]
test_commands = ["make check", "just test"]
```

### Correction or task

`do not commit` can answer a commit the agent just made, or be part of the next task. `src/reaction.rs` tells them apart without a model call:

1. A phrase that only reacts, such as `no,`, `you forgot`, `revert that` or `from now on`, counts on its own. So does each phrase of your own that is not in `TASK_PHRASES`.
2. A phrase that tasks use as well (`TASK_PHRASES`: `don't`, `never`, `always`, `instead`, `again`, `make sure`, `wrong`, `doesn't work` and their kind) counts when the prompt opens with it: `don't use npm here`, `stop`, `use tabs instead`.
3. It counts when the prompt sets no work: no order such as `add` or `fix`, no question, no `must` or `should`, and no praise that closes the last piece of work.
4. In a prompt that sets work it counts when its sentence, or the one before, points back (`you added a sleep`, `that is wrong`, `fails again`, `next time`, `your last change`, `we never ...`), or when it refuses something the agent's last turn with a tool call ran or edited: `do not touch lexer.rs` after an edit of `lexer.rs`.

So `Now add a lint target. Do not push.` is a task. An opening refusal counts even when no tool call was recorded, because a call you refused never reaches oncebitten; a plain requirement that opens a prompt, `Never show the banner to paid users`, therefore counts too. The words are English: a task in another language that holds an English phrase counts.

`tests/fixtures/corrections/` holds labelled prompts, half corrections and half tasks. On the 100 in `heldout.json`, written without sight of the rule and used only to measure it:

| | found | false alarms | missed | precision | recall |
| --- | --- | --- | --- | --- | --- |
| phrases alone | 50 | 39 | 0 | 0.56 | 1.00 |
| with this rule | 49 | 8 | 1 | 0.86 | 0.98 |

The rule leans towards keeping corrections. The false alarms left are mostly bug reports and requirements (`never show whether the email exists`); the misses are corrections put as a polite question (`Could you please not use unwrap here?`).

### Correction lexicon

- Default list: `DEFAULT_CORRECTION_LEXICON` in `src/signal.rs`. It holds corrections (`no,`, `that's wrong`), frustration (`again`, `you keep`) and stated rules (`from now on`, `make sure`).
- `[capture] correction_phrases` replaces the default list. `[capture] extra_correction_phrases` adds to the list in effect. Both take a TOML array. Set either in the user or project config file (see `docs/configuration.md`).
- Matching ignores case and treats `’` as `'`. A phrase matches only where it is not inside a longer word: `no,` does not match in `know,`.
- A phrase matches once per prompt, however often it occurs. The list is searched in order, so the detail order follows the list.

## Privacy

- A prompt that raises a `user-correction` signal is stored as text, cut to 2000 characters, in `events.summary`. Triage needs the text to draft a rule from what the user said. Any other prompt is stored as `sha256:<hex>` of its text, never the text. The `user-correction` detail holds only the matched phrases.
- Schema 2 (`PRAGMA user_version = 2`) migrated schema 1 databases; schema 3 adds the `rejections` table (see [evidence.md](evidence.md)); schema 4 (`PRAGMA user_version = 4`) adds `events.git_head`. Opening a schema 0 to 3 database migrates it. On first open, each stored schema 1 prompt becomes its digest, corrections included, and each `user-correction` detail is rebuilt from the default lexicon. A phrase that appears only in a custom list is not recovered from old rows.
- The migration overwrites the old rows, then runs `VACUUM` and a `wal_checkpoint(TRUNCATE)`, so no old prompt text stays in freed pages or the WAL. It sets the schema version only after both succeed; if one fails, the next open retries and skips rows already digested.
- On Linux and macOS the store file has mode 600: only your account reads it. Opening an older store that other accounts could read tightens it, with its `-wal` and `-shm` files. On a filesystem without modes capture goes on, and `oncebitten doctor` warns. On Windows the access list of your user profile guards the file.
- Tool summaries (the Bash command or the file path, cut to 8000 characters; 2000 before 0.14.0) are stored, because `repeat-failure`, `test-fail-then-pass` and `revert` need the command. A command can contain text the user typed. It can also hold source code: a file that the agent writes through a heredoc (`cat > app.py <<EOF`) is part of the command, so its first 8000 characters are stored with it.
- A call that a `steer` rule refuses never runs, and Claude Code sends `capture` no event for it (the other hosts were not checked). The `steer` hook records it itself, on every host, inside a git repository, in the `refused_calls` table: time, repository, rule, session, and the command or the tool and its files, known secrets removed, cut to 2000 characters. [`oncebitten stats`](stats.md#refused-calls) shows it. It is deleted after `evidence.ttl_days`, as events are, and by `setup --remove --purge`. The hook creates no store, and records nothing when the store stays locked for 200 ms.
- Before text is saved, `src/redact.rs` replaces known secret formats with `[redacted]`, in commands, stored prompts, review comments and signal details:
  - tokens of GitHub, GitLab, AWS (access key ids), Google, Slack, OpenAI, Anthropic, Stripe, Hugging Face, npm, PyPI and crates.io, JSON Web Tokens, and private key blocks;
  - the value given to a name that ends in `token`, `secret`, `password`, `passwd`, `passphrase`, `api_key`, `access_key`, `private_key` or `secret_key`, as `NAME=value`, `--name value` or `"name": "value"`;
  - `Authorization` and `Cookie` header values, `Bearer` tokens, `user:password@` in a URL and `curl -u user:password`;
  - a password given as a command flag: `-p<password>` of `mysql`, `mysqldump`, `mariadb` and their sister programs, `-p` of `sshpass`, `mongosh` and `docker login`, `-a` of `redis-cli`, `--pass` and `--pwd` of any program, and `MYSQL_PWD=`. `-p` of any other program, such as `mkdir`, `ssh` or `docker run`, stays. One exception: a lone port after the name `mongo` or `mysql`, as in `docker run --name mongo -p 27017` or `docker run --name mysql -p3306`, looks like a password and goes.
- The end of a failed tool call's error output is stored in `events.error_output`: its last 20 lines, at most 2048 bytes, secrets removed before the cut. Output can hold file contents and names. It goes to the triage host ([triage.md](triage.md#failed-calls)) and leaves the store with its event. `capture.error_output = false` stores and sends none; output already stored then stays on this machine until its event expires. Output of successful calls is never stored.
- With a correction, the agent's last message before it is stored in `events.agent_message` ([Agent messages](#agent-messages)): at most 2000 bytes, start and end kept, secrets removed before the cut. It can quote your code or files. It goes to the triage host with the correction ([triage.md](triage.md#agent-messages)) and leaves the store with its event. No setting turns it off alone.
- Text is cleaned again when it leaves the machine, whatever the store holds:
  - `proposals deliver` removes the same formats from commit messages and pull request text, and refuses a rule file that may hold one ([proposals.md](proposals.md#delivery)).
  - A prompt to a model has the same formats removed from evidence, agent messages, error output, rejection reasons, review comments, commit subjects and pull request descriptions. In code, diffs, guidance files and rubrics only the tokens and private key blocks of the first list item are removed, because `token = next()` is code a model must read: `password = "hunter2"` in a diff is sent. That holds for `triage`, `suggest`, `review-agent --draft` and judge rules on both backends.
  - A model that opens files itself, as in `suggest`, reads them as they are.
- Redaction is best effort. It finds known formats and nothing else, so it lowers the risk of a leak and does not rule one out.
- Not removed: a secret in no listed format, such as a bare password in `echo` or the short password flag of a program not listed above; a value that starts with `$` or `<`, taken as a reference such as `$TOKEN`; or personal data such as names, addresses and host names.
- Older rows are not rewritten and not wiped. A command saved before this version keeps any secret it holds until its event expires: 30 days by default (`evidence.ttl_days`), or, when a waiting proposal names the event, once you decide that proposal. A decision made before this version keeps the command it was about, without an expiry; a decision made now removes secrets from it first. What a model wrote about a proposal is stored as it came back, and may quote such a command. SQLite may keep the bytes of a deleted row in the file until it reuses the space. Doctor warns when others can read the file.

## Hosts

`capture` tolerates these field names: session `session_id`, `sessionId`, `sessionID`, `conversation_id`; event `hook_event_name`, `hookEventName`; prompt a string or `{text}`; working directory `cwd`, `directory` or the first of `workspace_roots`. A host that lacks a field gives `None`, never a guess: an event without a prompt text or tool name is an error, and a host that reports no tool outcome records no tool events.

| Host | Status | Fixtures (`tests/fixtures/`) | Records |
| --- | --- | --- | --- |
| claude | verified from real payloads | none committed; field names match the binary | prompts, tool ok, tool failure |
| codex | verified from real payloads (`codex exec`) | `codex/UserPromptSubmit.json`, `codex/PreToolUse.json`, `codex/PostToolUse.json` | prompts only: `PostToolUse` carries `tool_response` as text with no error flag or exit code |
| cursor | `sessionStart` verified from a real `cursor-agent` run; prompt and tool events from docs only (the probe model never reached them) | `cursor/sessionStart.json` | prompts, tool ok, tool failure |
| copilot | `sessionStart` and `userPromptSubmitted` verified from a real `copilot` run; tool events from docs only | `copilot/sessionStart.json`, `copilot/userPromptSubmitted.json` | prompts, tool ok, tool failure. Native payloads carry no event name, so `toolName`/`toolResult` fields tell the events apart. |
| opencode | `session.hook("prompt")` verified from a real `opencode run`; tool hook payload not captured | `opencode/prompt.json` | prompts only. Accepted as a triage host without a hooks-off proof (user decision); see [triage.md](triage.md). |
| pi | `before_agent_start` (prompt) and `tool_result` (tool ok, tool failure) verified from a real `pi -p` run against a local mock provider (pi 0.73.1, `@mariozechner/pi-coding-agent`); the user-scope path is verified from pi's source only | `pi/before_agent_start.json`, `pi/tool_result.json` | prompts, tool ok, tool failure |

Error output of a failed call comes from Claude's and Copilot's `error`, Cursor's `error_message`, or Copilot's `toolResult.textResultForLlm`. The Claude and Copilot names are from their documentation. Cursor's was not checked against its documentation or a real session; if it is wrong, a Cursor failure is stored without output. Pi's extension forwards no output, so pi failures are stored without it, as are failures from codex and opencode, which report no outcome.

Codex, cursor, copilot and pi fixtures hold real payloads with personal paths and the account email replaced. Codex and cursor payloads add no repo field beyond `cwd` / `workspace_roots`. Pi's session id is a random UUID and is kept. The pi fixtures are the payloads `packaging/pi/oncebitten.js` forwarded during the real run; the raw pi events were not recorded.

## Agent messages

When a prompt raises `user-correction`, `capture` also keeps the last text the agent showed before it. It reads the transcript that the payload names in `transcript_path`, at most its last 1 MiB, and takes the last line with text of the agent. Thinking, tool calls, subagents and messages Claude Code wrote itself, such as an API error, are passed over. The text raises no signal and counts as no correction. Without a transcript, or when it cannot be read, the correction is stored without a message.

| Host | Transcript in the prompt payload |
| --- | --- |
| claude | yes; real payload and file, 2.1.353 |
| codex | yes, or `null`; real payload and file, 0.171.0 |
| cursor | yes, or `null` when transcripts are off; from its [documentation](https://cursor.com/docs/agent/hooks), and the format from real files. No real prompt payload was seen |
| copilot, opencode, pi | none, so no message is stored |

Codex says its transcript format [may change](https://learn.chatgpt.com/docs/hooks); after a change the message is missing until oncebitten follows. Claude Code writes the file [in the background](https://code.claude.com/docs/en/hooks), so the file may lag and the message may be an earlier one of the agent.

## Install

```sh
oncebitten hooks install --host <claude|codex|cursor|copilot|opencode|pi|all> --scope <user|project>
oncebitten hooks uninstall --host <host> --scope <user|project>
```

| Host | File (`<home>` / `.`) | Layout |
| --- | --- | --- |
| claude | `.claude/settings.json` | `UserPromptSubmit`, `PostToolUse`, `PostToolUseFailure` merged into `hooks` |
| codex | `.codex/hooks.json` | `UserPromptSubmit` merged into `hooks`. Codex may require trusting the hook on first run. |
| cursor | `.cursor/hooks.json` | `beforeSubmitPrompt`, `postToolUse`, `postToolUseFailure`, flat `{command}` entries, `version` 1 |
| copilot | user `.copilot/hooks/oncebitten.json`, project `.github/hooks/oncebitten.json` | file owned by oncebitten: `userPromptSubmitted`, `postToolUse` with `bash` and `powershell` commands |
| opencode | user `.config/opencode/plugins/oncebitten.js`, project `.opencode/plugins/oncebitten.js` | JS plugin owned by oncebitten |
| pi | user `.pi/agent/extensions/oncebitten.js`, project `.pi/extensions/oncebitten.js` | JS extension owned by oncebitten. Project scope is relative to the directory pi starts in, not the git root, and was verified by a real run. User scope is `~/.pi/agent` by pi's source. When `$PI_CODING_AGENT_DIR` is non-empty, `hooks install` and `hooks uninstall` use `$PI_CODING_AGENT_DIR/extensions/oncebitten.js` instead, expanding a leading `~` as pi does; a relative value is an error. |

- `--host all` acts on every host found on this machine (binary on `PATH` or user directory). `oncebitten setup` runs the same install for every host found, minus the hooks its plugin runs ([install.md](install.md#setup)).
- `<home>` is `HOME`, or on Windows `USERPROFILE`, then `HOMEDRIVE`+`HOMEPATH`.
- User-scope commands call this executable by absolute, canonicalized path (`std::env::current_exe`), never through `PATH`. Project-scope installs (`.claude/settings.json` and the other project files) write the bare command `oncebitten ...`, resolved from `PATH`, so the committed file works on every machine;. The absolute path is single-quoted on Unix, double-quoted on Windows (cmd), `& '...'` in the copilot `powershell` field. No `${VAR:-default}` syntax. Running install again adds nothing; after the binary moves, it rewrites the path in place.
- Shared files (claude, codex, cursor) keep other keys and hooks; uninstall removes only oncebitten's entries. Owned files (copilot, opencode, pi) are written whole and deleted on uninstall. Both refuse a file they did not write.
- `hooks install` also writes the steer hook (`oncebitten steer --host <host>`) for the same host and scope, and `hooks uninstall` removes it; see [steer.md](steer.md) for its events, files and what each host cannot do.
- On claude, codex, copilot and pi, `hooks install` also writes the post-edit hook (`oncebitten post-edit --host <host>`), which runs the per-file rules after each edit and each shell command and returns the findings to the agent; `hooks uninstall` removes it. Cursor and opencode get a `note:` line instead. See [lsp.md](lsp.md#post-edit-hook) for its events, files and output.
- The opencode and pi scripts spawn the command with a shell, forward the event JSON on stdin, ignore every error and skip when `ONCEBITTEN_TRIAGE=1`.

## Plugin packaging

`packaging/<host>/` holds plugin manifests and hook files for claude, codex, cursor and copilot, plus the opencode and pi scripts that `hooks install` writes. The plugin hooks run `"${<ROOT>}/bin/oncebitten" capture --host <host>`, with `<ROOT>` the host's plugin-root variable (`CLAUDE_PLUGIN_ROOT`, `PLUGIN_ROOT` for codex and copilot, `CURSOR_PLUGIN_ROOT`). The claude and codex plugins also run `steer --host <host>` (see [steer.md](steer.md)) and, on `PostToolUse` for file-writing and shell tools, `post-edit --host <host>` (see [lsp.md](lsp.md#post-edit-hook)). For every plugin, `bin/oncebitten` is a POSIX `sh` launcher that runs the release binary matching the plugin's version, installing it with the bundled `scripts/install.sh` when missing (see [install.md](install.md)). The plugin's `SessionStart` hook runs it once with `--version` (120 s timeout) so the download happens before any capture. A `capture` call that finds no binary drains stdin, starts the download in the background and exits 0, so that event is dropped rather than delaying the agent. On Windows the launcher needs Git Bash. The codex, cursor and copilot plugins are not tested against a live host install.
