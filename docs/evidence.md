# Evidence

`oncebitten evidence` groups the signals that `capture` recorded (see [capture.md](capture.md)) into mistake classes, counts independent occurrences and remembers rejections. It makes no model call. Triage (PLAN.md step 8) reads the same clusters.

Evidence is temporary. `proposals accept` and `proposals reject` delete a cluster's events and keep one record of its counts, and `capture` deletes any other event older than `evidence.ttl_days` (default 30) unless a waiting proposal names it.

## Clusters

Each signal maps to a class and a key. Signals with the same key form one cluster.

| Class | Signals | Key | Source |
| --- | --- | --- | --- |
| `failure` | `tool-failure`, `repeat-failure` | tool + normalized command | mined |
| `test-fail-then-pass` | `test-fail-then-pass` | tool + normalized command | mined |
| `revert` | `revert` | tool + normalized command | mined |
| `user-correction` | `user-correction` | prompt text | stated |
| `review-comment` | `review-comment` | theme shape + theme key | review |
| `commit-correction` | `commit-correction` | theme shape + theme key | commits |
| `refactor-pattern` | `refactor-pattern` | theme shape + theme key | commits |
| `embedded-fix` | `embedded-fix` | theme shape + theme key | embedded |

- Normalization is the one `repeat-failure` uses: whitespace collapsed, digits, paths and hex replaced with `<n>`, `<path>` and `<hex>`.
- A cluster id is the first 12 hex digits of the SHA-256 of its key, so the same mistake has the same id on every machine.
- A `user-correction` cluster shows the matched phrases as its pattern, never prompt text. Only identical prompts share a cluster. Triage links differently worded corrections of one mistake through a shared `mistake_class`; see [triage.md](triage.md) and [proposals.md](proposals.md#possible-duplicates).

## Dedupe and counts

- Signals on one event are one occurrence. A `tool-failure` and the `repeat-failure` on the same event count once.
- Occurrences in one session are correlated. `sessions` counts distinct session ids; that is the independent occurrence count. One session reported by two hosts counts once, because Cursor also runs Claude Code's hooks.
- A mined cluster is a candidate from 2 sessions, a stated cluster from 1: a user who says "never" needs to say it only once.
- A review cluster is a candidate from 2 sessions; each pull request is one session. [review-comments.md](review-comments.md) covers how `review-comments` records themes.
- A `commits` cluster is a candidate from 2 sessions and an `embedded` cluster from 3; a pull request or branch is one session, as is each main-line commit. [corrections.md](corrections.md) covers how `corrections` records themes.

## Provenance

`evidence show <id>` prints, for each occurrence: timestamp (ms), host, session id, repo (or `-`), event id, its signals, the stored summary and the event's `git_head` (or `-`). The header lists the source and the distinct repos.

## Rejection

`evidence reject <id> --reason <text>` records the cluster id, time and reason in the `rejections` table. A rejected cluster is never a candidate again, even as new occurrences arrive. The reason must be non-empty and the id must name an existing cluster. Rejecting again replaces the reason. `proposals reject` records the same rejection (see [proposals.md](proposals.md)).

## Commands

```sh
oncebitten evidence list          # candidates: id, class, status, sessions, occurrences, tool, pattern
oncebitten evidence list --all    # also below-threshold and rejected clusters
oncebitten evidence show <id>     # one cluster with each occurrence's provenance
oncebitten evidence reject <id> --reason "one-off"
```

Status is `candidate`, `below-threshold`, `accepted` or `rejected`. A decided cluster stays listed after its events are gone; `evidence show` then prints the decision and its counts. Under a correction it also prints what the agent said before it, when [capture stored that](capture.md#agent-messages); the text counts as no occurrence. Clusters print most sessions first, then by id.

## Storage

Clusters are computed on read from `events` and `signals`; rejections and decisions are stored. The `decisions` table, created with `IF NOT EXISTS`, holds per cluster the outcome, rule, reject reason, occurrence and session counts, first and last seen timestamps and the decision time. `history_clusters` holds the project and rank of each mistake that `learn --history` found, and `history_answered` that a person answered its question (both from 0.15.0). Schema 3 (`PRAGMA user_version = 3`) adds the `rejections` table. Schema 4 (`PRAGMA user_version = 4`) adds `events.git_head`; opening a schema 0 to 3 database migrates it. `events.error_output` and `events.agent_message` are added to an older database when it is opened, without a new schema version, so an older oncebitten still opens it.

## Provenance and dedupe

Each stored event records its host, session id, repo (the directory holding `.git`, found from the hook's `cwd`), timestamp, kind and tool, plus `git_head`: the output of `git -C <repo> rev-parse --verify -q HEAD` at capture time, or null outside a repo or before the first commit. `git_head` is not part of any key below.

The dedupe key is stored in `events.payload_hash`, which has a UNIQUE constraint. A duplicate insert stores no event and no signals.

- If the hook payload has a `tool_use_id`, the key is SHA-256 over (host, session id, kind, tool_use_id). A redelivered hook repeats the id, so it is stored once even when its capture time differs.
- Otherwise the key is SHA-256 over the whole event: timestamp, host, session id, repo, kind, tool and summary. Two identical prompts at different times differ by timestamp and are both kept.
- A prompt without a `tool_use_id` is also a duplicate when the store holds a prompt with the same host, session id and stored summary whose timestamp lies within 2000 ms. Two hook scopes that deliver one prompt milliseconds apart store it once. The check and insert run in one IMMEDIATE transaction, so concurrent captures see each other's rows.

## Source

`src/evidence.rs` holds the key and grouping rules. `Store::signal_rows` in `src/store.rs` reads the signals joined to their event tool. The CLI is in `src/main.rs`. Tests: `tests/it/evidence.rs`, `tests/evidence_cli.rs`.
