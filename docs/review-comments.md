# Review comments

`oncebitten review-comments <pr>` reads one pull request's review comments, keeps their rule-like sentences as themes, and queues a proposal for every theme that two pull requests raised. A PR loop such as the babysit-pr skill calls it once per PR, after it has read the comments it must answer. Research behind the design: [research/review-comment-rules.md](research/review-comment-rules.md).

```sh
oncebitten review-comments 57 --dry-run   # print the themes, write nothing
oncebitten review-comments 57             # record themes, queue proposals
```

The command reads the PR through `gh api` (inline comments, top-level comments and review summaries). GitLab and Azure DevOps exit 2 with "reading review comments is implemented for GitHub (`gh`) only". Exit 0 done, 2 error.

## What it keeps

Comment bodies stay in memory. The store keeps one evidence event per theme:

| Field | Value |
| --- | --- |
| host | `review` |
| session id | `<origin url>#<pr>` (credentials removed; the repo path without an origin): one PR is one independent occurrence, whichever checkout reads it |
| kind and signal | `review-comment`; the signal detail is the theme key |
| tool | the theme's shape: `co-change`, `banned-api` or `judge` |
| summary | the theme sentence, 12-300 characters |

Each comment id and sentence position is recorded once, so rerunning the command on the same PR stores nothing new. Themes expire with the rest of the evidence after `evidence.ttl_days` (default 30); the command expires old evidence before it records. `proposals accept` and `reject` delete the cluster's events, as for any cluster. See [evidence.md](evidence.md).

## Themes

The command drops comments from bots (`user.type == "Bot"` or a login ending in `[bot]`) and replies carrying babysit-pr's footer ("Thumbs-down this reply"). It keeps the PR author's own comments: agents post their reviews under the author's account.

From the remaining prose (code blocks, `>` quotes and HTML lines removed), a sentence is a theme when it states a rule: never, always, don't, do not, avoid, prefer, instead of, must, should, make sure, remember to, also update, in sync with. A hyphenated label such as "should-fix" does not count. At most three themes come from one comment.

| Shape | Detected from | Key | Draft |
| --- | --- | --- | --- |
| `co-change` | an update/keep/sync verb and a tracked path (from `git ls-files`) other than the commented file | changed path + required path | diff rule: `when_changed` the commented path, `require_changed` the named path |
| `banned-api` | "never/don't/avoid `x`", "instead of `x`", "prefer `y` over `x`" on an inline comment in a language ast-grep parses | language + code span | ast-grep rule whose pattern fires on the commented hunk and stays clean on it without the banned lines; otherwise a judge draft |
| `judge` | any other rule-like sentence | the key of a stored judge theme with token Jaccard >= 0.5, else the sentence's tokens | judge rule: the sentence is the rubric, the hunk after the change is `bad`, before it `fixed` |

A theme without an inline hunk to draft fixtures from queues as a finding.

## Proposals

A `review-comment` cluster is a candidate from 2 pull requests. The run that brings it there calls the same path triage uses ([proposals.md](proposals.md)): the draft goes to `.oncebitten/rules.local/<id>/` as `proposed`, is replayed, and joins the queue with duplicate marks. No model runs.

Judge drafts are not replayed (`could not run: judge drafts wait for the step 16 precision gate`), and `proposals accept` refuses every judge rule until its precision gate passes ([roadmap](roadmap.md) step 16). `proposals reject` works as usual.
