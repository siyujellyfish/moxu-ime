# Phase 2 結案審查（2026-12-28）

## 決議與範圍
使用者已確認 V1.3，Phase 2 以測試環境整合及技術可行性為結案範圍；凍結原型功能擴張。原 Roadmap 的真機、授權、資源與品質要求移交後續相應批次，並未豁免或改變產品門檻。
審查基準：main 4e0da9ca0ac427ccab15be3d2fce605510971f37a9981961d17c6d69b381ff62；學習分支已驗證原始碼 322e99b3770265c67fb539eded53053b66ee6e71b128536deffd98e7dd6e3f29。前者 Windows Integration [52269839197](https://github.com/siyujellyfish/moxu-ime/actions/runs/52269839197) success；後者嚴格預驗證 [52270105152](https://github.com/siyujellyfish/moxu-ime/actions/runs/52270105152) success（18 IPC、9 SQLite/整合、6 UI）。已核對 job log，後者沒有執行真實 TSF→SQLite 鏈路。
**審查判定：環境與原型證據足以結案；結案生效仍須本批 PR Gate、合併及合併後 Integration 成功。** 不先標記合併或未取得的 CI 結果。

| 領域 | 環境/可行性審查 | 仍須處理（後續產品 Gate） |
|---|---|---|
| W01 | Windows x64、鎖定 Rust、fmt/Clippy、Release、永久回歸通過 | 原始 V1.0 ZIP 原件核對待取得；P5.2 發布規範 |
| W02/W05/W07 | 真實 TSF Manager 合成文件、DLL、非阻塞 IPC/Overlapped、選字與回報，52269839197 | P3.2 正式服務/Key Sink、Session 身分、焦點與敏感欄位；自動 focus event 未驗證（52242132985 failed；52269839197 log false）；Win11 真機基本宿主驗收，P4.1 廣泛相容性 |
| W03/W10 | Win32/D2D/GDI、GPUI pinned HWND、TOML watcher 52094202020；main regression | P3.2 正式 UI/GPUI 設定與 DPI、無焦點；P4.1 實體多螢幕及可及性 |
| W04/W06/W08 | 原創詞庫/Unihan 規模、Trie/DAG、混合輸入、修正、SQLite 及 ID 聚合（52270105152） | P3.1 合法資源來源/版本/授權與品質、正式排序/學習引擎；P3.2 實際宿主 Applied→DB 與隱私判定；P5.1 真實語料與效能 |
| W09 | CPU INT8 雙向短句原型 52033599587；可行性與不足有證據 | P3.3 模型選型、雙向品質、離線/取消/隔離、授權；約 412 MB peak WS 與約 399 MB 壓縮模型代理總量超過原目標，無合格 shipping model；P5.1/P5.2 最終 K 與授權 |
| W11 | EXE staged 更新與失敗保持舊版 52033915773 | P4.2 真實註冊、標準使用者、ACL/路徑、升級/回滾、備份及解除；P5.2 簽章 |
| W12 | 回歸環境具備，非 RC 驗收 | P5.1/P5.2 完整 K、Win11 目標機及正式發布驗收 |

已知風險保留為 [Phase 3 計畫](../phase3/plan.md) 的相應 Gate，而非追加 Phase 2 測試。正式 Key Sink 維持被動；未核准語料與模型不隨產品散布。Windows Server runner 不能代替 Win11 互動桌面。原產品規格及授權要求不改。既有原型程式碼、失敗紀錄、CI 證據全部保留。後續不得以本結案文件宣稱已達產品效能或可發布。
