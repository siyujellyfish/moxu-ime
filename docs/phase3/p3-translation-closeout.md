# P3.3 開發收斂與 P5 完整驗收移交（2027-01-02）

使用者決議：已完成實作、有必要自動化證據且不影響後續實作的子項標記開發完成；實機驗收集中 P5。不是整批 PASS、正式啟用、授權批准或發布。原 plan.md、K01–K22、CI/PR Gate 不變；已知缺陷與未實作接口不得移交為實機-only。P3.2 的相依事項見其分支 p3-host-service-closeout.md。模型配置凍結決議仍適用。

## Verified evidence

- `8b40cc823fba1a179a9b8fa002b2b1e5dae394a2a321df3f579c30a5cb471a6b` / [53325774375, job 165144635959](https://github.com/siyujellyfish/moxu-ime/actions/runs/53325774375/job/165144635959) 通過介面分區 T01–T05，基準 `90326ff` 含 `dd119f0`。Windows 驗證 D1 雙向字典管線、15 + 2 筆分頁、絕對索引選字、查無結果及拒絕錯配、過期與撤銷。合成資源只用於驗證。未重跑 T06、T07、原生模型或 AppContainer，未變更模型配置。

- dd119f062fca1f0a1908cb6ce151fabfd91e2a89eead06279d0a5151334feb7d / [53292584112](https://github.com/siyujellyfish/moxu-ime/actions/runs/53292584112), job 165040163686: selected fmt/Clippy/Debug/Windows zones and offline reproducibility PASS, bounded dictionary service long-candidate test PASS. Last full workspace at 90326ff / 53291410591. Advance interface baseline at next substantive checkpoint only after applicable ancestor check; no new CI for this doc.
- b9a3e883 / 53083594677 full Extended incl explicit AppContainer probe PASS. Native 53080644506 pinned resident pair WS 375255040/381718528 B, both below 400000000 B as pair screens only; separate synthetic pipe triplets not same-run full resource TSF aggregate. Native historical cross-host parity still FAIL 19/20 each; preserve exact failed run and outputs.
- Frozen Bergamot Base-memory INT8 release 2.0 W16+Move+Release. No further speculative memory tuning or model switching unless later product gate fails and scope reviewed.
- Frozen H1 first review: zh-Hant-en 11 substantive/4 critical, en-zh-Hant 6 substantive/4 critical; quality blocker, not a target-hardware-only issue. Model selection and rights inventory are not release approval.

## Classification

DONE-DEV = implemented and automated evidence for named submodule. DONE-SYNTHETIC = synthetic integration passed, actual production wiring still tracked. P5-PENDING = real-machine test not performed. OPEN/BLOCKED remain actual code/quality/rights issues.

| Work | Status | Remaining |
|---|---|---|
| Model research selection, frozen profile | DONE-DEV | P5 actual target performance; no new memory tuning now |
| Exact bilingual lookup, resource pins, bounded cursor, typed candidate response | DONE-DEV | Production dictionary rights and host wiring below |
| D1 dictionary IPC and one-use page selection | DONE-SYNTHETIC | P33-01 authorized production broker and approved resources |
| Local native worker, model lifecycle, bounded request and cancellation/reap | DONE-SYNTHETIC | P33-02 actual broker/host integration |
| AppContainer token, dual-stack loopback/WFP, native worker fixture | DONE-SYNTHETIC | P33-02 missing production isolation coverage; P5 broader real deployment network denial |
| Pinned full resource/model coexistence diagnostic | DONE-DEV (measurement only) | P5 actual combined TSF/service/model workload, 400 MB original gate and package size; integration or measurable known failure is not waived |
| Native same-host parity, service/pipe fixture | DONE-SYNTHETIC | P33-03 historical cross-host parity failure |
| H1 quality and rights | BLOCKED | P33-03/04 |
| Batch gate | OPEN | P33-05 |

## Remaining implementation / closure order

1. P33-01 OPEN. The authenticated Worker fixture covers bounded request/response, page identity, ordered resource pins, cancellation by policy and selection. A miss ends lookup without inference. Connect the production broker only with trusted P32-02/03 policy and approved dictionaries. The returned string grants no editing or learning permission.
2. P33-02: real translation request/service route and integration with P3.2 authorized host lifecycle. Bind cancellation, focus and privacy, deny stale/untrusted responses, isolate model process and ensure cleanup without blocking core; synthetic and native regressions, production non-loopback isolation design and evidence as feasible. Depends on P32-01–03 for formal host. Existing fixtures are not authority for production activation.
3. P33-03: preserve native historical parity failure (19/20 each). Investigate cross-host reproducibility and semantic equivalence; any change to exact parity contract requires explicit reviewed decision, not silent waiver. Address H1 substantive/critical errors using generic improvements and independent fresh holdout/semantic review, not hardcoded outputs. No unsupported quality pass.
4. P33-04: complete independent model/dictionary/linked dependency rights and exact inventory (including oneMKL), distribution notices/source obligations; no unapproved asset distribution. Known rights uncertainty cannot be solved by testing on physical PC. Keep NMT disabled/unreleased until gates.
5. P33-05: exact cumulative/full CI and meaningful native milestone, batch review, planned P3.3 PR full gate, squash/main Integration. No early merge. P3.2 dependency and unresolved defects stay explicit.

## P5 real-machine acceptance (all PENDING)

Controlled Win11 x64 standard user on original target hardware: registered host bilingual dictionary and NMT cold/warm/direction switching, actual focus/cancel/stale and sensitive/unknown cases, no learning on unconfirmed output, model lifecycle/crash/cleanup, deployed worker network denial (IPv4/IPv6, LAN/internet/UDP as applicable), actual complete TSF/service/full-resource/model aggregate RAM and installed size, latency/quality/compatibility original K. Record exact artifact hashes, hardware/OS, scenario, complete measurements and expected/observed PASS/FAIL/PENDING. Existing native/CI failures, actual production interface gaps and rights/quality cannot be reclassified as passed. P5 fixes and affected retests mandatory on failure. No release before required safety, rights and quality approval.
