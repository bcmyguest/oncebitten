# oncebitten documentation

oncebitten captures mistakes from coding agent sessions, drafts a rule from a stated correction or a repeated mistake, and runs the rules you accept in the agent, before a push and in CI.

## Quick start

Run this inside a git repository:

```sh
curl -fsSL https://raw.githubusercontent.com/bcmyguest/oncebitten/main/install.sh | sh   # macOS, Linux
export PATH="$HOME/.local/bin:$PATH"   # add this to your shell profile too
oncebitten setup    # agent hooks, presets and the pre-push gate
oncebitten doctor   # check the result; changes nothing
```

`setup` prints its plan and asks before it writes. [Install](install.md) covers the other install routes, agent plugins, CI and teams.

A drafted pattern or diff rule needs a proof before you can accept it. `oncebitten replay <id>` makes it on your machine; nothing else needs installing. A team can require the [OpenShell](https://docs.nvidia.com/openshell/latest/about/installation) sandbox instead, with [`sandbox.runtime`](configuration.md).

## From mistake to rule

| Stage | What happens, and its command |
|---|---|
| [Capture](capture.md) | Agent hooks record corrections, failures and reverts in a local SQLite file.<br>`oncebitten evidence list` |
| [Evidence](evidence.md) | Similar mistakes join one cluster. A stated rule ("never do X") needs one session, a repeated mistake two. Themes from commits are recorded and draft no rule.<br>`oncebitten evidence show <id>` |
| [Triage](triage.md) | Claude Code, or the host you configure, reads the cluster and drafts a rule.<br>`oncebitten triage <id>` |
| [Proposals](proposals.md) | oncebitten replays the draft on the mistake and its fix. You accept or reject it.<br>`oncebitten proposals list` |
| [Steer rules](steer.md) | The agent's own hook refuses a matching command before it runs, or adds advice.<br>`oncebitten steer` |
| [Live rule checks](lsp.md) | The agent reads the findings right after an edit or a shell command.<br>`oncebitten post-edit` |
| [Gate](gate.md) | Accepted block rules check each push and pull request.<br>`oncebitten gate pre-push` |

## Learn from other sources

- [Review comments](review-comments.md): themes that recur in pull request reviews.
- [Corrections](corrections.md): commits that corrected earlier ones.
- [Suggest](suggest.md): written guidance that no rule enforces yet, and merged fixes that point to one.

## Write and maintain rules

- [Rules](rules.md): format, ids, overrides, lockfile, replay and commands.
- [Steer rules](steer.md): guidance and denials for lessons git cannot see, with support per host.
- [Rule lifecycle](lifecycle.md): ignoring a rule at one place, exceptions, changing a rule, retire and rollback.

## Commands

`oncebitten <command> --help` lists every flag.

```sh
oncebitten config show            # merged configuration as TOML
oncebitten config show --origin   # annotate each value with its layer
oncebitten config path            # configuration files it reads
oncebitten draft code|command|diff ...  # turn one sentence into a tested rule that waits for your yes
oncebitten proposals list         # rules that wait; then show, accept, reject or deliver <id>
oncebitten check                  # run active rules on your uncommitted changes (a push is judged by its commits)
oncebitten post-edit --host claude  # hook: rule findings back to the agent after each edit or shell command (hooks install adds it)
oncebitten lsp                    # opt-in language server: rule violations as diagnostics
oncebitten rules promote <id>     # make a rule that only warns or reminds block; needs a person's yes
oncebitten replay <rule-id>       # prove a rule on its fixtures; writes proof.json
oncebitten gate pr --base origin/main   # CI gate: new violations of the base branch's active block rules
oncebitten baseline update        # accept today's violations in .oncebitten/baseline.json; asks you first
oncebitten setup [--dry-run] [--yes]   # hooks for every host found, presets, pre-push gate
oncebitten hooks install --host claude --scope user   # capture, steer and post-edit hooks; also codex, cursor, copilot, opencode, pi, or all
oncebitten hooks uninstall --host claude --scope user
oncebitten evidence list          # mistake clusters seen in 2+ sessions, or stated once
oncebitten evidence reject <id> --reason "one-off"
oncebitten review-agent [name]    # learn from the review agent you already use
oncebitten review-agent --draft   # one model call looks for the same rule in other words; asks first
oncebitten review-comments <pr>   # recurring review comment themes become proposals
oncebitten review-comments [--since 30d] [--limit N]   # harvest closed PRs (comments and commit corrections) since the last harvest
oncebitten suggest [--dry-run]    # a read-only agent proposes rules for guidance and code conventions no rule enforces
oncebitten suggest --fixes [--dry-run]  # reads merged fix pull requests once a week and drafts at most 3 rules; off by default
oncebitten stats [--since <days>] [--json]   # read-only funnel: signals to clusters to drafts to decisions
```

## Reference

- [Configuration](configuration.md): settings, precedence and the files they come from.
- [Doctor](doctor.md): read-only checks of the installation and the repository.
- [Stats](stats.md): how many captured mistakes became rules.
- [Roadmap](roadmap.md): milestones, build steps and their status.
- [PLAN.md](../PLAN.md): settled decisions.
- [README](../README.md): what oncebitten does, one install, one example and the limits.
