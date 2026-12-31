# Rule lifecycle

A rule moves through three statuses, set by `status` in its `rule.toml`:

| Status | `check` and `gate` | Proof needed |
|---|---|---|
| `proposed` | never runs | no |
| `active` | runs; a `block` rule gates, a `warn` rule prints | yes, for ast-grep and diff rules in `gate pr` |
| `retired` | never runs | no |

`rules rollback` moves a rule from `active` to `proposed`; `rules retire` moves a project or local rule to `retired`. Exceptions let an active rule through on named paths until a date. A [comment in the code](#ignore-a-rule-at-one-place) ignores one rule at one place.

## Warnings

A rule with `mode = "warn"` runs where a `block` rule runs: `check`, `gate pre-push`, `gate pr`, the `post-edit` hook and the language server. It prints its findings as warnings and never fails a push or a pull request.

A code rule that triage drafted, from a session, a review comment or the commit history, starts in this mode, because it has no track record. `oncebitten suggest` and `oncebitten draft code` drafts still block, because they come from guidance you wrote; `oncebitten suggest --fixes` drafts start as warnings. A rule you write by hand has the mode you give it. Steer and judge rules do not change.

When a `warn` rule has fired 3 times, `oncebitten rules list` names it. oncebitten counts the fires and cannot know whether they were right, so you judge that:

```sh
oncebitten rules promote <id>
```

This sets `mode = "block"` in the rule's `rule.toml`; the proof stays valid. For an active steer rule that only reminds about a command, it sets `action = "deny"` and proves the rule again; when that fails, the files go back and the rule still reminds. A steer rule on a prompt or a file path can only remind. Nothing promotes itself. The command needs a person, as [accepting a rule](proposals.md#who-can-accept) does: you run it in your own terminal, or, from 0.16.0, say yes in Claude Code's permission prompt. Without one it exits 2. A source rule or shipped example exits 2, as in retire. `oncebitten stats` lists warnings older than 60 days.

An oncebitten older than this mode cannot load a `warn` rule, so update every machine and CI job before you commit one.

## Ignore a rule at one place

From 0.16.0, a comment in the code ignores one rule at one place:

```python
# oncebitten-ignore py-utcnow: the old API wants naive times
stamp = datetime.utcnow()
```

It names one rule, then a colon and the reason. It counts at once, without a yes, and also in the pull request that adds it. Every run that would have reported the finding prints a warning with the rule, the file, the line and the reason, and the exit code stays what it is without the finding:

```text
warning: py-utcnow is ignored in code at 2 places, so what it finds there does not count:
  | src/app.py:2: the old API wants naive times
  | src/report.py:8: the old API wants naive times
```

`check`, `gate pre-commit`, `gate pre-push` and `gate pr` print it, the agent reads it after its edit, and the language server shows it on the comment. To list every one in a repository, run `git grep oncebitten-ignore`.

**Where to write it.** Use the language's own comment: `#` in Python, `//` or `/* */` in Rust, JavaScript and TypeScript, `{/* */}` in JSX. Oncebitten reads it in the files code rules can match: Python, Rust, JavaScript, TypeScript and TSX.

In a shell script, `#` ignores a steer rule at one command when the agent [runs the script](steer.md#scripts). The agent reads the warning at every such run. Above a command of several lines, put it above the first. `check` and `gate` do not read shell scripts.

- After code on the same line, it covers findings that start on that line.
- Alone on its line, it covers findings that start on the next line. Comments may stand between, so two rules take two comments, one above the other. A blank line ends it.
- It must open the comment. After other text, such as `# noqa`, it is not read; put it on the line above. In a string, a docstring or a doc comment (`///`, `/** */`) it is only text.

**When it does not count.** It then hides nothing, and a warning says why:

| Comment | What to do |
|---|---|
| gives no reason, or does not name exactly one rule | write `oncebitten-ignore <rule>: <reason>` |
| names a rule that does not exist here | correct the name. A local rule exists on one machine only, so CI does not know it |
| names a proposed or retired rule | remove the comment |
| names a steer rule, outside a shell script, or a rule for every directory | remove the comment: the rule judges what the agent does. [Change the rule](#change-a-rule) |
| names a `native` rule | use that tool's own ignore comment, such as `# noqa` |
| names a `diff` rule | [add an exception](#exceptions): the rule judges which files change together |

When a code rule finds nothing at the comment's place, a warning asks you to remove the comment. For a `judge` rule there is no such warning, because a model's answer can differ between runs.

`baseline update` leaves ignored findings out. A comment on a baselined match does not make room for a new match. An oncebitten older than 0.16.0 does not know the comment and still reports the finding.

**An agent can write this comment by itself,** and one that ignores everything passes every check. What is left is the warning at the push and in the CI log, and the comment in the diff. Read both when you review.

### Which one to use

| The rule is wrong | Use |
|---|---|
| at one place | the comment above |
| on some files, for a time | an [exception](#exceptions), with a last day |
| on a kind of file, for good | a rule with a narrower scope: for a code rule, `oncebitten draft code ... --paths <glob> --ignore <glob> --replaces <rule>` ([proposals.md](proposals.md)). `native` and `judge` rules have `files`, `diff` rules `when_changed`, in [`rule.toml`](rules.md) |
| everywhere | [`oncebitten rules retire`](#retire) |

Oncebitten does not propose a narrower rule when it sees many ignore comments.

## Exceptions

`.oncebitten/exceptions.toml` lists findings a rule lets through:

```toml
[[exception]]
rule = "team/no-unwrap"          # qualified id, as `rules list` prints it; `local/<id>` for a local rule
paths = ["src/legacy/**"]        # globs, repo-relative with `/`; required
reason = "Rewrite lands in Q1"   # required, non-empty
expires = "2027-03-31"           # required, YYYY-MM-DD, last day it applies (UTC)
```

- Every key is required. `paths` must name at least one glob; an exception never covers every path by default. Write `paths = ["**"]` to cover every path; only `**` covers a finding that names no path, such as a native rule's.
- Globs use the diff engine's syntax: `*` stays within one directory, `**` crosses directories.
- An exception is live through its `expires` date and expired from the next day. An expired exception covers nothing.
- `check`, `gate pre-push` and `gate pr` drop findings a live exception covers and print `<n> violation(s) excepted by .oncebitten/exceptions.toml` to stderr. `gate` prints `warning: expired exception: <rule> on <paths> until <date>: <reason>` for each expired one.
- At `gate pr`, a live exception with `"**"` in `paths` also clears a judge rule that could not run (input over the size cap, a timeout, malformed model output), which no finding-level exception can reach. The gate prints `warning: judge <id> could not run and is excepted on every path: <reason>` and counts it as one excepted violation. A could-not-run judge rule with no such exception still exits 2.
- `baseline update` leaves excepted findings out of the baseline, so they fail the gate again once the exception expires.
- A missing file means no exceptions. A file that does not parse, or an entry with a missing or empty key, an invalid glob or an invalid date, exits 2 in `check`, `gate` and `baseline update`.
- `gate pr` reads the file from the base branch, so an exception takes effect after its own pull request merges ([gate.md](gate.md#rules-come-from-the-base-branch)).

### Commands

| Command | Does | Exit |
|---|---|---|
| `oncebitten exception add <rule> --paths <glob>... --reason <text> --expires <YYYY-MM-DD>` | Append an `[[exception]]` entry, after a person's yes; comments and layout above it stay | 0 added; 2 no person said yes, unknown rule, invalid entry or invalid file |
| `oncebitten exception list` | Print `rule  paths  expires  live\|expired  reason` per entry | 0; 2 invalid file |

`exception add` takes several globs as `--paths a/** b/**`. The rule must load: `exception add` refuses an id `rules list` does not print.

Every exception, for one file or for `**`, needs a person's yes, as [accepting a rule](proposals.md#who-can-accept) does. The question shows the rule, the paths, the last day, the reason and what stops being blocked; a yes covers exactly those. In your own terminal, the command asks once. On hosts that cannot ask, and in a script, it exits 2 and names the command for your terminal.

## Change a rule

[`oncebitten stats`](stats.md#refused-calls) shows the last calls each rule refused, with the command that narrows it.

An accepted rule is not edited in place: you draft the new version, and accepting it retires the old one. To also block `npm update` and let `npm ci` stay allowed:

```sh
oncebitten draft command "Never run npm install, use pnpm add" --regex '^npm (install|i|add|update)\b' \
  --bad 'npm install left-pad' --fixed 'pnpm add left-pad' --clean 'npm ci' \
  --replaces never-run-npm-install
```

The output and the question for your yes both show the old rule and what stops being blocked:

```text
never-run-npm-install-2: Never run npm install, use pnpm add
effect: blocks the agent's command
replaces: local/never-run-npm-install, which is retired on your yes
  the new rule finds the old bad example too; compare what each matches
  it says: Never run npm install, use pnpm add
  its effect: blocks the agent's command
  matches: ^\s*(?:\S*/)?npm(?:\s+(?:-C|-w|--prefix|--workspace|--registry|--loglevel|--cache|--userconfig)\s+(?:'[^']*'|\S+)|\s+(?:'-[^']*'|-\S+))*\s+(?:install|i|add)(?:\s|$)
  its bad example:
    npm install left-pad
  the new rule matches: ^npm (install|i|add|update)\b
```

A line that starts with `WEAKER:` says that the new rule misses the old bad example, or only warns or reminds where the old one blocks. Only that one example is tried, so compare the two `matches`. In your own terminal, `accept` shows the same and asks before it changes anything. A yes given to an agent's question counts only while the old rule still reads as shown.

Until a person accepts, the old rule stays on. [Who can accept](proposals.md#who-can-accept) is the same as for any draft. On acceptance the new rule turns on first, then the old one gets `status = "retired"` and `retired_reason = "replaced by local/never-run-npm-install-2"`.

- Only an active project or local rule can be replaced, or, with `--everywhere`, an active rule for every directory. A source rule or shipped example exits 2, as in [retire](#retire).
- Without `--id`, a name that is taken gets `-2`, `-3` and so on.
- The new rule covers what the old one covered: with `--everywhere`, name a rule `everywhere/<id>`; without it, a rule of this repository.
- Nothing carries over from the old rule: repeat its examples, and add keys you wrote by hand, such as `checkout`, to the new `rule.toml` and run `oncebitten replay local/<id>` before you accept it. Exceptions name the old id; add them again for the new one.
- For a project rule, commit the changed `rule.toml` of the old rule and share the new one with `oncebitten proposals deliver`. The CI gate runs the old rule until that merges.

## Retire

```sh
oncebitten rules retire <id> --reason "the linter covers this now"
```

Sets `status = "retired"` and `retired_reason` in the rule's `rule.toml`, keeping its comments and layout. A retired rule never runs in `check` or `gate` and needs no proof. The next `baseline update` drops its entries from `baseline.json`.

- Only a project rule (`.oncebitten/rules/<id>/`), a local rule (`.oncebitten/rules.local/<id>/`, id `local/<id>`) or, from 0.12.0, a [rule for every directory](rules.md#rules-for-every-directory) (id `everywhere/<id>`) retires here. A source rule exits 2: retire it in its rules repo, or override it with a project rule that sets `overrides = "<source>/<id>"`. A shipped example exits 2: remove it from `rules.use_examples`.
- An active rule retires only on a person's yes, as [accepting one](proposals.md#who-can-accept) does. In your own terminal, the command shows what the rule stops and asks once. When Claude Code's agent runs it, the permission prompt shows the same; on other hosts, and in a script, it exits 2 and names the command for your terminal. A rule that is not on retires without a question.
- `--reason` must be non-empty. A rule already retired exits 2.
- In CI a retired rule gates until the pull request that retires it merges. The same holds for a rollback.
- `retired_reason` is optional in `rule.toml`; when present it must be non-empty.

## Rollback

```sh
oncebitten rules rollback <id>
```

Returns an active project or local rule to `proposed`, so it stops blocking at once. It needs a person's yes, as [retire](#retire) does. The rule's files and `proof.json` stay. Setting `status = "active"` again re-approves it, and the proof stays valid, because `status` is not part of the proof hash.

Rollback prints the git commands that restore an earlier version of the rule directory; it does not rewrite history itself:

```sh
git log --oneline -- .oncebitten/rules/<id>
git restore --source <commit> -- .oncebitten/rules/<id>
```

A local rule is gitignored and has no history: rollback prints no git commands for it. A restored rule needs a fresh `oncebitten replay` when its files differ from the proven ones. A rule that is not active exits 2; a source rule or shipped example exits 2 as in retire.

## What an agent can still turn off

An agent needs your yes to run `rules retire`, `rules rollback`, `exception add`, a `baseline update` that lets new findings through, or `proposals accept` on a draft made with `--replaces`. These stay open to it:

| What the agent does | What stops |
| --- | --- |
| `oncebitten rules sync` | a rule that a source changed or dropped since the last sync, when the config pins no `rev` |
| `oncebitten hooks uninstall`, `oncebitten setup --remove --yes` | the rules in the agent; `setup --remove` also takes the push hook out |
| `git push --no-verify`, or `core.hooksPath` set elsewhere | the check before that push |
| starts another agent, or itself, with `ONCEBITTEN_TRIAGE=1` set | the rules in that agent; the push hook still checks |
| edits or deletes files in `.oncebitten/`, `.git/hooks/` or the agent's settings | whatever those files turned on |
| runs a script in a terminal of its own, without the variables that mark an agent | the question itself |

oncebitten runs with your account's rights, as the agent does, so it cannot stop these. [`gate pr`](gate.md#rules-come-from-the-base-branch) in CI can: it reads the rules, exceptions and baseline of the base branch, so a change to them counts only after the merge. Require that check, and review changes to `.oncebitten/` as you review code. Local rules never run in CI.
