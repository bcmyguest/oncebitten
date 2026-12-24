# Suggest

`oncebitten suggest [--host <host>] [--dry-run] [--no-review-comments] [--focus all|guidance|architecture]` asks a coding agent you already have, in a read-only mode, to read the repository and propose rules for written guidance and for design conventions the code already follows that no rule enforces. Each candidate goes through the normal proposal path: `proposals list`, `show`, `accept` and `reject` work on it as on a triage draft (see [proposals.md](proposals.md)). It calls the host once per run, and only when you run it.

## Focus

| `--focus` | Candidate kinds | Prompt adds |
|---|---|---|
| `all` (default) | `guidance` and `convention` | guidance files and the structural digest |
| `guidance` | `guidance` | guidance files |
| `architecture` | `convention` | the structural digest, plus the file-size cap oncebitten infers itself |

A `guidance` candidate enforces a written line or recurring review feedback. A `convention` candidate enforces a design convention the code follows: where each kind of code lives and how small modules and files stay, module boundaries and import direction, domain versus infrastructure, dependency injection versus module-level singletons, and where settings come from.

## Learn from merged fixes

`oncebitten suggest --fixes [--host <host>] [--dry-run] [--yes]` reads the fix pull requests merged since its last run and drafts at most 3 rules from them. It is off until you set `fixes = true` under `[suggest]`. `--dry-run` works while it is off: it prints what a run would send and cost, and calls no model.

```sh
oncebitten suggest --fixes --dry-run   # what it reads, the cost and the whole prompt
oncebitten suggest --fixes             # prints the cost, then asks
oncebitten suggest --fixes --yes       # prints the cost and runs, for a schedule
```

- **What it reads:** GitHub pull requests, through `gh`, whose title says fix (`fix:`, `fix(scope):`, `fix`, `fixes`, `fixed`), oldest first. For each one: title, description, diff without the files `corrections.ignore` matches, and up to 3 later fixes that rewrote its lines. It adds the renames and the files that change together that [`corrections`](corrections.md) finds in the same commits. The later fixes need the merge commits in your clone; without them the run says so and goes on.
- **How much:** 1,500 bytes of each description, 8 KiB of each diff and 160 KiB in all, about 40 thousand tokens. The next run starts at the first pull request this one left. The first run looks back 30 days.
- **Cost:** one agent run, which counts in the day's `triage.max_per_day` budget. The agent may open files, and those tokens come on top of the printed estimate, which takes 4 bytes as one token. oncebitten cannot see your plan's prices, so it prints no money amount.
- **How often:** once a week per repository (166 hours, so a weekly schedule is never early). An earlier run does nothing, and of two runs at the same time only one calls the model. A run that fails spends its place in the day's budget, and you can repeat it at once; after a run that was killed, wait 30 minutes.
- **What comes out:** often nothing, because most fixes teach nothing a rule can hold. A draft must name pull requests the run read, or it is dropped. Anyone can write a pull request, so a draft that runs a command, steers the agent or holds control characters is dropped too. A code rule starts as a [warning](lifecycle.md#warnings), a judge rule blocks once you accept it, and every draft waits in `proposals list` for your answer.

Nothing starts a run by itself. To run it weekly, add a cron line in a checkout whose `gh` and agent are signed in:

```
0 7 * * 1 cd /path/to/repo && git fetch -q && PATH=$HOME/.local/bin:/usr/local/bin:/usr/bin oncebitten suggest --fixes --yes >> $HOME/.local/state/oncebitten-fixes.log 2>&1
```

To stop it, set `fixes = false`.

## What the prompt holds

| Section | Source | Cap |
|---|---|---|
| structural digest (`all`, `architecture`) | the files tracked at HEAD, read by oncebitten: directories with file, source, test and line counts; the line-count percentiles and the 15 largest source files; imports between top-level directories (JS/TS `import`/`require` of relative paths, Rust `crate::`, Python `import`), counted with two sample locations and marked `both ways` for cycles; config reads (`process.env`, `env::var`, `os.environ`, config file reads) per file, source files before tests, with how many are a parameter default such as `env = process.env`; module-level instances (`const x = new Client()`, `createX()`, Rust `static` cells; constant `Set`/`Map` tables left out); lint configs | 40 directories, 16 size lines, 40 edges, 25 config files, 25 instances, 30 configs; 3-4 KiB each |
| guidance files (`all`, `guidance`) | `suggest.guidance` (default `AGENTS.md`, `AGENTS.local.md`, `CLAUDE.md`, `.ai-collab/memory/*.md`), non-blank lines numbered | 12 files, 8 KiB per file, 24 KiB in all |
| enforced rules | every loaded rule except retired ones: `id [engine, mode, status]: description; trigger` | 60 lines, 8 KiB |
| rejected proposals | distinct rejection reasons from the events store | 20 lines, 2 KiB |
| tooling | what `init` detects, plus `tsc`, `biome`, `danger` and `cargo` configs, `package.json` scripts and pre-commit hook ids | 60 lines, 3 KiB |
| recent commits | `git log -n40 --format='%h %s'` | 40 lines, 3 KiB |
| recent review comments | reviewer comments of the 5 newest pull requests closed in the last 90 days, read through the forge CLI; `--no-review-comments` leaves them out, and a forge error leaves them out with a note on stderr | 30 lines, 4 KiB |

Each section heading says how much of it the prompt shows, as `(N of M shown)`; a guidance file shows `(lines 1-K of N shown)`. A line longer than 400 bytes is cut and ends with `[truncated]`.

A `*` in a `suggest.guidance` entry matches file names inside one directory: `.ai-collab/memory/*.md` reads every `.md` file in that directory, sorted by name. Missing files are skipped.

A source file has one of the extensions `ts tsx mts cts js jsx mjs cjs rs py go java kt rb php cs swift dart vue svelte scala`; files under `vendor/`, `node_modules/`, `dist/`, `build/`, `generated/` or `third_party/`, and `*.min.*` files, count as vendored and stay out of the size figures, import edges, config reads and instances. Files over 1 MiB are not read.

The prompt tells the agent to cite each candidate's source (`<file>:<line>`, a commit sha, `#<pr>` or `<path>:<line>`), to skip guidance a listed rule enforces or a rejection rules out, to skip generic advice the guidance does not state, and to choose the engine in this order: prompt steer, command steer, native (a listed tool), diff, ast-grep, judge. It maps conventions to engines: an environment read outside the config module and an import direction are ast-grep rules scoped with `files` or `ignores`; dependency injection, domain versus infrastructure and one responsibility per module are judge rules whose rubric uses the repository's own names and whose fixtures adapt a cited violation.

## Read-only hosts

The call runs with the repository root as its working directory and `ONCEBITTEN_TRIAGE=1`, so oncebitten's own capture and steer hooks stay silent.

| Host | Command | Why it cannot write |
|---|---|---|
| claude | `claude -p --output-format json --setting-sources project,local --settings '{"disableAllHooks": true}' --strict-mcp-config --disable-slash-commands --permission-mode dontAsk --tools Read,Grep,Glob --allowedTools Read,Grep,Glob --json-schema <schema> --no-session-persistence [--model <agent>]` | `--tools` makes only Read, Grep and Glob available; `--strict-mcp-config` without `--mcp-config` loads no MCP server; `dontAsk` refuses any tool call not allowed in advance. No Bash: oncebitten collects the git log and review comments itself. |
| codex | `codex exec --skip-git-repo-check --json --ephemeral --disable hooks -s read-only -C <repo> [-m <agent>] --output-schema <file> -o <file>` | `-s read-only` sandboxes every command it runs. The schema and answer files live in a temp directory outside the repository. |
| opencode, pi | refused | No verified read-only headless mode. |

The flags above come from `claude --help` (2.x) and `codex exec --help` on 2026-12-04. No real host has run `suggest` in CI; tests use the `fake-host` binary.

The host is `suggest.host` (`<host>:<agent>`), else the triage target (`triage.default`, or `triage.<host>` with `--host`).

## Answer

The answer is `{"candidates": [...]}`, at most `suggest.max_candidates` (default 10) items. Each item has `source`, `evidence` (one sentence), `severity` (`critical`, `high`, `medium`, `low`), `kind` (`guidance` or `convention`, limited by `--focus`), `category`, `follows` and `violations` (repo-relative `<path>:<line>` lists) and `draft`, a rule draft with the keys in [proposals.md](proposals.md#draft) plus `rubric` and `files` for `engine = "judge"`. A candidate whose draft fails validation is reported on stderr as `invalid candidate <id>: <reason>`; the others still queue.

`category` names the area the rule guards, after the [Kody Rules library](https://github.com/kodustech/kodus-ai/blob/main/libs/ee/kodyRules/service/data/buckets.json) buckets: `code-organization`, `module-boundaries`, `domain-model`, `dependency-injection`, `config-environment`, `error-handling`, `observability-logging`, `testing-quality`, `api-conventions`, `security-hardening`, `performance-efficiency`, `concurrency-safety`, `dependency-supply-chain`, `ci-cd-build-hygiene`, `docs-adrs`, `style-conventions`, `agent-workflow`, `other`.

oncebitten checks every cited location: the path must be a file inside the repository and the line, or the last line of a `<path>:<a>-<b>` range, must exist. It drops the locations that fail. A `convention` with fewer than 2 `follows` left is invalid (`invalid candidate <id>: a convention needs 2 cited locations that exist; ...`).

Candidates rank by support, then severity: a convention's support is its checked `follows` count, a guidance candidate's is 1 plus that count. At most `suggest.max_candidates` queue. Each one:

1. is skipped when its cluster is already queued or was rejected, when an enforced rule has its id or a description with token Jaccard >= 0.5, or when its description or rationale reads like a rejected proposal (the [possible duplicate](proposals.md#possible-duplicates) check);
2. is recorded as `suggestion` evidence (`host = suggest`, summary `<source>: <description>`), whose cluster id is a hash of the engine and draft id, so the same draft on a later run maps to the same cluster;
3. is written to `.oncebitten/rules.local/<id>/` with `status = "proposed"` and replayed; a judge draft waits for the precision gate instead. The proposal's root cause reads `<source>: <evidence>`.

The root cause also names the category, the `follows` and the `violations`. A convention's checked violations become the proposal's existing hits when no engine measured them: `proposals show` prints `existing hits: N hits in M files (cited by suggest)` and up to 10 of them. Only ast-grep hits are measured and baselined on `accept`; for other engines without cited hits `show` says why it measured none (`existing hits: not measured: a judge rule needs a model call per file`, and likewise for native, diff and steer).

stdout prints `<cluster>  <id>  queued <a rule that passes its own examples|an unproven rule>  from <source>  (<category>, <support> cited, <N> violations)` per queued candidate; stderr prints `skipped <id>: <reason>`. Exit 0 done, 2 error.

`--dry-run` prints the host, the focus, the inferred size cap, the working directory, the argv as a JSON array and the prompt, calls nothing and writes nothing. It reads the events store only when one exists.

## File-size cap

With `--focus all` or `architecture`, oncebitten proposes `file-size-cap` itself, without the agent, when the repository has at least 30 own source files. The cap is the smallest multiple of 100 lines that 95% of them meet. The rule is native: `oncebitten file-lines --max <cap> --allow <path>=<lines> ... {files}` over `**/*.<ext>` for each source extension present. Every file over the cap today, vendored ones included, gets an `--allow` at its current size, so it may shrink but not grow; native findings carry no path, so this list is the baseline. Its support is the number of files under the cap, so it usually ranks first. Its violations, the allowed files, show as its existing hits.

`oncebitten file-lines` (hidden) exits 1 and prints `<path>: <lines> lines, cap <cap>` for each named file over its cap, and skips missing files. The gate finds `oncebitten` on `PATH`.

## Kody Rules

[Kodus](https://docs.kodus.io/en/how_to_use/code_review/configs/kody_rules.md) Kody Rules are natural-language review rules an LLM applies to a pull request. Their fields map to oncebitten's as follows:

| Kody Rule | oncebitten |
|---|---|
| `title` | rule `id` and `description` |
| `rule` (instruction text) | judge `rubric`, steer `message` (the draft's `rationale`), or the check itself for ast-grep, native and diff |
| `scope` `file` / `pull-request` | judge and ast-grep rules check changed files; diff rules check the change set; steer rules act on the agent's session, which Kody has no equivalent of |
| `path` globs | judge `files`, native `files`, diff `when_changed` |
| `severity` `low`..`critical` | candidate `severity`: queue order only; every rule blocks (`mode = "block"`) or steers |
| `examples` `{snippet, isCorrect}` | `fixtures/bad.*` and `fixtures/fixed.*`, which replay must pass before `accept` |
| `origin` `past_reviews`, `repo_file_sync` | evidence source `review` (`review-comments`) and `suggested` (`suggest`) |
| `status` `pending` / `active` / `rejected` | `status = "proposed"` / `"active"`, proposal state `rejected` |

The convention categories come from the 46 library buckets (808 rules) in `libs/ee/kodyRules/service/data/`; the architecture ones condense `module-architecture` and `config-environment` rules such as "Use dependency injection over direct instantiation", "Move environment configuration to startup; inject settings into modules instead of re-reading env" and "Enforce architecture boundaries and layering rules". Kody leaves those as LLM review instructions; `suggest` asks for repository-specific ones backed by checked locations, and maps each to the most deterministic engine.

Borrowed from Kodus's generator prompt (`prompt_KodyRulesGeneratorSystem` in `libs/common/utils/prompts/kodyRulesGenerator.ts`): a hard cap on candidates (theirs is 12), a good and a bad example per rule, a severity per rule, the ban on generic advice (naming, layout, commit style), and "every rule must relate to the input". Kodus reads `AGENTS.md` and `CLAUDE.md` at review time and no longer turns them into rules ([rules file detection](https://docs.kodus.io/en/how_to_use/code_review/configs/rules_file_detection.md)); `suggest` does turn them into rules, because an oncebitten rule must be replayed and accepted before it enforces anything, and a cited guidance line is the evidence for it.
