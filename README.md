# ruolean

用 Rust 讀取 Lean 4 的 `.olean`，解碼其中的 IR，並以 Cranelift JIT 執行。

## 目前狀態

- **Linux（Lean 4.22.0，rustc 1.75 沙盒）**：`cargo test` 全部通過。
- **macOS（Lean 4.36.0，arm64）**：尚未通過。`lake build` 與 olean 讀取正常，IR 解碼失敗，原因見下方「已知的 4.36 差異」。

## 需求

- Rust（目前在 1.75 上驗證；Cranelift 與部分依賴鎖在舊版，見 `Cargo.toml` 的註解）
- Lean 工具鏈（elan 安裝即可），`LEAN_LIB` 指向 `lean --print-libdir`

## 建置與測試

```bash
(cd samples && lake build)                  # 產生 samples/.lake/build/lib/lean/Samples.olean
export LEAN_LIB="$(lean --print-libdir)"    # 未設定時預設為 elan 的 v4.22.0 路徑
cargo test
```

`RUOLEAN_SAMPLES_OLEAN` 可覆蓋 Samples 的路徑。找不到 Lean 工具鏈或 Samples 時，相關測試會略過。

## 命令列

```bash
ruolean inspect <x.olean>              # 檔頭、imports、環境擴充
ruolean ir <x.olean> [前綴]            # 印出解碼後的 IR
ruolean ir-check <目錄>                # 解碼目錄下所有 olean 的 IR，統計失敗
ruolean check <目錄或olean>... <函式>  # 只編譯指定函式（寬鬆模式）
ruolean coverage <目錄>                # 統計核心前綴函式的外部函式缺口
ruolean run <目錄或olean>... <函式> [自然數參數...]   # JIT 執行
```

## 程式結構

| 檔案 | 內容 |
|---|---|
| `src/olean.rs` | olean 檔頭與物件圖（含 mpz） |
| `src/name.rs`, `src/module.rs` | `Name`、`ModuleData` 解碼 |
| `src/ir.rs` | IR 資料結構與解碼（標籤與欄位順序依 Lean 4.22 定義） |
| `src/rt.rs` | 執行期物件模型（佈局同 `lean.h`）、引用計數、錯誤旗標 |
| `src/ext.rs` | 外部函式的 Rust 實作（Nat/大數、UInt、Float、String、Array、List、IO、Name） |
| `src/lower.rs` | IR → Cranelift 降階與 JIT 編譯（含內嵌 inc/dec、錯誤檢查、stub） |
| `tests/` | `ir.rs`、`ir_display.rs`（olean 與 IR 結構）、`jit.rs`、`run.rs`（JIT 差分測試） |
| `samples/` | 測試用的 Lean 函式與其 lakefile（toolchain: v4.36.0） |

## 已知的 4.36 差異（待處理）

在 Mac（Lean 4.36.0）上執行 `cargo test`，IR 解碼出現兩個錯誤：

1. `IRType 的標籤異常: 12`：4.36 的 `IRType` 多了構造子（tag 12）。需要用 Lean 查出 4.36 所有 IR 構造子的 cidx 與欄位數，再更新 `src/ir.rs`。
2. `無法辨識的 Name 物件`：`Init/Sym/Simp/SimprocDSL.olean` 中有 `Name` 的物件標籤不是 1 或 2。錯誤訊息會顯示實際的物件種類，需要先確認是什麼。

測試裡寫死的數字（932、26681、12311，見 `tests/ir.rs`）是 4.22 的值，4.36 需要改成依版本計算或改為只檢查「全部能解碼」。

建議的查法（在 Mac 上）：

```bash
cargo build && ./target/debug/ruolean ir-check "$LEAN_LIB/Init" 2>&1 | head -5
```

## 已知的 Apple arm64 注意事項

- Apple arm64 的 ABI 要求呼叫端把小於 32 位元的整數參數做擴充。目前生成的簽名沒有標註 `uext`/`sext`，在 Linux 上沒有問題，在 Apple 上可能出錯。需要實機驗證。
- JIT 記憶體的寫入/執行切換（`MAP_JIT`）在 Apple Silicon 上需要確認 `cranelift-jit` 的行為。

## 除錯經驗

- **非決定性的失敗**：測試曾經因為 `HashMap` 的迭代順序不同，每次取樣到不同的函式，才暴露 `Float32` 零值的 bug。目前取樣已依名稱排序。
- 逐一隔離函式編譯時，用 `catch_unwind`，可以列出所有失敗的函式，而不是在第一個 panic 停止。
- `RUOLEAN_EACH=1 ruolean check ...` 會逐一獨立編譯，用來重現「同一程序中多次編譯」的問題。
- `RUOLEAN_TRACE=1 cargo test ... -- --nocapture` 會印出測試中每個被編譯的函式名稱。

## 版本紀錄

- **v0.2.1（完成）：差分測試框架**
  - 期望值由 Lean 官方執行環境產生：`samples/DiffGen.lean` 對每個案例求值，輸出 `tests/golden/samples.tsv`。
  - `tests/diff.rs` 讀取 golden 檔，用 JIT 執行同一函式，比對結果。測試時不需要 Lean。
  - 目前 95 個案例（Nat、大數、UInt、Float、String、List、Array、Pt 純量欄位、閉包）。
  - 重新產生期望值：`cd samples && ./gen-golden.sh`（使用 `lean-toolchain` 指定的版本）。
- **v0.2.0（完成）：名稱雜湊與 Lean 一致**
  - `String.hash` 為 MurmurHash64A，種子 11（`src/hash.rs`）。
  - `mixHash` 公式以反組譯 `libleanshared.so` 的 `lean_uint64_mix_hash` 確認（`k = a2*M; h = a1^k; t = (k>>47)^h^M; result = t*M`）。
  - 驗證：Init 全部名稱的 olean 內已存雜湊都能重算得到（`tests/name_hash.rs`）；執行期建立的 `Nat.add` 雜湊與 olean 相同。
  - 取得真實值的方法：用 `lean --eval` 查 `hash`/`mixHash`，或用 `cc -I $TC/include ... -lleanshared` 呼叫執行期函式。

## 未完成的項目

- 差分案例目前只涵蓋 Samples；核心 Init 函式（List/String/Array）尚未加入。

- 錯誤不能被 Lean 的 `try/catch` 攔截（只在 IO 邊界轉成 IO 錯誤）。
- `Float32` 的外部函式只做了部分，`Struct`/`Union` 尚未支援（Lean 4.22 的 olean 中沒有出現）。
- 核心 `List`、`String`、`Array` 函式在 IR 中多為 `extern`，差分測試覆蓋仍然有限。
