# P3.2 開發收斂與 P5 完整驗收移交（2027-01-02）

使用者決議：已實作、有必要自動化證據且不阻礙後續實作的工作，標記開發完成；實際 Win11 驗收統一移交 P5。開發完成不是實機 PASS、正式啟用、整批驗收或發布核准。維持 plan.md、UI V1.0、K01–K22、必要 CI/PR Gate 和 win11-p5-handoff.md。未實作或已知安全/品質缺陷不得改標完成。

## 精確驗證基準

- `2ceba198d7b1075ccbbe983e020b7d044da4a9dcc64a13ee6575e960663b2fbb` / [53327138491, job 165148977010](https://github.com/siyujellyfish/moxu-ime/actions/runs/53327138491/job/165148977010) 自 `cf1dc9c` 通過 T03–T06。已確認 fmt、Clippy、原生導覽、TSF、IPC、Learning、設定及四個必要 Windows fixture。依工作區、DPI、字級與頁內最長標籤估算下次展開欄數，過期版面無法套用，已展開時維持分組。嚴格 HostAttachment 正向編輯仍 PENDING。未重跑完整 Workspace 或 GPUI 上游建置。

- `cf1dc9cf482a749e724b0bbbf830f92bec3e2019ae098a2cc6b53901ce609789` / [53326208834, job 165146007555](https://github.com/siyujellyfish/moxu-ime/actions/runs/53326208834/job/165146007555) 自 `fb5b6b0` 通過 T03–T06。精簡提示依可用性列出翻頁鍵。合成混合候選由數字鍵選字並逐一比對提交後的 UTF-16，含 ZWJ 與變體選擇符。四個必要 Windows fixture 通過。未驗證正式語料品質或外部 Win11。

- `fb5b6b0a1ed2375cbfc3ab00d629327614ba5c9639cc89913dce6cd4a330bac8` / [53325370434, job 165143377135](https://github.com/siyujellyfish/moxu-ime/actions/runs/53325370434/job/165143377135) 通過介面分區 T01–T06，基準 `3e9c39a`。安裝檔案集合、COM 路徑與不完整狀態判讀、啟動期間獨立許可撤銷、四個必要 Windows fixture 及離線重現通過。未操作真實註冊。P32-02/03 仍缺可信清單來源、安裝路徑權限保證、持久所有權交易和正式授權接入。嚴格正向編輯仍 PENDING。

- [P32-01 驗證紀錄](p3-host-service-acceptance.md) — `3e9c39a` / [53313098748](https://github.com/siyujellyfish/moxu-ime/actions/runs/53313098748) 完整 Windows Extended 通過，含同編號不同 Worker 拒絕、正確交接、撤銷、回收與 SQLite 回歸。嚴格 HostAttachment 正向編輯仍為 PENDING。

- 9862b731ea090dda9e2945f134eb1c682d0267ec255764f0845f187b1da4380c / [53303241792](https://github.com/siyujellyfish/moxu-ime/actions/runs/53303241792), job 165073596939: full fmt/Clippy/Workspace Debug/Release/docs, selected zones, offline reproducibility, four required Windows fixtures PASS; reconciliation unit test passes Debug/Release. Read-only profile observer compiled, not run against a registered real profile. Strict attachment positive edit explicitly PENDING.
- 498b29c / 53299015943: factory lifetime and selected Windows fixtures PASS. Latest synthetic first presentation thread 27500/5980 us, pipe 18800/17348 us; republish 1514/1453/2458/3439 us on 9862b73. These are single samples, not K/UI P95/P99 acceptance. Freeze extra optimization unless a functional regression or target measurement requires it.
- GPUI independent GUI/handler/TOML/watcher evidence at 2e7b983 / 53283511133; subsequent selected regressions do not replace the exact GPUI run.

## Status convention

DONE-DEV: implemented submodule and required automated evidence; no new implementation planned for that submodule absent regression.
DONE-SYNTHETIC: synthetic integration exists and passed; production integration remains explicitly tracked.
OPEN: implementation/interface/known defect, must close at assigned phase.
BLOCKED: unresolved defect or dependency. P5-PENDING: actual validation remains to be executed; never substitute PASS.

| Work item | Development status | P5 validation or remaining code |
|---|---|---|
| DLL ABI, COM factory, unload | DONE-DEV | registered standard-user activation and unload |
| Core preedit, commit/cancel, layout/focus, receipt | DONE-SYNTHETIC | actual host and independent authorization after P32-03 |
| Typed IPC, deadlines, recovery, resource and settings revocation | DONE-SYNTHETIC | stress and production host after P32-03 |
| Startup focus revocation | DONE-DEV | actual OS dispatch after integration |
| A/C/D basic navigation, popup, stale selection, D2D/software/GDI | DONE-DEV (existing covered features) | P4 UI polish; P5 actual host/mouse/mixed DPI/accessibility. Missing required functional behavior remains OPEN if found. |
| Basic paging hints and next-expansion sizing | DONE-DEV | Width uses a character estimate. Long-text readability, font fallback and physical display validation remain pending. |
| Mixed Unicode digit selection through TSF | DONE-SYNTHETIC | Production data, real host and field policy |
| GPUI/TOML basic settings | DONE-DEV | real user interaction and full settings matrix |
| SQLite applied receipt | DONE-SYNTHETIC | actual registered host after P32-03 |
| Profile ordering/rollback/removal/reconciliation | DONE-DEV (VM helper/submodules) | P32-02 production ownership and registration transaction |
| Read-only TSF observation | DONE-DEV (compiled and classifier tests) | real registered profile and registry evidence |
| Factory reuse and diagnostic instrumentation | DONE-DEV | P5 target-machine P95/P99 (10/20 ms), cold/warm. No further speculative optimization. |
| Exact transport identity | DONE-DEV | P32-01 verified on 3e9c39a. Registered host execution remains pending. |
| Trusted install/launch/authorization and registered integration | OPEN | P32-02/03 |
| Batch closure | OPEN | P32-04 |

## P32 implementation order

1. P32-01 (P0) DONE-DEV. Both direct publication and startup promotion bind the host to the exact supervised Worker. A matching connection number alone cannot establish identity. Independent privacy and edit authorization remain mandatory.
2. P32-02 (P0): production registration/ownership transaction, independent approved installation inventory and executable provenance, secure namespace/dependency verification, fail-closed incomplete-state handling. Existing read-only observations and pure transaction tests are reusable, not themselves authority. Actual installer packaging, update/rollback implementation and artifact signing are assigned to existing P4/P5 scope; required P3.2 registration code stays here.
3. P32-03 (P0): independently trusted current user/field/host policy source and production host/service lifecycle integration, correct revocation, cleanup, receipt and no sensitive/unknown learning. Keep installed TIP passive until external acceptance; no fixture consent or self-generated digest used as production permission. Add synthetic negative/positive regressions where feasible; strict positive currently PENDING due desktop/activation.
4. P32-04 (P0): audit remaining mandatory UI functional coverage (not speculative enhancements), exact cumulative Windows/Workspace CI, pre-PR review, planned P3.2 PR full gate, squash and main Integration. No early merge or release. P3.3 independent dictionary/quality work can proceed, production integration depends on P32-01–03.

## P5 complete real-machine acceptance (all PENDING)

On controlled Win11 x64 standard-user, record exact commit/artifact hashes, OS build, hardware, host, test scenario, expected/observed, timings and PASS/FAIL/PENDING, no private user text. Cover registered profile lifecycle and ownership/rollback, actual OS key/focus and composition/selection/cancel, ordinary/sensitive/unknown fields and learning outcomes, service crash/recovery and resource cleanup, actual popup and GPUI/setting reload, real mouse/keyboard, DPI/multi-monitor/themes/accessibility, cold/warm full input-to-visible latency distributions, installed size and all K requirements. Use original P4/P5 compatibility/release scope. Fix failing requirements and revalidate affected cases; no active production TIP or release before applicable gates. Strict positive attachment remains a P5 execution target only after production code/authority is delivered, not an already passed test.
