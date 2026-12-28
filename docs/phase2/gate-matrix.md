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

## Updated evidence (2026-12-27)
- W02: PR #19 reports merged; 52104203056 synchronized Windows TSF fixture callbacks and metadata. Passive installed sink remains; real Win11 host dispatch not verified.
- W03/W10: PR #16 merged, 52094202020 GPUI HWND handler save, previous TOML, separate watcher reload. Full UI, DPI, accessibility and TSF service remain open.
- W04/W06: PR #11 full 44,344 normalized readings / 88,688 rows; 52035002435. PR #12 exact paging. Four readings, word frequencies, licensed full resources remain open.
- W05/W07: PR #10/#15 independent typed candidate/paging IPC, 804 distinct synthetic candidates / 51 pages; 52084019803. Production isolation/queues/host remain open.
- W08: PR #14 and #18 SQLite aggregation and ranked snapshots; 52104186127. Actual host receipts, sensitive context, clock across restarts, quality remain open.
- W09: PR #9 real short-sentence bidirectional inference; 52033599587, phased peak WS ~412 MB and combined compressed model proxy ~399 MB exceed K. No shipping model decision or rights clearance.
- W11: PR #8 staged version installation fault injection 52033915773. No actual registered TSF upgrade, ACL, power-loss or signing acceptance.
- W12: no overall acceptance, Windows 11 interactive standard-user testing and original K evidence outstanding.

### Permanent regression coverage
The main Integration workflow currently covers root workspace tests only. Add locked standalone settings/learning/IPC format, Clippy and tests, actual DLL load and synthetic TSF document, and bounded IPC child-process smoke on the same Windows x64 runner. No GPUI upstream fetch, model/corpus download, installer, registration or release on every main push. One-time work/windows-regression trigger validates migration; remove it before merge. Full desktop and expensive milestone evidence remains separate. This expands regression coverage, does not redefine acceptance.

Windows Integration run 52107211667 on 4b94941 passed root and standalone regression, actual release DLL load, synthetic TSF composition/callbacks, settings, learning and IPC. Removed the one-time branch trigger; final PR gate still required. Pinned cache action emitted Node runtime deprecation warning; no failure. Do not change action pin or allowlist without review.

## Evidence update (2026-12-28, Taiwan)
- W02/W07: PR #30 merged; 52169572264 and main integration 52170047349 passed actual TSF deferred callback in a synthetic host document, cancellation/retirement, stale focus rejection and non-first candidate commit. Passive installed sink; no third-party desktop host acceptance.
- W03: PR #31 merged; 52169829495 and main integration 52172389538 passed bounded UI message pump, stale queued click rejection, WM_QUIT preservation, hardware/software/GDI fixture paths and no activation. Physical mouse and mixed-DPI monitors remain unverified.
- W05/W07: branch work/ipc-selection, synchronized run 52172668080 passed 11 tests and real pipe reservation/outcome roundtrip. NotApplied fixture only. No end-to-end TSF write bridge, production reconnect identity, or learning acknowledgement.
- Permanent Windows regression is now merged and running on main (52172389538); the earlier paragraph describes historical migration, not an outstanding migration task. No Linux runner, model/corpus downloads or registration on every main push.

## IPC to TSF evidence (2026-12-28)
- PR #32 merged, 52173051412 and 52174051452 passed connection-local reservation and reported outcome.
- PR #33 merged, 52174520422 and 52174976973 passed host receipt and expired grant guard.
- PR #34 merged, 52174719726 and 52228553492 passed absolute service deadline and reconnect.
- Branch work/ipc-tsf-bridge, 52229019605 passed actual cross-process exact candidate page, HWND selection, reservation, non-first candidate 名 written via real TSF manager in synthetic document, Applied/Recorded exchange. No installed TIP or production host identity/scheduler/learning acceptance. Keep passive sink and unresolved phase gates.

## Worker bridge evidence (2026-12-28)
- PR #37 merged: 52242245796 bounded IPC worker; PR #38 merged: 52248732082 observed focus mismatch revocation, automatic notification remains unverified.
- PR #39 merged: 52248469227 and 52266333024 real pending overlapped client read cancellation/deadline and reaping.
- Branch work/worker-tsf-bridge: 52266675122 verified the nonblocking worker and session-checked actual TSF commit in the synthetic application. No production scheduler, automatic focus event, learning or desktop acceptance.

## 2026-12-28 V1.3 結案範圍決議
Historical rows above retain original full-product gaps and prior status. Superseding phase-scope decision: see [closure review](closure.md). Environment/feasibility sufficient for closure after the closure PR gate, merge and main Integration succeed. 52269839197 and 52270105152 passed; all unverified product requirements transfer to [Phase 3–5](../roadmap.md) without waiver. No active sink, shipping model, desktop or release acceptance.
