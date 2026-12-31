# Phase 3 execution baseline (confirmed 2026-12-29)
See plan.md for controlling completion gates and P3.2 ui-v1.0.md on its batch branch. The approved M1–M9 checkpoints are internal, not extra PRs.
| Checkpoint | Deliverables | PR |
|---|---|---|
| M1 | Unified core API, immutable resource version and stable candidate identity, resource compilation/manifest/provenance | No |
| M2 | Dachen/pinyin/custom layout, mixed input, bounded DAG/context ranking, correction, Unicode/Emoji resource and candidates | No |
| M3 | SQLite aggregate learning, confirmed outcomes and ranking feedback, core and affected Windows regression | P3.1 |
| M4 | Production TSF/service/IPC, authentication, lifecycle, focus/privacy, cancellation and recovery | No |
| M5 | Approved A/C/D UI, state-aware keyboard navigation, GPUI/TOML settings | No |
| M6 | Host success-to-learning integration and guarded key-sink implementation; automated regression; external Win11 desktop acceptance transferred to P5.1 (activation remains blocked) | P3.2 |
| M7 | Bidirectional dictionary, translation API and licensed model selection | No |
| M8 | Local CPU inference, isolated process, cancellation, model lifecycle, candidate integration | No |
| M9 | Offline/quality/resource and isolation evidence, batch gate | P3.3 |

Normal two active branches; use existing branch for fixes. P3.1 then synchronize P3.2; P3.3 may proceed independently only once a branch slot is free and interfaces are stable. Three planned PRs, not one per checkpoint. Keep original safety and K goals; full compatibility, packaging and product quality remain P4/P5. No new per-feature workflows. Core and service share ranking snapshots; presentation and session validation remain separate.

Original V1.0 ZIP was available again in the current execution environment; DOC-009/010/011/014/015 and DOC-019–022 were directly checked. In particular, do not conflate AIM habits with verified AIM behavior, do not claim heuristic scores are trained frequencies, and preserve all K01–22 including P95 dictionary <=5 ms, NMT warm <=3 s, installed <=600 MB, accuracy/false-auto-correction and target hardware. Full archive traceability review remains open. No upstream corpus is approved by this check.

V1.4: daily checkpoint validation is cumulative and zone-aware; see [test zones](test-zones.md). Full PR/main/phase gates remain unchanged.

2026-12-31 scope decision: external Windows 11 execution only moves to P5.1, per [handoff](win11-p5-handoff.md). No changes to existing CI gates, PR budget or verified baseline. Implement and validate all independent work before batch delivery; no production activation or release before the mandatory external evidence.
