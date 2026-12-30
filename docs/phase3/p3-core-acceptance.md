# P3.1 acceptance review (2026-12-30)

Controlling criteria: plan.md and execution.md (M1–M3), original DOC-008 product scenarios and DOC-009/010 architecture. This is a review, not closure, shipping approval, or a PR authorization before the gate. Original product wording in docs/01-product.md explicitly says 命 is searchable, not guaranteed first. No original accuracy or architecture goal is removed.

| plan.md criterion | Evidence | Review |
|---|---|---|
| Formal API, deterministic verified resources | 52724178587 packed FST; 52727233148 mapped-copy; 52742314772 full regression, all symbol pins | Verified development modules; unified bundle startup at 7e83add pending cumulative Windows validation |
| Legal development use, no unapproved distribution | resource-sources.md, development-bundle.md; original fixtures MIT, public Unicode data / NAER CC BY / Tatoeba CC BY 2.0 FR candidates used in temporary development staging only | No data or generated packs committed; final exact notices, corpus preservation and distribution approval remain holds |
| Original phonetic cases | 52666982234, 52683932178, 52731086069 | 命 rank2 in both modes satisfies searchable; 今 rank41 remains a suggestion, not auto-commit; real 天雨路滑 absent |
| Sentence ranking mechanism | existing low-level DAG fixture; new shared resource-scored snapshot fixture in this review | Deliberately synthetic weights, no corpus tuning; pending exact-head CI; real sentence coverage/quality unresolved |
| English and symbols | 52666982234 literal Hello; 52742314772 real symbol sequence and fixture-parent merge | Functional evidence, not desktop or full corpus integration |
| SQLite confirmation and ranking | 52702980771 / 52727233148 T03; learning-integration.md | Confirmed reservation and opt-in/eligibility gating, actual host receipt belongs to P3.2 |
| Windows gates and basic capacity | 52742314772 full; 52730204700 Unicode scale; 52731086069 paired holdout | Latest exact cumulative bundle gate pending; no need to repeat unrelated source milestones without source/format changes |
| Formal API and migration | core-handoff.md / development-bundle.md | Existing compatibility fixtures separate; new complete worker startup scope pending |

## Explicit limits
- Persistent zero-copy mmap is an original architectural objective, not listed as an independent P3.1 gate in plan.md. Mapped-copy is verified but shows no measured advantage. Do not label zero-copy delivered or remove the architecture objective; retain normal owned loader until safe persistent storage is demonstrated and accepted.
- P3.1 requires representative functional scenarios; product-wide quality belongs to later gates. The missing real sentence is a documented linguistic gap, not a successful real-case result. Synthetic evidence must be explicitly separated and pass on the current snapshot path before batch review.
- A development bundle inventory is not a distribution authorization or preserved archive. Keep generated third-party resources out of the public code repository until notice and preservation review. No actual complete four-source bundle measurement yet.
- Do not change PR budget, publish a release, register a live TSF service or waive the Win11 host requirement.
- Latest verified baseline d4f7018; 52755858266 in progress when this review is authored. Do not advance until the exact SHA succeeds. The added scenario fixture is a non-checkpoint commit, so the current bundle run is not cancelled. Before PR, validate cumulative diff and full batch gate.
