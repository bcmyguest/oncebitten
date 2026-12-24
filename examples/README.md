# Example rules

oncebitten ships these rules inside its binary. None runs until you turn it on.

| Id | Engine | Fires when |
|---|---|---|
| `py-utcnow` | ast-grep | Python calls `datetime.utcnow()` |
| `py-no-print` | ast-grep | Python calls `print` |
| `js-moment` | ast-grep | JavaScript imports or requires `moment` |
| `ts-no-as-any` | ast-grep | TypeScript casts to `any` |
| `rust-no-unwrap` | native | `cargo clippy` reports `clippy::unwrap_used` |
| `py-complexity` | native | `ruff` reports `C901` (complexity above 10) in a changed Python file |
| `py-banned-api` | native | `ruff` reports `TID251` in a changed Python file; the template bans `pickle` |
| `py-acyclic-siblings` | native | `lint-imports` breaks the project's `acyclic-siblings` contract (import-linter `acyclic_siblings`) |
| `arch-diagram` | diff | `src/lib.rs` or a `src/**/mod.rs` changes and no `docs/architecture/*.svg` or `*.png` does |
| `ui-screenshot` | diff | `src/ui/**` changes and no `docs/screenshots/*.png` does |
| `py-constant-source` | judge | a Python change adds a numeric constant with no note of where its value came from; needs `claude` on PATH |
| `no-sudo` | steer | the agent runs `sudo` as any command in a shell line (after `&&`, `;`, `|`, `env`, or by path); the hook denies it ([docs/steer.md](../docs/steer.md)) |

## Turn one on

Name it in `.oncebitten/config.toml` at the repository root:

```toml
[rules]
use_examples = ["py-utcnow", "ui-screenshot"]
```

A listed example runs as active under the id `examples/<id>`. Check your changes against it:

```sh
oncebitten rules list     # shows examples/py-utcnow  block  active  examples  blocks
oncebitten check          # changes since HEAD
```

## Change one

Copy its directory into `.oncebitten/rules/` under a new id, set that id in `rule.toml`, and edit it there:

```sh
cp -r examples/py-utcnow .oncebitten/rules/team-utcnow
```

Set `status = "active"` in the copy to enable it.

## Gate on one

An example listed in `use_examples` gates at once, in CI too: oncebitten reruns its fixtures itself. CI also needs `.oncebitten/rules.lock`: run `oncebitten rules sync` and commit it. A copy that you changed is your own rule, so `oncebitten gate pr` needs a proof for it:

```sh
oncebitten replay team-utcnow     # checks its fixtures on this machine; writes proof.json
git add .oncebitten/rules/team-utcnow
```

When git says that the path is ignored, `oncebitten setup` hid `.oncebitten/`: run `oncebitten setup --share` first.

Replay needs a non-empty `corpus/` of clean files. Every shipped ast-grep and diff example has one.

## Layout

```
py-utcnow/
  rule.toml          # id, mode, status, engine, language
  check.yml          # ast-grep rule (ast-grep engine only)
  fixtures/
    bad.py           # must fire
    fixed.py         # must stay clean
  corpus/            # clean files that must not fire (replay)
```

`diff` rules list changed paths in `fixtures/bad.diff` and `fixtures/fixed.diff`, one per line. `rust-no-unwrap` runs a command; its fixtures are crate roots. The Python presets are described in [docs/rules.md](../docs/rules.md#python-presets). Every field: [docs/rules.md](../docs/rules.md).
