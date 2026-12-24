# oncebitten documentation

oncebitten captures mistakes from coding agent sessions, drafts a rule from a stated correction or a repeated mistake, and runs the rules you accept in the agent, before a push and in CI.

## Quick start

Run this inside a git repository:

```sh
uv tool install oncebitten   # or: npm install -g oncebitten
oncebitten setup             # agent hooks, presets and the pre-push gate
oncebitten doctor            # check the result; changes nothing
```

`setup` prints its plan and asks once before it writes. [Install](install.md) covers the other install routes, agent plugins, CI and teams.

A drafted pattern or diff rule needs a proof before you can accept it. `oncebitten replay <id>` makes it on your machine; nothing else needs installing. A team can require the [OpenShell](https://docs.nvidia.com/openshell/latest/about/installation) sandbox instead, with [`sandbox.runtime`](configuration.md).

## From mistake to rule

| Stage | What happens, and its command |
|---|---|
| [Capture](capture.md) | Agent hooks record corrections, failures and reverts in a local SQLite file.<br>`oncebitten evidence list` |
| [Evidence](evidence.md) | Similar mistakes join one cluster. A stated rule ("never do X") needs one session, any other mistake two.<br>`oncebitten evidence show <id>` |
| [Triage](triage.md) | Claude Code, or the host you configure, reads the cluster and drafts a rule.<br>`oncebitten triage <id>` |
| [Proposals](proposals.md) | oncebitten replays the draft on the mistake and its fix. You accept or reject it.<br>`oncebitten proposals list` |
| [Steer rules](steer.md) | The agent's own hook refuses a matching command before it runs, or adds advice.<br>`oncebitten steer` |
| [Live rule checks](lsp.md) | The agent reads the findings right after an edit.<br>`oncebitten post-edit` |
| [Gate](gate.md) | Accepted block rules check each push and pull request.<br>`oncebitten gate pre-push` |

## Learn from other sources

- [Review comments](review-comments.md): themes that recur in pull request reviews.
- [Corrections](corrections.md): commits that corrected earlier ones.
- [Suggest](suggest.md): written guidance that no rule enforces yet.

## Write and maintain rules

- [Rules](rules.md): format, ids, overrides, lockfile, replay and commands.
- [Steer rules](steer.md): guidance and denials for lessons git cannot see, with support per host.
- [Rule lifecycle](lifecycle.md): exceptions, retire and rollback.

## Reference

- [Configuration](configuration.md): settings, precedence and the files they come from.
- [Doctor](doctor.md): read-only checks of the installation and the repository.
- [Stats](stats.md): how many captured mistakes became rules.
- [Roadmap](roadmap.md): milestones, build steps and their status.
- [PLAN.md](../PLAN.md): settled decisions.
- [README](../README.md): what oncebitten does, install and status.
