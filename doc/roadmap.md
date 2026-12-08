# ruolean 版本計劃（Roadmap）

> 更新日期：2026-12-08。基於 v0.4 完成後的狀態（`cargo test` 40 通過，macOS/Lean 4.36.0/arm64 全綠）。
> 細節與背景見 `README.md` 的「版本紀錄」與「未完成的項目」。

## 現況摘要

- **已達成**：olean 讀取（含 mpz）、Name/ModuleData 解碼、Lean 4.36 IR 解碼與顯示、IR → Cranelift 降階與 JIT、
  執行期物件模型（引用計數、錯誤旗標）、核心 extern 原生實作（Nat/大數/UInt/Float/String/Array/List/IO/Name）、
  名稱雜湊與 Lean 一致、差分測試框架（220 案例）、try/catch 錯誤攔截（4.36 的 `EST.Out` 語意）、
  macOS Apple arm64（arm64 ABI 與 MAP_JIT 實機驗證通過）。
- **主要缺口**：只支援 Lean 4.36（舊版 olean 明確報錯）；`Float32`、`Struct`/`Union`、
  其餘 Init 函式覆蓋不足；`String.Slice` 型別未支援；依賴鎖在 Rust 1.75 相容的舊版。

## 里程碑

### v0.4 — Lean 4.36 支援 ✅（2026-12-08 完成）

決策：只支援 4.36，不做多版本解碼（舊版 olean 在解碼時明確報錯）。

- [x] `src/ir.rs`：依 4.36 的 `Lean.Compiler.IR.Basic` 更新——`IRType` 加 `tagged`(12)/`void`(13)；
  `FnBody` 移除 `mdata`（case/ret/jmp/unreachable 前移為 9–12）；`fdecl` 加第 5 欄 `DeclInfo`（忽略）。
- [x] README「無法辨識的 Name 物件」之謎：不是 Name 問題，是 FnBody 標籤位移把 `ret` 誤判成 `case`。
- [x] 執行期語意：`EStateM` → `EST`（`EST.Out.ok`/`.error` 只剩值欄位；`IO.getStdout` 直接回傳 `Stream`）；
  try/catch 攔截改以分支建構子名稱辨識。
- [x] 新增 extern：`String.toListImpl`、`String.ofList`、`String.decodeChar`、`String.Pos.set`。
- [x] samples：移除 `String.trim` 案例（4.36 已移除），golden 以 4.36.0 重新產生（220 案例）。
- [x] 測試：LEAN_LIB 預設 v4.36.0；`tests/ir.rs` 改為 4.36 的值（Prelude 889）。

驗收：`cargo test` 40 全綠；`ir-check` 於 4.36 的 Init/Std/Lean/Lake（2,581 模組、113,702 宣告）0 失敗。

### v0.5 — Apple arm64 / macOS 執行 ✅（隨 v0.4 完成）

- [x] `cranelift-jit` 0.104 在 Apple Silicon（MAP_JIT）實機運作正常。
- [x] 差分測試 220 案例與 `tests/run.rs` 在 macOS arm64 全綠。
- [ ] 生成的函式簽名標註 `uext`/`sext`（小於 32 位元的整數參數）——目前未標註但實機全綠，
  移到 v0.7 一併處理（防禦性修正）。

### v0.6 — 覆蓋率擴充

目標：縮小核心 extern 的缺口，差分測試規模加倍。

- [ ] `Float32` 外部函式補齊（含零值初始化的正確性，參考 v0.2 之前的教訓）。
- [ ] `coverage` 指令產生的缺口清單逐步消化：其餘 Init 函式、`Struct`/`Union`（4.36 olean 中若出現）。
- [ ] 差分案例擴充至 450+：涵蓋 Float32、Struct/Union、try/catch 與 IO 錯誤路徑的組合。
- [ ] 評估 `String.Slice` 的支援範圍（至少讓 `trimAscii` 等常用函式可編譯）。
- [ ] `List`/`String`/`Array` 常用函式的 `_at_` 特化持續以 golden 測試補齊。

驗收：`coverage` 對 Init 的外部函式缺口僅剩明確列出的例外；差分測試全綠。

### v0.7 — 工程化與發佈

目標：可被他人建置與使用。

- [ ] 生成的函式簽名標註 `uext`/`sext`（Apple ABI 的防禦性修正）。
- [ ] 解除依賴鎖定：升級到目前 Cranelift，提高最低 rustc 版本。
- [ ] GitHub Actions：Linux（Lean 最新 stable）+ macOS（arm64）矩陣，快取 elan 工具鏈。
- [ ] `cargo clippy` / `cargo fmt` 清理；`Cargo.toml` 版本號與實際里程碑對齊（目前停在 0.1.0）。
- [ ] 發佈 binary（`cargo dist` 或手動 release artifact），補上安裝說明。
- [ ] README 英文版或至少 CLI 用法雙語。

驗收：clone → `lake build` + `cargo test` 在 CI 矩陣上全綠；有可下載的 release。

### v1.0 — 穩定性

- [ ] 連續跑 `ir-check` 於整個 `$LEAN_LIB`（Init + Std + Lean）無 panic、錯誤有清楚訊息。
- [ ] 差分測試含隨機生成案例（fuzz），長時間執行無當機或記憶體異常。
- [ ] 錯誤處理全面改為 `Result`（不再用 panic 回報解碼失敗）。
- [ ] 公開 API（lib crate）穩定並有文件註解。

## 不在本計劃內（暫緩）

- Lean 4.36 之前版本的 olean 支援（已決策放棄；升級 Lean 時重新查證佈局即可）。
- 完整 Lean 型別系統/dependent type 的表示——只解碼執行所需的 IR。
- 多執行緒 JIT（Lean runtime 的執行緒語意）。
- Windows 支援。

## 風險

| 風險 | 影響 | 對策 |
|---|---|---|
| Lean 新版又改 IR 格式或執行期語意 | 升級成本（如 v0.4） | 以 `ir-check` 全函式庫掃描快速定位；版本差異記錄在 README |
| Lean 新版的 samples 編譯失敗（API 變更） | 測試無法重建 | samples 盡量用穩定 API；golden 可重新產生 |
| Cranelift 升級破壞降階邏輯 | v0.7 延後 | 升級放 v0.7 單獨做，先以差分測試鎖住行為 |
| Apple arm64 只有單機可測 | 無法穩定驗證 | 以差分測試（golden 檔不需 Lean）做迴歸防護 |
