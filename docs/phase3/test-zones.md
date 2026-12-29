# V1.4 分區驗證（2026-12-29 使用者確認）
沿用 V1.3 三批 PR、正常兩分支、Windows x64 Only、必要 pr-gate/main Integration 與高風險同步規則。不增加 workflow 或管理 PR。日常共用 Extended 僅執行受影響區，完整手動/排程驗收保留；正式 PR 的既有 Workspace 檢查、main 完整回歸及批次必要實機/安全 Gate 不省略。

| 區 | 目前測試入口 |
|---|---|
| T01 Core | moxu-core |
| T02 Resources | moxu-resources、core、離線編譯器交叉雜湊與重現 |
| T03 Learning | spikes/learning |
| T04 Host | moxu-tsf、實際合成宿主/DLL、受影響 IPC |
| T05 Service | spikes/ipc、實際 pipe/bridge |
| T06 UI | moxu-ui-spike、spikes/settings |
| T07 Translation | 現有 nmt/marian 源碼檢查；模型推論須專門里程碑 |

`docs/phase3/validation-base.txt` 為「完整 SHA + internal 或 interface」一行，批次維護者僅在核對成功 run 的確切 head、涵蓋分區和基準鏈後更新；不自動採信上一筆 push 或失敗/取消的 run。自動分類使用 baseline 至實際 checkout 的累積 git diff，包含刪除/改名（no-renames）。已知內部演算法變更可宣告 internal；若有公開 API/語意契約、資料、ABI、跨區接口變更則 interface，關鍵核心/IPC 路徑仍強制相依區。未知路徑、CI、workspace lock 等或基準缺失、非祖先、差異失敗，一律 full fallback。interface 是保守預設，不能將跨區變更標為 internal 以迴避 Gate。日常只 Debug 測試與對應 fmt/Clippy，真實宿主/服務 fixture 在相關區才執行；完整里程碑保留 Debug/Release 與文件建置。Unihan 大規模下載仍顯式 opt-in；NMT 模型、實機、安裝與正式品質證據不可由源碼檢查代替。
初始基準為 4dae7d9... / Windows #52473901598 成功；本次 CI/腳本變更應觸發 full，後續才使用分區。共用 classifier 有小型代表性路徑自檢。維持既有測試案例；新案例以等價類、參數化及必要缺陷回歸為主，不設定硬性數量上限。量測節省須以實際 scoped run 計數，不把估計當成實測。

所有選區的格式檢查先於 Clippy、編譯、Debug/Release 與整合測試；若任一不符，僅產生正規格式診斷並令該次 CI 失敗，不以 runner 上未提交的修改冒稱通過。52501541314 的核心及宿主/服務回歸通過，但舊 NMT 原型格式失敗，成功基準不前移。T07 源碼檢查並非推論驗收。

Windows checkout 的 validation-base.txt 可為 LF 或 CRLF，分類器僅移除結尾 CR 並嚴格驗證單筆紀錄，拒絕額外欄位或多行。缺失/格式不符、commit object 缺失、非祖先各有獨立回退診斷。CI 腳本變更本身仍為 full；須通過該基準後才證明實際分區執行。
