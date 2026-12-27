# Phase 2 gate tracker
Grounded in original V1.0 draft DOC-021 (W01–W12 span overall development; W02/W03/W04/W09 key prototypes precede large-scale implementation), plus current V1.2 public workflow. Do not equate all W12 product targets with initial feasibility. Status as of 2026-12-26.
| Gate | Evidence | Missing before acceptance |
|---|---|---|
| W01 baseline | main PR #1 + integration run 51952455388 passed | original draft comparison ongoing; release workflow deferred |
| W02 TSF | 51953415215 initial DLL, 3 unit tests/exports; 51954229576 integrated compile | standard-user profile registration, real host activation, edit sessions/composition, focus/privacy, rollback |
| W03 native/GPUI | upstream Windows requirements and license screened | pinned GPUI + native window prototypes, focus/DPI/fallback and resource measurements |
| W04 resources | candidate screening, synthetic fixture | exact release and hash, source-level notices and rights review, actual licensed sample, coverage |
| W05 IPC | prior DOC-013 design | depends on W02; named pipe peer isolation, bounded queues, deadlines, reconnect/fallback |
| W06 engine | tiny fixture only | licensed sample, compiler, phonetic/trie/DAG/ranking correctness |
| W09 translation | bidirectional candidates and license notes | exact model revisions, CPU INT8, tokenizer, cold/warm latency and RAM, offline cancellation/worker isolation |
| W07/W08/W10/W11/W12 | original WBS prerequisites | subsequent integration, correction/learning/symbols, settings, installer and complete K validation; no acceptance asserted |
All rows except verified W01 CI foundation are partial or pending. Real Windows 11 interactive desktop and legally available AIM comparison evidence are required; CI Server is not a substitute.
