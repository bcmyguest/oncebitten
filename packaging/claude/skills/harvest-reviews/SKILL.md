---
name: harvest-reviews
description: Harvest review comments from a repository's closed pull requests into oncebitten rule proposals, with commit-history corrections as evidence, then walk the user through the queue. Use when the user asks to learn rules from PR reviews or review history, to run or schedule the weekly review harvest, or to go through proposals that review comments queued.
---

# Harvest review comments

`oncebitten review-comments` without a PR number reads every pull request closed since the last harvest, oldest first, and queues a rule proposal for each review theme two pull requests raised. It reads two sources per pull request: its review comments and the corrections in its commits (a line one commit added and a later commit rewrote), which it records as evidence only. `--no-corrections` reads comments only. It calls no model. Reruns read nothing twice: a cursor in the oncebitten data directory holds the last pull request read. Reference: <https://bcmyguest.github.io/oncebitten/review-comments/>.

GitHub only: the repository's `origin` must be on GitHub and `gh auth status` must pass. On GitLab or Azure DevOps the command exits 2; tell the user and stop.

## 1. Preview

Run from the repository:

```sh
oncebitten review-comments --dry-run
```

The first line names the window and how many pull requests the run reads: `N pull requests closed since <time>, reading M` on a first harvest (90 days back), `N pull requests closed after #<pr> (<time>), reading M` after one. Each `PR #n` line counts comments and themes, then commits and correction themes (`PR #7: 4 comments, 2 from reviewers, 1 themes; 3 commits, 2 correction themes`), followed by the theme sentences; correction themes start with `theme`. A dry run writes nothing for either source, the cursor included.

To pick the window yourself, add `--since 30d`, `--since 2w` or `--since 2026-11-01`; `--since` rereads its whole window and ignores the cursor. To read in batches, add `--limit 20`; the next run goes on from there.

Done when the user has seen the preview and wants to record it.

## 2. Harvest

```sh
oncebitten review-comments          # same flags as the preview, without --dry-run
```

Lines that start `queued` name new proposals: `oncebitten proposals show <id>`. A theme one pull request raised stays `below-threshold` evidence until a second one raises it. Correction lines name the kind (`commit-correction`, `embedded-fix`, `refactor-pattern`) and the cluster. On a failure the command exits 2 and keeps the cursor at the last pull request it read; rerun it after fixing the cause. When the failure is reading a pull request's commits (`fetching the commits of pull request #n`), `--no-corrections` gets past it.

Done when the command exits 0.

## 3. Review the queue with the user

```sh
oncebitten proposals list
oncebitten proposals show <id>
```

For each proposal, show the user the theme, the draft rule and its fixtures, for a command rule the forms it blocks and does not block, the existing hits and any `possible duplicate` mark. Then ask: accept, reject, or leave it queued.

- Never run `oncebitten proposals accept` until the user says to accept that proposal. Approval of one proposal covers that proposal only, so run each `accept` alone: no `cd`, pipe or second command. Claude Code then asks the user to confirm; when `accept` is refused instead, give the user the command it prints for their own terminal.
- On reject, pass the user's reason: `oncebitten proposals reject <id> --reason "<reason>"`, or `--duplicate-of <other-id>` when they confirm a duplicate.
- A judge proposal cannot be accepted until `oncebitten judge eval` measures its precision; say so and leave it queued.
- An unproven proposal is not accepted; `accept` exits 2 without a valid `proof.json`. Report the replay reason from `proposals show`.

Done when every proposal shown has the user's decision applied or is left queued at their word.

## 4. Schedule it (on request)

When the user wants the harvest to run on its own, add the cron line or systemd timer from <https://bcmyguest.github.io/oncebitten/review-comments/#schedule-a-harvest>. A scheduled run queues proposals only; the review in step 3 stays with the user.
