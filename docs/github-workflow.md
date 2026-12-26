# GitHub Workflow V1.2
O01 精簡 Trunk-Based；O02 僅 main；O03 活動分支最多 3，正常 1–2；O04 工作批次/WBS；O05 Squash Only；O06 Auto Merge；O07 自動刪分支；O08 Draft 不跑重型 CI，可手動；O09 Fast Gate + 風險感知；O10 main 合併後整合；O11 非同步繼續獨立工作；O12 取消過時 PR CI；O13 0 approvals；O14 不強制同步 main，高風險例外；O15 無 merge queue；O16 Tag + 手動發布；O17 AGENTS.md；O18 快取按實測；O19 Extended 排程/里程碑/手動；O20 release branch 按需。
PR01 一批獨立驗收；PR02 實質變更或提前審查才開 PR；PR03 Draft 可用；PR04 正常 1–2 最多 3；PR05 commit 數不限；PR06 依邏輯拆分；PR07 批次完成且必要檢查通過才合併；PR08 未完成留原分支；PR09 CI 修正留原 PR；PR10 禁重複 PR；PR11 合併後刪分支；PR12 超過三工作日檢視。
CI01 registry cache；CI02 git cache；CI03 build cache 控容量；CI04 sccache 實測後；CI05 本機增量；CI06 nextest 隨規模；CI07 模組感知；CI08 依相依並行；CI09 取消過時；CI10 非必要不下載模型；CI11 資料變更才重編詞庫；CI12 一般 PR 不建 installer；CI13 Windows 平台驗證；CI14 Linux 可驗證平台無關核心；CI15 self-hosted 後評估；CI16 job timeout；CI17 actions 固定 SHA；CI18 固定 stable 版本。
L0 本機；L1 pr-gate 1–5 分鐘目標；L2 main 整合 5–15 分鐘；L3 extended 排程/手動；L4 tag + 手動發布。非實測時間。現階段僅 core crate，非文件變更跑全 workspace；未來擴充矩陣。TSF ABI、IPC、資料格式、安裝、共用核心、CI 高風險變更須同步 main 並驗證對應整合及人工證據。main 整合失敗優先修復或回滾。CI pending 繼續獨立工作；基礎設施失敗最多重試一次。
管理設定：squash only、auto merge、delete head branches；main require PR、0 approvals、pr-gate、conversation resolution、linear history、禁止 force push/delete、strict off、無 queue。若方案或權限不支援，人工核對，不得假稱已強制。Release 須人工核對簽章、雜湊、安裝及授權；目前無 installer，不建立假發布流程。

## 公開開發與 Actions 安全
L02 公開 Repository；M06 公開開發、穩定後正式發布。允許 GitHub 官方 Actions 與逐項核准的外部 Actions，不全面允許 Marketplace；完整 commit SHA 強制；保留 90 天；所有外部 fork PR 需批准；預設唯讀，禁止 Actions 建立及批准 PR。一般 PR 不使用發布 secrets，不使用 pull_request_target 執行不可信程式。Checkout 不保留憑證。以上管理設定由維護者回報完成，尚未透過管理 API 驗證。
CI 必須驗證事件指定的精確 head/base；不得以最新分支內容替代而誤報成功。PR checkout 改取明確 head ref，核對 SHA 後在 runner 本地合併事件 base，再執行測試。高風險 PR 仍須與 main 同步。若 Git 物件仍無法取得，gate 必須失敗。
