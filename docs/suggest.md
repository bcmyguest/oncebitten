# Suggest

`oncebitten suggest [--host <host>] [--dry-run] [--no-review-comments]` asks a coding agent you already have, in a read-only mode, to read the repository and propose rules for written guidance that no rule enforces. Each candidate goes through the normal proposal path: `proposals list`, `show`, `accept` and `reject` work on it as on a triage draft (see [proposals.md](proposals.md)). It calls the host once per run, and only when you run it.

## What the prompt holds

| Section | Source | Cap |
|---|---|---|
| guidance files | `suggest.guidance` (default `AGENTS.md`, `AGENTS.local.md`, `CLAUDE.md`, `.ai-collab/memory/*.md`), non-blank lines numbered | 12 files, 8 KiB per file, 24 KiB in all |
| enforced rules | every loaded rule except retired ones: `id [engine, mode, status]: description; trigger` | 60 lines, 8 KiB |
| rejected proposals | distinct rejection reasons from the events store | 20 lines, 2 KiB |
| tooling | what `init` detects, plus `tsc`, `biome`, `danger` and `cargo` configs, `package.json` scripts and pre-commit hook ids | 60 lines, 3 KiB |
| recent commits | `git log -n40 --format='%h %s'` | 40 lines, 3 KiB |
| recent review comments | reviewer comments of the 5 newest pull requests closed in the last 90 days, read through the forge CLI; `--no-review-comments` leaves them out, and a forge error leaves them out with a note on stderr | 30 lines, 4 KiB |

Each section heading says how much of it the prompt shows, as `(N of M shown)`; a guidance file shows `(lines 1-K of N shown)`. A line longer than 400 bytes is cut and ends with `[truncated]`.

A `*` in a `suggest.guidance` entry matches file names inside one directory: `.ai-collab/memory/*.md` reads every `.md` file in that directory, sorted by name. Missing files are skipped.

The prompt tells the agent to cite each candidate's source (`<file>:<line>`, a commit sha, `#<pr>` or `<path>:<line>`), to skip guidance a listed rule enforces or a rejection rules out, to skip generic advice the guidance does not state, and to choose the engine in this order: prompt steer, command steer, native (a listed tool), diff, ast-grep, judge.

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

The answer is `{"candidates": [...]}`, at most `suggest.max_candidates` (default 10) items. Each item has `source`, `evidence` (one sentence), `severity` (`critical`, `high`, `medium`, `low`) and `draft`, a rule draft with the keys in [proposals.md](proposals.md#draft) plus `rubric` and `files` for `engine = "judge"`. A candidate whose draft fails validation is reported on stderr as `invalid candidate <id>: <reason>`; the others still queue.

Candidates queue most severe first, at most `suggest.max_candidates`. Each one:

1. is skipped when its cluster is already queued or was rejected, when an enforced rule has its id or a description with token Jaccard >= 0.5, or when its description or rationale reads like a rejected proposal (the [possible duplicate](proposals.md#possible-duplicates) check);
2. is recorded as `suggestion` evidence (`host = suggest`, summary `<source>: <description>`), whose cluster id is a hash of the engine and draft id, so the same draft on a later run maps to the same cluster;
3. is written to `.oncebitten/rules.local/<id>/` with `status = "proposed"` and replayed in OpenShell; a judge draft waits for the precision gate instead. The proposal's root cause reads `<source>: <evidence>`.

stdout prints `<cluster>  <id>  queued <a proven rule|an unproven rule>  from <source>` per queued candidate; stderr prints `skipped <id>: <reason>`. Exit 0 done, 2 error.

`--dry-run` prints the host, the working directory, the argv as a JSON array and the prompt, calls nothing and writes nothing. It reads the events store only when one exists.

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

Borrowed from Kodus's generator prompt (`prompt_KodyRulesGeneratorSystem` in `libs/common/utils/prompts/kodyRulesGenerator.ts`): a hard cap on candidates (theirs is 12), a good and a bad example per rule, a severity per rule, the ban on generic advice (naming, layout, commit style), and "every rule must relate to the input". Kodus reads `AGENTS.md` and `CLAUDE.md` at review time and no longer turns them into rules ([rules file detection](https://docs.kodus.io/en/how_to_use/code_review/configs/rules_file_detection.md)); `suggest` does turn them into rules, because an oncebitten rule must be replayed and accepted before it enforces anything, and a cited guidance line is the evidence for it.
