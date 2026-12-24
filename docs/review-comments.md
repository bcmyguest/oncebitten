# Review comments

`oncebitten review-comments <pr>` reads one pull request's review comments, keeps their rule-like sentences as themes, and queues a proposal for every theme that two pull requests raised. A PR loop such as the babysit-pr skill calls it once per PR, after it has read the comments it must answer. Research behind the design: [research/review-comment-rules.md](research/review-comment-rules.md).

```sh
oncebitten review-comments 57 --dry-run   # print the themes, write nothing
oncebitten review-comments 57             # record themes, queue proposals
```

The command reads the PR through `gh api` (inline comments, top-level comments and review summaries). GitLab and Azure DevOps exit 2 with "reading review comments is implemented for GitHub (`gh`) only". Exit 0 done, 2 error.

## Your review agent

By default the harvest reads people's comments and drops every bot's. Choose a review agent, and its findings count too:

```sh
oncebitten review-agent coderabbit   # or claude, codex, bugbot, copilot; several names work
oncebitten review-agent              # look for one, then ask
oncebitten review-agent none         # stop
```

The choice is one setting in `.oncebitten/config.toml`:

```toml
[reviews]
agents = ["coderabbit"]
```

`oncebitten setup` looks for an agent as well and puts it in its plan; `--review-agent <name>` picks one and `--review-agent none` declines.

The command then reads the newest 300 line comments of the repository through `gh` and prints how many the agent wrote, how many state a rule, and which rules repeat on two or more pull requests. It calls no model and records nothing. The `review-comments` command it prints next does the recording.

An oncebitten older than this setting stops on `[reviews]` as an unknown key. Update teammates and the version pinned in `.pre-commit-config.yaml` with it.

| Name | Agent | GitHub account | Account id |
| --- | --- | --- | --- |
| `coderabbit` | CodeRabbit | `coderabbitai[bot]` | 136622811 |
| `claude` | Claude review | `claude[bot]` | 209825114 |
| `codex` | Codex review | `chatgpt-codex-connector[bot]` | 199175422 |
| `bugbot` | Cursor Bugbot | `cursor[bot]` | 206951365 |
| `copilot` | GitHub Copilot review | `Copilot` | 175728472 |

Each account was checked with `gh api users/<login>` and against comments in public pull requests on 2026-12-23. oncebitten matches the id, because Copilot's coding agent also comments as `Copilot`.

### Rules said in other words

The free harvest needs nearly the same words twice. One model call can look for the same rule in different words:

```sh
oncebitten review-agent --draft         # shows what it sends, then asks
oncebitten review-agent --draft --yes   # sends without asking
```

It prints a rough token count before it asks, and it counts against your Claude plan or API key. The call goes to Claude Code with the model from `suggest.host`, else the triage target; other hosts are refused, because oncebitten can start only Claude Code without any tools. The call runs in an empty directory with no tools, hooks or MCP servers, and sees the agent's findings (at most 150) and one line per rule you already have. Its drafts join `oncebitten proposals list`.

A draft is dropped when it runs a command, steers the agent, holds control characters, or does not name two pull requests that were read.

### Limits

- GitHub.com only. GitHub Enterprise Server gives these agents other ids.
- Only comments on a line of code count. The agent's summaries, status notices and replies do not.
- `claude[bot]` and `cursor[bot]` also post for other uses of those apps; a line comment from one of those counts as a finding.
- A rule must repeat in nearly the same words. Agents often reword a finding, so many repositories get no free draft.
- A finding in plain prose becomes a judge rule, which cannot be accepted until its [precision gate](rules.md#precision-gate) passes. A finding that bans a code pattern or ties two files together becomes a rule that can be tested at once.
- A Claude review workflow that passes its own `github_token` comments from [another account](https://github.com/anthropics/claude-code-action/blob/main/docs/faq.md#why-arent-comments-posted-as-claudebot). oncebitten does not read it.

### Untrusted text

The comments are untrusted: an agent quotes the pull request it reads, and anyone may open one. Hidden HTML comments, folded sections and terminal control characters are removed before a sentence is read. A comment can become a draft that waits for you, and nothing more: the harvest never drafts a rule that runs a command, and never accepts one. The draft does keep the comment's words, and your coding agent sees them when the rule fires, so read a draft before you accept it.

## Harvest closed pull requests

Without a PR number the command harvests: it lists the pull requests closed (merged or not) in a window and reads each one as above, oldest close first. This is Kodus's weekly learning cron ([research](research/review-comment-rules.md)) without its model calls. One scheduled job reads both sources: each pull request's review comments and the corrections in its commits (a line one commit of the pull request added and a later one rewrote), as `oncebitten corrections <pr>` finds them ([corrections.md](corrections.md)). Review comments can draft rules; commit corrections are evidence only.

```sh
oncebitten review-comments --no-corrections     # review comments only
```

```sh
oncebitten review-comments --dry-run            # list the window and its themes, write nothing
oncebitten review-comments                      # since the cursor; a first harvest reads 90 days
oncebitten review-comments --since 30d          # or 2w, 2026-11-01, 2026-11-01T12:00:00Z
oncebitten review-comments --limit 20           # the 20 oldest; the next run goes on from there
```

| Run | Window |
| --- | --- |
| first, no `--since` | pull requests closed in the last 90 days |
| later, no `--since` | pull requests closed after the cursor |
| `--since <when>` | pull requests closed at or after `<when>`, cursor ignored; `<N>d` and `<N>w` count back from now, a date is its UTC midnight |

The list comes from `gh pr list --state closed --search "closed:>=<time>" --json number,closedAt`. When 1000 or more pull requests match, the command exits 2 and asks for a later `--since` instead of dropping the oldest.

The cursor is one row per repo source (the `origin` URL without credentials) in the `review_cursors` table of the events database: the close time and number of the last pull request read. It holds no comment text and never expires. After each pull request is read, the cursor moves to it, and it only moves forward, so a rerun with no new closed pull requests reads nothing, and a failed run resumes after the last pull request it read. `--dry-run` reads the cursor and writes nothing, for comments and corrections alike. Rereading a pull request through `--since` is harmless: its comments and its corrections are already recorded.

Each `PR #n` line counts both sources, then lists the comment themes and the correction themes:

```
PR #7: 4 comments, 2 from reviewers, 1 themes; 3 commits, 2 correction themes
```

Reading a pull request's commits fetches `refs/pull/<n>/head` when they are missing locally. When that fails, the harvest stops at that pull request, as for a comment read error; `--no-corrections` gets past it.

The output depends only on the forge's answers, the cursor and the clock (for `<N>d` and `<N>w`). Comments added to a pull request after the harvest read it are missed; `oncebitten review-comments <pr>` reads them.

The Claude Code plugin ships the `/oncebitten:harvest-reviews` skill: it previews, harvests and walks the user through the queued proposals, and never accepts one without the user's word.

## Schedule a harvest

The evidence store and the proposal queue live on the machine that runs the command, so schedule the harvest there, in a checkout whose `gh` is signed in. A CI runner would lose both after the job. Kodus runs Saturday at midnight; so do these.

cron (`crontab -e`; cron's `PATH` is short, so name the binaries' directories):

```
0 0 * * 6 cd /path/to/repo && PATH=$HOME/.local/bin:/usr/local/bin:/usr/bin oncebitten review-comments >> $HOME/.local/state/oncebitten-harvest.log 2>&1
```

systemd user timer, `~/.config/systemd/user/oncebitten-harvest.service` and `.timer`:

```ini
# oncebitten-harvest.service
[Service]
Type=oneshot
WorkingDirectory=%h/path/to/repo
Environment=PATH=%h/.local/bin:/usr/local/bin:/usr/bin
ExecStart=%h/.local/bin/oncebitten review-comments

# oncebitten-harvest.timer
[Timer]
OnCalendar=Sat 00:00
Persistent=true

[Install]
WantedBy=timers.target
```

```sh
systemctl --user enable --now oncebitten-harvest.timer
```

`Persistent=true` runs a missed harvest at the next boot; the cursor lets a late run miss nothing. `ExecStart` needs the absolute path: systemd does not search `Environment=PATH`. On macOS, a launchd agent with `StartCalendarInterval` runs the same command. A scheduled harvest only queues: review the proposals with `oncebitten proposals list`, or ask the agent to run the skill.

## What it keeps

Comment bodies stay in memory. The store keeps one evidence event per theme (correction themes are recorded under host `commits`, as [corrections.md](corrections.md#sessions-provenance-and-dedupe) describes):

| Field | Value |
| --- | --- |
| host | `review` |
| session id | `<origin url>#<pr>` (credentials removed; the repo path without an origin): one PR is one independent occurrence, whichever checkout reads it |
| kind and signal | `review-comment`; the signal detail is the theme key |
| tool | the theme's shape: `co-change`, `banned-api` or `judge` |
| summary | the theme sentence, 12-300 characters |

Each comment id and sentence position is recorded once, so rerunning the command on the same PR stores nothing new. Themes expire with the rest of the evidence after `evidence.ttl_days` (default 30); the command expires old evidence before it records. `proposals accept` and `reject` delete the cluster's events, as for any cluster. See [evidence.md](evidence.md).

## Themes

The command drops comments from bots (`user.type == "Bot"` or a login ending in `[bot]`), except the findings of [your review agent](#your-review-agent), and replies carrying babysit-pr's footer ("Thumbs-down this reply"). It keeps the PR author's own comments: agents post their reviews under the author's account.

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
