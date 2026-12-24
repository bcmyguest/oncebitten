# Stats

`oncebitten stats` prints the funnel from captured signals to rules: how many
signals each mistake class produced, and where its clusters stopped. It also
counts how often each rule fired. It is read-only.

```
oncebitten stats [--since <days>] [--json]
```

- `--since <days>`: count only records from the last N days.
- `--json`: print the report as JSON.

With no evidence store yet, it prints `no data: ...` and exits 0. It never creates
the store (`oncebitten doctor` reports the same path).

When the store's schema differs from this build's, stats prints
`store version differs from this build; stats left the store unchanged` (to
stderr with `--json`) and exits 0. It opens a current store read-only, so it
never migrates one.

A waiting draft whose cluster has no evidence left (no signal rows) counts under
the `unknown` row. It is not dropped.

## Stages

Each mistake class (`failure`, `test-fail-then-pass`, `revert`, `user-correction`)
gets one block:

| Stage | Counts | Source |
| --- | --- | --- |
| signals captured | signal rows of the class's kinds | signals table |
| clusters at threshold | clusters whose sessions meet the minimum | evidence clustering |
| triage runs | background and manual runs, failed ones included; skips and runs that never started do not count | `triage_runs` table |
| rule-shaped drafts | triage answers that drafted a rule | proposals queue |
| proven | drafts whose replay proof stands | proposals queue |
| accepted from queue | drafts accepted through `proposals accept`; hand-written rules are not counted (`oncebitten rules list` shows them) | proposals queue |
| rejected | drafts rejected | proposals queue |
| waiting | drafts not yet decided, [held ones](proposals.md#held-drafts) included | proposals queue |
| not drafted | undecided clusters at the threshold without a rule draft, by where each stopped | latest triage run and proposals queue |

Rejecting a cluster or accepting one deletes its signal rows, so the signals count
drops after a decision. `--since` filters on record time.

`triage runs` prints `n/a` when the store holds no run or skip for the class.

`not drafted` names the places a cluster can stop, and leaves out zeros:

```
  not drafted           12 budget, 3 usage limit, 5 no rule
```

| Text | JSON key | Meaning |
| --- | --- | --- |
| never run | `never_run` | triage never tried it |
| no repo recorded | `no_repo` | captured outside a git repository, so triage has no place to run |
| not a correction | `not_correction` | a relayed message or a task brief under today's settings (see [triage.md](triage.md#sharing-the-day-between-repositories)) |
| budget | `budget` | waits for a free run under `triage.max_per_day` |
| usage limit | `usage_limit` | waits until the host has usage again |
| error | `error` | its last run failed; `oncebitten proposals list --all` shows why |
| no answer yet | `no_answer` | a run started and stored no answer |
| no rule | `no_draft` | triage answered without a rule |

## Rule fires

Inside a repository, stats ends with each active rule and how often it fired:

```
times each active rule fired in this repository, all records
  no-sudo  12, last 2026-01-31
  py-utcnow  never fired
```

- A fire is one time a rule matched and its hook or gate answered: an answer from the `steer` hook, a finding from the `post-edit` hook, or a new violation in `gate pre-push`. A rule counts once per file and edit, however many lines it hits, and every push attempt counts again. A `steer` answer counts even when the host does not show that kind of message.
- `gate pr` and `check` are not counted.
- A linked worktree counts for its main repository.
- `--since` does not change these counts.
- Counting starts with the version that added it, so `never fired` means no fire since then. A rule that rarely fires can still guard against a serious mistake.
- The `rule_fires` table of the evidence store holds the repository, rule id, count and time of the last fire. It holds no prompt, command or file text. A fire creates no store, and a count is dropped when the store stays locked for 200 ms.

## Old warnings

Rules that still only warn 60 days after you accepted them follow, with their age:

```
rules that still only warn after 60 days: promote or retire each, or leave it
  local/docs-with-src  74 days
```

The age counts from `proposals accept`. A `warn` rule written by hand has no recorded date and is not listed. See [lifecycle.md](lifecycle.md#warnings).

## JSON

```json
{
  "since_days": null,
  "kinds": [
    {
      "kind": "failure",
      "signals_captured": 2,
      "clusters_at_threshold": 1,
      "triage_runs": 1,
      "not_drafted": {
        "never_run": 0,
        "no_repo": 0,
        "not_correction": 0,
        "budget": 0,
        "usage_limit": 0,
        "error": 0,
        "no_answer": 0,
        "no_draft": 0
      },
      "drafts": 1,
      "proven": 0,
      "accepted": 0,
      "rejected": 0,
      "waiting": 1
    }
  ],
  "rules": [
    { "id": "no-sudo", "fires": 12, "last_fire": 1769860800000 },
    { "id": "py-utcnow", "fires": 0, "last_fire": null }
  ],
  "old_warnings": [{ "id": "local/docs-with-src", "days": 74 }]
}
```

`rules` and `old_warnings` are empty outside a repository. `triage_runs` is `null` where the text prints `n/a`. Each kind row has the
same keys.
