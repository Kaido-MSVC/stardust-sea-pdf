# 文件索引

專案原名 pdfword，2026-12-24 改名為 Stardust Sea PDF（套件 `stardust-sea-pdf`，引擎 `stardust-sea-pdf-engine`）。改名前的文件保留舊名與當時的指令、路徑，不回頭改寫。

- [HANDOFF.md](../HANDOFF.md)：目前狀態、驗證方式與後續順序。
- [upgrading-to-1.0.md](upgrading-to-1.0.md)：由 0.16 升級的對照表。
- [public-api.txt](public-api.txt)：公開介面的完整清單，由 `scripts/api/public.py` 產生。
- [pdfword-Rust-Spec.md](pdfword-Rust-Spec.md)：引擎架構與開發規格。
- [encryption-assessment.md](encryption-assessment.md)：不需密碼即可開啟的加密 PDF 評估，結果見 ADR-024。

## 架構決策

- [ADR-001](adr/ADR-001.md)：P2 可編輯 DOCX 的應用層邊界
- [ADR-002](adr/ADR-002.md)：P3 字型、圖片、點陣化與 PNG 的責任邊界
- [ADR-003](adr/ADR-003.md)：JPEG 同步工作與預算所有權
- [ADR-004](adr/ADR-004.md)：JPEG 受管配置失敗
- [ADR-005](adr/ADR-005.md)：P3-3 點陣重放的配置邊界
- [ADR-006](adr/ADR-006.md)：P3-3 方案 C 的點陣渲染邊界
- [ADR-007](adr/ADR-007.md)：P3-3 整頁重放的工程決策
- [ADR-008](adr/ADR-008.md)：P3-3 實線曲段偏移包絡與聯集判定
- [ADR-009](adr/ADR-009.md)：P3-3 局部 A8 契約與折返描邊聯集
- [ADR-010](adr/ADR-010.md)：P3-3 繪製工作量、整頁交付與有限原型
- [ADR-011](adr/ADR-011.md)：C3 法向帶邊界積分有限原型
- [ADR-012](adr/ADR-012.md)：外露邊界與 mode 2 工作量複審
- [ADR-013](adr/ADR-013.md)：單調列帶截面聯集與幾何預算複審
- [ADR-014](adr/ADR-014.md)：單調列帶的退場排程、折返分界及資源契約提案
- [ADR-015](adr/ADR-015.md)：原始數值回查與閉合文字的限定資源試驗
- [ADR-016](adr/ADR-016.md)：零段輪廓、未嵌入字型與圓弧描邊表示
- [ADR-017](adr/ADR-017.md)：跨物件原始數值的有界運算圖
- [ADR-018](adr/ADR-018.md)：必須執行字型指令的輪廓
- [ADR-019](adr/ADR-019.md)：候選渲染改用 f64 核心
- [ADR-020](adr/ADR-020.md)：JPG 輸出
- [ADR-021](adr/ADR-021.md)：真實 PDF 相容性
- [ADR-022](adr/ADR-022.md)：註解、已安裝字型、錯誤型別與圖層
- [ADR-023](adr/ADR-023.md)：結構 DOCX 與 ODT、降級規則與上限
- [ADR-024](adr/ADR-024.md)：加密 PDF 的範圍、權限與檢查
- [ADR-025](adr/ADR-025.md)：不標準 PDF 的容錯、警告與長文件的上限
- [ADR-026](adr/ADR-026.md)：JBIG2 解碼的範圍、損壞處理與圖片上限
- [ADR-027](adr/ADR-027.md)：AES-256 加密的範圍與權限核對
- [ADR-028](adr/ADR-028.md)：JPEG 2000 解碼的範圍、上限與驗證
- [ADR-029](adr/ADR-029.md)：Markdown 輸出的規則、表格、圖片與寫入順序
- [ADR-030](adr/ADR-030.md)：清單續行、跨頁儲存格、行內圖片尺寸與輸入密碼
- [ADR-031](adr/ADR-031.md)：輸出解密後的 PDF
- [ADR-032](adr/ADR-032.md)：預先定義的 CMap 與合成粗體
- [ADR-033](adr/ADR-033.md)：文字 API 與文件資訊
- [ADR-034](adr/ADR-034.md)：頁面的合併、分割、刪除、重排與旋轉
- [ADR-035](adr/ADR-035.md)：其餘漸層、合成斜體與表單外觀
- [ADR-036](adr/ADR-036.md)：1.0 的公開介面
- [ADR-038](adr/ADR-038.md)：超過工作量上限時改以取樣重算

## 歷史報告

各階段的進度、驗收與評估紀錄，內容反映當時的狀態。

- [BASELINE.md](history/BASELINE.md)：pdfword 自研引擎開發基準
- [HANDOFF.md](history/HANDOFF.md)：Stardust Sea PDF 交接紀錄（P3 階段，非目前狀態）
- [P2-ACCEPTANCE.md](history/P2-ACCEPTANCE.md)：Stardust Sea PDF P2 架構分析與驗收紀錄
- [P2-ARCHITECTURE.md](history/P2-ARCHITECTURE.md)：P2 架構複審報告
- [P2-BUILD-MATRIX.md](history/P2-BUILD-MATRIX.md)：P2 候選建置明細
- [P2-CLEANUP-REPORT.md](history/P2-CLEANUP-REPORT.md)：Stardust Sea PDF P2 清理與 P3 開發前交接
- [P2-FINAL-REPORT.md](history/P2-FINAL-REPORT.md)：P2 最終驗收報告
- [P2-REVIEW-FINAL.md](history/P2-REVIEW-FINAL.md)：P2 正式候選驗收與 DOCX 封裝複審
- [P3-ACCEPTANCE.md](history/P3-ACCEPTANCE.md)：Stardust Sea PDF P3 圖形與渲染驗收
- [P3-ARCHITECTURE-REVIEW.md](history/P3-ARCHITECTURE-REVIEW.md)：P3 重大架構複審報告
- [P3-BUILD-MATRIX.md](history/P3-BUILD-MATRIX.md)：P3-0 建置與執行矩陣
- [P3-FINAL-REPORT.md](history/P3-FINAL-REPORT.md)：Stardust Sea PDF P3 階段報告
- [P3-PERF.md](history/P3-PERF.md)：P3 渲染效能實測與驗收標準提案
- [P3-RASTER-DRAFT.md](history/P3-RASTER-DRAFT.md)：REN-01　異演算法獨立驗收草案 v1
- [P3-REPLAY-INVENTORY.md](history/P3-REPLAY-INVENTORY.md)：P3-3 實檔重放阻塞清冊
- [PROGRESS.md](history/PROGRESS.md)：Stardust Sea PDF 開發進度
- [RUST-EVALUATION.md](history/RUST-EVALUATION.md)：Rust 版本評估與浮點原型　2026-12-21
- [pdfword-PDFium-assessment.md](history/pdfword-PDFium-assessment.md)：pdfword｜PDFium 替換評估與自研引擎規格草案
