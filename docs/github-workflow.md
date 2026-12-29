# GitHub Workflow V1.3
O01 精簡 Trunk-Based；O02 僅 main；O03 活動分支最多 3，正常 1–2；O04 工作批次/WBS；O05 Squash Only；O06 Auto Merge；O07 自動刪分支；O08 Draft 不跑重型 CI，可手動；O09 Fast Gate + 風險感知；O10 main 合併後整合；O11 非同步繼續獨立工作；O12 取消過時 PR CI；O13 0 approvals；O14 不強制同步 main，高風險例外；O15 無 merge queue；O16 Tag + 手動發布；O17 AGENTS.md；O18 快取按實測；O19 Extended 排程/里程碑/手動；O20 release branch 按需。
PR01 一批獨立驗收；PR02 實質變更或提前審查才開 PR；PR03 Draft 可用；PR04 正常 1–2 最多 3；PR05 commit 數不限；PR06 依邏輯拆分；PR07 批次完成且必要檢查通過才合併；PR08 未完成留原分支；PR09 CI 修正留原 PR；PR10 禁重複 PR；PR11 合併後刪分支；PR12 超過三工作日檢視。
CI01 registry cache；CI02 git cache；CI03 build cache 控容量；CI04 sccache 實測後；CI05 本機增量；CI06 nextest 隨規模；CI07 模組感知；CI08 依相依並行；CI09 取消過時；CI10 非必要不下載模型；CI11 資料變更才重編詞庫；CI12 一般 PR 不建 installer；CI13 產品及 CI 驗證以 Windows 11 x64 為目標，GitHub-hosted Windows x64 Runner；CI14 Windows Only，不為平台無關核心另建 Linux/macOS 測試矩陣；CI15 self-hosted 後評估；CI16 job timeout；CI17 actions 固定 SHA；CI18 固定 stable 版本。
L0 本機；L1 pr-gate 1–5 分鐘目標；L2 main 整合 5–15 分鐘；L3 extended 排程/手動；L4 tag + 手動發布。非實測時間。非文件變更跑全 workspace；依風險擴充 Windows 功能驗證，不擴充作業系統矩陣。TSF ABI、IPC、資料格式、安裝、共用核心、CI 高風險變更須同步 main 並驗證對應整合及人工證據。main 整合失敗優先修復或回滾。CI pending 繼續獨立工作；基礎設施失敗最多重試一次。
管理設定：squash only、auto merge、delete head branches；main require PR、0 approvals、pr-gate、conversation resolution、linear history、禁止 force push/delete、strict off、無 queue。若方案或權限不支援，人工核對，不得假稱已強制。Release 須人工核對簽章、雜湊、安裝及授權；目前無 installer，不建立假發布流程。

## 公開開發與 Actions 安全
L02 公開 Repository；M06 公開開發、穩定後正式發布。允許 GitHub 官方 Actions 與逐項核准的外部 Actions，不全面允許 Marketplace；完整 commit SHA 強制；保留 90 天；所有外部 fork PR 需批准；預設唯讀，禁止 Actions 建立及批准 PR。一般 PR 不使用發布 secrets，不使用 pull_request_target 執行不可信程式。Checkout 不保留憑證。以上管理設定由維護者回報完成，尚未透過管理 API 驗證。
CI 必須驗證事件指定的精確 head/base；不得以最新分支內容替代而誤報成功。PR checkout 改取明確 head ref，核對 SHA 後在 runner 本地合併事件 base，再執行測試。高風險 PR 仍須與 main 同步。若 Git 物件仍無法取得，gate 必須失敗。

## Windows Only 修訂（2026-12-27，使用者已確認）
產品目標 Windows 11 x64；所有 Actions job（含分類及 pr-gate）使用 Windows x64，現階段固定 windows-latest；Git for Windows 的 Bash 僅是 Windows 上的 shell，不是 Linux Runner。維持 Rust 核心與宿主解耦，不承諾跨平台相容。Windows Server hosted runner 只能提供自動化證據；Win11 實機標準使用者、焦點、敏感欄位、安裝與效能驗收仍必要。pr-gate 名稱、必要測試、權限、精確 SHA checkout、分支保護及 O 類規則不變。分類步驟掃描現有 block-style workflow 的 literal runs-on 設定，拒絕其他 runner 或動態 matrix；此檢查不是通用 YAML parser 或外部 branch-protection 保證。變更 runner 策略須先有明確決策與 ADR。


## V1.3 批次交付與階段範圍（2026-12-28，使用者確認）
本節補充 V1.2，衝突時以本節的 PR 建立時機及批次預算為準；原 O 類安全、必要 Gate、Windows Only、精確 SHA、保護設定及發布權限不變。
- PR13：一個完整可獨立驗收的功能批次原則上僅一個 PR。Phase 2 結案 1、Phase 3 3、Phase 4 2、Phase 5 2，共 8 個計畫 PR（含結案批次）。預算不是硬性安全限制；重大缺陷、獨立回滾需求或不可相容變更可例外，先記錄理由與影響，若改變已確認範圍則須維護者決策。
- PR14：子功能、測試、文件及修正集中於同一批次分支，commit 數量不限；不按對話、子任務或 CI 修正建立 PR。
- PR15–16：達到 docs/phase3/plan.md 定義的批次驗收條件，且必要預驗證具備證據後才開正式 PR；預設不建立 Draft PR，例外提前審查須有具體理由。開 PR 後實質修正留在原 PR；不得為湊數提前合併。
- PR17–18：正常活動工作分支上限 2（通常 1–2）；沿用現有分支。V1.2 絕對上限 3 僅保留給有記錄的緊急例外。CI pending 可做不衝突的獨立工作，不建立重複分支或 PR。
- PR19–22：以批次 Backlog、完成條件、風險及證據管理；非當前阻礙移交後續階段，不任意新增階段 Gate。安全、資料完整性及當前功能阻斷缺陷仍須處理。每批 PR 附變更、驗收證據、未驗證項及回滾範圍；超出預算須說明。

### CI 與 API 節流
沿用 L0 本機、L1 pr-gate、L2 main Integration、L3 extended、L4 tag/手動發布的原有語意；另在開 PR 前以既有可手動觸發的 workflow 或共用 Windows 批次預驗證取得受影響子系統證據。無本機 Windows 環境時不可假稱本機測試通過。正式 Gate 不得以預驗證取代，且非文件 PR 仍須完整 workspace 檢查、高風險同步與對應子系統檢查。
- 不因每個子功能建立專用 workflow；先集中本批實質變更再觸發預驗證。歷史 Phase 2 branch-only workflow 保留證據，不作為 Phase 3 新分支命名規則；共用流程調整納入既有批次而非另開 PR。
- 取消過時 CI、避免空 commit、無變更重跑及高頻輪詢。每個實質檢查點集中讀取分支/PR/CI 狀態；只下載新增或失敗的必要日誌。基礎設施重試沿用 V1.2。
- 若 main Integration 失敗，先修復或回滾，暫停相依批次；不得為省 PR 而降低必要測試。不得擅改保護、權限或發布。

## V1.4 分區預驗證（2026-12-29 已確認）
依 [分區驗證](phase3/test-zones.md) 在現有 Extended 以累積差異選區，日常不重複執行全 Workspace Debug/Release。原 pr-gate、main Integration、Windows Only、風險與階段結案門檻不變。未知或無法確定影響範圍時執行完整驗證；不為節流刪除必要安全案例。
