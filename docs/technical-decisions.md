# 技術決策 V1.2
依現有對話重建之基準摘要；原 V1.0 規格 ZIP 尚待比對，不宣稱逐字一致。選型與實測分開管理。

| 類別 | 基準 |
|---|---|
| A | Windows 11、MVP x64、Rust/windows-rs、原生 TSF、Cargo Workspace、Named Pipe、一般使用者程序 |
| B | GPUI 管理介面；Win32 候選視窗、D2D/DWrite、軟體渲染及 GDI fallback、DPI V2、UIA、共用 TOML 主題、GPUI commit pin |
| C | 大千注音 FSM、拼音 Trie、多路解析、保留原始鍵序、DAG/DP、FST、Viterbi/beam、Trigram/Bigram、同步快速候選及非同步重排 |
| D | 加權 Damerau-Levenshtein、SymSpell 類演算法、鍵距、信心門檻、SQLite 本機學習、敏感欄位停用 |
| E | 多來源詞庫、自有格式、FST/二進位/mmap、SQLite、臺灣用語優先、MOE/Unihan/SCOWL 等來源待授權及品質驗證 |
| F | B+ 字典與獨立 NMT 程序，Marian/OPUS-MT、ONNX Runtime、INT8 優先驗證，CPU、雙向中英、按需載入及閒置卸載、可取消 |
| G | CLDR/UCD、臺灣同義詞、FST/倒排索引、ZWJ/膚色、最近及常用符號 |
| H | AIM 操作習慣優先，可自訂快捷鍵；Ctrl+Alt+T/E/U 為待相容性驗證預設；Enter 確認、Esc 分層取消 |
| I | TOML、熱重載、所有產品資料位於安裝目錄、MVP 無同步、最低限度本機備份、無遙測、最少日誌 |
| J | EXE only、Inno Setup 優先驗證、Core/Full/資源包、離線安裝與手動更新、簽章、雜湊、回滾 |
| K | 見下列品質目標 |
| L | GitHub 公開、Actions、nextest、Criterion、fuzz/proptest、UIA、Clippy/rustfmt、audit/deny、Markdown/Mermaid/ADR |
| M | 墨序 MoXu IME、MIT、詞庫與模型各自授權、完全免費、公開開發、穩定後正式發布、資料模組優先後評估 WASM、核心平台無關 |
| N | 每使用者安裝優先，預設 %LocalAppData%\\Programs\\MoXu 且可選路徑；ACL/SID 隔離、最小權限、IPC 超時與復原、資料遷移、x86 後續驗證 |

## 程序邊界
TSF DLL → Named Pipe → moxu-service（核心、原生 UI）；moxu-settings（GPUI）與 moxu-translator（NMT）獨立程序。GPUI/NMT 不進入 TSF DLL。輸入核心不依賴 AI；翻譯 NMT 為唯一預定模型用途。執行時完全離線。

## 品質目標（未實測）
Core 安裝包 ≤80 MB、Full ≤300 MB、安裝後 ≤600 MB；idle RAM ≤20 MB、一般輸入 ≤60 MB、GPUI 額外 ≤150 MB、單向 NMT ≤400 MB；鍵入至候選 P95 ≤10 ms/P99 ≤20 ms；字典翻譯 P95 ≤5 ms、NMT 暖機短句 ≤3 s；常用詞 Top1 ≥95%、句字準確 ≥95%、常見容錯 ≥90%、錯誤自動修正 ≤1%；零焦點搶奪、翻譯崩潰不影響輸入。測試基準 4 GB RAM、雙核心 x64、無獨顯。測量口徑及固定語料待建立。

## 風險
每使用者 TSF/COM 註冊、32 位元宿主、受限程序、GPUI Windows 支援及授權、模型與詞庫再散布、AIM 實際行為均須驗證。Windows 必要登錄資訊不等同產品資料。不得將使用者可寫目錄視為可抵禦同帳號惡意程式的安全邊界。

## O 類
採納 O01–O20、PR01–PR12、CI01–CI18、AG01–AG20，詳見 [GitHub Workflow](github-workflow.md)。L02、M06 依公開開發決策更新，其餘 A–N 不變。Actions 安全規範見 Workflow 文件。

2026-12-27 使用者確認：CI13/CI14 修訂為 Windows Only，產品 Windows 11 x64 不變，無 Linux/macOS CI 驗收要求。詳見 ADR 0003 與 GitHub Workflow。
