# AGENTS.md
遵守 docs/github-workflow.md；O 類優先。
AG01 先查分支/PR；AG02 沿用同批分支；AG03 不逐子任務開分支；AG04 不逐修正開 PR；AG05 不提前合併；AG06 CI pending 不停全部工作；AG07 做獨立任務；AG08 不高頻輪詢；AG09 不空 commit 觸發；AG10 不跳必要測試；AG11 不擅改保護；AG12 不 force push main；AG13 不自建永久分支；AG14 合併後清理；AG15 超預算說明；AG16 完成未受阻工作；AG17 不假稱測試通過；AG18 不忽略整合失敗；AG19 不擅建正式 tag/release；AG20 重大架構變更記 ADR。
記錄 head SHA、測試證據、未驗證項；未通過 gate 不合併。auto-merge 不可用則留下 PR，繼續獨立工作。

公開開發：不得提交 secrets、私人資料或未核准資源。遵守 Actions allowlist、完整 SHA、唯讀與外部 fork 批准規範；不可用放寬權限修復 checkout。

Windows Only（使用者已確認）：Windows 11 x64 產品、Windows x64 CI（含 classify/pr-gate）。不得新增 Linux/macOS runner 或 OS matrix；維持模組解耦不等於跨平台承諾。Windows Server CI 不代替 Windows 11 實機驗收。必要檢查及保護規則不變。

## V1.3 連續自主實作（使用者已確認）
以 docs/phase3/plan.md 的完整批次為工作單位。Phase 3 預算 3 PR；Phase 4、5 各 2；Phase 2 結案 1。正常活動分支最多 2，原絕對上限 3 僅限記錄緊急例外。每次「繼續」先恢復既有批次、讀取最新 main/分支及必要驗收狀態，累積實質 commit，不因對話結束、單一測試通過或小修正開 PR。達批次完成條件與必要預驗證才開正式 PR，CI 修正在原 PR；不新增子功能專用 workflow，不高頻輪詢。跨批次風險與非阻礙改善記錄 Backlog；安全、資料完整性、必要 Gate 不得延後或弱化。Phase 2 已凍結功能範圍；結案 PR 合併且 main Integration 成功後方可視為環境結案並展開 Phase 3，尚未驗證的 Win11 真機、模型、授權等仍按後續 Gate 辦理。

## V1.4 測試節流
日常在既有 Extended 執行 [分區預驗證](docs/phase3/test-zones.md)。只在查核成功 run 的確切 SHA、涵蓋分區與基準鏈後更新 validation-base.txt；失敗/取消不可推進基準。跨接口風險採 interface，CI/未知路徑回退 full。維持原必要 Gate，不新增專用 workflow/PR，不重複測試同一邏輯。
