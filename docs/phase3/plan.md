# Phase 3 — MVP 三批交付（V1.3）
使用者確認：三個計畫 PR、正常活動分支最多二、完整批次驗收後才開 PR。Phase 2 結案合併與 main Integration success 後生效。依 [V1.3 workflow](../github-workflow.md)；不因對話建立 PR。以下為範圍基線，不是已完成功能。

| 批次 / 分支 | 正式交付範圍 | 相依 | PR 預算 |
|---|---|---|---:|
| P3.1 / work/p3-core | 核心輸入 FSM、注音/拼音/英文、詞庫/資源編譯與版本、排序/斷詞、容錯、符號/Emoji、SQLite 學習引擎及穩定 ID | Phase 2 | 1 |
| P3.2 / work/p3-host-service | 正式 TSF COM/Key Sink、組字、IPC/服務與 worker、Session/隱私、Win32 候選與 GPUI/TOML 設定、接通提交後學習 | P3.1 | 1 |
| P3.3 / work/p3-translation | 中英字典及本地 NMT、模型載入卸載、獨立程序、取消與隔離、離線 | P3.1 資源接口；正式宿主接點依 P3.2 | 1 |

## P3.1 批次完成條件
- 正式 core API 及可重現、可驗證的詞庫載入/編譯；資源可合法使用，無未核准散布。
- 原規格 au/、ming→命、ripu 修正、天雨路滑、英文與符號等基礎使用情境，分清真實語料與合成 fixture；不把 fixture 當品質指標。
- SQLite 個人化引擎對已確認候選 ID 聚合並影響排序；取消/未知/敏感/停用不學習。實際宿主回報接入在 P3.2，不冒稱已完成。
- 鎖定依賴、fmt、Clippy、workspace 與受影響學習/資源等 Windows 測試通過；基本資源容量與回歸證據、文件與風險列明。
- 原型移入正式 API 或保留為 fixture，避免重複架構；與現行接口維持相容或明確遷移。

## P3.2 批次完成條件
- UI 依使用者已確認的 [墨序 UI V1.0 設計基線](ui-v1.0.md)：融合方案、A/C 常態可選（預設 A 橫向 9 候選）、A 以 ←/→ 移動及 ↓ 展開、C 以 ↑/↓ 移動及 → 展開，D 四向移動與單一活動垂直欄數字選字、Space/Enter 確認高亮候選、相關 Emoji/Unicode 混合候選、精簡提示，保留可調提示/排列、穩定選字、快捷鍵衝突及原效能 Gate；設計與實作均納入本批，不另開 UI PR。
- 完成正式註冊/解除及宿主組字、提交、取消、候選選擇與焦點切換的程式實作及可自動化驗證；受控 Windows 11 x64 標準使用者實際執行驗收移交 P5.1（2026-12-31 使用者確認）。
- 服務與 TSF 非阻塞查詢、逾時、復原、版本與 session 驗證；真實焦點/敏感欄位安全證據不足時維持被動，禁止正式啟用。
- 正式候選窗、D2D/Software/GDI fallback、GPUI/TOML 基本設定與熱更新；基本 DPI 與無焦點行為；完整宿主/多螢幕/UI 品質在 P4.1/P5。
- 正式成功提交才觸發服務端 SQLite，敏感/停用/失敗及不確定不得學習。必要安全測試及端對端回歸通過。
- 完成所有非外部實機相依的批次工作及必要 CI Gate 後，得依原流程進行程式交付；外部驗收保持 Pending P5，不得宣告產品或實機驗收通過。當前失敗的 DLL CI fixture 仍是阻斷，不因移交而跳過；先建立可重現且有意義的自動驗證與明確外部測試分界。詳見 [移交紀錄](win11-p5-handoff.md)。

## P3.3 批次完成條件
- 雙向本地字典及 NMT 基礎功能、獨立程序與模型管理，離線/逾時/取消/崩潰不影響輸入核心。
- 模型與資源權利清楚、對照原 K 的 RAM/容量/延遲/品質證據；Phase 2 模型超標，候選替代需明確決策，不得擅降目標。
- 若模型選型受阻，先完成未受阻字典及隔離接口，保留同批分支並記錄阻礙；不另開子功能 PR、不將模型未通過宣稱整批通過。
- 不為每個模型新增 PR 或永久 workflow。昂貴驗證用共用手動/里程碑流程。

## 執行與範圍控制
正常按 P3.1 → P3.2 → P3.3；僅在接口已明確且不衝突時並行獨立翻譯工作。每批維護 checklist、風險、最新 commit 與驗收結果；未完成繼續同一分支。CI pending 可工作於獨立任務，禁止高頻輪詢、空 commit、過早 PR。產品級全面品質在 Phase 5，必要安全仍於相應批次完成。P4.1/P4.2 與 P5.1/P5.2 各一 PR，詳見 Roadmap。

## 啟動順序與待辦
- P3.1 首先盤點現有 core/lexicon/learning API、資料來源/授權與 fixture，建立相容正式入口與資源版本策略；接著完成 parser、排名與資源工具，最後整合個人化引擎。所有工作累積於 work/p3-core。
- 既有原始 V1.0 ZIP 原件待取得；可按已確認技術決策進行不相依工作，原件比對列為規格追溯缺口。
- P3.2 的可自動化焦點、安全、實作及必要 CI 仍是批次阻斷；外部真機缺口是 P5.1 與正式啟用阻斷。P3.3 的模型超標與授權仍是批次阻斷；原規格 K 不變。
- 計畫總量：Phase 2 結案 1 + Phase 3 3 + Phase 4 2 + Phase 5 2 = 8。必要獨立回滾/緊急修復可例外，先說明，禁止以湊數降低驗收。

## Confirmed detailed execution checkpoints
See [execution baseline](execution.md) for M1–M9 and batch sequencing. This supplements the existing completion conditions; no additional PRs or lowered gates.
