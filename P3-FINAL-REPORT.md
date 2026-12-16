# Stardust Sea PDF P3 階段報告

## 正式產品開發檢查點

P3 **尚未通過**。P1、P2 維持既有 PASS／GO。本次從 `6ed9b29` 接續並逐筆驗證 P2 保留證據 108/108。Identity-V 的核心數值與來源契約已加入正式產品測試，Windows Rust 1.85.0 鎖定離線測試 103/103、stable 嚴格 Clippy 通過。P3-1 其餘項目尚未完成。P3-2 的 JPEG 工作生命週期需 [Astra 架構複審](P3-ARCHITECTURE-REVIEW.md)。P3-3 至 P3-6 未完成。

尚無正式候選執行檔、候選 SHA-256、雙編輯器與跨平台產品回歸，P3 新路徑的 fuzz／ASan 及正式 Cloudflare Quick 尚未執行。

## 2026-12-16　重大架構複審後

**P3-0 GO，P3 功能實作 GO。P3 正式產品尚未通過驗收。** PNG、JPEG、嵌入字型及渲染整合均放行分階段實作。核准的版本、限制、取消邊界與備案見 [ADR-002](ADR-002.md)。[跨平台矩陣](P3-BUILD-MATRIX.md)僅涵蓋獨立原型，未變更 P2 產品原始碼及根鎖定檔。下一階段 P3-1 尚未開始。

## 歷史紀錄　92d54ac 初次預檢

**當時 P3 NO-GO，已由本次複審解除選型阻擋。** Rust 1.85.0 實際拒絕規格 §06 提及的 `image 0.25.10`。另以合成影像確認原候選的長邊限制不能達成歷史相容流程的解碼縮放。字型原首選 `ttf-parser` 已停止維護。Astra 須確認 PNG 直接編碼、JPEG 縮放與嵌入字型選型。 [架構複審需求](P3-ARCHITECTURE-REVIEW.md)

開發起點為 `9a5235b`，P1、P2 維持 PASS／GO。P2 正式受測提交 `9b18f85` 的 108 份保留證據逐筆通過大小與 SHA-256 核對。此輪只新增驗收與架構紀錄及本機最小實驗。產品原始碼、Cargo.lock、ADR-001、第三方聲明及正式 P2 成品保持原樣。

## 已取得的證據

- Windows x64 MSVC Rust 1.85.0。五個獨立候選原型通過鎖定離線建置，`image 0.25.10` 被 MSRV 門檻拒絕。PNG 搭配既有 flate2 版本通過一項透明像素往返測試，另兩項 JPEG 對照測試證明原候選拒絕超長來源及備案可縮放解碼。
- Ubuntu 24.04.5 x64 Rust 1.85.0。沿用 P2 QEMU 快照，補入 GCC 路徑後離線建置五個原型均通過，`image 0.25.10` 因相同 MSRV 限制遭拒。六份鎖定檔雜湊與主機一致，客體正常關機。
- Fontations 的裸 CFF1 與 TrueType 測試各通過一項，取得預期輪廓與字寬。tiny-skia 的裁切交集及預乘 alpha 像素測試通過一項。
- cargo-audit 0.22.2 使用本輪更新的 RustSec 快照 `e6a4960f44887d97ef7978baf51dbfcb12c89ef2`，產品鎖定檔和受測原型的漏洞計數均為 0。開啟 `--deny warnings` 後，產品與 Fontations 原型通過，`ttf-parser 0.25.1` 因停止維護警告 `RUSTSEC-2026-0192` 離開 1。
- 原始鎖定檔、功能圖、稽核 JSON 及輸出日誌留在本機 `target/p3-preflight`。

## 待完成

P3-1 至 P3-6 尚未驗收，範圍及門檻見 [P3-ACCEPTANCE.md](P3-ACCEPTANCE.md)。P3 沒有正式候選產品或候選雜湊。實際文件重轉、Office 圖片編輯、P3 路徑防禦性審查、cargo-fuzz／ASan 及正式產品跨平台回歸均待候選。Cloudflare Full Audit 的指定 profile 為 `quick`，尚未啟動，漏洞挖掘 0 輪，最終覆蓋檢查 0 次，無 P3 正式稽核覆蓋或確認漏洞紀錄。

所有工作留在本機，未推送、發布或啟動 P4。唯讀參考專案僅用於歷史對照。
