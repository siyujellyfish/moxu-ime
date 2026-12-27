# AGENTS.md
遵守 docs/github-workflow.md；O 類優先。
AG01 先查分支/PR；AG02 沿用同批分支；AG03 不逐子任務開分支；AG04 不逐修正開 PR；AG05 不提前合併；AG06 CI pending 不停全部工作；AG07 做獨立任務；AG08 不高頻輪詢；AG09 不空 commit 觸發；AG10 不跳必要測試；AG11 不擅改保護；AG12 不 force push main；AG13 不自建永久分支；AG14 合併後清理；AG15 超預算說明；AG16 完成未受阻工作；AG17 不假稱測試通過；AG18 不忽略整合失敗；AG19 不擅建正式 tag/release；AG20 重大架構變更記 ADR。
記錄 head SHA、測試證據、未驗證項；未通過 gate 不合併。auto-merge 不可用則留下 PR，繼續獨立工作。

公開開發：不得提交 secrets、私人資料或未核准資源。遵守 Actions allowlist、完整 SHA、唯讀與外部 fork 批准規範；不可用放寬權限修復 checkout。

Windows Only（使用者已確認）：Windows 11 x64 產品、Windows x64 CI（含 classify/pr-gate）。不得新增 Linux/macOS runner 或 OS matrix；維持模組解耦不等於跨平台承諾。Windows Server CI 不代替 Windows 11 實機驗收。必要檢查及保護規則不變。
