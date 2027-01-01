# P5 外部 Windows 11 驗收移交（2026-12-31）
使用者決議：需要外部 Win11 執行的項目延後為 P5 最終驗收的一部分；其他阻斷繼續處理。此決議不豁免產品功能、安全、授權或 K01–K22，不代表現有 CI 通過。

## P5.1 外部驗收待辦（全部 Pending）
- 受控 Win11 x64 標準使用者：正式 TIP/TSF 註冊、啟用、解除及實際系統派發 key/focus callbacks，成功與拒絕路徑。
- 真實宿主的組字、提交、取消、選字、焦點/文件切換、密碼與未知敏感欄位、無焦點候選窗，確認實際 Applied 才學習。實機安全未通過前不啟用正式 Key Sink。
- 實際滑鼠、快捷鍵、混合 DPI、多螢幕、主題/高對比與可及性，依 UI V1.0。
- 標準使用者安裝、更新、失敗回滾、ACL、備份還原、解除及重新登入等實機流程。
- 原規格目標硬體完整 K01–K22、離線/穩定/效能及相容性。P5.2 維持 RC、資料/模型授權、簽章、雜湊、發布 Gate；P5.1 未通過不得發布。
每項記錄確切 commit/產物雜湊、OS/硬體/宿主、步驟、預期及實際結果、證據與 PASS/FAIL/PENDING；修復後重驗受影響項。

## 不延後的阻斷與處理方向
- P3.2 52939759080 (39a761c): strict fmt/Clippy/workspace Debug/Release/doc 通過，TSF 合成文件、IPC/HWND、學習 fixture 通過，tsf_dll_smoke 為 sole required fixture failure。52937012776 確認 AdviseKeyEventSink 0x80070057；拒絕後 cleanup/unload 通過。未證實根因。先分離未註冊 DLL 的有效 ABI/生命週期/失敗清理測試與需正式 TSF 註冊的啟用路徑；保留可注入 sink-advice 成功/失敗測試及既有實際 TSF synthetic document regression。不能將任意 E_INVALIDARG 當成功、跳過 fixture、放寬 protected gate 或以假成功推進 baseline。若 CI 驗證契約需調整，先審查等價或更嚴格覆蓋，並保留外部真實派發測試。
- P3.2 完成正式 key controller 與服務/IPC、宿主 lease authority、focus/privacy fail-closed、settings revoke、成功 receipt→SQLite、UI/鍵盤整合及異常復原；測試可以注入/合成但不可授權產品啟用。
- P3.3 52940177999 (8a7a2b1): selected rustfmt failed before compile；使用該 run 的 canonical formatter output 修正 core/resources lexicon/translation 等四檔，再驗證受影響分區，不先推進 baseline。繼續 M7 字典、來源/授權、M8 隔離 worker/取消/崩潰及 M9 證據。原模型約 412 MB peak WS、約 399 MB 壓縮模型代理總量，不符合原目標；替代模型需雙向品質、RAM、容量、延遲、離線及權利實測，不把選型問題移交 P5。
- P3.1 剩餘架構/品質與資源風險：owned FST 保留，persistent zero-copy mmap 仍未交付；先安全 backing、不可變資源及故障隔離、獨立比較，再決定採用。實際四模組合併資源、天雨路滑缺失、今 rank41、語料授權與保存仍須在相應可執行工作中處理；原 K 和發布 hold 保留。原 V1.0 ZIP 全量追溯仍未完成。
- P4 可先完成安裝交易、安全路徑、更新失敗注入、回滾、備份、包裝與合成端對端；僅外部實際執行移交。
仍使用兩個既有分支與原 PR 預算。此文件不改 CI 或 branch protection，不推進驗證基準，不開 PR 或發布。

## Shared key callback adapter (staged 2027-01-01)
Move the COM ITfKeyEventSink implementation into the TSF library's shared KeySink; installed Processor still constructs driver=None with the original revocation-only FocusInvalidator. Detached KeyDriver adapter does not advise or authorize a TIP. It rejects null context and nested key dispatch, invalidates focus before nested focus notifications, and catches driver panics at COM boundary. Explicit independent host policy and physical key ownership remain driver obligations; actual commit errors require reconciliation, no replay. Existing real TSF synthetic document uses the shared detached COM adapter with its fixture-only driver; original preview, denial, commit/cancel, caret/focus, async selection and learning regressions retained. Add pure nested guard test. This staging commit does not touch the existing checkpoint while eafeabd's cumulative format retry runs. No active sink, production IPC hookup, real Win11 authority, merge or baseline advance. New code not yet compiled.

## HostQuery checkpoint (staged)
Existing Q2/P2/Presenter and Worker now have a shared host orchestration owner with settings Binding, independent Live policy and composition revision. After a locally accepted preedit, update queues only latest raw, immediately drops old window, drains one old reply without publication only under unchanged policy; poll progresses bounded transactions without wait. Revocation permanently closes connection, no retry. No selection/reservation/receipt, paging navigation, actual COM driver or production transport authority wired yet. New code and prior detached COM adapter await cumulative regression. External Win11 handoff remains unchanged.

## Host selection transaction (staged)
HostQuery owns semantic navigation and mouse arm/release, page loads, exact C2 reservation and A1 receipt under the same bound Live policy and worker. Local cursor movement may advance UI presentation without emitting a new P2; retain only the actual fully emitted View and reserve the current verified row against that exact service scope. A nonclone EditGrant is issued once only after Reserved, carries original revision, deadline, policy and host-owned row. Owner must independently validate real edit, keep original revision until Recorded, acknowledge only terminal outcome, revoke on uncertainty/changed epoch; no replay, no learning assertion from Recorded. No query/navigation while reservation is open. Existing threaded Session test now exercises cursor movement and NotApplied one-shot receipt; no actual TSF driver wired to this controller yet. Staged separately from d4b4441 formatting retry; pending compile/regression. No production activation or external Win11 execution.

## ReservedEdit shared bridge (staged)
The new IPC EditPermit shares terminal latch with host selection and grant, so delayed TSF callbacks must still pass independent live authority and bound settings even when no polling occurs after host revoke/drop. ReservedEdit uses actual HostEdit and apply_owned; grant text comes only from validated P2/C2, no caller text; original transaction revision kept through A1. COM callback retirement required, no replay, retained original owner on unwind; driver must serialize the composition slot and reconcile uncertain host edits. New real synthetic TSF regression with in-process threaded Session applied/revoked paths; existing actual pipe/SQLite fixture remains distinct. No production activation, authoritative policy or final registered Win11 claim.

## SelectionOwner lifecycle (staged)
Retain one local edit from C2 grant through actual callback retirement and Recorded A1/K1 receipt. HostQuery exposes conservative pending-state indicator, not authorization. SelectionOwner blocks new input during reservation/edit/receipt, irrevocably closes on error/revocation or non-applied recorded outcome, retains cancelled callback until retirement; explicit old composition reconciliation remains mandatory. Existing real synthetic document + local threaded Session fixture now exercises applied, host-only revoke, and explicit owner cancel; no write/report after revoke, no input gate reopen before recorded, no replacement before retirement. This is still not a wired production KeyDriver, actual pipe or SQLite for the new chain. Staged separately from 88d873e formatter retry, no checkpoint trigger until current CI completes. No model changes or registration.

## Unified HostController (staged)
Own original TSF context, composition, HostQuery and SelectionOwner together. Independent revocation-only handle does not borrow the controller across COM; preflight and repeated live checks before publication, apply under valid cookie, report AppliedRetired if document mutation completed but authority was lost. Gate input during reservation/edit/receipt, retain old owner through both callback and worker retirement; explicit original-context cleanup remains required. Real synthetic fixture now goes through shared controller from preedit to service receipt, with independent revocation and cancellation. Still no active installed Driver, real keyboard decoding/physical ledger integration, popup pump, trusted production authority or actual pipe/SQLite for this particular path. Existing independent fixture preserved. No release or Win11 registration.
