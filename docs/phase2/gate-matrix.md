# Phase 2 gate tracker
Grounded in V1.0 DOC-021 and V1.2 public workflow. Prototype evidence does not establish production readiness. Updated 2026-12-27.

| Gate | Verified evidence | Missing before acceptance |
|---|---|---|
| W01 baseline | PR #1 merged; integration 51952455388 | release workflow deferred; original draft comparison ongoing |
| W02 TSF | PR #5 merged; 52031187940 Windows synthetic document edit/commit/cancel, denied edits, stale-write rejection, DLL load/unload, strict checks | standard-user profile registration, interactive hosts and active key sink, focus/privacy and rollback |
| W03 native/GPUI | PR #4 merged; 52029797533 pinned GPUI HWND smoke; main integration 52030675338 | Win11 interactive focus/DPI/multimonitor/fallback and resource measurements; production toolchain decision |
| W04 resources | 52031628754 official Unicode 17.0.0 archive/file hashes, 20/20 sample lookup | full corpus, coverage/frequencies, source-level notices and redistribution review |
| W05 IPC | PR #3 merged; 52029507756 same-user DACL, deadlines, disconnect and reconnect | cross-user/session isolation, bounded queue/stale request policy, actual worker/TSF integration and fallback |
| W06 engine | 52030985206 / 52031628754 nine tests, trie/DAG, binary roundtrip, phonetic and lookup fixtures | mixed input integration, correction, production FST/ranking, real corpus/performance |
| W09 translation | 52030531997 locked local CPU INT8 synthetic inference; 52031531288 actual Marian tokenizer failure after verified model download | actual bilingual inference, tokenizer fidelity, rights, memory/latency, offline worker cancellation and isolation |
| W07/W08/W10/W11/W12 | original WBS prerequisites | subsequent integration, correction/learning/symbols, settings, installer, complete K validation |

No Phase 2 overall acceptance. CI Windows Server is not a substitute for Win11 interactive desktop or legally available AIM reference evidence. No third-party model or full corpus is distributed.
