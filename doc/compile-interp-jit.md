# 三種執行 Lean 程式的方式：原生編譯、直譯器、ruolean

> 量測日期：2026-12-17（ruolean v1.45）。環境：macOS arm64（Apple Silicon）、8 GB 記憶體、Lean 4.37.0。
> 數字都是同一台機器連跑兩、三次取穩定的值；8 GB 的機器在記憶體吃緊時誤差很大。

## 三種方式

| | 原生編譯 | 直譯器 | ruolean |
|---|---|---|---|
| 怎麼跑 | `lake build` / `lake exe`：`.lean` → `.olean` 和 `.c` → clang → 執行檔 | `lean --run File.lean`（或 `#eval`、`evalConst`）：Lean 內建的 C++ IR 直譯器執行 `.olean` 裡的 IR | `ruolean exe --lake <程式>`／`ruolean run X.olean main`：讀 `.olean` 的 IR，用 Cranelift JIT 成機器碼 |
| 需要先準備 | `.olean` 和 clang 編譯、連結 | 依賴模組的 `.olean`；主檔每次先 elaborate | `.olean`（第一次執行先 JIT，之後讀機器碼快取） |
| Init／Std／Lean | 原生（libleanshared） | 原生（直譯器遇到有原生符號的函式就直接呼叫） | 預設也 JIT；`RUOLEAN_LEAN_RUNTIME=1` 改用原生 |
| 使用者程式碼 | 原生 | 直譯 | JIT |
| C 語言 FFI（`@[extern]`） | 連結進執行檔 | 要另外做成動態函式庫再 `--load-dynlib`，否則找不到 | 讀 Lake 的連結設定，自動載入 |

## 結果

時間是 CPU 的 user 時間（扣掉直譯器 elaborate 主檔的部分），倍數是相對原生編譯。

| 程式 | 內容 | 原生編譯 | 直譯器 | ruolean |
|---|---|---|---|---|
| `bench/Bench.lean` countPrimes(300000) | Nat 迴圈、分支 | 50 ms | 2065 ms（**41 倍**） | 56～59 ms（**1.15 倍**） |
| `bench/Bench.lean` listWork(300000) | List、String、閉包 | 14 ms | 72 ms（5 倍） | 19 ms（1.4 倍） |
| leanai `gpt` 訓練 100 步 | 小型 Transformer，Float 陣列 | 1.16 s | 約 18.6 s（**16 倍**） | 2.09 s（1.8 倍，含載入） |
| leanai `gpt` 訓練 1500 步 | 同上 | 16.9～17.0 s | 沒有跑（估計超過 4 分鐘） | 30.4～30.6 s（**1.8 倍**） |
| leanai `milpdemo` | 混合整數規劃（分支定界） | 6.69 s | 約 88.3 s（**13 倍**） | 8.86 s（**1.3 倍**） |
| leanai `irnnconnect4 selftest` | 神經網路＋ C／Metal FFI | 0.55 s | **無法執行**（見下） | 1.36 s（2.5 倍，大多是固定的載入成本） |
| leanai `irnnconnect4` 訓練（4 盤、30 sims） | 同上 | 117G cycles | 無法執行 | 225～235G cycles（1.9～2.0 倍） |

三種方式的輸出都相同（gpt 的模型檔逐位元組相同）。

### 啟動與準備的成本

| | 原生編譯 | 直譯器 | ruolean |
|---|---|---|---|
| Bench：從 `.lean` 到能執行 | `lean -c` 2.0 s ＋ `leanc -O3` 0.9 s | 0（但每次執行都要 elaborate） | `lean -o` 產生 `.olean` 後即可 |
| Bench：執行一次的牆鐘時間 | 0.06 s | 2.3 s | 0.27～0.29 s（第一次 0.59 s） |
| leanai 主檔 elaborate（直譯器每次都做） | — | user 0.6 s，但牆鐘 18～22 s（載入大量依賴 `.olean`；這台 8 GB 機器上主要在等分頁） | — |
| leanai 全部建置 | 混合模式 2 分 40 秒；原生 1 分 42 秒（含 clang） | — | 只需要 `.olean`，不跑 clang |
| gpt 第一次（沒有機器碼快取） | — | — | 牆鐘 9.5 s（之後 2.3 s） |

### 直譯器為什麼跑不了 irnnconnect4

```
Could not find native implementation of external declaration 'runBinFF'
(symbols 'lp_leanai_runBinFF___boxed' or 'lp_leanai_runBinFF').
```

`runBinFF` 是 leanai 用 C／Metal 寫的 `@[extern]` 函式，只以靜態函式庫連進執行檔。直譯器只找得到已在行程裡或以
`--load-dynlib` 載入的符號，要另外把這些 C 程式碼做成 `.dylib`（Lake 的 `precompileModules` 或自己寫目標）才行。
ruolean 會讀 Lake 的 `moreLinkArgs`，自己把這些函式庫連成動態函式庫載入，所以可以直接跑。

## 另一個工作量：Lean 前端（編譯一個 `.lean` 檔）

這裡「程式」是 Lean 編譯器本身。原生 `lean` 是預先編好的，直譯器不適用。`samples/Samples.lean`（217 行），牆鐘時間：

| 原生 `lean` | ruolean 混合模式（`RUOLEAN_JIT_TOOLCHAIN=0`，暖） | ruolean 全部 JIT（暖） | ruolean 全部 JIT（冷） |
|---|---|---|---|
| 0.22 s | 0.33 s | 6.2 s | 約 22 s |

全部 JIT 的時間幾乎都是固定成本（載入快取、宣告約 19 萬個函式），見 [performance.md](performance.md) 第 1 節。

## 結論

- **直譯器**適合短小的腳本和 `#eval`：不必跑 clang，但計算密集的程式慢 13～41 倍。每次執行都要先 elaborate 主檔
  並載入依賴的 `.olean`，有 C FFI 的程式還要另外做動態函式庫。
- **原生編譯**最快，代價是建置要跑 clang 和連結；改一行就得重編那個模組並重新連結。
- **ruolean** 介於兩者之間、比較靠近原生：只需要 `.olean`、不需要 clang，計算約為原生的 1.15～2 倍（比直譯器快 7～35 倍），
  C FFI 自動處理；固定成本是第一次 JIT（之後有機器碼快取）與約 0.2～0.5 s 的載入。

## 重現

```bash
# Bench（在任一暫存目錄）
TC=~/.elan/toolchains/leanprover--lean4---v4.37.0
lean -o Bench.olean -c Bench.c Bench.lean && leanc -O3 Bench.c -o bench-native && ./bench-native
lean --run Bench.lean
LEAN_LIB=$TC/lib/lean ruolean run Bench.olean main

# leanai（在 leanai 的目錄，先 lake build）
.lake/build/bin/gpt data/corpus/gpt-zh.txt 100 out.bin
lake env lean --run ai/nn/examples/GptMain.lean data/corpus/gpt-zh.txt 100 out.bin
ruolean exe --lake gpt data/corpus/gpt-zh.txt 100 out.bin
lake env lean ai/nn/examples/GptMain.lean     # 只 elaborate，用來扣掉直譯器的這部分
```
