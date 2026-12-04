# Rules from review comments: how Kodus does it

Question: how does Kodus's "Kody" learn rules from pull request review comments, and what does that mean for step 18? Sources: the [kodustech/kodus-ai](https://github.com/kodustech/kodus-ai) source at commit `5794a3b` (2026-12-03) and the [kodustech/docs](https://github.com/kodustech/docs) source at `c06c8ce`, published at [docs.kodus.io](https://docs.kodus.io/how_to_use/en/code_review/learning/kody_rules_generation). The repository `kodus-ai/kodus-ai` does not exist; `kodustech/kodus-ai` is the project.


## Trigger

- A cron, `API_CRON_KODY_LEARNING`, default `0 0 * * 6`: Saturday midnight ([`.env.example:709`](https://github.com/kodustech/kodus-ai/blob/5794a3baeffb677e122821469d2c38076fd18c4c/.env.example#L709), [`kodyLearning.cron.ts:60-63`](https://github.com/kodustech/kodus-ai/blob/5794a3baeffb677e122821469d2c38076fd18c4c/apps/api/src/cron/kodyLearning.cron.ts#L60-L63)). It runs per team with learning enabled, per repository with `kodyRulesGeneratorEnabled` ([`:311`](https://github.com/kodustech/kodus-ai/blob/5794a3baeffb677e122821469d2c38076fd18c4c/apps/api/src/cron/kodyLearning.cron.ts#L311)).
- Window: one week for repositories already seeded ([`:361-366`](https://github.com/kodustech/kodus-ai/blob/5794a3baeffb677e122821469d2c38076fd18c4c/apps/api/src/cron/kodyLearning.cron.ts#L361-L366)), three months for a first backfill ([`:459-462`](https://github.com/kodustech/kodus-ai/blob/5794a3baeffb677e122821469d2c38076fd18c4c/apps/api/src/cron/kodyLearning.cron.ts#L459-L462)). A "Generate Kody Rules" button runs the same use case by hand ([docs](https://github.com/kodustech/docs/blob/c06c8ced61b2408a4d7371f899a3aa3aa6f73bfd/how_to_use/en/code_review/learning/kody_rules_generation.mdx#L30-L45)).

## What it reads

- The repository's recent comments, newest first, from the provider's repository-level listing; providers without one fall back to a per-PR walk of general comments, review comments and files ([`generate-kody-rules.use-case.ts:332-404`](https://github.com/kodustech/kodus-ai/blob/5794a3baeffb677e122821469d2c38076fd18c4c/libs/kodyRules/application/use-cases/generate-kody-rules.use-case.ts#L332-L404)). Caps: 100 PRs scanned, 300 comments sampled ([`:99-107`](https://github.com/kodustech/kodus-ai/blob/5794a3baeffb677e122821469d2c38076fd18c4c/libs/kodyRules/application/use-cases/generate-kody-rules.use-case.ts#L99-L107)).
- Filters, in order ([`commentAnalysis.service.ts:456-583`](https://github.com/kodustech/kodus-ai/blob/5794a3baeffb677e122821469d2c38076fd18c4c/libs/code-review/infrastructure/adapters/services/commentAnalysis.service.ts#L456-L583)): dedupe by comment id; drop bot authors; drop Kody's own comments (the self-feedback loop); drop a per-repo reviewer denylist; keep bodies over 100 characters; tag each with the PR's dominant language; keep the first 100.

## How a rule is made

Three LLM calls ([`commentAnalysis.service.ts:220-358`](https://github.com/kodustech/kodus-ai/blob/5794a3baeffb677e122821469d2c38076fd18c4c/libs/code-review/infrastructure/adapters/services/commentAnalysis.service.ts#L220-L358)): generate rules from the comments plus a library of known rules; drop those duplicating the repository's existing rules ([`:297`](https://github.com/kodustech/kodus-ai/blob/5794a3baeffb677e122821469d2c38076fd18c4c/libs/code-review/infrastructure/adapters/services/commentAnalysis.service.ts#L297)); a quality filter ([`:330`](https://github.com/kodustech/kodus-ai/blob/5794a3baeffb677e122821469d2c38076fd18c4c/libs/code-review/infrastructure/adapters/services/commentAnalysis.service.ts#L330)). The model also writes each rule's two examples, one compliant and one not ([`kodyRulesGenerator.ts:68`](https://github.com/kodustech/kodus-ai/blob/5794a3baeffb677e122821469d2c38076fd18c4c/libs/common/utils/prompts/kodyRulesGenerator.ts#L68)). Every rule is a natural-language rule checked by a model at review time; nothing becomes a deterministic check.

## What it keeps, and for how long

- Comments live in memory for one run. The persisted rule carries title, rule text, model-written examples, severity, repository and `origin = past_reviews`; it names no source comment ([`generate-kody-rules.use-case.ts:489-498`](https://github.com/kodustech/kodus-ai/blob/5794a3baeffb677e122821469d2c38076fd18c4c/libs/kodyRules/application/use-cases/generate-kody-rules.use-case.ts#L489-L498)).
- Rules stay until a person deletes them. A separate daily cron pauses rules the team ignores, for organizations that turn it on ([`kody-rules-auto-pause.cron.ts`](https://github.com/kodustech/kodus-ai/blob/5794a3baeffb677e122821469d2c38076fd18c4c/apps/worker/src/cron/kody-rules-auto-pause.cron.ts)).

## Approval

- Code: a generated rule lands `ACTIVE` unless the repository enables `kodyKnowledgeApproval`, which makes it `PENDING` ([`generate-kody-rules.use-case.ts:476-497`](https://github.com/kodustech/kodus-ai/blob/5794a3baeffb677e122821469d2c38076fd18c4c/libs/kodyRules/application/use-cases/generate-kody-rules.use-case.ts#L476-L497), [`knowledge-approval.ts:18-30`](https://github.com/kodustech/kodus-ai/blob/5794a3baeffb677e122821469d2c38076fd18c4c/libs/common/utils/kody-rules/knowledge-approval.ts#L18-L30)).
- Docs say the opposite: generated rules "will NOT take effect until you manually import them" ([`kody_rules_generation.mdx:56-68`](https://github.com/kodustech/docs/blob/c06c8ced61b2408a4d7371f899a3aa3aa6f73bfd/how_to_use/en/code_review/learning/kody_rules_generation.mdx#L56-L68)). The docs also say rules derive from "Kody's past reviews" (line 7), while the code drops Kody-authored comments. The code is the source of truth here.

## What babysit-pr already does

`~/.claude/skills/babysit-pr/SKILL.md` step 3 reads every unresolved thread, top-level comment and review summary on one PR, through the forge CLI, and sorts each into batch, roundup, rerun or no change. It fixes and replies; it keeps nothing after the pass. Its own replies carry a footer, `Disagree? Thumbs-down this reply or answer human to escalate.`, which marks agent-authored text the way Kody marks its own comments.

## Consequences for step 18

| Kodus | oncebitten step 18 |
| --- | --- |
| Weekly cron over every repository | On demand: `oncebitten review-comments <pr>`, which a babysit-pr pass can call |
| One model pass over ~100 comments | No model: deterministic themes, judge drafts for the rest |
| Raw comments in memory only | Same; only a derived theme sentence enters the evidence store, which expires it after `evidence.ttl_days` |
| Drops bots and its own comments | Drops bot authors and agent replies carrying the babysit-pr footer |
| Recurrence left to the model | A theme needs two PRs, as a mined evidence cluster needs two sessions |
| Rules active by default | Proposals stay `proposed`; judge drafts cannot be accepted until the step 16 precision gate |
