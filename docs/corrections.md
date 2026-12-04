# Corrections from commit history

`oncebitten corrections` reads commits, not sessions: a line one commit added and a later commit rewrote is a correction someone already made. It runs git and, for a pull request, `gh`; it makes no model call. Themes go through the evidence store and the same threshold and proposal path as [review comments](review-comments.md).

```sh
oncebitten corrections <pr> [--dry-run]               # the commits of a GitHub pull request
oncebitten corrections --range <base>..<head> [--dry-run]  # a local branch's own commits
oncebitten corrections --history [<rev>] [--dry-run]  # main's first-parent line, from the stored cursor
```

`--dry-run` prints every pair and every theme, grouped with the commits that raised it, and stores nothing. Exit 0 done, 2 error.

## How a pair is found

For each commit (merges and root commits are skipped), `git diff -U0 -M -w --ignore-blank-lines` against the first parent lists the hunks. `git blame --porcelain -w -M` on the parent names the commit that last touched each removed line. A hunk whose lines come from an eligible earlier commit is a candidate pair: (introducing commit, correcting commit), with the lines removed (`before`) and the lines added in their place (`after`).

Eligible earlier commits:

- `<pr>` and `--range`: another commit of the same series. Lines older than the branch are ordinary edits, and a commit never corrects itself.
- `--history`: any earlier commit.

## Kinds

| Kind | When | Source threshold |
| --- | --- | --- |
| `commit-correction` | In a series: any later commit that rewrites an earlier one's lines. On the main line: a fix subject (`fix:`, `fix(scope):`, `fix`, `fixes`, `fixed`) or a revert. | `commits`, 2 sessions |
| `embedded-fix` | A main-line commit that is neither a fix nor a refactor, when its body cites a fix (a `Fixes:` trailer, `Fixes #n` or `Closes #n` naming an issue with a label containing `bug`, or a `corrections.embedded_phrases` phrase), or when it rewrites lines younger than `churn_days` days and `churn_commits` commits. Per hunk. Test and prose paths are skipped. | `embedded`, 3 sessions |
| `refactor-pattern` | A rename anywhere, an extraction outside fix and marked commits, a `refactor:` commit that changes no test, and any other main-line rewrite without a fix cue. Hunks over 8 lines are dropped as `large`, prose paths as `prose`. | `commits`, 2 sessions |

On the main line, a `refactor:` commit that also changes a test is read as an embedded fix. A pair is `tested` when the same commit adds a test mark (`#[test]`, `def test_`, `it(`, `test(`) to the corrected file, or changes a test path that names the file's stem.

Series commits marked `fixup!`, `squash!`, `amend!`, a revert, or a `corrections.lexicon` subject (`address review`, `fix lint`, ...) list their markers in `why`. A marked commit that rewrites no earlier line is listed as `marked` with the commit it names.

## Edit classifier

Every candidate hunk gets one edit class. Two are noise and dropped; the others are kept and steer the kind and the theme.

| Edit | Test | Effect |
| --- | --- | --- |
| `format` | `before` and `after` equal once whitespace is removed | dropped |
| `move` | the removed lines appear among the commit's added lines elsewhere with `after` empty, or `before` and `after` share 80% of their tokens | dropped |
| `rename` | a one-to-one identifier map turns `before` into `after`, and each old name is gone from all the commit's added lines | `refactor-pattern`, naming theme |
| `extend` | `before`'s tokens are a subset of `after`'s | kept for `commit-correction`, dropped as `extend` otherwise |
| `extract` | `before`'s tokens (8 or more) appear in the commit's other added hunks | `refactor-pattern` |
| `rewrite` | anything else | by kind |

An `embedded-fix` or `refactor-pattern` hunk whose normalised shape (see Themes) is the same on both sides changed only literals, such as a version bump, and is dropped as `literal`.

Paths matching `corrections.ignore` (lockfiles, `*.min.js`, `*.snap`, `*.svg`, `dist/`, `generated/`, `vendor/`) are dropped as `ignored`.

## Themes

| Theme | From | Proposal |
| --- | --- | --- |
| `Avoid <call>: a later commit replaced it.` | a call `before` made that none of the commit's added lines makes; method names as common as `.clone()` or `.map()`, macros such as `bail!`, calls inside comments, and functions the repo itself defines are left out | ast-grep rule, self-checked by replay |
| `When <a> changes, also update <b>.` | a correcting commit that touches at most 4 paths, `b` touched by it and not by the introducing commit, `a` present at `HEAD`, and `b` changed in at least `corrections.min_co_change_percent` (default 50) of the commits that changed `a` | diff rule |
| `Name <old> <new>: commits renamed it.` | a `rename` edit | ast-grep rule banning the old name |
| `Rewrite <before shape> as <after shape>.` | other `refactor-pattern` hunks, identifiers both sides share masked as `I` and literals as `L` | ast-grep when the hunk dropped a call, else judge |
| the correcting commit's subject | each correcting series commit | judge rule |

Judge proposals cannot be accepted until step 16's precision gate, as for review comments.

## Sessions, provenance and dedupe

Each theme is one event with host `commits` and the theme key as signal detail. Only the theme and the first line on each side reach the summary, never the full diff.

- Session: a pull request or range is keyed by its first commit, so a range run and a later run of its pull request count once, as do stacked pull requests that share a first commit. A main-line commit is its own session.
- The same path with the same first line on each side under a second commit (a cherry-pick, a reopened pull request, a squash merge) joins the first one's session.
- A main-line commit whose subject ends with `(#n)`, as a GitHub squash merge's does, joins the session of pull request `#n` in the same cluster, in either order: a `--history` run over the squash commit and a harvest of `#n` count once. Events from a pull request or such a commit end their summary with `PR #n`.
- `tool_use_id` is `<correcting sha>:<theme key>` and `git_head` the correcting commit, so a rerun stores nothing new.
- Events expire after `evidence.ttl_days`, as every event does.
- `--history` without `..` starts after the cursor stored per origin in the `correction_cursors` table and moves it to the newest commit read. `--history a..b` ignores the cursor and still moves it. A dry run never reads or moves it.

## Known false positives

Measured on this repository, 2026-12-04 (`--history origin/main` and PRs 1 to 68):

- Feature evolution: a feature commit that rewrites a line the previous feature commit added is churn, not a fix. `extend` drops most; the rest is why `embedded-fix` needs 3 sessions.
- Squash-merge bodies listing a branch's `fix:` commits give every hunk a `body:fix` cue.
- Docs rewritten in a fix commit read as corrections of the docs.
- A judge theme from a subject such as `send the prompt on stdin, not argv` is the commit's intent, not a rule; review drafts it as judge only.
- Stacked or reopened pull requests that do not share a first commit and change other lines count as two sessions.
- A rename that is a planned follow-up, not a fix of a bad name, still drafts a naming rule.

## Calling it from a harvest

`corrections::cli::run(&inputs, &Scope::Pr(n), Some(&store), prove, now)` reads one pull request and returns a `Report` (`scan`, `themes`, `learned`). The `review-comments` harvest calls it in `review_one` (`src/main.rs`) for each pull request it reads, unless `--no-corrections` is passed ([review-comments.md](review-comments.md#harvest-closed-pull-requests)). It records under host `commits`, separate from `review-comment` evidence, and stores nothing in a dry run.

The harvest and `--history` read different commits of a merged pull request: the harvest reads the branch's own commits, `--history` the squash commit on main. A pull request is one session keyed by its first commit, so a rerun or a stacked pull request counts once. The squash commit rewrites main's lines, not the branch's, so its pairs differ from the branch's; when the branch rewrote a main line, both sides can raise the same theme from different first lines. The `(#n)` join above makes them one session. Two cases still count twice:

- A merge whose subject names no pull request, such as a squash merge with an edited subject.
- A rebase merge whose rewrite lands on main under another kind (a branch `address review` commit is a `commit-correction`, on main a `refactor-pattern`). Same-kind pairs join through the identical first line on each side.

Running both is supported; for the fewest double counts, let the harvest read pull requests and point `--history` at commits pushed to main directly.

## Pairing with reviewer findings

Each `Found` pair carries the correcting commit, the path and both sides. Matching a reviewer comment's path and line against the pairs of the commit that followed it would confirm the comment was acted on; that pairing is not built.
