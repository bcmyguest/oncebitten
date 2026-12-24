# Roadmap

oncebitten shipped its first twelve steps in four milestones; M5 adds guardrails and M6 learns rules from review comments. Each step ends with its tests passing and user sign-off. A review closes each milestone. Steps 0-11 follow the step list in [PLAN.md](../PLAN.md).

Status as of 2026-12-03:

| Milestone | Steps | Status |
| --- | --- | --- |
| M1 | 0-1 | Done |
| M2 | 2-5 | Done |
| M3 | 6-9 | Done |
| M4 | 10-11 | Done |
| M5 | 12-17, 19 | In progress |
| M6 | 18 | In review: step 18 done (#65), harvest follow-up open (PR #68) |

"Done" means merged to `main`. "In review" means an open pull request. "In progress" means work on a branch with no pull request yet.

## M1: steps 0-1

| Step | What it delivers | Status |
| --- | --- | --- |
| 0. Scaffold | The Rust crate, layered TOML configuration and this docs skeleton. | Done |
| 1. Spikes | Written experiments, code thrown away: replay one ast-grep rule in OpenShell from Rust; ast-grep with Python, Rust and JavaScript grammars; one headless JSON call per agent host. See [research/](research/). | Done |

## M2: steps 2-5

| Step | What it delivers | Status |
| --- | --- | --- |
| 2. Registry | One TOML file per rule, `oncebitten rules list` and `rules validate`. Rules from several repositories, with repo-prefixed ids, explicit overrides and pinned revisions; the same result locally and in CI. See [Rules](rules.md). | Done |
| 3. Block engine | Checks that run on ast-grep, on native linters, or on the diff (`when_changed` requires `require_changed`). Inactive example rules with bad and fixed fixtures, and `llms.txt`. Rust `unwrap` ships as the clippy `unwrap_used` lint. | Done |
| 4. Replay | `oncebitten replay` proves a rule, on this machine or in an OpenShell sandbox: it fires on the bad fixture and passes on the fixed one and on a valid corpus. A run that cannot complete reports "could not run", never "fired". | Done |
| 5. Gate | `oncebitten gate pre-push` and `gate pr`, a pre-commit hook and a required CI check. See [Gate](gate.md). | Done |

## M3: steps 6-9

| Step | What it delivers | Status |
| --- | --- | --- |
| 6. Signal capture | Hooks for Claude Code, Codex, Cursor, opencode and pi that record signals locally, with no model calls. See [Signal capture](capture.md). | Done |
| 7. Evidence | A store that clusters signals, with provenance, deduplication, independent occurrence counts and memory of rejected clusters. See [Evidence](evidence.md). | Done |
| 8. Triage | A headless call to an agent host reviews the evidence and returns JSON, with its hooks off, a timeout and bounded context. oncebitten refuses a host that fails the hooks-off proof; opencode is exempt from that proof. | Done (PR #9) |
| 9. Proposals | A proposed rule arrives as a commit in the current pull request or as a pull request to the rules repository. A proof gone stale replays again. 9a: triage drafts the rule, proposals queue unproven or proven with provenance, `oncebitten proposals`, gate notice, background triage ([Proposals](proposals.md)). 9b: forge delivery, `replay --stale` and PR attachments as diff-rule evidence. | Done (PRs #14 and this one) |

## M4: steps 10-11

| Step | What it delivers | Status |
| --- | --- | --- |
| 10. Steer mode | Steer rules and their proofs, and routing for lessons git cannot see. | Done (PR #13) |
| 11. Lifecycle | Rule exceptions with a reason and an expiry date, retirement, rollback and `oncebitten doctor`. | Done (PR #12) |

## M5: steps 12-17 and 19, guardrails

Goal: an agent's change passes review in one shot, and code, not a person, checks that it did. Mechanical rules become checks; a model judges only what a linter cannot express.

Decisions (2026-12-03):

- oncebitten checks; it does not drive the PR loop. A PR harness (posting threads, recorded verify, the CI tick) reads oncebitten's machine-readable output.
- oncebitten is the rule layer on top of prek: prek and uv install tools, oncebitten presets call them.
- Native tools keep their own baselines (import-linter `ignore_imports`, pyrefly's baseline, ruff `noqa`); oncebitten never baselines for them and never parses their output.
- Structural rules wrap per-language tools: import-linter, tach, pyrefly, ruff.
- Judge backends: a local decision model, else `claude -p`. Rules that need a model or the network declare it in `[needs]`.
- Bootstrap: shipped templates, plus an agent that adapts them to the repo and follows the tools it already uses.

| Step | What it delivers | Status |
| --- | --- | --- |
| 12. Machine-readable gate | `gate pre-push` and `gate pr` take `--format text\|json\|sarif` on stdout. The JSON lists every rule, clean ones included, with proofs and known and excepted counts; adding a field keeps `version`, removing or renaming one bumps it. | Done (PR #55) |
| 13. Native changed files | A native command's `{files}` argument expands to the changed files in the rule's scope; with none, the rule is clean without running. Native rules are never baselined: an exception or the tool's own baseline silences them. | Done (PR #56) |
| 14. Python presets | Shipped rules: import-linter `acyclic_siblings` (no cycles between sibling packages), ruff complexity on changed files, a ruff TID251 banned-API template, and pyrefly `import-cycle` once pyrefly 1.6.0 is released. | Done (PR #58); pyrefly waits for 1.6.0 |
| 15. Judge engine | `engine = "judge"`: a rubric of one or two sentences, `[needs]`, a `claude -p` backend, and findings kept only when the quoted text sits at the cited `path:line`. `gate pre-push` skips rules with needs; `gate pr` runs them. No replay proof yet. | Done (PR #57) |
| 16. Judge precision | Compare a local decision model (hindsight-ai/hs-decide-1-flash, served in Docker) with `claude -p` on the same fixtures: precision, recall and line accuracy per rule. A judge rule activates only after its precision gate passes. | In review (PR #64): `hs-decide` backend, `judge eval`, `precision.json` and the gate (`judge.min_precision_percent`, default 90) built. hs-decide measured on `py-constant-source`: precision 25%, recall 100%, line accuracy 50% on 6 cases, so its gate fails. `claude -p` column not measured: spend not approved |
| 17. `init` | Detect the tools a repo already uses, propose presets, write config from templates, and offer personal mode (`.oncebitten/` in `.git/info/exclude`). | Done (PR #61) |
| 19. `pr check` | A read-only check that the recorded verify sha matches the PR head. | Dropped: the verify record is a PR-loop concern; the PR harness's `verify --check` covers it, and `gate pr` in CI enforces oncebitten's rules |

Replay proofs for judge rules (proposed): a decision-model backend answers the same input with the same probabilities, so one replay proves its rule at no cost; `claude -p` samples and costs money per call, so its rules stay exempt until step 16 shows whether k runs are needed.

Step 16 ran the local decision model first ([measurements](rules.md#precision-gate)); `claude -p` joins the comparison only with approval of the spend, through `oncebitten judge eval <rule dir> --backend claude-p`. One replay per rule as a proof for the decision model stays a proposal: the precision record covers activation, not replay.

## M6: step 18, rules from review comments

Decision (2026-12-03): M5 closes at step 16; step 18 is M6. Review comments are read on demand and never stored; only theme sentences enter the evidence store, which expires them. Research: [research/review-comment-rules.md](research/review-comment-rules.md).

| Step | What it delivers | Status |
| --- | --- | --- |
| 18. Rules from review comments | `review-comments <pr>` turns themes two PRs raised into proposals: co-change themes become diff rules, banned calls ast-grep rules, the rest judge rules that cannot be accepted until step 16's precision gate. Native drafts and GitLab and Azure DevOps are not built. | Done (#65) |
| 18 follow-up. Review harvest | `review-comments` without a PR number reads every pull request closed since a cursor (first run: 90 days; `--since`, `--limit`), oldest first, with no model call; the `harvest-reviews` skill previews it, runs it and walks the user through the queue, never accepting on its own. Schedule: a local cron line or systemd timer ([review-comments.md](review-comments.md#schedule-a-harvest)); CI is not a fit because the store and queue are local. | In review (PR #68) |
| 18b. Corrections from commit history | `corrections` (a pull request, `--range` or `--history`) pairs each rewritten line with the commit that added it, through git blame and no model call, and records `commits` and `embedded` evidence. It drafts no rule: a changed line does not say whether it was a mistake or a migration. Pairing reviewer findings with the commits that answered them is not built. See [corrections.md](corrections.md). | In review |

## Experiments

| Experiment | State |
| --- | --- |
| Prompt-intent classifier | Built behind the cargo feature `intent`, off by default and wired to nothing. It finds 0 of 25 rule-request and 0 of 25 correction test rows at a false-positive rate of 5% or less ([research](research/intent-classifier.md)). Regex signals stay the capture path. |
