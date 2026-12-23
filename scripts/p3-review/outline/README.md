# 字形輪廓修正的證據

對應 [ADR-018](../../../docs/adr/ADR-018.md)。頁面圖片與匯出的字型屬私人測試資料，沒有提交。頁面以 `file-N-page-N` 表示，N 為實檔排序後的索引。

## 重現

先設定 `P3_PDF_FIXTURES`。多數腳本會把測試片段注入文件模組後以 Rust 1.85.0 編譯，不修改原始碼。

| 腳本 | 內容 | 結果 |
| --- | --- | --- |
| `glyph_check.py` | 以 FreeType 獨立解譯指令，逐字比對引擎輪廓，另以未執行指令的輪廓作反向對照 | [glyph-check.txt](glyph-check.txt)：1,371 字形不符 0 |
| `page_diff.py` | 新舊頁面差異、SHA-256，以及變化是否落在需要指令的字形範圍 | [128](page-diff-128x128.csv)、[1191](page-diff-1191x1684.csv)：範圍外 0 像素 |
| `page_truth.py`、`page_truth.rs` | 整頁像素的獨立真值，只用標準庫 | [page-truth.csv](page-truth.csv)：兩種尺寸各 10/10 |
| `stroke_truth.py` | 五尺寸描邊遮罩的獨立真值 | [stroke-truth.csv](stroke-truth.csv)：15/15 |
| `fill_events.py` | 二十個曾超出填色額度的事件，逐階段成本 | [fill-events.csv](fill-events.csv)：全部完成 |
| `fill_survey.py` | 大尺寸填色成本盤點，使用測試專用的診斷額度 | [fill-survey.csv](fill-survey.csv) |

`glyph_check.py` 與 `page_diff.py` 需要輪廓匯出目錄。以環境變數 `P3_OUTLINE_DIR` 執行 `real_document_replay_inventory` 即可產生。

## 整頁真值

輸入是 Scene 事件，不引用引擎的填色、描邊或合成程式。曲線以密弦計算，並逐像素累計弦與曲線之間的面積。上界可能跨越半階的像素列為未判定，不算相符。合成採 ISO 32000 的 Normal 模式，每次繪製後量化為 8 位元。

| 尺寸 | 有墨像素 | 半透明像素 | 錯誤 | 未判定 |
| --- | ---: | ---: | ---: | ---: |
| 128×128 | 74,420 | 24,878 | 0 | 4 |
| 1191×1684 | 6,854,820 | 690,090 | 0 | 80 |

檔 4 的三頁有白色底圖，因此整頁都是有墨像素，邊緣像素不會半透明。

以修正前的輸出作反向對照，128×128 每頁都有 447 至 3,651 個像素被判為錯誤。

限制：真值與引擎共用同一份 Scene，所以不能發現內容解譯的錯誤。字形輪廓另由 `glyph_check.py` 核對，版面位置由目視確認。

## 目視檢查

十頁在 1191×1684 逐頁檢視。「申、中、月、用、市」及其餘中文筆畫完整，沒有錯位或重疊，字距正常，表格線與英文沒有變化。替代空白維持檔 1 頁 0 為 6、檔 2 頁 0 為 4，符合 ADR-016。

## 歷史證據

- 舊基準雜湊保留在 [exposed/hashes.txt](../exposed/hashes.txt) 與 [adr010/replay.txt](../adr010/replay.txt)，只供歷史查證，不再代表正確內容。差異表的 `old_sha256` 欄是修正前的整頁輸出。
- `fill-limit.csv` 是修正輪廓後、改用列帶核心前，1191×1684 用完填色額度的 20 個事件。
- `trial.patch` 是最初的試驗修改。
