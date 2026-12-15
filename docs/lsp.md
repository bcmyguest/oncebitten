# Language server

```sh
oncebitten lsp
```

`oncebitten lsp` is a language server on stdin and stdout. When a client opens, changes or saves a file, it runs the project's rules on that file and publishes each violation as a diagnostic. An agent host that feeds diagnostics back to the model shows the agent a rule violation right after the edit that caused it, before `gate pre-push` or CI would. Editor features such as completion, hover and code actions are out of scope.

## What runs

The server runs the rules `oncebitten check` runs (active, `mode = "block"`, no `[needs]`), on the one file the client reports, and drops the findings `gate pre-push` lets through.

| Rule kind | Runs live | Input |
|---|---|---|
| `ast-grep` | yes | the text the client sent, so unsaved edits count |
| `native` with `{files}` in `command` | yes, when the file exists on disk | the file on disk; `{files}` is that one path, filtered by the rule's `files` globs |
| `native` without `{files}` | no | it checks the whole project, too slow per edit |
| `diff` | yes, on a file that matches `when_changed` | the working tree against the merge-base of `HEAD` with `origin/HEAD`, else with `@{upstream}`; skipped when neither resolves |
| `judge` | no | it calls a model; `gate pr` runs it |
| `steer` | no | it acts in the agent hook, not on files |
| any rule with `[needs]` | no | `check` and `gate pre-push` skip it too |

Findings in `.oncebitten/baseline.json` and `.oncebitten/baseline.local.json` and findings a live exception in `.oncebitten/exceptions.toml` covers are dropped, by the same code the gate uses. A file outside a git repository, a file git ignores and a file under `.oncebitten/rules/` or `.oncebitten/rules.local/` get no diagnostics.

The server reads the rules, baseline and exceptions again for every file, so an edited rule or a new baseline entry applies on the next change. Edits are debounced: the rules run 200 ms after the last notification for a file.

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

For the same changed file, the ast-grep findings equal what `oncebitten check` prints: `tests/lsp.rs` asserts it.

## Claude Code

The oncebitten Claude Code plugin declares the server in `packaging/claude/.lsp.json`, in the format [`lspServers`](https://code.claude.com/docs/en/plugins/manifest-reference#lspservers) describes. It starts `sh ${CLAUDE_PLUGIN_ROOT}/bin/oncebitten lsp` for `.py`, `.pyi`, `.rs`, `.js`, `.mjs`, `.cjs`, `.jsx`, `.ts`, `.mts`, `.cts` and `.tsx`, the extensions of the languages the ast-grep engine parses. Claude Code sends the diagnostics into the conversation after each edit or write of such a file ([Code intelligence](https://code.claude.com/docs/en/plugins/code-intelligence#see-what-claude-gains)).

Claude Code gives each file extension one server: when two enabled plugins claim an extension, the first registered handles it and the other is not used for it ([LSP servers](https://code.claude.com/docs/en/plugins/components#lsp-servers)). With a code intelligence plugin such as `pyright-lsp` enabled, either it or oncebitten serves `.py` files, not both. The `/plugin` Errors tab names the server left out.

## Other hosts

| Host | Language servers |
|---|---|
| opencode | Custom servers under the `lsp` key of `opencode.json`, with `command` and `extensions`; it uses their diagnostics as agent feedback and allows several servers per extension ([opencode LSP docs](https://opencode.ai/docs/lsp/)). Not tested with oncebitten |
| Codex CLI | No language server setting found in OpenAI's Codex configuration docs |
| Cursor | Not verified |

An opencode entry would look like this:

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
