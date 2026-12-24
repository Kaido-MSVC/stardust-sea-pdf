# 交接紀錄

2026-12-24，版本 0.3.1。P3 階段的舊紀錄在 [docs/history/HANDOFF.md](docs/history/HANDOFF.md)，內容已不反映現況。

## 目前狀態

- PDF 可轉成 JPG、PNG、結構 DOCX 與 ODT。架構與判定規則見 [ADR-023](docs/adr/ADR-023.md)，支援範圍見 [README](README.md)。
- 純 Rust，MSRV 1.85.0，`forbid(unsafe_code)`，不新增相依套件，不修改 `vendor`。
- 標籤 v0.3.0 已公開，不可移動。沒有建立 GitHub Release。

## 0.3.1 的變更

| 項目 | 0.3.0 | 0.3.1 |
|---|---|---|
| 標記後為定位點的清單 | 一般段落 | 原生清單，續行併入同一項 |
| 標題層級 | 依與內文的固定比例 | 依整份文件的標題字級排序 |
| 內嵌字型的粗體 | 只看 `macStyle` | 有 `OS/2` 字重時以字重為準 |
| 白色頁底與多餘閉合點的矩形裁切 | 整頁併成一張圖片 | 不輸出頁底，表格維持原生 |
| 圖片的透明像素 | 黑色，縮放時出現灰邊 | 沿用相鄰的顏色 |
| 長填空旁的上下並排選項 | 可能錯序 | 順序正確 |

## 驗證方式

```text
cargo +1.85.0 test --workspace --locked
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo fmt --all --check
pwsh -File scripts/fuzz.ps1 -Target convert -Seconds 60
```

測試只用合成檔。真實 PDF 與轉換結果屬於私人資料，不提交，也不寫進報告。

## 已知限制

- 多欄接成單欄，沒有框線的表格以定位點排列，表單中上下並排的選項接成一行。
- 不內嵌字型，電腦缺少字型時換行與頁數可能改變。掃描檔只有圖片。
- 標題依字級與粗細判定，與內文同字級的標題不會被辨識。

## 後續順序

1. 整合進 pdfword。
2. 加密 PDF（RC4 與 AES-128）。
3. 合成粗體。
