# Rules

A rule is a directory. Rules come from four layers: local, project, sources and examples.

## Rule directory

```
<rule-id>/
  rule.toml
  check.yml          # ast-grep only
  fixtures/
    bad.<ext>        # exactly one
    fixed.<ext>      # exactly one; diff rules use bad.diff and fixed.diff, steer rules bad.json and fixed.json
  corpus/            # files that must stay clean; an ast-grep or diff rule needs at least one
  proof.json         # written by a proven replay; not part of the hash
  precision.json     # judge only: written by `judge eval`; not part of the hash
```

A rule you write by hand needs at least one file in `corpus/`, or `oncebitten replay` cannot prove it: `missing input: …/corpus`. For a `diff` rule, a `corpus/clean.diff.txt` with one path that may change alone, such as `README.md`, will do. A steer rule may leave `corpus/` empty; `native` rules do not replay. `oncebitten draft` writes these files for you.

`id` must equal the directory name.

An example file may carry `.txt` behind its own extension, such as `bad.py.txt` or `clean.js.txt`: ESLint, Biome, Ruff, mypy, tsc, Prettier and test runners go by the file name and skip it, so a bad example never fails your own checks. oncebitten reads `bad.py.txt` as `bad.py`. It writes its drafts with that name; both names work, and a folder with the old names needs no change. To rename the files of an old rule, add `.txt` to each and run `oncebitten replay <id>`, because the proof covers the names. oncebitten 0.10.0 and older cannot replay the new names: upgrade CI and every machine before you commit such a rule.

Directories whose names start with `.` are skipped, so a source clone's `.git` is never a rule.

`rule.toml` fields:

| Field | Required | Values |
|---|---|---|
| `id` | yes | lowercase kebab-case, equal to the directory name |
| `description` | yes | text |
| `mode` | yes | `block`, `warn`, `steer`. `block` rules run in `check` and `gate`; `warn` rules run there too and never fail them (see [lifecycle.md](lifecycle.md#warnings)); `steer` rules run only in agent hooks (see [steer.md](steer.md)). |
| `status` | yes | `proposed`, `active`, `retired`; only `active` runs (see [lifecycle.md](lifecycle.md)) |
| `checkout` | no | `main`: the rule runs in the main checkout and not in a linked worktree; default everywhere. A steer rule with a `command` instead judges the directory each command acts on, from any checkout (see [steer.md](steer.md#rules-for-the-main-checkout)). `gate pr` and `--ci` ignore the key. A rule it overrides or shadows stays out of the worktree too |
| `retired_reason` | no | non-empty text; `rules retire` writes it |
| `engine` | yes | `ast-grep`, `native`, `diff`, `judge`, `steer` (`steer` only with `mode = "steer"`, `judge` only with `mode = "block"`) |
| `language` | no | text |
| `overrides` | no | `<source>/<id>`; requires `reason` |
| `reason` | with `overrides` | text |
| `command` | `native` only | non-empty array of strings |
| `fired_exit_codes` | `native` only, optional | array of non-zero integers; default empty |
| `fired_output_contains` | `native` only, with `fired_exit_codes` | non-empty text; a substring the output must contain |
| `files` | `native` only, with `{files}` in `command` | non-empty array of glob strings; default every changed path |
| `when_changed` | `diff` only | non-empty array of glob strings |
| `require_changed` | `diff` only | non-empty array of glob strings |
| `rubric` | `judge` only | non-empty text, one or two sentences: the rule the model checks |
| `files` | `judge` only | non-empty array of glob strings: the changed files the model reads |
| `bad_lines` | `judge` only, optional | 1-based lines of `fixtures/bad.*` that break the rubric; `judge eval` scores line accuracy against them (see [Precision gate](#precision-gate)) |
| `[needs]` | `judge` and `native` | `model` (`judge` only, required there) and `network`; see [Needs](#needs) |
| `[steer]` | `steer` only | `action`, `at` (`prompt` or `stop`, prompt rules only), `message` and a `[steer.trigger]` table; see [steer.md](steer.md) |

Engines:

- `ast-grep`: needs `check.yml`. `files:` and `ignores:` globs match the repo-relative `/`-separated path in `check`, `gate` and `oncebitten-checker`. In replay the checker receives the fixture path, `/corpus/<n>-<name>`, so a scoped rule's `files:` must match its fixtures: add `"/corpus/*"`, which matches no repository path. `severity: off` drops the rule in every path.
- `native`: runs `command` in the repository root. Takes no check file. Exit 0 is clean. An exit code listed in `fired_exit_codes` is a fired finding, and its output (stderr, else stdout) is the message. Any other exit code, a missing binary, or termination by signal is could-not-run. With no `fired_exit_codes`, the rule never fires.
  With `fired_output_contains`, a listed exit code fires only when a line of stdout or stderr contains the text. Without such a line, the run is could-not-run. A matched line that is a JSON object with `message.rendered` (cargo `--message-format=json`) is reported as that rendered text; other matched lines are reported as they are. Rules without the key keep the exit-code-only behaviour.
  A `command` argument that is exactly `{files}` is replaced, in place, by the changed paths that match `files` (every changed path when `files` is absent), one argument per path. Paths are repo-relative with `/` separators, and the command still runs in the repository root. No matching path is clean, and the program does not start. Without `{files}`, the command runs unchanged. `{files}` inside a larger argument (`--x={files}`) or as the program, and `files` without `{files}`, are load errors. `check` and the gate pass the changed paths, without deleted ones; `baseline update` passes every tracked file. When the paths and the rest of the command exceed 6,000 bytes, oncebitten runs the command several times, each with a share of the paths in order, so the command line stays under the Windows `cmd.exe` limit of 8,191 characters that `.cmd` shims hit. If any run is could-not-run, the rule is could-not-run; otherwise it fires when any run fires, with the findings of every run.
  Native tools keep their own baselines (ruff `noqa` and per-file-ignores, import-linter `ignore_imports`, pyrefly's baseline file); oncebitten never baselines a native rule ([gate.md](gate.md#baseline)).

  ```toml
  command = ["ruff", "check", "--select", "C901", "{files}"]
  files = ["**/*.py"]
  ```
- `judge`: takes no check file. A model reads the changed lines of the files matching `files` and reports the lines that break `rubric`. It runs only in `gate pr`; see [Judge](#judge).
- `steer`: takes no check file and needs `mode = "steer"`. Its fixtures are recorded hook events in JSON. `check` and `gate` skip it; the `oncebitten steer` agent hook runs it. See [steer.md](steer.md).
- `diff`: takes no check file. Its fixtures list changed paths, one per line, relative to the repository root with `/` separators. `check` passes the paths from `git diff --name-only <base>` plus untracked files. It fires when a `when_changed` glob matches a changed path and no `require_changed` glob matches any changed path. The finding names the matching paths and the required globs. Globs use `globset` syntax with `literal_separator`: `*` stays within one directory, `**` crosses directories. An invalid glob is could-not-run.

Unknown keys fail the load. Every error names the file.

## Ids and layers

| Layer | Location | Qualified id |
|---|---|---|
| everywhere (from 0.12.0) | `rules/<id>/` in your own config folder, `~/.config/oncebitten`; see [Rules for every directory](#rules-for-every-directory) | `everywhere/<id>` |
| local | `<repo>/.oncebitten/rules.local/<id>/`, gitignored | `local/<id>` |
| project | `<repo>/.oncebitten/rules/<id>/` | `<id>` |
| source | `[[rules.sources]]` clone, `<name>` in config | `<source>/<id>` |
| examples | shipped in the binary (`examples/` in the repository), only those named in `rules.use_examples` | `examples/<id>` |

The first layer stands apart: no other layer replaces it. Precedence of the others: local, then project, then sources in config order, then examples. On a same-id clash the shared rule wins; see [Local rules](#local-rules).

Examples are opt-in. Without `rules.use_examples`, no example is loaded, extracted or shown by `check`, `rules list` or `rules validate`. Each id in `rules.use_examples` must name a shipped example directory, and that rule is then loaded as active. Shipped examples have `status = "proposed"` in their file; listing one overrides that. To change a listed example, copy it into `.oncebitten/rules/` under an id of its own.

```toml
[rules]
use_examples = ["py-no-print", "rust-no-unwrap"]
```

Shipped examples:

| Id | Engine | Fires on |
|---|---|---|
| `py-utcnow` | ast-grep (python) | `datetime.utcnow()` |
| `py-no-print` | ast-grep (python) | `print(...)` |
| `js-moment` | ast-grep (javascript) | importing or requiring `moment` |
| `ts-no-as-any` | ast-grep (typescript) | `x as any` |
| `rust-no-unwrap` | native, `cargo clippy -D clippy::unwrap_used` | `.unwrap()` in a crate (exit 101 with the `clippy::unwrap_used` diagnostic is fired; a crate that does not compile is could-not-run) |
| `py-complexity` | native, `ruff check --select C901 {files}` | a changed Python function with McCabe complexity above `lint.mccabe.max-complexity` (default 10) |
| `py-banned-api` | native, `ruff check --select TID251 {files}` | a changed Python file importing a banned module; the template bans `pickle` |
| `py-acyclic-siblings` | native, `lint-imports --contract acyclic-siblings` | an import cycle between sibling packages under the contract's `ancestors` |
| `arch-diagram` | diff | `src/**/mod.rs` or `src/lib.rs` changed without `docs/architecture/*.svg` or `*.png` |
| `ui-screenshot` | diff | `src/ui/**` changed without `docs/screenshots/*.png` |
| `py-constant-source` | judge (`claude-p`), `bad_lines = [5, 6]` | a Python change adds a numeric constant that does not say where its value came from |

Native rules fire only when the command exits with a code in `fired_exit_codes` and its output contains `fired_output_contains`, if set. `rust-no-unwrap` sets both: it fires on exit 101 with the `"code":"clippy::unwrap_used"` JSON diagnostic. Cargo also exits 101 on a compile error, so that case is could-not-run. The `rust-no-unwrap` fixtures are whole crate roots (`src/main.rs`) for the rule's own tests. `check` runs the rule in the repository root.

### Python presets

The three Python presets wrap ruff and import-linter. oncebitten looks for the tool on `PATH`, then in the project's `.venv/bin` (Windows: `.venv\Scripts`), then in `node_modules/.bin`, as it does for every native rule. It runs none from a directory in which git tracks files, because a commit could then replace the linter. Install it in one of them (`uv tool install ruff`, `uv add --dev import-linter`); a missing tool is could-not-run. The tools keep their own baselines: ruff `noqa` and `per-file-ignores`, import-linter `ignore_imports`.

- `py-complexity` and `py-banned-api` pass `{files}` with `files = ["**/*.py"]`, so they check only the changed Python files. They run with `--no-fix` and `--force-exclude`, so the project's ruff `exclude` still applies to paths passed by name. Exit 1 with the rule code in ruff's concise output is fired; exit 2 (bad config) is could-not-run.
- `py-banned-api` is a template: copy it into `.oncebitten/rules/` and edit the `--config "lint.flake8-tidy-imports.banned-api.'<module>'.msg = '<why>'"` argument, or drop that argument and keep `[tool.ruff.lint.flake8-tidy-imports.banned-api]` in the project's ruff config.
- `py-acyclic-siblings` checks the whole import graph, so it runs without `{files}`. The project defines the contract in `.importlinter`, `setup.cfg` or `pyproject.toml`:

  ```ini
  [importlinter]
  root_package = mypkg

  [importlinter:contract:acyclic-siblings]
  name = No cycles between sibling packages
  type = acyclic_siblings
  ancestors = mypkg
  ```

  `BROKEN` in the output on exit 1 is fired; a missing config or contract also exits 1 without it, which is could-not-run. Its fixtures are `pkg/b/__init__.py` in a package whose `pkg/a` imports `pkg.b`; the rule's tests build that package.

pyrefly's `import-cycle` check is left out until pyrefly 1.6.0 is released (PyPI has 1.6.0.dev2 at most).

A project rule with a bare id equal to a source rule's id is an error unless it sets `overrides`. `overrides` must name an existing id. A project rule with `overrides = "team/x"` replaces `team/x`. Two sources defining the same qualified id is an error.

### Judge

A judge rule asks a model whether the changed lines break a one- or two-sentence `rubric`. Use it only for a rule a deterministic engine cannot express, and tag it with what it needs (see [Needs](#needs)). Each judge rule makes one model call per gate run.

```toml
id = "py-constant-source"
description = "Cite where a new numeric constant's value came from."
mode = "block"
status = "active"
engine = "judge"
rubric = "A new numeric constant that sets behaviour cites where its value came from."
files = ["**/*.py"]

[needs]
model = "claude-p"
```

- Input: for each changed file matching `files`, `git diff --text --no-textconv -M -U3 <merge-base> HEAD -- [<old path>] <path>`, with the old path of a rename so git pairs the two sides. `--text` keeps a `binary` or `-diff` attribute in `.gitattributes` from hiding the lines. The model reads the new-side lines of its hunks, numbered. Lines the change adds are plain; context lines are marked `(context)`. Removed lines are not sent. A file with no hunks, such as an unchanged rename, adds nothing. When no changed file matches, the rule is clean and no model is called.
- Cap: the rendered lines must not exceed 100000 bytes (`MAX_INPUT_BYTES` in `src/engine/judge.rs`). A larger input is could-not-run, and the model is not called.
- Backend `claude-p`: `claude -p --output-format json --json-schema <answer schema>` with `--setting-sources project,local --settings {"disableAllHooks": true}`, `--disable-slash-commands`, `--tools ""` and `--no-session-persistence`, run from an empty temporary directory with `ONCEBITTEN_TRIAGE=1` and the rubric and lines on stdin. It uses the default model and a 300-second timeout. The hooks-off settings are the ones triage uses; triage's hooks-off proof has not been run for this call.
- Answer: `{"findings":[{"path":"...","line":12,"quote":"...","why":"..."}]}`. An empty list is clean. Output that does not parse or does not match that shape is could-not-run.
- Grounding: a finding is kept only when its trimmed `quote` is at least 3 characters long (`MIN_QUOTE_CHARS`; a shorter quote such as `=` matches almost any line) and a substring of the new-side line `line` of `path` in the input the model received. Any other finding is dropped, and the gate prints `warning: judge <id>: dropped <n> ungrounded finding(s)`.
- Outcome: fired with one finding per kept report (path, line, `why` as the message, `quote` as the text), clean when none is kept, or could-not-run with the reason.
- Output: `check` and `gate` print each finding and could-not-run reason with control characters other than newline replaced by U+FFFD and each continuation line prefixed with `  | `, and every `##[` split to `# #[`, so model or tool output cannot drive the terminal or start a GitHub Actions `::` or legacy `##[` workflow command.
- Backend `hs-decide`: [hs-decide-1-flash](https://huggingface.co/hindsight-ai/hs-decide-1-flash), a 0.8B decision model that returns a probability per question and generates no text. oncebitten sends one `POST <judge.decide_url>/v1/systemone` per changed file: the state is the rubric and the file's numbered lines, rendered as for `claude-p`, and each added line whose trimmed text is at least `MIN_QUOTE_CHARS` long gets one yes-or-no (`noul`) question, "does this line break the rule?". A line with probability at least 0.5 (`FIRE_PROBABILITY` in `src/engine/decide.rs`) is a finding that quotes the whole trimmed line, with `why` `hs-decide: <p>% that this line breaks the rule`. A non-2xx answer, a body of another shape, an unknown answer key or a probability outside 0 to 1 is could-not-run. The timeout is 300 seconds. The same grounding applies. Serve it with [Serve hs-decide](#serve-hs-decide).
- Proofs: judge rules are exempt from replay proofs, like native rules. `replay` does not prove them, and `gate pr` does not require a `proof.json`. The [precision gate](#precision-gate) decides whether `gate pr` runs them.
- Baseline: judge findings are never baselined; `baseline update` skips judge rules.

#### Precision gate

`gate pr` runs a judge rule only after its precision gate passes. `oncebitten judge eval <rule dir> [--backend claude-p|hs-decide]` measures it:

- Cases: `fixtures/bad.*` should fire, `fixtures/fixed.*` and every file in `corpus/` should not. Each case is sent as a new file: every line is an added line, under its path relative to the rule directory (for example `fixtures/bad.py`).
- `bad_lines` in `rule.toml` (judge only, optional, 1-based) lists the lines of `fixtures/bad.*` that break the rubric.
- Precision: cases that should fire and fired, over cases that fired. Recall: cases that should fire and fired, over cases that should fire. Line accuracy: findings in `fixtures/bad.*` on a `bad_lines` line, over all findings there. A ratio with a zero denominator is `n/a`; a rule that fires on no case has no precision and fails the gate.
- A case the backend could not answer stops the run with exit 2 and writes nothing.
- `judge eval` prints each case's reported lines and the three scores. With the rule's own `[needs].model` (the default) it writes `precision.json` in the rule directory: `rule`, `backend`, `dir_sha256` (the [proof hash](#proofs) of the directory, which skips `proof.json` and `precision.json`), `scores` and `timestamp`. With another `--backend` it prints the scores and writes nothing. Exit 0 when precision reaches the threshold, 1 when it does not, 2 could not run.
- Threshold: `judge.min_precision_percent` (default 90; see [configuration.md](configuration.md)). `gate pr` reads it from the base branch on every run, so raising it deactivates rules without measuring again.

At `gate pr` a judge rule is skipped with `<id> skipped: precision gate: <reason>` as a warning, and no model is called, when `precision.json` is missing or unreadable, names another rule or backend, has a `dir_sha256` that no longer matches the directory, or shows precision below the threshold. `oncebitten doctor` prints the same reason for each active judge rule. Commit `precision.json` with the rule.

Measured on 2026-12-03 with hs-decide-1-flash revision `75ac8fb` on CPU (float32) and `examples/py-constant-source` (1 bad, 1 fixed and 4 corpus cases):

| Rule | Backend | Cases | Precision | Recall | Line accuracy | Gate at 90% |
|---|---|---|---|---|---|---|
| `py-constant-source` | `hs-decide` | 6 | 25% (1 of 4 fired cases) | 100% (1 of 1) | 50% (1 of 2 findings) | fails |
| `py-constant-source` | `claude-p` | not run: the `claude -p` spend is not approved | | | | |

hs-decide flagged the cited `TIMEOUT_SECONDS = 30` in `bad.py`, the cited `BACKOFF_SECONDS` in `fixed.py`, the inline-cited `PAGE_SIZE` in `corpus/cited_inline.py` and the string `DEFAULT_REGION` in `corpus/strings.py`. Six cases are too few to rank backends; the table records what one run measured.

#### Serve hs-decide

`bench/judge/Dockerfile` builds a CPU image with the model card's Transformers server and the weights at a pinned revision; nothing is installed on the host. Port 8000 binds to loopback only:

```sh
docker build -t oncebitten/hs-decide:75ac8fb bench/judge
docker run -d --name ob-hs-decide -p 127.0.0.1:8000:8000 oncebitten/hs-decide:75ac8fb
curl -s 127.0.0.1:8000/health     # {"status":"ok"} once the model has loaded
oncebitten judge eval examples/py-constant-source --backend hs-decide
```

The server answers one request at a time and takes no API key here. Point `judge.decide_url` (or `ONCEBITTEN_JUDGE_DECIDE_URL`) in your user config at another host to use a GPU server started with the model card's vLLM command.

### Needs

A rule may declare what it needs beyond its files. `judge` and `native` rules accept `[needs]`:

```toml
[needs]
model = "claude-p"                       # judge only; required on a judge rule; or "hs-decide"
network = ["api.example.invalid:443"]    # optional; host:port entries
```

| Need | Met when |
|---|---|
| `model = "claude-p"` | `claude` is on `PATH` |
| `model = "hs-decide"` | a TCP connection to the host and port of `judge.decide_url` succeeds within 3 seconds |
| `network = ["host:port"]` | a TCP connection to each entry succeeds within 3 seconds; a rule from a synced source never meets it (see below) |

`doctor` and `gate pr` open those connections. A rule from a `[[rules.sources]]` repository is third-party input, so oncebitten never connects to a host it names: its `network` need is unmet with `network <host:port>: not checked for a rule from source \`<name>\`; only project and local rules may name hosts`. To run such a rule, copy it into `.oncebitten/rules/` after reviewing the hosts. Project, local and shipped example rules are checked as above.

Every rule with `[needs]` is skipped by `gate pre-push` and `check`, which print `<id> skipped: needs <need>` as a warning. Only `gate pr` runs it. At `gate pr`, an unmet need is could-not-run (exit 2). `oncebitten doctor` lists the needs of each active rule and whether they are met.

Validation: a judge rule needs a non-empty `rubric`, a non-empty `files` with valid globs, `mode = "block"` and `[needs].model`. An unknown model, a `network` entry without a port, `model` on a non-judge rule, `[needs]` on an ast-grep, diff or steer rule, `rubric`, `files` or `bad_lines` on a non-judge rule, and a `bad_lines` entry of 0 are errors.

## Init

`oncebitten init` reads files at the repository root, prints the tools it finds and enables the shipped native presets that wrap them, by adding their ids to `rules.use_examples` in `.oncebitten/config.toml`. It creates the file when missing and otherwise keeps its keys and comments, adding only ids not yet listed. It enables no ast-grep or diff example; list those yourself. It does not try a preset first; [`oncebitten setup`](install.md#setup) does, and leaves one off that would refuse your pushes.

| Tool | Found by | Preset |
|---|---|---|
| ruff | `ruff.toml`, `.ruff.toml`, `[tool.ruff]` in `pyproject.toml`, or `ruff` in the pre-commit config | `py-complexity`, `py-banned-api` |
| import-linter | `.importlinter`, `[importlinter]` in `setup.cfg`, or `[tool.importlinter]` in `pyproject.toml` | `py-acyclic-siblings` when the config names an `acyclic-siblings` contract; otherwise a note |
| clippy | `Cargo.toml`, `clippy.toml` or `.clippy.toml` | `rust-no-unwrap` |
| eslint | `eslint.config.*`, `.eslintrc*`, or `"eslint"` in `package.json` | none; a note |
| pre-commit or prek | `.pre-commit-config.yaml`, `.pre-commit-config.yml` or `prek.toml` | none; a note when it lacks the `oncebitten-gate` hook |
| python, node | `pyproject.toml`, `package.json` | none |

`--preset <id>` (repeatable) enables only the presets it names, of those that fit.

Personal mode adds `.oncebitten/` to the repository's `info/exclude` (`git rev-parse --git-path info/exclude`), so the config and rules stay out of git on this clone. Files git already tracks there stay tracked; `init` warns.

Without flags, `init` asks whether to use personal mode, prints the files it would change and asks before writing; an answer other than `y` or `yes` writes nothing.

| Flag | Effect |
|---|---|
| `--yes` | Write without asking; personal mode only with `--personal` |
| `--personal` | Personal mode, without asking |
| `--dry-run` | Print the plan and write nothing; conflicts with `--yes` |

## Local rules

`.oncebitten/rules.local/<id>/` is your own rule layer. The rule directory format is the same as a project rule's. `rules sync` and a triage draft write add `rules.local/` and `baseline.local.json` to `.oncebitten/.gitignore`, so neither is committed. A source named `local` is a config error, and so is `everywhere` from 0.12.0: the names are reserved.

A linked git worktree also uses the main checkout's local rules and `baseline.local.json`. When both hold a rule with one id, the worktree's own copy wins; if that copy does not load, agent hooks report it and run the main checkout's. `rules retire`, `rules rollback` and `replay` run in the worktree change the main checkout's copy of such a rule. Give a rule that protects the main checkout itself, such as "never rebase here", `checkout = "main"`: a session in a worktree may then rebase its own branch, and `git -C <main checkout> rebase` is refused from everywhere. oncebitten versions without that key reject the rule file, so upgrade every machine and CI job before you commit a rule that uses it. A local rule of the main checkout that does not load also fails `check`, `rules list` and `gate pre-push` in its worktrees.

Local rules add to the shared ones. A local rule with a bare id equal to a project or source rule's id is dropped without an error; the shared rule wins. A local rule may set `overrides = "<source>/<id>"` exactly as a project rule may, and then the local rule wins; the override rescues a bare-id clash only when it names a rule with the local rule's own id. A kept local rule shadows a same-id shipped example, as a project rule does.

`check`, `replay --stale`, `rules list`, `rules validate`, `gate pre-push`, the steer hook, `rules retire`, `rules rollback` and `rules promote` treat a local rule like a project rule. `rules list` prints its origin as `local`. Baseline entries of local rules live in `.oncebitten/baseline.local.json` as `local/<id>` (see [gate.md](gate.md#baseline)). Nothing reads the layer or that file in CI: with `--ci`, and in `gate pr`, local rules are invisible even when the directory exists.

Drafted proposals land here (see [proposals.md](proposals.md)). `proposals deliver --to pr` moves a drafted rule to `.oncebitten/rules/` before committing it, and moves its baseline entries into `baseline.json` and its exceptions to the bare id; `--to rules-repo` copies it and keeps the local one.

## Rules for every directory

From 0.12.0. "Never `git add -A`" is often a habit of yours and not a rule of one repository. Add `--everywhere`:

```sh
oncebitten draft command "Never use git add -A, name the files instead" \
  --bad "git add -A" --fixed "git add src/main.rs" --everywhere
```

You say yes as for [any draft](proposals.md#who-can-accept). The agent's hook then applies the rule in every directory: in repositories that never ran `setup`, and outside git.

- The rule lives in `rules/<id>/` beside your own `config.toml`: `~/.config/oncebitten` (or `$XDG_CONFIG_HOME/oncebitten`), on Windows `%APPDATA%\oncebitten`. Nothing is written to a repository. On another machine, copy that folder.
- Only rules about commands, tool calls and prompts (`engine = "steer"`) work there. `draft code --everywhere` is refused: a code rule needs a baseline of what each repository already holds. `git push`, `check` and CI never read the folder.
- `rules list` prints the origin as `everywhere`. `rules retire`, `rules rollback`, `rules promote` and `replay` take `everywhere/<id>` in any directory, also when the rules of the repository there do not load. A name without `everywhere/` means the repository's rule first.
- A repository cannot change or switch off such a rule. `overrides = "everywhere/<id>"` in a project or local rule is an error, and the agent's hook keeps your rule on. A rule with the same id in a repository runs beside it. The reason: you made the rule for yourself, and a repository you clone must not undo it; it could also bring a `rules.local/` folder of its own. To let one repository off, retire the rule and draft it in the other repositories.
- This protects you from the rules and configuration of a repository. It is no sandbox: an agent that may write to your home folder can edit the files, as it can edit its own settings.
- `setup --remove` leaves these rules and names them ([install.md](install.md#uninstall)).

To share rules between people or machines through git, use a source instead.

## Sources and the lockfile

Each `[[rules.sources]]` entry needs a `name` (kebab-case, unique) and a `url`. An optional `rev` names the branch, tag or commit to check out.

`rules sync` clones each source to `$XDG_DATA_HOME/oncebitten/sources/<name>` when `XDG_DATA_HOME` is an absolute path. Otherwise it uses `~/.local/share/oncebitten/sources/<name>` on Unix and `%LOCALAPPDATA%\oncebitten\sources\<name>` on Windows. It then writes `<repo>/.oncebitten/rules.lock`:

```toml
[[source]]
name = "team"
url = "https://example.invalid/team-rules.git"
commit = "<full 40-character SHA>"
```

Git runs through the `git` binary.

## Commands

| Command | Does | Exit |
|---|---|---|
| `oncebitten init [--yes] [--personal] [--dry-run]` | Detect the repository's tools and enable the shipped presets that fit (see [Init](#init)) | 0 written, nothing to write, or declined; 2 not a git repository or an unreadable config |
| `oncebitten draft code\|command "<sentence>" --bad <text> --fixed <text>` | Test one hand-written rule on its examples and queue it for your yes (see [proposals.md](proposals.md#write-a-rule-yourself)) | 0 drafted; 2 refused |
| `oncebitten draft diff "<sentence>" --changed <glob> --needs <glob>` | Test a `diff` rule on examples it makes itself and queue it for your yes (from 0.12.0; see [proposals.md](proposals.md#changed-a-without-b)) | 0 drafted; 2 refused |
| `oncebitten rules sync` | Clone or fetch each source, check out `rev` or `origin/HEAD`, write `rules.lock` | 0 on success |
| `oncebitten rules sync --frozen` | Clone any missing source, check out each locked commit, fetching one only when the clone lacks it; never writes `rules.lock` | 0 on success; 2 when the lock is missing, a source has no entry, the lock names a source the config no longer has, or a locked commit is unreachable after fetching |
| `oncebitten rules list [--ci]` | Print `id  mode  status  origin  effect` per rule, where effect is `blocks`, `warns` or `reminds`, and `off` for a rule that is not active; first the rules for every directory; without `--ci`, also name on stderr the `warn` rules that fired 3 times | 0; 1 on rule errors; 2 when the check cannot run |
| `oncebitten rules validate [--ci]` | Load and resolve every rule | 0 if clean; 1 on rule errors; 2 when the check cannot run |
| `oncebitten rules retire <id> --reason <text>` | `<id>` is what `rules list` or `draft` prints; the same goes for `promote`, `rollback`, `replay` and `exception add`. Set `status = "retired"` and `retired_reason` on a rule of the project, local or everywhere layer, after a person's yes when it is active (see [lifecycle.md](lifecycle.md#retire)) | 0 retired; 2 no person said yes, unknown, source or example rule, empty reason, or already retired |
| `oncebitten rules promote <id>` | Make an active rule that warns, or reminds about a command, block (see [lifecycle.md](lifecycle.md#warnings)) | 0; 2 when [no person said yes](proposals.md#who-can-accept), the rule is neither, or a reminder does not prove as a rule that blocks |
| `oncebitten rules rollback <id>` | Return an active rule of the same layers to `proposed`, keep its files and proof, after a person's yes; print the git commands that restore an earlier version (see [lifecycle.md](lifecycle.md#rollback)) | 0 rolled back; 2 no person said yes, unknown, source or example rule, or not active |
| `oncebitten exception add\|list` | Add, after a person's yes, or list exceptions in `.oncebitten/exceptions.toml` (see [lifecycle.md](lifecycle.md#exceptions)) | 0; 2 no person said yes, invalid entry or file |
| `oncebitten doctor [--gateway <endpoint>]` | Read-only checks of the installation and the repository (see [doctor.md](doctor.md)) | 0 no check failed; 1 a check failed |
| `oncebitten replay --stale [--checker <path>] [--gateway <endpoint>] [--local]` | Replay every project, local and everywhere rule with status `active` or `proposed` whose proof is missing or stale; print `<id>: proven`, `<id>: rejected: <reason>` or `<id>: could not run: <reason>` per rule | 0 all proven or none needed; 1 any rejected; 2 any could not run (2 wins) |
| `oncebitten replay <rule-id> [--checker <path>] [--gateway <endpoint>] [--local]` | Replay one ast-grep or diff rule and write `proof.json` when the replay proves it; replay a steer rule with the matcher and write `proof.json` when it proves it (see [Replay](#replay)) | 0 proven; 1 rejected; 2 could not run |
| `oncebitten steer --host <host>` | Agent hook: match the payload on stdin against active steer rules and print the host's output; on claude and codex also deliver `at = "stop"` messages at the stop and announce waiting proposals at session start (see [steer.md](steer.md)) | always 0 |
| `oncebitten gate pre-push [--base <ref>]`, `oncebitten gate pr --base <ref>` | Run active block rules on the changed paths, require proofs (for active steer rules too), apply the baseline (see [gate.md](gate.md)) | 0 clean; 1 a new violation; 2 could not run, or (`pr`) a proof is missing or stale. `pr` judges with the base branch's rules ([gate.md](gate.md#rules-come-from-the-base-branch)) |
| `oncebitten judge eval <rule dir> [--backend claude-p\|hs-decide]` | Score a judge rule's fixtures and corpus on a backend and print precision, recall and line accuracy; with the rule's own backend write `precision.json` (see [Precision gate](#precision-gate)) | 0 precision reaches `judge.min_precision_percent`; 1 it does not; 2 could not run |
| `oncebitten baseline update [--yes]` | Replace `.oncebitten/baseline.json` with the current violations of active block rules in every tracked file, after a person's yes when that allows new findings; print how many, and where (see [gate.md](gate.md#oncebitten-baseline-update)) | 0 written; 2 no person said yes, or a rule could not run (nothing written) |
| `oncebitten check [--base <rev>]` | Run each `active` block rule on the working tree's changes since `<rev>` (default `HEAD`), committed or not (`gate pre-push` judges the pushed commit instead: [gate.md](gate.md#what-a-push-is-judged-on)), drop findings a live exception covers, print each finding as `<id>: <path>[:<line>]: <message>` (no path: `<id>: <message>`) | 0 clean; 1 any rule fired; 2 any rule could not run, or the rules did not load (2 wins over 1) |

`check` prints a could-not-run reason to stderr as `<id>: could not run: <reason>`. It reads the repository the current directory is in.

`--ci` never fetches. It requires each source clone to sit at the commit in `rules.lock` (`git rev-parse HEAD`). A missing lockfile, a missing entry, or a mismatch exits 2.

Without `--ci`, a source that is not cloned exits 2 and asks for `rules sync`: what judges a push does not guess. The hooks of the agent (`steer`, `post-edit`) go on with every other rule from 0.12.0; they name the missing source on stderr, at the session start and in `doctor`. Up to 0.11.0 they then ran no rule at all.

## Replay

`oncebitten::replay` proves an ast-grep or diff rule against its files. It takes a rule directory with `check.yml` (or `rule.toml` with `engine = "diff"`), `fixtures/bad.*`, `fixtures/fixed.*` and a non-empty `corpus/`. A diff fixture is a list of changed paths, one per line; the checker runs in `diff` mode and reads it.

- The rule is proven when the checker reports `fired` for `bad.*` and `clean` for `fixed.*` and every `corpus/` file.
- The checker is the `oncebitten-checker` binary. It prints one JSON line and exits 0. A result counts only when the JSON, the target path and exit 0 agree. Any other result is could-not-run. An exit code alone never means fired.
- Missing rule file, fixture or corpus, a missing checker, a broken limit, a sandbox or gateway failure, and a checker error are could-not-run. A rule that misses `bad.*`, or fires on `fixed.*` or a corpus file, is rejected.
- By default the replay runs on this machine, on Linux, macOS and Windows: one `oncebitten-checker` process per file, with no stdin and these limits. A check that breaks one is stopped, and the replay could not run.

  | Limit | Value |
  |---|---|
  | time per file | 10 seconds |
  | time per rule | 120 seconds |
  | memory of the checker, read every 10 ms | 1 GiB |
  | output, for stdout and stderr each | 8 MiB |

- With `sandbox.runtime = "openshell"` (see [configuration.md](configuration.md)) or `--gateway`, the replay runs in an OpenShell sandbox. It builds an image per replay from `nvcr.io/nvidia/base/ubuntu:24.04` with the checker, rule and files baked in, creates the sandbox with a read-only policy, runs the checker once per file, and deletes the sandbox. The gateway limits sandbox names to 19 characters.
- Build the checker for the image as a static musl binary: `cargo build --release --target x86_64-unknown-linux-musl --bin oncebitten-checker` (needs a musl C toolchain; the replay tests used a `rust:1-alpine` container).
- Both runs give a rule's `files:` and `ignores:` globs the same path, `/corpus/<n>-<name>`, so the verdict does not depend on where the repository lives.
- Diff rules replay like ast-grep rules. The diff engine matches paths only and reads no repository file.
- Steer rules replay with the matcher in the running `oncebitten` binary, not in a sandbox: `fixtures/bad.json` must trigger, `fixtures/fixed.json` and every `corpus/*.json` must not, and `corpus/` may be empty. The proof names `"backend": "matcher"` and the binary's hash. See [steer.md](steer.md).
- Native-linter and judge rules are exempt from replay proofs until replay can run their toolchain or model; the gate still runs them.

### `oncebitten replay`

```sh
oncebitten replay <rule-id> [--checker <path>] [--gateway <endpoint>] [--local]
```

`<rule-id>` is the qualified id that `rules list` prints. The command loads rules as `check` does, replays that rule where `sandbox.runtime` says and prints the verdict.

| Verdict | Output | Exit |
|---|---|---|
| proven | `<id>: proven; wrote <path>` on stdout | 0 |
| rejected | `<id>: rejected: <reason>` on stdout; any old `proof.json` is deleted | 1 |
| could not run | `<id>: could not run: <reason>` on stderr; `proof.json` is left as it was | 2 |

- `--checker`: the `oncebitten-checker` binary to run. Default: the one next to the running `oncebitten`. The OpenShell image runs Linux, so it needs the static musl build.
- `--gateway`: replay in OpenShell through this gateway endpoint, whatever `sandbox.runtime` says. Without it an OpenShell replay uses the `openshell` CLI's own gateway.
- `--local`: a dry run. It runs on this machine whatever `sandbox.runtime` says, prints the verdict (`proven by the local runner; no proof written`) and writes no proof.

### What a replay can run

A rule may come from a stranger's branch, so a replay on your machine runs only `oncebitten-checker`; it needs no Docker. The checker parses `check.yml` or `rule.toml` and one fixture, matches the pattern or the paths, and prints the result. Neither engine can name a program, open the network or write a file.

| A rule that | On replay |
|---|---|
| has `engine = "native"` and any `command` | is refused; its command never starts |
| has `engine = "judge"` | is refused; no model is called |
| has a pattern or a fixture that takes forever, or fills memory or the output | is stopped at the limits above. `oncebitten` first reads each file whole to hash the directory, before those limits apply |
| holds a symlink, such as `fixtures/bad.py` to a file in your home directory | is refused before the checker starts |

The local run is not a sandbox. The checker is a normal process under your account, so a bug in the parsers it embeds (tree-sitter grammars, YAML, TOML) that let a fixture run code would reach your files. Set `sandbox.runtime = "openshell"` if you replay rules you do not trust.

Replay is not the only command that reads rules. `check`, `gate`, `lsp` and `post-edit` run the `command` of every **active** native rule in the checkout, as a linter config or a `Makefile` in that checkout would. Read `.oncebitten/` before you run them in a stranger's branch. `proposals accept` activates only the rule you name.


### Proofs

A proven replay writes `proof.json` into the rule directory, beside `rule.toml`. Commit it with the rule. A rule from a rules repo carries its proof in that repo, so replay it there and commit the proof to the rules repo.

```json
{
  "rule": "py-utcnow",
  "dir_sha256": "<SHA-256 of the rule directory>",
  "checker_version": "0.0.0",
  "checker_sha256": "<SHA-256 of the checker binary>",
  "backend": "local",
  "timestamp": 1794700000,
  "result": "proven"
}
```

- `rule` is the `id` in `rule.toml`, without a source prefix, so a proof stays valid when the directory moves between the project and a rules repo.
- `dir_sha256` hashes every file in the rule directory except the top-level `proof.json`: files sorted by their `/`-separated relative path, each contributing its path, a NUL byte, its length as a little-endian 64-bit integer and its bytes, with CRLF read as LF. A Windows checkout with CRLF line endings therefore hashes like a Unix one. A symlink in the directory makes the hash fail.
- `backend` says how the proof was made: `local` on somebody's machine, `openshell` in the sandbox, `matcher` for a steer rule.
- `checker_version` is the version of the `oncebitten` that ran the replay; the checker builds from the same crate. `checker_sha256` names the exact checker binary. Both are a record: nothing compares them, because the gate reruns the fixtures with its own checker. A proof therefore survives an upgrade of oncebitten.
- `timestamp` counts seconds since the Unix epoch.

A proof is valid when it parses, `result` is `proven`, `backend` is accepted, `rule` equals the rule's id and `dir_sha256` equals the directory's hash now. Any edit to the rule, its check file, fixtures or corpus makes the proof stale; replay again.

An ast-grep or diff rule accepts a `local` or an `openshell` proof. With `sandbox.runtime = "openshell"` it accepts only `openshell`: a `local` proof then counts as not proven in `replay --stale`, `proposals accept`, `proposals deliver`, `doctor` and the gate. OpenShell runs on Windows only inside WSL 2, so with that setting run `oncebitten replay` there.

`proof.json` is text that anybody can write, so the gate and `doctor` do not trust it: they rerun the fixtures themselves (see [gate.md](gate.md#proofs)).

A shipped example listed in `rules.use_examples` needs no `proof.json`: it comes out of the binary, and the gate and `doctor` rerun its fixtures. A copy in `.oncebitten/rules/` is your rule and needs a proof of its own.
