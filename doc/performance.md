# 效能比較：原生 Lean vs ruolean

> 量測日期：2026-12-12（ruolean v1.22）。環境：macOS arm64（Apple Silicon）、8 GB 記憶體、
> Lean 4.37.0-rc2、`cargo build --release`。每次量測前確認沒有其他大量佔用記憶體的程式；
> 8 GB 的機器在記憶體吃緊時誤差很大，請以同一台機器、同一執行檔連跑數次的中位數為準。

> 原生編譯、Lean 直譯器（`lean --run`）與 ruolean 三者的比較（v1.45）見 [compile-interp-jit.md](compile-interp-jit.md)。

## 先講結論

- **當 Lean 編譯器用**：原生 `lean` 快得多（同一個小檔案 0.1–0.3 s）。ruolean 的價值不是比
  `lean` 快，而是**不依賴原生 Lean 編譯器／執行期**：它用 Rust 讀 `.olean`、Cranelift JIT
  執行 Lean IR。
- **當執行 Lean 程式用**：ruolean 產生的機器碼計算約慢 **1.6–1.9 倍**，另外有約 0.3 s 的
  載入＋JIT 固定成本。
- **混合模式**（`RUOLEAN_JIT_TOOLCHAIN=0`：工具鏈直接用 libleanshared 的原生機器碼，ruolean 只 JIT
  驅動程式本身）：v1.25 暖啟動 **0.20–0.31 s**，接近原生 `lean` 執行檔（0.13–0.20 s），
  比同一個驅動程式的原生執行檔 `leandriver`（0.65–0.87 s）快。見下面的第 1 節。
- **全部 JIT 的暖啟動（有機器碼快取）**約 **4–5 s** 跑完 Lean 前端；冷啟動約 **24–26 s**（要先 JIT
  編譯約 19 萬個函式）。原生 `lean` 用預先編譯好的 `libleanshared`，所以只要 0.1–0.3 s。

## 1. 編譯／elaborate 一個 Lean 檔（Lean 前端）

`ruolean lean <file>` 會載入並 JIT 執行 Lean 的前端（`samples/LeanDriver.lean`），輸出訊息與
寫出的 `.olean` 與原生相同。原生對照組是工具鏈的 `lean <file>`。

| 輸入 | 原生 `lean` | ruolean 冷啟動 | ruolean 暖啟動（快取） |
|---|---|---|---|
| `tests/frontend/Basic.lean`（17 行） | 0.12 s | 23.5 s | 4.0–4.2 s |
| `samples/Samples.lean`（217 行） | 0.20–0.30 s | 25.6 s | 4.4–4.9 s |

### 混合模式（v1.24–v1.25，2026-12-16，Lean 4.37.0）

`RUOLEAN_JIT_TOOLCHAIN=0 ruolean lean <file>`：Init/Std/Lean 直接呼叫 libleanshared 的原生機器碼，
ruolean 只 JIT 驅動程式（22 個函式）。寫出的 `.olean` 與原生 `leandriver` 逐位元組相同。
原生 `leandriver` 是用 `lake build leandriver` 編成的同一個驅動程式（公平的對照組）。

| 輸入 | 原生 `lean` | 原生 `leandriver` | ruolean 混合模式（暖） |
|---|---|---|---|
| `tests/frontend/Basic.lean` | 0.13 s | 0.64–0.67 s | 0.20–0.21 s（v1.24：0.39–0.43 s） |
| `samples/Samples.lean` | 0.20–0.21 s | 0.75–0.87 s | 0.31 s（v1.24：0.50–0.54 s） |

混合模式暖啟動的時間（Samples，v1.25）：mmap 模組清單快取並核對 fingerprint 約 0.04 s、
解析 extern 0.01 s、啟用執行期 0.03 s、可達性與定義本體（都從快取）0.03 s、`main` 約 0.22 s
（Lean 原生的 elaboration）。v1.24 之前是 0.86 s：0.4 s 花在建立 41 萬個名稱的宣告索引（v1.24 起
全部命中快取時不再建立）、0.15 s 花在解碼整個 67 MB 的模組清單（v1.25 起只解碼表頭，宣告以雜湊表
在映射上查詢）。

### 全部 JIT（`ruolean lean` 預設）

暖啟動仍比原生慢約 20–35 倍，成本幾乎都花在固定開銷，而不是這個檔案本身：

| 暖啟動階段（約） | 時間 |
|---|---|
| 讀模組索引快取（`prog-*.bin`，67 MB） | 0.5 s |
| 可達性與宣告快取（`reach-*.bin`，68 MB） | 0.4–0.6 s |
| 宣告 193,812 個函式 | 0.8 s |
| 讀機器碼快取（`*.bin`，149 MB）＋定義本體（177 k 函式） | 1.3–1.5 s |
| finalize | 0.1 s |
| 執行 5,191 個模組初始化與 `main` | 0.2–1.6 s |

（v1.20 之前暖啟動約 14.5 s；v1.20–v1.22 的快取與 mmap 延遲解碼把它降到約 4 s。）

## 2. 執行一支已編譯的程式（`bench/Bench.lean`）

`bench/run.sh` 用 `leanc -O3` 編成原生執行檔，與 `ruolean run` JIT 執行同一個程式。

| 工作 | 原生（`leanc -O3`） | ruolean JIT | 倍率 |
|---|---|---|---|
| `countPrimes` | 76 ms | 120 ms | 約 1.6× |
| `listWork` | 14 ms | 26 ms | 約 1.9× |
| 行程總時間（含啟動） | 約 0.06 s（暖） | 約 0.30–0.34 s | 約 5× |

執行期計算本身約慢 1.6–1.9 倍；整體多出來的時間主要是載入 `.olean` 與 JIT 編譯（惰性編譯）。

## 為什麼有這個差距

- 原生 `lean`／`leanc`：Lean 前端與執行期早已編進 `libleanshared` 與原生執行檔，啟動只需
  載入共用函式庫。
- ruolean：每個行程都要
  1. 讀取 `.olean` 與 IR；
  2. 以 Cranelift 產生機器碼（冷啟動編譯全部；暖啟動從磁碟快取載入 17.7 萬個函式）；
  3. 執行 Lean 的模組初始化。
  這些是 JIT 模型本身的固定成本，也是 v1.18–v1.22 各版本快取機制要攤掉的部分。

## 如何重現

```sh
# 執行期：原生 leanc -O3 vs ruolean JIT
sh bench/run.sh

# 前端：原生 lean vs ruolean lean（冷／暖）
TC=$HOME/.elan/toolchains/leanprover--lean4---v4.37.0
time "$TC/bin/lean" samples/Samples.lean -o /tmp/native.olean

export LEAN_SYSROOT="$TC" RUOLEAN_CODE_CACHE=/tmp/ruolean-bench
rm -rf "$RUOLEAN_CODE_CACHE"                      # 冷啟動
time ./target/release/ruolean lean samples/Samples.lean -o /tmp/jit.olean
time ./target/release/ruolean lean samples/Samples.lean -o /tmp/jit.olean   # 暖啟動
```

`RUOLEAN_TIMING=1` 會印出暖啟動各階段（模組索引、可達性、宣告、定義本體、finalize、
模組初始化、`main`）的時間。
