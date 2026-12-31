# Live rule checks

oncebitten checks a file as soon as an agent writes it, so the agent sees a rule violation in the same turn, before `gate pre-push` or CI would. Two front ends share one per-file scan (`src/live.rs`):

- the **post-edit hook**, `oncebitten post-edit --host <host>`, which `hooks install` and the Claude Code and Codex plugins install. It is on by default.
- the **language server**, `oncebitten lsp`, opt-in. See [Enable the language server](#enable-the-language-server).

## What runs

Both run the rules `oncebitten check` runs (active, `mode = "block"` or `"warn"`, no `[needs]`) on one file, and drop the findings `gate pre-push` lets through.

| Rule kind | Runs live | Input |
|---|---|---|
| `ast-grep` | yes | the language server: the text the client sent, so unsaved edits count; the hook: the file on disk |
| `native` with `{files}` in `command` | yes, when the file exists on disk | the file on disk; `{files}` is that one path, filtered by the rule's `files` globs |
| `native` without `{files}` | no | it checks the whole project, too slow per edit |
| `diff` | yes, on a file that matches `when_changed` | the working tree against the merge-base of `HEAD` with `origin/HEAD`, else with `@{upstream}`; skipped when neither resolves |
| `judge` | no | it calls a model; `gate pr` runs it |
| `steer` | no | it acts in the agent hook, not on files |
| any rule with `[needs]` | no | `check` and `gate pre-push` skip it too |

Findings in `.oncebitten/baseline.json` and `.oncebitten/baseline.local.json` and findings a live exception in `.oncebitten/exceptions.toml` covers are dropped, by the same code the gate uses. More identical matches in a file than [the baseline allows](gate.md#more-matches-than-the-baseline-allows) are reported. A file outside a git repository, a file git ignores and a file under `.oncebitten/rules/` or `.oncebitten/rules.local/` get no diagnostics.

From 0.16.0, a finding that an [`oncebitten-ignore` comment](lifecycle.md#ignore-a-rule-at-one-place) covers is dropped too. In its place comes a warning with the rule, the line and the reason: the hook gives it as added context, which does not block, and the language server shows it on the comment.

Both read the rules, baseline and exceptions again for every file, so an edited rule or a new baseline entry applies on the next change.

## Post-edit hook

```sh
oncebitten post-edit --host <claude|codex|copilot|pi>
```

It reads the host's post-tool hook payload from stdin. For a successful `Edit`, `Write`, `MultiEdit`, `apply_patch` or `patch` call it scans each file the call wrote, and prints the findings in the host's output form. From 0.12.0 it does the same for the files a [shell command](#shell-commands) changed. It prints nothing for any other tool, for a file no rule covers, or when every rule passes. It always exits 0, and a failure goes to stderr.

The rules share a 2 s budget per hook call. They run cheapest first: ast-grep, then diff, then native. A rule that has started runs to the end; once the budget is spent, the rest are not started, and the output names them by rule id and path under "not checked within the 2 s budget". `oncebitten check` and the gate still run them. A rule that could not run, such as a missing linter, is named with its reason.

Each finding is one line, `<path>:<line>: <rule id>: <message>`, followed by the ast-grep rule's `note` and the rule's `description`, indented.

| Host | Event `hooks install` writes | Output | Source |
|---|---|---|---|
| Claude Code | `PostToolUse`, matcher `Edit\|Write\|MultiEdit\|Bash\|PowerShell`, and `PostToolUseFailure`, matcher `Bash\|PowerShell`, in `.claude/settings.json` | With a finding, `{"decision": "block", "reason": "<report>"}`: Claude Code adds the reason next to the tool result as feedback. With only skipped or failed rules, or after a command that failed, `hookSpecificOutput.additionalContext` | [PostToolUse decision control](https://code.claude.com/docs/en/hooks#posttooluse-decision-control) |
| Codex | `PostToolUse`, matcher `apply_patch\|Edit\|Write\|Bash`, in `.codex/hooks.json` | `hookSpecificOutput.additionalContext`, added as developer context. Codex's `decision: "block"` would replace the patch result, so oncebitten does not use it | [Codex hooks, PostToolUse](https://learn.chatgpt.com/docs/hooks) |
| Copilot CLI | `postToolUse` in `.copilot/hooks/oncebitten-post-edit.json` (user) or `.github/hooks/oncebitten-post-edit.json` (project) | `{"additionalContext": "<report>"}`, appended to the tool result the model reads | [Hooks reference, postToolUse output](https://docs.github.com/en/copilot/reference/hooks-reference) |
| pi | `tool_result` in the extension `oncebitten-post-edit.js` beside the capture extension | The extension appends the report to the tool result's `content` | [pi extensions, tool_result](https://github.com/badlogic/pi-mono/blob/main/packages/coding-agent/docs/extensions.md#tool_result) |
| Cursor | none | Not verified: `cursor.com/docs/agent/hooks` redirects to a page oncebitten could not confirm as Cursor's documentation. `hooks install --host cursor` prints a note | |
| opencode | none | opencode's plugin docs list `tool.execute.after` without saying which output the model sees. Use the language server under opencode's `lsp` key instead (below). `hooks install --host opencode` prints a note | [opencode plugins](https://opencode.ai/docs/plugins/) |

The Claude Code and Codex plugins in `packaging/` ship the same hook. The Copilot plugin does not: its hooks file uses the `PostToolUse` form, whose output shape is not verified. The pi package (`package.json`) ships only capture.

## Shell commands

From 0.12.0, on Claude Code, Codex, Copilot CLI and pi, the post-edit hook also checks the files a shell command changed: `cat >>`, `sed -i`, `tee`, a script, a formatter, also when the same command commits them or fails. It does not read the command. The steer hook notes the time before the command runs. Afterwards the post-edit hook asks git which files are changed, untracked, or in a commit made since then, and scans those that were written since then.

- **Told once.** A hit the agent already heard of in this session, from an edit or a command, is not told again after a later command. It is told again when it was fixed and comes back. An edit tool still reports every hit in the file it wrote.
- **Old hits.** The baseline and the exceptions apply as after an edit.
- **Work git brings.** Files from a checkout, merge, pull, rebase, cherry-pick or stash are not the agent's work: git commits them under another name in the reflog, or already held their content. They are not reported.
- **At most** 100 files are scanned and 20 hits told per command; the answer says how many are left out.
- **A command that changed nothing** costs one `git status`. In a repository without a code rule, it does not start git.

It does not see:

- files outside the repository the command started or ended in
- files that git ignores
- what the command committed, in a repository without a reflog file (`core.logAllRefUpdates=false`, or the `reftable` format)
- what a background command writes after the call returned
- a bad line whose file has exactly the content of an older git object, such as a copy of a committed file, or a file put back to an earlier commit
- an uncommitted bad line, when the same command also left a merge, cherry-pick or rebase stopped halfway

The push check still judges all of these that you commit.

`oncebitten setup` or `oncebitten hooks install --host <host> --scope <scope>` brings an older install up to date; `oncebitten doctor` names one that needs it. The Claude Code and Codex plugins bring the hook with their update. Codex asks you to trust a changed hook again, and skips it until you do.

Cursor and opencode get no findings after a shell command, as they get none after an edit (see the table above). Real payloads of Claude Code and Codex are in `tests/fixtures/`. The hook ran in a real Claude Code session; on Codex it is tested with those payloads only; on Copilot CLI and pi it is built from their docs and not tested live.

## Language server

The server publishes the findings for each opened, changed or saved file as diagnostics. Edits are debounced: the rules run 200 ms after the last notification for a file. It has no time budget. Editor features such as completion, hover and code actions are out of scope.

## Diagnostics

| Field | Value |
|---|---|
| `severity` | `1` (error): every finding fails the gate. A rule that could not run, such as a missing linter, gets one warning (`2`) on the first line |
| `code` | the qualified rule id, such as `py-utcnow` or `team/py-utcnow` |
| `source` | `oncebitten` |
| `message` | the finding's message, then the ast-grep rule's `note` and the rule's `description`, each on its own line and each once |
| `range` | ast-grep: the matched node, in UTF-16 columns. Native: each output line that starts with `<path>:<line>[:<column>]` becomes one diagnostic at that line; other output becomes one diagnostic on the first line. Diff: the first line |
| `codeDescription.href` | a `file://` URI of the rule directory |
| `data.rule_dir` | the rule directory's path |

For the same changed file, the ast-grep findings equal what `oncebitten check` prints: `tests/it/lsp.rs` asserts it.

## Enable the language server

### Claude Code

Claude Code gives each file extension one language server: when two enabled plugins claim an extension, the first registered handles it and the other is not used for it ([LSP servers](https://code.claude.com/docs/en/plugins/components#lsp-servers)). An oncebitten server for `.py` would push out `pyright-lsp`, and for `.rs` `rust-analyzer-lsp`, taking away the agent's code intelligence. So the oncebitten plugin registers no server, and the post-edit hook brings the findings instead.

To run the server anyway, on a machine without a code intelligence plugin for those extensions, put it in a plugin of your own:

```sh
mkdir -p ~/.claude/oncebitten-lsp/.claude-plugin
echo '{"name": "oncebitten-lsp"}' > ~/.claude/oncebitten-lsp/.claude-plugin/plugin.json
cat > ~/.claude/oncebitten-lsp/.lsp.json <<'JSON'
{
  "oncebitten": {
    "command": "oncebitten",
    "args": ["lsp"],
    "extensionToLanguage": {
      ".py": "python", ".pyi": "python", ".rs": "rust",
      ".js": "javascript", ".mjs": "javascript", ".cjs": "javascript", ".jsx": "javascriptreact",
      ".ts": "typescript", ".mts": "typescript", ".cts": "typescript", ".tsx": "typescriptreact"
    }
  }
}
JSON
claude --plugin-dir ~/.claude/oncebitten-lsp
```

`.lsp.json` follows [`lspServers`](https://code.claude.com/docs/en/plugins/manifest-reference#lspservers); `--plugin-dir` loads a plugin from its folder ([Develop without a marketplace](https://code.claude.com/docs/en/plugins/create#develop-without-a-marketplace)). Keep only the extensions no other server claims. Claude Code sends the diagnostics into the conversation after each edit or write ([Code intelligence](https://code.claude.com/docs/en/plugins/code-intelligence#see-what-claude-gains)). The `/plugin` Errors tab names a server left out of an extension.

### opencode

opencode takes custom servers under the `lsp` key of `opencode.json`, with `command` and `extensions`, uses their diagnostics as agent feedback and runs several servers per extension, so oncebitten runs beside the language's own server ([opencode LSP docs](https://opencode.ai/docs/lsp/)). Not tested with oncebitten.

```json
{
  "lsp": {
    "oncebitten": {
      "command": ["oncebitten", "lsp"],
      "extensions": [".py", ".rs", ".js", ".ts", ".tsx"]
    }
  }
}
```

### Other hosts

No language server setting was found in OpenAI's Codex configuration docs. Cursor is not verified.
