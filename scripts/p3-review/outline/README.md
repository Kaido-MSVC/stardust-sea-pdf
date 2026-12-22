# 字型指令試驗

這裡保存 [ADR-018](../../../ADR-018.md) 的試驗證據。試驗程式碼沒有併入正式流程，正式輸出不受影響。

| 檔案 | 內容 |
| --- | --- |
| `trial.patch` | `font/embedded.rs` 的試驗差異。以環境變數 `TRIAL_HINT` 開啟，需要時才執行字型內的指令 |
| `fill-limit.csv` | 1191×1684 下，輪廓修正後填色額度用完的 20 個事件 |

頁面圖片含私人文件內容，因此不提交。

## 重現

1. 在乾淨的工作樹執行 `git apply scripts/p3-review/outline/trial.patch`。
2. 設定 `TRIAL_HINT=1` 與 `P3_PDF_FIXTURES`，執行 `real_document_replay_inventory` 及 `real_document_reference_replay`。
3. 量測後以 `git apply -R` 還原。

`fill-limit.csv` 由另一個暫時改動取得：遇到 `Limit` 時略過該事件並繼續，用來數出整頁受影響的事件數。這個改動沒有保存，因為正式流程不得略過失敗事件。

## 結果

| 項目 | 正式流程 | 執行字型指令 |
| --- | ---: | ---: |
| 128×128 完成頁數 | 10/10 | 10/10 |
| 1191×1684 完成頁數 | 10/10 | 3/10 |
| 中文字形目視 | 缺筆、錯位 | 檢視的一頁正確 |
