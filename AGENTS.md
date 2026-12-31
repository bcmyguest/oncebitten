# AGENTS.md

Rust crate `oncebitten`: a binary and a library, both named `oncebitten`. The build plan and settled decisions live in [PLAN.md](PLAN.md). Read it before changing structure.

## Commands

```sh
cargo build
cargo test
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
```

Run all four before a commit. CI runs the same commands, with the two capture timing tests in a step of their own so that the rest of the suite cannot slow them.

Integration tests build into one binary, `it`. Run one former file's tests by module path:

```sh
cargo test --test it steer_shell::
```

These scripts run a release binary end to end in a scratch repository. CI runs `first-run.sh`; it does not run the other two, because `e2e.sh` needs `pre-commit` and `jq` and `e2e-live.sh` needs signed-in agent hosts.

```sh
cargo build --release
scripts/e2e.sh        # rules, replay, check, gate, exceptions, steer, capture, proposals, doctor; no agent host
scripts/first-run.sh <dir>  # a newcomer's first run from the release tarball in <dir>, in a clean container; needs Docker
scripts/e2e-live.sh   # real Claude Code sessions: capture, background triage, accept, gate, steer deny; spends model calls
```

## Layout

- `src/config.rs`: layered configuration loader, validation, origin rendering.
- `src/rule.rs`: rule directory schema and loader (`rule.toml`, check file, fixtures).
- `src/registry.rs`: resolves local, project, source and example rules into qualified ids; precedence and overrides. The rules for every directory resolve apart from them.
- `src/sources.rs`: source clone location and `git` invocations.
- `src/lockfile.rs`: `.oncebitten/rules.lock` read and write.
- `src/rules.rs`: `rules sync`, `rules list` and `rules validate` logic, including `--ci` checks; `Home`, the repository or the config folder a draft is for. `tests/it/everywhere.rs` covers the rules for every directory and a source that is missing.
- `src/proof.rs`: `proof.json` in a rule directory: directory hash, validity, writing a proof after a local, OpenShell or matcher replay.
- `src/checker.rs`: what `oncebitten-checker` checks and prints; the gate calls it in process.
- `src/replay.rs`: verdicts from a rule's fixtures and corpus. `src/replay/host.rs`: the backends that run on this machine, with their limits (`Bounded`: one checker process per file; `InProcess`: the gate's rerun). `src/replay/openshell.rs`: the sandbox. `tests/it/replay_host.rs` covers the host backends and the gate's rerun.
- `src/gate.rs`: `gate pre-commit|pre-push|pr`: range of changed paths, proof checks with a rerun of the fixtures, baseline filtering. Reuses `src/check.rs`.
- `src/base.rs`: what the gate judges with: the base commit's (`gate pr`) or the pushed commit's (`gate pre-push`) `.oncebitten/` and its sources at the locked commits, exported to a temporary directory; also the notes on what the pull request changes there. `tests/it/gate_base.rs` tries to sneak violations past it: add a case there for every new input that decides a finding.
- `src/commit.rs`: what `gate pre-push` judges: the pushed commit's files, read through one `git cat-file --batch`; native rules run in the folder when it holds exactly that commit, else in a temporary checkout. `tests/it/gate_commits.rs` covers it: a change in the folder must never decide a finding. `tests/it/gate_staged.rs` covers `gate pre-commit`, which judges the staged files as a commit no ref names.
- `src/live.rs`: the per-file scan shared by the language server and the post-edit hook: ast-grep on the given text, native rules with `{files}`, diff rules against the default branch's merge-base, cheapest first under an optional deadline; drops baselined and excepted findings with `gate::apply_baseline` and `exceptions::apply`. `docs/lsp.md` has the behavior.
- `src/lsp.rs`: `oncebitten lsp`, an opt-in stdio language server on `lsp-server`: runs `live::scan_file` on each opened, changed or saved file and publishes diagnostics. No plugin registers it. `tests/it/lsp.rs` drives it over stdio.
- `src/post_edit.rs`: `oncebitten post-edit`: reads a post-tool payload (`host::normalize_edit`), runs `live::scan_file` on the written files within a 2 s budget and prints the host's output (claude `decision: "block"`, codex and copilot `additionalContext`, pi `context`). `src/hooks.rs` installs it; `packaging/pi/oncebitten-post-edit.js` is the pi extension. `tests/it/post_edit.rs` covers it.
- `src/shell_edits.rs`: which files a shell command changed: the steer hook notes its start (`begin`), the post-edit hook asks git what changed since (`changed`), leaving out what git itself brought; `Told` holds the findings each session heard. `tests/it/shell_edits.rs` covers it; `docs/lsp.md` ("Shell commands") has the behavior.
- `src/baseline.rs`: `.oncebitten/baseline.json` and the gitignored `baseline.local.json` (entries of `local/` rules) entries, counts, reading (union outside CI) and writing. `gate::current_baseline` backs `baseline update`.
- `src/known.rs`: which ast-grep findings the baseline covers: counts identical matches against the entry, the commit the change starts from and `git blame`. The gate, the hook and the language server share it. `tests/it/baseline_counts.rs` covers it.
- `src/edits.rs`: which match of a changed file is a known one, edited in place: line diff for the place, token share for the code. `known.rs` uses it.
- `src/ignores.rs`: `oncebitten-ignore <rule>: <reason>` comments: reading them with tree-sitter (in shell scripts with `src/shell.rs`, for the steer hook), the lines they cover, dropping findings, the warnings. Applied by `check`, `gate`, `baseline update` and `src/live.rs`; `docs/lifecycle.md` has the behavior and `tests/it/ignores.rs` covers it.
- `src/exceptions.rs`: `.oncebitten/exceptions.toml`: parsing, expiry, matching findings, appending entries. Applied by `check`, `gate` and `baseline update`.
- `src/learning.rs`: whether background triage may run (the person's yes, or a store from before `setup` asked), the question `setup` asks, and `setup --learn`. `tests/it/learning.rs` covers it; `docs/install.md` describes it.
- `src/lifecycle.rs`: `rules retire`, `rules rollback` and `rules promote`: in-place `rule.toml` status and mode edits for project and local rules.
- `src/starter.rs`: the in-process scan `setup` ends with: which shipped starter rules fit the tracked files and what they find, within 3 seconds.
- `src/setup/left.rs`: what `setup --remove` leaves: other repositories the store names, the records `--purge` deletes, and the command that removes the programs per install route. `tests/it/setup_left.rs` covers it; `docs/install.md` ("Uninstall") documents it.
- `src/setup/created.rs`: the record, beside the store, of agent settings files that setup created, so `setup --remove` deletes one that ends up empty.
- `src/setup.rs`: `oncebitten setup`: host detection (also used by `doctor`), plugin records per host, the hook plan (the `hooks install` code run on a scratch copy), the trial of each preset, the pre-push script, and with `--share` the `.pre-commit-config.yaml` gate merge and the runner's install. `src/main.rs` `run_setup` prints the plan, asks once and applies it. `tests/it/setup.rs` covers it with a fake HOME and stub binaries on `PATH`; `docs/install.md#setup` has the behavior. `src/setup/remove.rs`: `setup --remove`, which plans from the files as they are, so it also undoes older versions; `packaging/git/pre-push.sh` is what the `oncebitten-gate-system` hook runs.
- `src/init.rs`: `oncebitten init` tool detection, preset choice, config merge and personal-mode exclude line. `tests/it/init.rs` covers it.
- `src/doctor.rs`: `oncebitten doctor` read-only checks. Reuses the config, lockfile, rule, proof, exception, hook and store loaders.
- `src/codex_trust.rs`: which of oncebitten's Codex hooks Codex skips, from the `hooks.state` hashes in its `config.toml`; `doctor` and `setup` report it. `tests/it/codex_trust.rs` covers it with hashes Codex printed.
- `src/triage/shape.rs`: which part of a recorded command a drafted rule looks for: program and subcommand, or the flag, word or wildcard that is the mistake. `tests/it/command_shape.rs` covers it; `docs/proposals.md` describes it.
- `src/forge.rs`: `Forge` trait (find open PR, open PR, read PR text) with `gh`, `glab` and `az repos` backends, chosen from the `forge` key or the `origin` remote. `tests/support/fake_forge.rs`: the `fake-forge` test binary, copied as `gh`, `glab` or `az`. `tests/it/forge.rs` covers it. `tests/support/fake_host.rs`: the `fake-host` test binary, copied as `claude` (`claude.cmd` on Windows); `tests/it/triage_cli_host.rs` runs the CLI against it.
- `src/reviews.rs`: `review-comments <pr>`: themes from review comments read through `Forge::review_comments`, recorded as `review-comment` evidence, drafted as diff, ast-grep or judge proposals. `tests/it/review_comments.rs` covers it; `docs/review-comments.md` has the flow.
- `src/review_agent.rs`: `review-agent [name]` and the review agent step of `setup`: the known agents by GitHub account id, their comments' prose, detection, the preview and the `reviews.agents` setting. `tests/it/review_agent.rs` covers it.
- `src/review_draft.rs`: `review-agent --draft`: the size estimate, the tool-less model call over the chosen agents' findings, and the checks that drop unsafe drafts.
- `src/history.rs`: `learn --history`: reads past Claude Code transcripts through capture's code, counts what it leaves out, ranks the mistakes and files each with its project. `src/history/trees.rs`: what proves which repository a deleted folder was a git worktree of; without proof the session stays out. `capture::draft_history` starts the runs; `proposals::confine` keeps other projects out of a run. `tests/it/history.rs` covers it; `docs/install.md` describes it.
- `src/harvest.rs`: `review-comments` without a PR number: `--since` parsing, the window from the cursor, and the order closed PRs are read in. `Forge::closed_prs` lists them; `Store::review_cursor` and `advance_review_cursor` keep the cursor. `tests/it/review_harvest.rs` covers it.
- `src/corrections/`: `corrections <pr>|--range|--history`: `git.rs` (log, `-U0` diff, blame), `shape.rs` (edit classifier, normalised shapes, dropped calls), `mod.rs` (pairs and kinds), `learn.rs` (themes, evidence; no drafts), `cli.rs` (entry point and output). `tests/it/corrections.rs` covers it; `docs/corrections.md` has the flow.
- `src/redact.rs`: removes known secret formats: `redact` for prose, `tokens` for code. Text is cleaned when it is stored and again when it leaves the machine (`delivery.rs`, `forge.rs` `open`, prompt builders, `ProcessRunner`, `decide.rs`); a new way out must do the same. `tests/it/redact.rs` covers it.
- `src/delivery.rs`: `proposals deliver` (PR commit or rules-repo branch), its preview and its refusal of rule files that may hold a secret. `tests/it/delivery.rs` covers it. `docs/proposals.md` has the flow.
- `src/attachments.rs`: pure matcher for attachment links in PR text; `gate pr` uses it for diff rules. `tests/it/gate_attachments.rs`.
- `src/precision.rs`: judge precision: cases from a rule's fixtures and corpus, scores, `precision.json`, and the gate `gate pr` and `doctor` apply. `src/engine/decide.rs`: the `hs-decide` judge backend (`POST /v1/systemone`). `bench/judge/Dockerfile`: the CPU hs-decide-1-flash server. `tests/it/judge_precision.rs` covers them with a fake server.
- `src/suggest.rs`: `oncebitten suggest`: guidance files, rule summaries, the prompt and schema, the read-only claude and codex calls, candidate parsing, duplicate checks and queueing as `suggestion` evidence. `tests/it/suggest_cli.rs` runs the CLI against the `fake-host` binary; `docs/suggest.md` has the flow.
- `src/suggest/fixes.rs`: `suggest --fixes`: the weekly run over merged fix pull requests, its input limits, cost line and prompt. `Store::fix_run` keeps where it stopped. `tests/it/suggest_fixes.rs` covers it.
- `src/main.rs`: CLI (`init`, `suggest`, `config show`, `config path`, `rules sync|list|validate|retire|rollback|promote`, `check`, `lsp`, `replay`, `gate`, `baseline update`, `exception add|list`, `doctor`, `capture`, `hooks install|uninstall`, `evidence list|show|reject`, `judge eval`).
- `src/lib.rs`: library root.
- `src/store.rs`: SQLite event store (`events`, `signals`, `rejections`, `proposals`, `decisions`, `steer_pending`). Events expire; see `docs/evidence.md`.
- `src/fires.rs`: how often each rule fired (`rule_fires`), and the calls the steer hook refused (`refused_calls`), which no capture event holds; `stats` and `doctor` show them. `tests/it/rule_fires.rs` and `tests/it/refused_calls.rs` cover it; `docs/stats.md` describes it.
- `src/evidence.rs`: clusters signals into mistake classes, independent session counts, rejection memory. Backs `evidence list|show|reject`.
- `src/signal.rs`: signal kinds and pure derivation from an event and its session history.
- `src/said.rs`: what the agent last said before a prompt, from the transcript its host's payload names (claude, codex, cursor); `src/history.rs` takes its text rules for past sessions. `tests/it/agent_words.rs` covers it; `docs/capture.md` ("Agent messages") documents it.
- `src/reaction.rs`: whether a prompt with a correction phrase answers the agent or sets work. `tests/it/correction_quality.rs` measures it on the labelled prompts in `tests/fixtures/corrections/`; do not tune it on `heldout.json`.
- `src/host.rs`: per-host hook payload to normalized event (claude, codex, cursor, copilot, opencode, pi).
- `src/capture.rs`: capture pipeline behind `oncebitten capture`.
- `src/hooks.rs`: installs and removes capture and steer hooks for every host.
- `src/intent.rs`: experimental prompt-intent classifier, compiled only with the cargo feature `intent` and called by nothing in the binary. `bench/intent` and `docs/research/intent-classifier.md` hold its measurements; regex signals in `src/signal.rs` stay the capture path.
- `src/steer.rs`: steer rules: normalized event, trigger matcher, replay, per-host output, `oncebitten steer`, `at = "stop"` reminders held in the store until the host's stop event, and the session-start notice of waiting proposals. `src/host.rs` `normalize_steer` maps payloads onto its events and `normalize_boundary` maps session-start and stop payloads.
- `src/shell.rs`: shell command-line reader for steer `command` triggers, pure unless `parse_with` gets a file reader: splits a line into simple commands with their redirections, peels launchers, shells' `-c` scripts, `eval`, `find -exec` and `git` global options, collects the text behind opaque programs for `on_opaque`, records which commands a pipe joins for `piped_into`, and keeps each command with its here-document bodies for `contains`. `tests/it/steer_shell.rs` holds its fixtures.
- `src/scripts.rs`: finds and reads the script files and `package.json` scripts a command line runs, with the limits on size, count, memory and time, for the live steer hook only. `tests/it/steer_scripts.rs` covers it.
- `src/drafting.rs`: `oncebitten draft code|command`: builds a rule from a sentence and examples, tests it in process and queues it through `suggest::record_entry`; also the prompt hint the steer hook adds when a person states a rule. `tests/it/draft_cli.rs` covers it; `docs/proposals.md` ("Write a rule yourself") and the `new-rule` skill document it.
- `src/draft_diff.rs`: `oncebitten draft diff`: turns `--changed` and `--needs` into globs and makes the examples from them and the tracked files; `drafting.rs` tests and queues it. `tests/it/draft_diff.rs` covers it.
- `src/pattern_advice.rs`: what `draft code` says about a pattern: a whole one for a fragment, the imports it misses, the qualified or short form of a dotted name, the linter setting that covers it. `tests/it/pattern_advice.rs` covers it.
- `src/linter_setting.rs`: `proposals linter`: edits a ruff TOML file or an ESLint flat config of a known shape, runs the linter on the rule's examples and puts the file back on a failure. `tests/it/linter_setting.rs` covers it.
- `src/spellings.rs`: the tables of other spellings `draft command` tries a rule on (`pip3`, `npm i`; `DANGEROUS` for `git push -f`, `rm -fr` and the like; `CLOSER` for bad examples that delete more), what may stand between a program and its subcommand, and the regex that covers them. `draft::default_trigger` uses it for every drafted command rule, and `--exact` turns it off. `tests/it/spellings.rs` covers it.
- `src/named.rs`: command rules for a command without a row in `spellings.rs`: narrowed to the branch, file or word the sentence names, tried on nearby commands and on the shapes any command can take (`SHAPES`). Add a row to `spellings.rs` only for a true alias, never for a new command. `tests/it/draft_cli.rs` covers it.
- `src/pipes.rs`: when `draft command` makes a rule about a pipe (`piped_into`), what may stand after the pipe, and the forms it tries. `tests/it/draft_cli.rs` covers it.
- `src/approval.rs`: who may accept a proposal: a person at a terminal no agent runs, or the permission prompt the steer hook raises for `proposals accept`. `tests/it/approval.rs` covers it; `docs/proposals.md` ("Who can accept") documents it.
- `docs/steer.md`: steer rule format, fixtures, the steer hook and what each host supports. Keep it in step with `src/steer.rs`, `src/shell.rs`, `src/host.rs` and `src/hooks.rs`.
- `tests/it/steer.rs`, `tests/it/steer_gate.rs`, `tests/it/steer_hook.rs`, `tests/it/steer_shell.rs`, `tests/it/steer_scripts.rs`, `tests/it/hooks_steer.rs`: steer schema, matcher, proof, gate, hook output and install tests.
- `tests/it/main.rs`: the one integration test binary (`autotests = false` in `Cargo.toml`). Each file under `tests/it/` is a module; add a new test file there and declare it in `main.rs`.
- `tests/it/config.rs`: loader tests (precedence, merge, validation). `tests/it/cli.rs`: binary tests.
- `tests/it/proof.rs`: proof hash, validity and `replay` CLI tests. `tests/it/gate.rs`: `gate` CLI tests. `tests/it/baseline_cli.rs`: `baseline update` tests. `tests/it/support.rs`: shared temp git repo helper for the newer CLI tests, plus `write_script` and `install_binary`, which put executables on disk without a write handle in the test process (see below).
- `tests/it/rule.rs`, `tests/it/registry.rs`: rule schema and resolution tests. `tests/it/sources.rs`: clone, sync and lockfile tests, using local git repos. `tests/it/rules_cli.rs`: `rules` subcommand tests.
- `docs/configuration.md`: settings reference. Keep it in step with `src/config.rs`.
- `docs/rules.md`: rule format, ids, overrides, lockfile and commands. Keep it in step with `src/rule.rs`, `src/registry.rs`, `src/rules.rs` and `src/proof.rs`.
- `tests/it/store.rs`, `tests/it/signal.rs`, `tests/it/host.rs`, `tests/it/hosts.rs`, `tests/it/capture.rs`, `tests/it/hooks.rs`, `tests/it/hooks_hosts.rs`, `tests/it/hooks_scope.rs`, `tests/it/packaging.rs`, `tests/it/home.rs`: capture pipeline tests.
- `packaging/`: plugin manifests, hook files and the opencode and pi scripts. `packaging/<host>/bin/oncebitten` is the release launcher and `packaging/<host>/scripts/install.sh` a byte copy of `install.sh`, identical in every plugin; edit the claude copy and `install.sh`, then copy. `packaging/pi/package.js` is the pi package entry: everything from `const TIMEOUT_MS` on must match `packaging/pi/oncebitten.js`. `packaging/claude/skills/new-rule/SKILL.md` is the Claude Code skill for writing a rule by hand; keep it in step with `docs/rules.md` and `docs/steer.md`. `packaging/claude/skills/harvest-reviews/SKILL.md` runs the review harvest and reviews its proposals with the user; keep it in step with `docs/review-comments.md` and `docs/proposals.md`.
- Marketplaces: `.claude-plugin/`, `.agents/plugins/` (codex), `.github/plugin/` (copilot), `.cursor-plugin/` `marketplace.json`; `package.json` is the pi package manifest. `install.sh`, `install.ps1`: release installers. `.github/workflows/release.yml`: builds and publishes release binaries on a `v*` tag. `docs/install.md`: keep it in step with these. `tests/it/packaging.rs` covers versions, the marketplace and the installers. `tests/fixtures/`: real host payloads, scrubbed.
- `packaging/npm/oncebitten/`: the single npm package. `lib/launch.js` downloads `oncebitten-<triple>.tar.gz` from the GitHub Release on first run (`ONCEBITTEN_RELEASE_URL`, `ONCEBITTEN_CACHE_DIR`), verifies its SHA-256 and caches it; `lib/launch.test.js` and `scripts/npm-package.test.mjs` run with `node --test`. `scripts/npm-package.mjs` packs it; `scripts/fresh-project.sh` smoke-tests it.
- `docs/gate.md`: gate stages, ranges, proofs, baseline, exceptions, exit codes. Keep it in step with `src/gate.rs` and `src/baseline.rs`.
- `docs/lifecycle.md`: warnings, ignore comments, exceptions, changing a rule (`draft --replaces`), retire, rollback. Keep it in step with `src/exceptions.rs` and `src/lifecycle.rs`. `tests/it/exceptions.rs`, `tests/it/lifecycle.rs` and `tests/it/warn_rules.rs` cover them.
- `docs/doctor.md`: doctor checks and their levels. Keep it in step with `src/doctor.rs`. `tests/it/doctor.rs` covers it.
- `.pre-commit-hooks.yaml`: the `oncebitten-gate` pre-commit hook. `templates/`: CI gate jobs (GitHub Actions, GitLab CI, Azure Pipelines). `tests/it/gate.rs` checks both call real commands.
- `docs/capture.md`: signals, host support, hook install. Keep it in step with `src/signal.rs`, `src/host.rs` and `src/hooks.rs`.
- `docs/evidence.md`: clusters, counts, provenance, rejections. Keep it in step with `src/evidence.rs`. `tests/it/evidence.rs` covers library and CLI.
- `docs/roadmap.md`: milestones and step status. Keep it in step with PLAN.md "Steps" and "Milestones and review".
- `site/`: the website. `/` is the product page (`site/src/pages/index.astro`, styles in `site/src/styles/landing.css`); every quoted output there comes from one recorded run, so record a new run before changing it. `/docs/` is the Starlight docs site built from `docs/*.md`; the older `/<slug>/`, `/<slug>.html` and `/<slug>.md` URLs still work (`site/src/lib/moved.ts`, `site/src/pages/[...path].md.ts`). `site/scripts/lib/docs.mjs` `PAGES` lists every page and the sidebar; add a new doc there. `cd site && pnpm test && pnpm build` checks links. Diagrams: write the source as `docs/diagrams/<name>.mmd`, run `cd site && pnpm diagrams` to render `docs/media/<name>.svg` and `<name>-dark.svg` in the site theme, commit both, and embed them with the `<picture>` block from `docs/proposals.md`; `pnpm test` rejects ```` ```mermaid ```` fences in docs and unpaired renders. The logo is `docs/media/icon.svg` and `icon-dark.svg`; after changing it, the palette or the tagline, update `site/public/favicon.svg` and run `cd site && pnpm og` to render the link previews (`site/public/og.png`, and `docs/media/social.png`, which is uploaded by hand in the GitHub settings) and the README picture (`docs/media/refused.png`). `.github/workflows/site.yml` tests and builds it on a pull request; `.github/workflows/pages.yml` deploys it to https://oncebitten.dev/.
- `docs/research/`: written by other agents. Do not edit.

## Conventions

- Place constants before function and struct definitions in each file.
- Write no comments that explain what code does. Comment only a non-obvious why.
- Write the minimal code that solves the problem.
- Never special-case test inputs or hardcode expected values to pass a test.
- Tests use temp directories and pass `Inputs` with `HOME` and `XDG_CONFIG_HOME` set to temp paths. Never read the real `~/.config`.
- All integration tests share one process and run on parallel threads. Never call `std::env::set_var`, `set_current_dir` or mutate other process-wide state; pass env to child processes instead. Write an executable a test spawns with `support::write_script` or `support::install_binary`: a write handle in the test process leaks into another thread's fork, and spawning the file then fails with "Text file busy" on Linux.
- Platforms: Linux, macOS and Windows are all supported. The binary contains no shell-specific code. Tests must pass on all three.
- Commit messages: short Conventional Commits subject, trailer `Assisted-by: Claude:<model-id>` naming the model that wrote the change, no `Co-Authored-By`.
