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

### 從原始碼到跑完：只編譯 `.olean`，以及 `.olean` ＋ JIT 的合計

ruolean 只需要主檔的 `.olean`：`lean -o X.olean X.lean`，不產生 C、不跑 clang（leanai 的程式用 `lake env lean -o`，
依賴的模組已經建好）。下表都是**牆鐘時間**、暖啟動（作業系統已快取 `.olean` 檔、ruolean 有機器碼快取）。
編譯 `.olean` 的 user 時間只有 0.07～0.58 s，其餘大多是映射依賴 `.olean` 的系統時間。

| 程式 | 只編譯 `.olean` | ruolean 執行 | **`.olean` ＋ JIT 合計** | 原生執行檔執行 | 直譯器（含 elaborate） |
|---|---|---|---|---|---|
| Bench | 0.15～0.18 s | 0.27～0.29 s | **0.42～0.47 s** | 0.06 s（另需建置 0.35 s，合計 0.41 s） | 2.3 s |
| gpt 訓練 100 步 | 2.3～3.0 s | 2.27 s | **4.6～5.3 s** | 1.43 s | 41.6～48.1 s |
| gpt 訓練 1500 步 | 2.3～3.0 s | 30.8～31.0 s | **33.1～34.0 s** | 17.2～17.4 s | 沒有跑 |
| milpdemo | 1.8～2.2 s | 9.41 s | **11.2～11.6 s** | 6.76 s | 100.5 s |
| irnnconnect4 selftest | 1.9～2.5 s | 1.80 s | **3.7～4.3 s** | 1.18 s | 無法執行 |

- Bench 的原生建置（暖）：`lean -c` 0.14 s ＋ `leanc -O3` 0.21 s。leanai 的程式原生建置還要編主檔的 C 並連結整個專案，
  這裡沒有單獨量；全部從頭建置原生 1 分 42 秒，ruolean 只需要 `.olean`（混合模式建置 2 分 40 秒）。
- 冷的情況（作業系統還沒快取依賴的 `.olean`）：編譯 gpt 主檔的 `.olean` 第一次要 15 s，直譯器第一次也多 15～20 s；
  ruolean 第一次跑 gpt（沒有機器碼快取）牆鐘 9.5 s（之後 2.3 s）。
- 直譯器每次執行都要 elaborate 主檔；它的牆鐘時間比 user 時間多約 20 s，是載入依賴 `.olean` 的系統時間與等待。

### 直譯器為什麼跑不了 irnnconnect4

```
Could not find native implementation of external declaration 'runBinFF'
(symbols 'lp_leanai_runBinFF___boxed' or 'lp_leanai_runBinFF').
```

`runBinFF` 是 leanai 用 C／Metal 寫的 `@[extern]` 函式，只以靜態函式庫連進執行檔。直譯器只找得到已在行程裡或以
`--load-dynlib` 載入的符號，要另外把這些 C 程式碼做成 `.dylib`（Lake 的 `precompileModules` 或自己寫目標）才行。
ruolean 會讀 Lake 的 `moreLinkArgs`，自己把這些函式庫連成動態函式庫載入，所以可以直接跑。

## 開發迴圈：改一個模組之後重建並執行

在 leanai 改一個模組（在檔尾加一個 `def`），然後讓 gpt 跑 100 步。比較兩條路，牆鐘時間（暖，各兩次）：

- 原生：`lake build gpt`，再執行執行檔。
- JIT：`lake build +examples.GptMain:olean`（只建 `.olean`），再執行 `ruolean exe --lake gpt`。

| 改哪個模組 | 原生：重建 | 原生：執行 | **原生合計** | JIT：只建 `.olean` | JIT：改完第一次執行 | **JIT 合計** |
|---|---|---|---|---|---|---|
| `examples/GptMain.lean`（末端，只有自己要重編） | 4.1～8.1 s | 2.3 s | **6.4～10.3 s** | 1.7～2.1 s | 4.9～7.1 s | **6.6～9.2 s** |
| `NN/Autograd.lean`（底層，下游 NN 的 10 個模組都要重編） | 9.7～11.6 s | 2.4 s | **12.1～14.0 s** | 6.4～8.8 s | 5.2～5.3 s | **11.7～14.1 s** |

ruolean 不改程式、第二次執行是 2.2～2.5 s。

**Lake 怎麼決定重建什麼**：Lake 不常駐監看檔案，每次 `lake build` 重算每個模組的 trace（原始檔雜湊、
import 的模組的 trace、工具鏈與選項），不同才重建。改了一個模組，import 它的整條下游都要重新 elaborate；
但 C 編譯看的是 `.c` 的內容，改 `Autograd` 時下游模組的 `.c` 沒變，只有 `NN.Autograd:c.o` 重編，最後再連結執行檔（約 0.8 s）。
所以原生路線多出來的只有「改到的那個模組的 clang ＋ 連結」，約 2～3 s。

**ruolean 改完第一次執行為什麼多 3～5 s**（`RUOLEAN_TIMING=1`）：

| 階段 | 改完第一次 | 之後 |
|---|---|---|
| 索引宣告（整個程式一份的 `prog-*.bin` 快取失效，重建 41.7 萬條宣告的索引） | 1.84 s | 0 |
| 可達性與外部函式（`reach-*.bin` 失效，重算） | 2.86 s | 0.05 s |
| 機器碼（快取的鍵包含整個程式，783 個函式全部惰性重新編譯） | 約 0.25 s | 0 |

這三份快取都以「整個程式」為單位，任何一個模組改了就全部重來；省下的 clang 與連結時間被這裡吃掉，兩條路線打平。

（以上是 v1.45 的量測。）

### v1.46：快取改成以模組為單位之後

v1.46 把三份快取改成以模組為單位（見 `doc/roadmap.md` 的 v1.46）：模組索引只重新掃描改了的模組、其餘原樣沿用；
工具鏈的 `initialize` 對應存進索引快取，可達性重算不必開啟約 2,000 個工具鏈 `.olean`；機器碼依函式所在模組的
trace（自己與 import 的模組的檔案身分）沿用，只重新編譯受影響的模組的函式。

| 改哪個模組 | ruolean 改完第一次執行（v1.45） | **v1.46** | 重新掃描的模組 | 沿用／重新編譯的函式 |
|---|---|---|---|---|
| `examples/GptMain.lean` | 4.9～7.1 s | **2.55～2.74 s** | 1 | 639／144 |
| `NN/Autograd.lean` | 5.2～5.3 s | **2.63～3.15 s** | 11 | 410／373 |

不改程式時 2.14～2.18 s，所以改完第一次只多 0.4～1 s。

`RUOLEAN_TIMING=1` 看到的各階段（改 `GptMain` 之後）：

| 階段 | v1.45 | v1.46 |
|---|---|---|
| 模組索引（`prog-*.bin`） | 1.84 s（重建全部） | 約 0.4 s（重新掃描 1 個模組，其餘原樣複製） |
| 可達性與外部函式 | 0.8～2.9 s | 0.03～0.04 s |
| 機器碼 | 783 個全部重新編譯（約 0.25 s） | 只編譯 144 個（約 0.03 s） |

這一輪 Lake 自己的時間波動很大（機器在用 swap，`lake build gpt` 5.0～18.7 s、只建 `.olean` 4.8～17.7 s），
所以兩條路的合計看上面第一張表的 Lake 時間加上 ruolean 的時間即可：原生路線比只建 `.olean` 多 clang 與連結約 2～3 s，
執行時原生的 gpt 100 步約 2.3 s、ruolean 約 2.7 s，**JIT 路線每次約少 2 s**。

**結論**：v1.46 之後，改了程式直接用 `lake build +<主模組>:olean` 加 `ruolean exe --lake` 比原生的
`lake build` 加執行稍快，而且不需要 clang。差距不大（每次約 2 s），還不值得改 Lake；要的話可以在 ruolean 這邊
加一個選項自動先建 `.olean`。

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
  C FFI 自動處理；固定成本是第一次 JIT（之後有機器碼快取）與約 0.2～0.5 s 的載入。從原始碼算起，編譯 `.olean`（leanai 的程式約 2～3 s）
  加上 JIT 執行，比直譯器快 5～10 倍（Bench 約 5 倍、gpt 100 步約 8～10 倍、milpdemo 約 9 倍）。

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
