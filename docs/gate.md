# Gate

`oncebitten gate` blocks a push or a pull request that adds a violation of an active block rule. It has three stages.

| Command | Runs from | Rules load | Missing or stale proof |
|---|---|---|---|
| `oncebitten gate pre-commit --base <ref> [--format text\|json\|sarif]` | a hook you add ([Pre-commit hook](#pre-commit-hook)) | from the base branch, as in `gate pr` | a warning on stderr; the gate continues |
| `oncebitten gate pre-push [--base <ref>] [--format text\|json\|sarif]` | the pre-push hook | from the pushed commit (see [What a push is judged on](#what-a-push-is-judged-on)); a source that is not cloned exits 2 | a warning on stderr; the gate continues |
| `oncebitten gate pr --base <ref> [--format text\|json\|sarif]` | CI, on a pull request | from the base branch (see [Rules come from the base branch](#rules-come-from-the-base-branch)); the checkout must also load as `--ci`, `rules.lock` required | exit 2 |

The pre-push stage runs from a git hook that `oncebitten setup` writes, or through the [pre-commit](https://pre-commit.com) framework, for a team ([Pre-push hook](#pre-push-hook)). The script of `setup` runs `oncebitten gate pre-push --git-hook <remote>`. That form reads the pushed refs from stdin as git gives them: it checks each ref from the commit the remote has, a new branch from its first commit the remote lacks, and skips deleted refs. [prek](https://github.com/j178/prek) 0.1.5 or later (`uv tool install prek`, then `prek install --hook-type pre-push`), `uvx prek install --hook-type pre-push` and `uvx pre-commit install --hook-type pre-push` (uv: `curl -LsSf https://astral.sh/uv/install.sh | sh`) install the same hook; each blocked a violating push with `oncebitten-gate-system` and prek 0.5.0.

## Pre-push hook

`oncebitten setup` writes `.git/hooks/pre-push` on this machine only. Where prek or pre-commit already owns that file, the script goes to `.git/hooks/pre-push.legacy`: both runners run it before their own hooks, with git's arguments and input, and refuse the push when it does (tried with prek 0.5.0 and pre-commit 4.6.0).

When no copy of `oncebitten` is left, the script refuses the push and prints the command that deletes it. From 0.12.0, a script that somebody edited lets the push through instead, with one line that says nothing checked it.

For everybody who clones the repository, `oncebitten setup --share` adds the hook to `.pre-commit-config.yaml` and installs the pre-push hook type. By hand:

```yaml
repos:
  - repo: https://github.com/bcmyguest/oncebitten
    rev: <commit or tag>
    hooks:
      - id: oncebitten-gate
```

```sh
pre-commit install --hook-type pre-push
```

The hook, in this repository's [`.pre-commit-hooks.yaml`](../.pre-commit-hooks.yaml), runs `oncebitten gate pre-push` once per push (`pass_filenames: false`, `always_run: true`, `stages: [pre-push]`). It needs pre-commit 3.2.0 or later, the first release with the `pre-push` stage name. `verbose: true` shows the output of a push that passes, because pre-commit hides it otherwise and `warn` rules would go unseen; a hook you wrote yourself needs that line too.

It uses `language: rust`. On first use pre-commit clones this repository and runs `cargo install --bins --root <env> --path .` in it, which builds `oncebitten` and `oncebitten-checker` into a cached environment (source: `pre_commit/languages/rust.py`, read in pre-commit 4.6.0). It uses the `cargo` on `PATH`, or installs rustup when there is none. The build compiles tree-sitter grammars, so it needs a C compiler. `language: rust` works for anyone with a Rust toolchain or network access.

`oncebitten-gate-system` runs the `oncebitten` on `PATH` and builds nothing. Install the binary first with `install.sh` or `install.ps1` (see [install.md](install.md)), at a version that matches `rev`. It is a small `sh` script (`language: script`): when `oncebitten` is gone it still refuses the push, and says how to install it again or which file to edit. Git for Windows brings the `sh` for a push; `prek run` or `pre-commit run` from PowerShell needs `sh` on `PATH`.

Checked by running `pre-commit try-repo <this repo> oncebitten-gate --hook-stage pre-push --from-ref <a> --to-ref <b>` with pre-commit 4.6.0 on Linux.

## Pre-commit hook

`oncebitten gate pre-commit --base origin/main` checks before a commit what [`gate pr`](#rules-come-from-the-base-branch) checks in CI. It judges the files you staged and the branch's earlier commits, with the rules, config, baseline and exceptions of `origin/main`, so a rule weakened on the branch still gates. Changes you did not stage do not count.

You add this hook yourself. As a plain git hook, in an executable `.git/hooks/pre-commit`:

```sh
#!/bin/sh
exec oncebitten gate pre-commit --base origin/main
```

Through pre-commit or prek, with `oncebitten` on `PATH`:

```yaml
repos:
  - repo: local
    hooks:
      - id: oncebitten-pre-commit
        name: oncebitten gate
        entry: oncebitten gate pre-commit --base origin/main
        language: system
        stages: [pre-commit]
        pass_filenames: false
        always_run: true
        verbose: true
```

- It does not fetch: the rules are those of `origin/main` at your last `git fetch`.
- It leaves to `gate pr`: judge rules, rules with `[needs]`, evidence attached to a pull request, and whether the rules you changed are fit to merge. Local rules do not run.
- A linter rule (`native`) runs in a temporary checkout of the staged files.
- `git commit --no-verify` skips it, and an agent can edit the hook. Only a required `gate pr` in [CI](#ci) is out of its reach.

## What a push is judged on

`gate pre-push` judges the commit git is about to send. It reads the files from git's objects, so an uncommitted, staged or untracked change neither hides nor causes a finding. `oncebitten check` reads your working tree instead: use it to try a fix or a rule before you commit.

| Push | Judged |
|---|---|
| a branch, checked out or not, from any worktree | its tip, against the commit the remote has |
| a new branch, or a detached commit | its tip, from its first commit the remote lacks |
| several refs | each at its own commit; the push is refused when one fails |
| a tag | the commit it leads to; a tag on a file or a tree is named in a warning and not judged |
| a deleted ref | nothing: it sends no files |
| a push that holds the root commit | from the branch's upstream on another remote, else every file of the commit |
| from a shallow clone | the same; where the parent of the first new commit is missing, every file of the commit |

Only the last commit of each ref is judged, as in a pull request: a violation that a later commit of the same push removes passes.

When a finding is gone from your folder, the refusal says where the fix is:

```text
src/app.py is fixed in your folder but not in the commit you are pushing; commit the fix
```

**Which rules judge.** The shared rules, `config.toml`, `rules.lock`, `baseline.json` and `exceptions.toml` come from the pushed commit, so an uncommitted edit to them does not count; the gate names such an edit in a warning. A commit that holds none of these files, such as a branch older than the rules or a repository where `.oncebitten/` is not committed, is judged with the ones in your folder. Local rules, their entries in `baseline.local.json` and the exceptions for `local/<id>` rules always come from your machine; an entry for a shared rule in `baseline.local.json` does not count. A source is read at the commit that the pushed `rules.lock` names, else as it is cloned here. Your user configuration applies as everywhere.

**File contents.** Code pattern rules see each file as a checkout would, except that line endings stay as committed. A symlink is judged by the file it leads to inside the commit; a link that leads out of the repository or to a directory is skipped. A submodule holds no files of this repository and is skipped. A file under a git filter, such as Git LFS or git-crypt, goes through that filter. When Git LFS is not set up, the gate warns which files it knows only by their pointer; when a filter fails, or a file is not UTF-8, the rule could not run and the push is refused. Before git 2.41 the filter settings come from the `.gitattributes` in your folder.

**Rules that run a program** (`native`) need files on disk. The program runs in your folder when that holds exactly the pushed commit: `HEAD` is that commit, and `git status` lists no change and no untracked file (an untracked `.oncebitten/` aside). Otherwise the gate makes a temporary checkout of the commit with `git worktree add`, links into it what git ignores, such as `node_modules`, `.venv` and `.env`, runs the program there, removes the checkout, and prints a warning. The checkout costs the time git needs to write every file, once per ref; a clean folder costs nothing. In a checkout:

- A package that is installed from your folder (`pip install -e .`, an npm workspace link) is read as it is in your folder, not as committed.
- Submodules are empty.
- A program that writes into an ignored directory, such as `npm install` into `node_modules`, writes into the one in your folder, as it would there.
- A program that needs an uncommitted file that git does not ignore cannot find it. When it then cannot run, the push is refused, and the message says where it ran.
- When git cannot make the checkout, or the links to ignored files (Windows asks for the right to make symlinks), the rule could not run and the push is refused.

A gate that is killed can leave a stale entry in `git worktree list`; `git worktree prune` removes it.

**Through pre-commit or prek.** Both name the pushed commits, and the gate judges those, whatever the runner does with your uncommitted changes. pre-commit puts unstaged changes away while hooks run, so the line about a fix in your folder can be missing. For a push of several refs, both name only the first one that has something new (tried with pre-commit 4.6.0 and prek 0.5.0), so the gate cannot judge the others and cannot say so. `oncebitten setup` writes a script beside them that gets every ref from git ([above](#pre-push-hook)); without it, push one ref at a time or rely on `gate pr`.

## CI

`templates/` holds a gate job for three CI systems. Each checks out full history, installs the release binary with `install.sh` from the release's tag, pinned with `ONCEBITTEN_VERSION`, and runs `oncebitten gate pr --base origin/<target branch>`.

| File | Target branch from | Make it required |
|---|---|---|
| [`templates/github-actions.yml`](../templates/github-actions.yml) | `github.base_ref` | branch protection: require the check `oncebitten gate` |
| [`templates/gitlab-ci.yml`](../templates/gitlab-ci.yml) | `CI_MERGE_REQUEST_TARGET_BRANCH_NAME` | merge request setting "Pipelines must succeed" |
| [`templates/azure-pipelines.yml`](../templates/azure-pipelines.yml) | `System.PullRequest.TargetBranch`, `refs/heads/` stripped | Azure Repos: build validation policy; GitHub: require the check |

Pin the install with `--rev <commit>` so the gate does not change under you. The templates have not run on GitLab or Azure; `tests/it/gate.rs` checks only that each one calls `oncebitten gate pr --base`.

`gate pr` needs `.oncebitten/rules.lock` committed, even with no sources: run `oncebitten rules sync` once and commit the file. A project with rule sources needs each clone at its locked commit before the gate runs: run `oncebitten rules sync --frozen` before `gate pr`. It checks out the locked commits, fetching one only when the clone lacks it. It never writes the lock and exits 2 when it cannot. Plain `rules sync` moves the lock to `rev` or `origin/HEAD`, so CI does not run it. The shipped templates and this repo's `ci.yml` run the frozen sync before the gate.

This repository runs the gate on its own pull requests: the `gate` job in `.github/workflows/ci.yml`, check name `oncebitten gate`.

## Rules come from the base branch

`gate pr` judges a pull request with the rules, `config.toml`, `rules.lock`, `baseline.json` and `exceptions.toml` of the commit `--base` names. An edit to any of them in the pull request takes effect after the merge, so deleting or weakening a rule, baselining a violation or adding an exception does not let that pull request's violation through. The gate prints one line per change to stderr:

```
note: this pull request removes the rule py-utcnow, which still gates here; it takes effect after the merge
note: this pull request changes .oncebitten/baseline.json (+3 -0 entries); it takes effect after the merge
```

Rules come from the tip of the base branch, not from the merge base, so a branch cut before a rule existed is judged by that rule too. The checked paths still start at the merge base. `check` and the hooks read your checkout: try a new rule with `oncebitten check`, or commit it and run `oncebitten gate pre-push --base origin/main`, which judges with the rules of `HEAD`.

The pull request's own `.oncebitten/` must also be fit to merge, because it judges the next pull request: it has to load, and each of its active rules needs a valid [proof](#proofs). Otherwise the gate exits 2, except that a `warn` rule without a valid proof only prints a warning. When the pull request changes a file under `.oncebitten/`, the gate loads and proves the committed version, exactly as the next gate will. `.oncebitten/`, `rules/`, everything in `rules/` and the four files must be regular files and directories: a symlink or submodule there exits 2, because its target could be a file any pull request can edit.

| Pull request | Result |
|---|---|
| adds the first rules | no rule on the base, so none gates. The gate prints a warning, checks the new rules' proofs, and the next pull request is gated |
| adds or activates a rule | the rule's proof is checked; its findings block from the next pull request on |
| fixes code and weakens a rule for it | blocked. Merge the rule change first, then the code |
| adds an exception or baseline entry, or retires a rule, for its own violation | blocked. Merge that change first, where a reviewer sees it alone |
| renames a rule | reported as one rule removed and one added; the old one gates until the merge |
| fixes a baselined violation and drops its entry | passes. The base's entry is unused, and gone after the merge |
| adds an [`oncebitten-ignore` comment](lifecycle.md#ignore-a-rule-at-one-place) for its own violation | passes, with a warning that names the rule, the line and the reason |
| renames a file with baselined violations | passes: the base's entries follow a rename that `git diff -M` detects. Exceptions name globs and do not follow |
| removes a linter that a native rule runs | the rule cannot run, exit 2. Install the linter in the CI job, or merge the rule's retirement first |
| repairs a rule on the base whose proof is stale | passes: only the pull request's proofs count |

Two pull requests that each pass can still merge into rules that do not load together: one adds a rule with `overrides = "shared/foo"`, the other moves `rules.lock` to a commit without `foo`. Require branches to be up to date before merging, or use a merge queue, so the gate sees the result of both.

When the base's own rules do not load, every pull request exits 2 with `the rules of the base ... cannot be used`, the repair included. To recover, commit the repair and run `oncebitten gate pre-push`, which judges with the rules of that commit, then have somebody who may bypass the check merge it.

A rule source is read at the commit the base's `rules.lock` pins, whatever the pull request does to the lock or the URL. When no clone in the data directory has that commit, the gate fetches it into a separate bare repository, `sources/.pinned.git`; when it cannot, it exits 2.

What the base does not protect:

- The CI job itself. A pull request can edit the workflow file that calls the gate, unless the job is defined outside the repository.
- The linter itself, when a dependency file of the pull request picks its version. A native rule runs the linter on `PATH`, else the project's own from `.venv/bin` (Windows: `.venv\Scripts`) or `node_modules/.bin`. It never runs one from a directory in which git tracks files.
- What a native rule reads from the checkout: the linter's configuration, such as `ruff.toml`, and any script. When the command names a file the pull request changes, the gate prints `warning: <id> runs <file>, which this pull request changes: review that change`.

Require a review for both, for example with `CODEOWNERS` on `.github/workflows/`, `.oncebitten/` and the linter configuration.

## A refused push

After the findings, `gate pre-push` prints one line per rule that stopped the push:

| The rule | The line names |
|---|---|
| found something | the `oncebitten exception add` command that lets it through for 30 days, if the rule is wrong there; it asks a person for a yes. From 0.16.0, for a code rule, also the comment that ignores it at one place |
| could not run, its program is missing | how to install the program, and how to turn the rule off |
| could not run for another reason | how to turn the rule off |

A shipped preset goes off when you delete its id from `rules.use_examples`, a project or local rule with `oncebitten rules retire <id> --reason <text>`, and a rule from a source when a project rule overrides it. `oncebitten check` prints the lines for a rule that could not run too. `gate pr` names only the repair, because a pull request cannot turn its own rules off. A shared rule, the config and `exceptions.toml` count as the pushed commit holds them, so commit the change before you push again; the gate says so. When the configuration or a rule does not load, the push is refused as well, and the message points to `oncebitten doctor`.

### Old findings

A code pattern rule (`ast-grep`) reports a finding the [baseline](#baseline) holds as known and lets it pass. A linter rule (`native`) has no baseline. With `{files}` in its command, the linter reads the whole of each file the push changes, so an old finding in a changed file refuses the push; without `{files}` it reads the whole project. `oncebitten setup` therefore leaves a shipped linter preset off while the code breaks it.

## What it checks

The gate runs every rule with `status = "active"` and `mode = "block"` or `"warn"`. A `warn` rule prints `warning: ` before each finding and never changes the exit code, also when it could not run (see [lifecycle.md](lifecycle.md#warnings)); a failing proof of such a rule is a warning too. Steer rules, proposed rules and retired rules do not gate. It reuses the engines of `oncebitten check`, so a finding prints the same way: `<id>: <path>[:<line>]: <message>` on stdout. With `--format json` or `--format sarif` the findings go into the document instead; see [Machine-readable output](#machine-readable-output).

It checks the paths that changed in a range of commits:

| Stage | Range |
|---|---|
| `pr` | `git diff --name-only <merge-base of --base and HEAD> HEAD` |
| `pre-commit --base <ref>` | the merge-base of `<ref>` and the commit about to be made, to the staged files |
| `pre-push --base <ref>` | as `pr`, with `<ref>` |
| `pre-push` | `PRE_COMMIT_FROM_REF` to `PRE_COMMIT_TO_REF` |
| `pre-push`, refs unset | merge-base of `@{upstream}` and `HEAD`, to `HEAD` |
| `pre-push`, no upstream | every file of `HEAD` |
| `pre-push --git-hook <remote>` | per pushed ref, from what the remote has to the pushed commit |

The pre-commit framework sets `PRE_COMMIT_FROM_REF` (the remote's commit) and `PRE_COMMIT_TO_REF` (the local commit) in the pre-push stage. Source: `pre_commit/commands/run.py` and `_pre_push_ns` in `pre_commit/commands/hook_impl.py` (read in pre-commit 4.6.0). It leaves them unset when a push contains the repository's root commit; it then runs hooks on all files and sets only `PRE_COMMIT_LOCAL_BRANCH`; the gate falls back to that branch's `@{upstream}` or every file of its commit.

The gate drops paths under `.oncebitten/rules/` and `.oncebitten/rules.local/`: a rule's `fixtures/bad.*` exists to violate it. `gate pre-push` runs active local rules; `gate pr` never reads the local layer (see [rules.md](rules.md#local-rules)). `rules.lock` and `baseline.json` stay in the range. At `pr` this applies to a file a pull request adds there too: the notes above name each changed rule directory. Untracked files never count. Changed names arrive exactly as git writes them, leading spaces included; a name that is not UTF-8 makes the run could-not-run (exit 2) rather than skip the file. `gate pr` reads the files in the working tree: CI checks out the pull request, so there it equals `HEAD`. `gate pre-push` reads [the pushed commit](#what-a-push-is-judged-on).

The `native` engine runs over the whole repository whatever the range, unless its command has `{files}`: then it sees the range's paths that match its `files` globs. A `diff` rule sees the range's paths.

Rules with `[needs]` (see [rules.md](rules.md#needs)) split by stage. `pr` runs them: an unmet need is could-not-run, exit 2. `pre-commit`, `pre-push` and `check` skip them and print one warning per rule, `<id> skipped: needs <need>`, which does not change the exit code. A judge rule that could not run at `pr` exits 2 unless a live exception covers it on every path (`paths = ["**"]`; see [lifecycle.md](lifecycle.md#exceptions)). Judge rules run only in `pr`, one model call per rule over the range's changed lines in `files` (see [rules.md](rules.md#judge)). A judge finding survives only when its quote appears on the line it cites. The gate prints `warning: judge <id>: dropped <n> ungrounded finding(s)` for each rule that lost findings this way.

## Proofs

The gate needs a valid `proof.json` (see [rules.md](rules.md#proofs)) for each gated `ast-grep` and `diff` rule; at `pr` those are the rules that gate after the merge. Ast-grep and diff rules need a proof. So does every active steer rule: the gate never runs it, but it acts in every agent session, so a stale or unproven one fails `pr` the same way (see [steer.md](steer.md#fixtures-and-proofs)). Native-linter and judge rules are exempt until replay can run their toolchain or model; the gate still runs them. A judge rule has no proof, so replay does not check its precision; a per-rule precision gate is planned.

The proof's `dir_sha256` covers every file in the rule directory except `proof.json`, with `rule.toml` parsed, its `status` key removed, `mode = "warn"` read as `"block"`, and the rest re-serialised canonically. So `status = "proposed"` becomes `"active"`, and `mode = "warn"` becomes `"block"`, without invalidating the proof. Any other change to `rule.toml`, comments and layout aside, makes the proof stale.

The gate does not trust `proof.json`, because anybody can write one. When the file is valid the gate reruns the rule's fixtures itself, with its own checker or, for a steer rule, its own matcher. A rerun that differs or cannot run makes the proof not accepted, and the message says which: `rerun of its fixtures: fixtures/bad.py did not fire`, or `rerun of its fixtures could not run: <reason>`. The rerun runs inside the gate's process, needs no OpenShell and no `oncebitten-checker`, and has the time limits of a [replay](rules.md#replay). It has no memory limit of its own; the gate runs the same rule on the changed files in the same process. For 50 rules with 160 fixture and corpus files it adds 13 to 32 ms (release build on Linux, 2026-12-23).

With `sandbox.runtime = "openshell"` the gate refuses a `local` proof.

A missing, stale or not-proven proof prints `<level>: <id>: <reason>` to stderr. For a `block` rule or a steer rule, `pr` prints `error` and exits 2 after running the rules. For a `warn` rule, and always in `pre-push`, the gate prints `warning` and exits as if the proof were valid.

A shipped example from `rules.use_examples` needs no `proof.json`, also with `sandbox.runtime = "openshell"`: it comes out of the binary, and the rerun of its fixtures is its proof. A copy in `.oncebitten/rules/` needs one like any project rule.

## Baseline

`.oncebitten/baseline.json` lists violations that predate the gate. A finding that matches an entry is known: it does not fail the gate, and the gate prints `not counted, they were there before: <n> known violation(s) matched <file>` to stderr, with each baseline file that held one. A missing file is an empty baseline; a file that does not parse exits 2. Entries of local rules (`local/<id>`) live in the gitignored `.oncebitten/baseline.local.json`, in the same format. Outside CI the gate reads the union of both files, and in a linked worktree also the main checkout's local one; `gate pr` and `--ci` never read the local one.

```json
{
  "entries": [
    {
      "rule": "py-utcnow",
      "path": "src/app.py",
      "sha256": "<SHA-256 of the match>",
      "count": 2
    },
    {
      "rule": "lint-clean"
    }
  ]
}
```

- `rule` is the qualified id that `rules list` prints.
- An `ast-grep` entry has `path`, repo-relative and `/`-separated, and `sha256`, the SHA-256 of the matched source text without the whitespace around each line, with CRLF read as LF. In an entry without `count` it covers the text with its indentation. The line number is not part of the entry, so a known violation stays known when it or the code above it moves. `count` is how many identical matches the file held; [one more is a new violation](#more-matches-than-the-baseline-allows). A copy in another file is new.
- A `native` finding is never baselined. It has no path and no per-match text, so an entry could not tell a known violation from a new one; it could only switch the rule off. Silence a native rule with an exception, which carries a reason and an expiry ([lifecycle.md](lifecycle.md)), or with the tool's own baseline (ruff `noqa`, import-linter `ignore_imports`, pyrefly's baseline file). The gate ignores an entry with `rule` only, which older versions wrote, and prints a warning for each one.

**Upgrading from v0.5.0 or earlier breaks native baselines.** Those versions wrote a `{"rule": "<id>"}` entry that let a native rule through; the gate now ignores it, so a native rule that fired and was baselined fails the gate after the upgrade. Replace each such entry with an exception, for example `oncebitten exception add <id> --paths '**' --reason '<why>' --expires <date>`, or with the tool's own baseline.
- A `diff` finding is never baselined. It belongs to one change, so an entry cannot match it.

### More matches than the baseline allows

For each baselined match, a file may hold the higher of two numbers: the entry's `count`, and the matches the file held before the change. "Before" is the first commit of the [range](#what-it-checks) in both gates, normally the merge base in `gate pr` and the commit the remote has in `gate pre-push`; a run on every tracked file has none. It is the merge base with `origin/HEAD` or the upstream (else `HEAD`) in the edit hook and the language server. `gate pre-push` without `--base`, the hook and the language server also count lines that any remote branch already has, so merging one adds nothing new. A change that ends above that number is refused, and each finding says so:

```text
py-utcnow: src/app.py:9: use datetime.now(UTC) (2 identical matches in this file; the baseline allows 1)
```

The finding names the added line. When git cannot tell which match is the added one, such as a second match on a line that already had one, the gate lists every match of that text in the file.

- Moving, reordering or removing a match passes. So does reindenting one: matches that differ only in the whitespace around their lines count together.
- Removing one match and adding an identical one elsewhere in the file passes, because the number stays the same. When matches were removed earlier, they can come back up to `count` until `baseline update` lowers it.
- Editing the code of a known match passes: see [Edits inside a known match](#edits-inside-a-known-match).
- A renamed file keeps its number in `gate pr`, as its entries follow the rename. `gate pre-push` and the hook do not follow renames: run `baseline update` after one.

### Edits inside a known match

A match whose text changed is still the known one when git-style line matching puts it in the same place and enough of its code is left. For example, `''` becomes `' '` inside an old `.forEach` callback, or an argument is added to an old call. The number of matches never rises this way: each old match stands for one new match at most, the closest one.

| The change | Result |
|---|---|
| the first line of the match is unchanged, and half of the old code is still in it; new code may be added | passes |
| the first line changed too, and half of the code, of the longer version, is the same | passes |
| an edited match, plus another one | the other one is refused |
| a match inside a known match | counted on its own: an edit passes, an added one is refused |
| the old match is deleted, and a similar one is written on the same lines | passes: it cannot be told from an edit |
| the old match moves to another place in the file and changes too | refused, with a note that an old match is gone |
| the old match is replaced by one with little in common | refused, with the same note |
| the old match moves to another file | refused |
| the code was a match before, but the baseline never held it | refused |

"Before" is the same commit as above, so a run on every tracked file knows no edits. After a merge, the edited match stays known until the next `baseline update`, which records its new text and asks a person, as the text is new to the file.

**Entries without `count`.** oncebitten 0.9.0 and older wrote none. Such an entry allows what the file held before the change or, outside `gate pr`, when the baseline was written: at the last commit whose `baseline.json` has no `count` at all, or for the gitignored `baseline.local.json` the last commit before the file's modification time. Accepting another rule keeps that time while the file holds an entry without `count`, so it does not raise what the entry allows. When the file had no match at either point, for example because it was never pushed, `gate pre-push` passes the matches once and prints `warning: the baseline entry for <rule> on <path> has no count`; the next push compares with this one. `gate pr` then allows one match. `baseline update` writes the counts.

**oncebitten 0.9.0 and older cannot read a file with `count`.** They stop with exit 2 and ``unknown field `count`, expected one of `rule`, `path`, `sha256` `` rather than let a repeat through. Upgrade CI and every machine that runs the gate before you commit a file written by a newer version. Files without `count` stay readable by both.

**Merging.** Two branches that raise one entry to different counts conflict in git: keep the higher and run `baseline update`. When both raise it to the same number, git merges them without a conflict and the count is too low for the merged file. Pushing the merge still passes, because the matches of both branches count as already there once each branch is on the remote; run `baseline update` to correct the count. `gate pr` refuses the match a pull request adds, as it does without a merge. If both entries survive a conflict, the higher count stands.

### `oncebitten baseline update`

```sh
oncebitten baseline update [--yes]
```

Replaces `.oncebitten/baseline.json` with the violations that the active block rules find now. It loads rules as `check` does and runs them on every tracked file, minus `.oncebitten/rules/` and `.oncebitten/rules.local/`. Diff and native rules do not run, so a native rule whose tool is missing does not stop the update. Entries of local rules go to `baseline.local.json`, all others to `baseline.json`; each file is replaced with its own share, and the local file is not created when no local rule has an entry. In a linked worktree both files are the worktree's own, also for the main checkout's local rules. It prints `wrote <n> entries to <path>` per file written, then how many findings it newly allowed, with the count and the rules per file, and exits 0. A rule that could not run exits 2 and writes nothing; it never writes a partial baseline. A violation fixed since the last update drops out.

An update that lets new findings through needs a person's yes, as [`exception add`](lifecycle.md#exceptions) does. In your own terminal the command lists them per file and asks once. When Claude Code's agent runs it, the permission prompt shows the same list, and the yes covers exactly those findings. On other hosts, and in a script, it writes nothing, exits 2 and names the command for your terminal. An update that only removes entries or lowers counts asks nobody.

For a script or a CI job without an agent, `oncebitten baseline update --yes` skips the question. It does nothing in an agent's shell: with `CLAUDECODE`, `AI_AGENT` or `CURSOR_AGENT` set the command still needs a person.

The file is pretty-printed JSON, entries sorted by `rule`, then `path`, then `sha256`, with the `count` of each, one key per line, ending in a newline. Running it twice on the same tree writes the same bytes, so a baseline change reads as a short diff.

`gate pr` reads the base branch's file, so entries a pull request adds count after the merge ([Rules come from the base branch](#rules-come-from-the-base-branch)). Review a change to `baseline.json` like a change to the rules.

A retired rule never runs, so `baseline update` drops its entries. A finding a live exception covers stays out of the baseline.

## PR attachments

`gate pr` only. When a `diff` rule's `when_changed` matched but `require_changed` did not, the gate reads the description and comments of the open pull request for the current branch through the forge (`gh`, `glab` or `az repos`; see [configuration.md](configuration.md)). The rule passes when the text holds an attachment link whose extension matches a `require_changed` glob (`docs/screenshots/*.png` accepts a `.png` link; `*.{png,jpg}` accepts either). Link forms: a markdown image or link, a bare URL ending in the extension, and an HTML `<img src=...>`. A GitHub `user-attachments/assets/<uuid>` URL has no extension; inside a markdown image or `<img>` it counts as an image and matches the globs `png`, `jpg`, `jpeg`, `gif`, `webp` and `svg`. A glob with no literal extension, such as `docs/**`, accepts no link.

With no forge, no open pull request or a forge failure, the rule fires on the diff alone and the gate prints one `warning:` line to stderr. This never exits 2. `gate pre-push` never calls the forge. Azure DevOps: only the description is read (see `src/forge.rs`).

## Exceptions

`.oncebitten/exceptions.toml` lets a rule's findings through on named paths until a date; [lifecycle.md](lifecycle.md#exceptions) has the format. Every stage applies the baseline first, then drops the remaining findings a live exception covers, and prints `<n> violation(s) excepted by .oncebitten/exceptions.toml` to stderr. An expired exception covers nothing; the gate prints `warning: expired exception: <rule> on <paths> until <date>: <reason>` for each one. A file that does not parse exits 2.

## Ignore comments

From 0.16.0, every stage reads `oncebitten-ignore <rule>: <reason>` comments in the files it checks: the staged files, the pushed commit or the checkout. It drops the findings they cover, after the baseline and before the exceptions, and prints a warning per rule. The exit code does not count them. [lifecycle.md](lifecycle.md#ignore-a-rule-at-one-place) has the format.

## Proposals notice

Every stage prints `<n> rule proposal(s) waiting: oncebitten proposals list` to stderr when triage queued proposals for this repo. The notice never changes the exit code. See [proposals.md](proposals.md#gate-notice).

## Machine-readable output

`--format json` or `--format sarif` on any stage prints one pretty-printed document on stdout and nothing else there; `--format text`, the default, prints finding lines. In both machine formats the `warning:`, `error:`, baseline, exception and proposals lines stay on stderr, while finding lines and `could not run` lines move into the document. The exit code is the same in every format.

### `--format json`

oncebitten's own format. Adding a field keeps `version`; removing or renaming a field, or changing what one means, raises it.

```json
{
  "version": 1,
  "stage": "pr",
  "range": { "from": "<merge-base sha>", "to": "HEAD" },
  "rules_from": "<base commit sha>",
  "rule_changes": ["removes the rule py-utcnow, which still gates here"],
  "exit_code": 1,
  "rules": [
    { "id": "py-utcnow", "outcome": "fired", "findings": [{ "path": "src/app.py", "line": 2, "message": "...", "text": "..." }] },
    { "id": "local/lint", "outcome": "could-not-run", "reason": "..." },
    { "id": "diagram", "outcome": "clean" },
    { "id": "py-constant-source", "outcome": "skipped", "reason": "needs model claude-p" }
  ],
  "proofs": [{ "id": "diagram", "status": "missing", "reason": null, "message": "diagram: no replay proof (proof.json); run oncebitten replay diagram" }],
  "known": 0,
  "excepted": 0,
  "ignored": 0,
  "expired_exceptions": [],
  "warnings": [],
  "hints": []
}
```

| Field | Meaning |
|---|---|
| `version` | format version, `1`; a breaking change raises it |
| `stage` | `pre-push` or `pr` |
| `range` | `{"from", "to"}` revisions of the checked diff, or the string `"all-tracked"` when pre-push found no base and checked every tracked file |
| `rules_from` | the commit whose rules, config, baseline and exceptions judged; `null` at `pre-push` when the pushed commit holds none and those in your folder judged |
| `rule_changes` | what the pull request changes in them, one string each, in effect after the merge; empty at `pre-push` |
| `exit_code` | the process exit code (see [Exit codes](#exit-codes)) |
| `rules` | every gated rule: those the gate ran, in run order, after the baseline, exceptions and PR attachments apply (a rule whose findings are all known or excepted is `clean`), then those the stage skipped |
| `rules[].outcome` | `fired` (with `findings`), `could-not-run` (with `reason`), `clean`, or `skipped` (with `reason`, such as `needs model claude-p`: `pre-push` skips every rule with `[needs]`) |
| `rules[].warn_only` | `true` for a `warn` rule, whose outcome does not change `exit_code`; absent otherwise |
| `rules[].findings[]` | `path`: repo-relative, `/`-separated, or `null` (native rules); `line`: 1-based or `null`; `message`; `text`: the matched source (ast-grep only) or `null` |
| `proofs` | rules whose proof does not stand, at both stages (pre-push only warns about them): `status` `missing`, `stale` or `not-proven`; `reason` the cause, `null` for `missing`; `message` the stderr line without its level |
| `known`, `excepted` | counts of findings the baseline matched and live exceptions covered |
| `ignored` | from 0.16.0: count of findings that comments in the code ignore; the places and reasons are in `warnings` |
| `expired_exceptions` | one `<rule> on <paths> until <date>: <reason>` string per expired exception |
| `warnings` | non-fatal problems, such as an unreadable pull request; a skipped rule also appears here as `<id> skipped: <reason>` |
| `hints` | `pre-push`: where the fix for a finding already is, when the pushed commit does not hold it |

When the gate cannot start (rules do not load, a git command fails, the baseline or `exceptions.toml` does not parse), it prints `{"version": 1, "stage": "...", "exit_code": 2, "errors": ["..."]}` instead and exits 2.

### `--format sarif`

A [SARIF 2.1.0](https://docs.oasis-open.org/sarif/sarif/v2.1.0/errata01/os/sarif-v2.1.0-errata01-os-complete.html) log with one run, for code-scanning tools. It validates against the [OASIS 2.1.0 schema](https://docs.oasis-open.org/sarif/sarif/v2.1.0/errata01/os/schemas/sarif-schema-2.1.0.json): `tests/it/gate.rs` checks every SARIF log it produces against a copy in `tests/fixtures/sarif-schema-2.1.0.json`.

| SARIF field | Holds |
|---|---|
| `runs[0].tool.driver` | `name` `oncebitten`, `version`, `informationUri`, and `rules`: one `{ "id" }` per rule the gate ran, plus each rule with a failing proof and each skipped rule |
| `runs[0].results[]` | one per finding of a fired rule: `ruleId`, `level` `error` (`warning` for a `warn` rule), `message.text`; `locations[0].physicalLocation` with `artifactLocation` (`uri`: the repo-relative path, `/`-separated, each segment percent-encoded as an RFC 3986 relative reference, so `my file.py` is `my%20file.py`; `uriBaseId`: `%SRCROOT%`, the repository root) and, when the finding has a line, `region.startLine` and `region.snippet.text` |
| `runs[0].invocations[0]` | `exitCode`; `executionSuccessful`, `false` when a `block` rule could not run; `toolExecutionNotifications`: an `error` per rule that could not run (`warning` for a `warn` rule, with `associatedRule.id`), a `warning` per skipped rule (`<id> skipped: <reason>`, `associatedRule.id`), a `warning` per gate warning and a `note` per rule change; `toolConfigurationNotifications`: one per failing proof (`error` at `pr`, `warning` at `pre-push` and for a `warn` rule, with `associatedRule.id`) and a `warning` per expired exception |
| `runs[0].properties` | `stage`, `range` (as in the JSON format), `known`, `excepted`, and from 0.16.0 `ignored` |

Native-rule findings carry no path, so their results have no `locations`. GitHub code scanning does not display them: it needs at least one location per result ([SARIF support for code scanning, `result` object](https://docs.github.com/en/code-security/code-scanning/integrating-with-code-scanning/sarif-support-for-code-scanning#result-object)). The JSON format and the exit code still report them.

When the gate cannot start, the log has empty `rules` and `results`, `exitCode` 2, `executionSuccessful` `false`, one `error` `toolExecutionNotifications` entry per message, and `properties.stage` only.

## Exit codes

| Exit | Meaning |
|---|---|
| 0 | no new violation; for `pr`, every active ast-grep, diff and steer rule in the checkout has a valid proof that the gate's own rerun confirms |
| 1 | a gated rule fired on a violation that no baseline entry, comment or live exception covers |
| 2 | could not run: rules did not load (at `pr`, the base's or the checkout's), a git command failed, the baseline or `exceptions.toml` did not parse, a rule could not run, or (`pr` only) a proof is missing, stale or not accepted. 2 wins over 1. |
