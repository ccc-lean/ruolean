# ruolean

用 Rust 讀取 Lean 4 的 `.olean`，解碼其中的 IR，並以 Cranelift JIT 執行。

## 目前狀態

- **macOS arm64 與 Linux**：`cargo test` 全部通過（510 個差分案例，Lean 4.37.0；4.36.0 的 508 個在 v1.22 以前驗證通過）。
- 支援 Lean 4.37.0（預設；v1.23 起，之前是 4.37.0-rc2）與 4.36.0 的 olean；較舊版本會在解碼時報錯。沒有設定 `LEAN_LIB` 時，
  依要執行的 olean 記錄的版本選 elan 的工具鏈。版本紀錄與計劃見 `doc/roadmap.md`。

## 需求

- Rust ≥ 1.97（Cranelift 0.138）
- Lean 工具鏈（elan 安裝即可，4.37.0 或 4.36.0），`LEAN_LIB` 指向 `lean --print-libdir`

## 建置與測試

```bash
(cd samples && lake build)                  # 產生 samples/.lake/build/lib/lean/Samples.olean
(cd samples && ./gen-golden.sh)             # 重新產生差分測試的期望值（Lean 版本變更時）
export LEAN_LIB="$(lean --print-libdir)"    # 未設定時依 olean 的版本選 elan 的工具鏈（預設 v4.37.0）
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
ruolean exe [--lake 名稱 | 根模組] [程式參數...]       # 執行 Lake 專案的執行檔（v1.34）
ruolean lean <與 lean 相同的參數>               # 以 JIT 的 Lean 前端編譯（v1.26 起命令列同 lean）
```

以 JIT 執行 Lean 編譯器前端（v1.15、v1.17；v1.26 起參數與 `lean` 完全相同，例如 `-o -i -c --setup --json --run`）：

```bash
ruolean lean 檔案.lean -o 輸出.olean
```

讓 Lake 用 ruolean 編譯整個專案（v1.26；預設混合模式，記憶體與原生 lean 相近）：

```bash
scripts/ruolean-sysroot.sh                 # 建立 target/ruolean-sysroot（bin/lean → ruolean）
LAKE_OVERRIDE_LEAN=1 LEAN_SYSROOT=$PWD/target/ruolean-sysroot lake build
```

專案的執行檔若有 `@[extern]` 的 C/Rust 實作，用 `leanffi/` 把它們包成一個 dylib（v1.27）：

```bash
cd leanffi && RUOLEAN_FFI_GUI=0 RUOLEAN_FFI_C=專案/c/shim.c RUOLEAN_FFI_LIBS=專案/rs/target/release=名稱 \
  RUOLEAN_FFI_CFLAGS=-I/opt/homebrew/include RUOLEAN_FFI_LINK_ARGS="-framework Security" cargo build --release
ruolean run --native leanffi/target/release/libruolean_leanffi.dylib .lake/build/lib/lean/Main.olean main 參數…
```

### ruolean exe：給 Lake 的執行介面（v1.34）

在 Lake 專案根目錄（已 `lake build` 出模組）直接以 JIT 執行某個 `lean_exe`，不必原生連結：

```bash
ruolean exe --lake agent --help            # 根模組、連結設定取自 .lake/build/bin/agent.{trace,rsp}
ruolean exe examples.CliDemo -- --help     # 只給根模組（純 Lean 程式）
ruolean exe --rsp 連結回應檔 --link -lfoo --lib .lake/build/lib/lean 根模組 程式參數…
```

約定（lake-plus 的 `lake exe --jit` 依此呼叫）：

| 參數 | 意義 |
|------|------|
| `--lake <名稱>` | 從 `.lake/build/bin/<名稱>.trace` 取根模組、`<名稱>.rsp` 取連結參數（需要原生連結過一次） |
| `--rsp <檔>` | Lake／clang 的連結回應檔；可重複 |
| `--link <參數>` | 一個連結參數（`moreLinkArgs`、`moreLinkObjs` 的目的檔、`-L`、`-l`、`-framework`）；可重複 |
| `--lib <目錄>` | 模組的建置目錄，預設 `.lake/build/lib/lean`；依賴套件在 `.lake/packages/*/.lake/build/lib/lean` 自動加入 |
| 根模組 | 第一個非選項參數（`--lake` 時省略）；執行它的 `main` |
| 程式參數 | 根模組之後（或 `--` 之後）的全部參數；結束碼即 `main` 的結果 |

FFI：連結參數去掉 Lean 自己的部分（Lean 模組的 `.c.o.export`、工具鏈的 `-L`、`-lInit` 等）後，
若其中的目的檔與函式庫定義了程式缺少的 extern，就以 `cc -dynamiclib -undefined dynamic_lookup`
連結成專案 dylib（只拉進定義這些符號的目的檔），lean.h 的執行期函式由共用的執行期 dylib 提供
（`leanffi/` 不含專案程式碼建一次）。兩者都快取在 `~/.cache/ruolean/ffi/`（專案 dylib 依輸入檔內容的雜湊）；
`RUOLEAN_LEANFFI` 可指定現成的執行期 dylib。

parser、elaborator、tactic 等 Lean 寫的部分都由 ruolean JIT（v1.18 起惰性編譯：函式第一次被呼叫時才編譯，
只需要約 19 萬個中的 6 萬個；`RUOLEAN_LAZY=0` 改回啟動時全部平行編譯），
kernel 與 olean 讀寫呼叫 libleanshared；訊息與寫出的 olean 與原生 `lean` 逐位元組相同。
第一次執行後機器碼存在 `~/.cache/ruolean/code/`（v1.20 起每個函式獨立 zstd 壓縮，前端約 149 MB），
模組索引（v1.21，約 67 MB）與可達性結果也存在同一個目錄；之後同樣的工具鏈直接載入、不再編譯，也不必重新開啟任何
模組檔（v1.22 起解壓縮重用同一緩衝）（`RUOLEAN_CODE_CACHE=0` 關閉；`RUOLEAN_CODE_CACHE_DAYS` 控制清除過期快取，預設 7 天；刪除該目錄即清除）。
工具鏈取 `LEAN_SYSROOT`（預設 elan 的 4.37.0）。驅動程式（`samples/LeanDriver.lean`）
第一次使用時以工具鏈的 `lean` 編譯一次，快取在 `~/.cache/ruolean/leandriver/`。

### CLI (English)

```bash
ruolean inspect <file.olean>            # header, imports, environment extensions
ruolean ir <file.olean> [prefix]        # print decoded IR
ruolean ir-check <dir>                  # decode all oleans under a directory, report failures
ruolean check <dir or olean>... <fn>    # compile a single function (lenient mode)
ruolean coverage <dir>                  # extern coverage gaps of core-prefix functions
ruolean run <dir or olean>... <fn> [nat args...]     # JIT-execute a function
ruolean exe [--lake name | root module] [args...]    # run a Lake project's executable (v1.34; FFI from Lake's link args)
ruolean lean <same args as lean>                # compile with the JIT'd Lean frontend (lean-compatible CLI, v1.26)
```

`LEAN_LIB` points at the Lean library directory (`lean --print-libdir`; defaults to elan's
v4.36.0 toolchain). Tests skip silently when the toolchain or `samples/.lake/build/` is missing.

## 程式結構

| 檔案 | 內容 |
|---|---|
| `src/olean.rs` | olean 檔頭與物件圖（含 mpz） |
| `src/name.rs`, `src/module.rs` | `Name`、`ModuleData` 解碼 |
| `src/ir.rs` | IR 資料結構與解碼（標籤與欄位順序依 Lean 4.36 的 `Lean.Compiler.IR.Basic`） |
| `src/rt.rs` | 執行期物件模型（佈局同 `lean.h`）、引用計數、錯誤旗標 |
| `src/ext.rs` | 外部函式的 Rust 實作（Nat/大數、UInt、Float、String、Array、List、IO、Name） |
| `src/lower.rs` | IR → Cranelift 降階與 JIT 編譯（含內嵌 inc/dec、錯誤檢查、stub） |
| `tests/` | `ir.rs`、`ir_display.rs`（olean 與 IR 結構）、`jit.rs`、`run.rs`（JIT 差分測試）、`common/mod.rs` |
| `examples/` | 除錯工具：`probe`（物件圖）、`shape`（IR 條目形狀）、`finddecl`（查宣告） |
| `samples/` | 測試用的 Lean 函式與其 lakefile（toolchain: v4.36.0） |

## 效能比較

與原生 Lean 的實測對照見 [`doc/performance.md`](doc/performance.md)。摘要（v1.22，macOS arm64，
Lean 4.37.0-rc2）：

- **執行已編譯的程式**（`bench/run.sh`）：ruolean JIT 的計算約慢原生 `leanc -O3` 1.6–1.9 倍，
  另有約 0.3 s 的載入＋JIT 固定成本。
- **執行 Lean 前端**（`ruolean lean`，217 行的 `Samples.lean`）：原生 `lean` 約 0.2–0.3 s；
  ruolean 暖啟動（機器碼快取）約 4.4–4.9 s、冷啟動約 25 s，差距主要是每個行程都要載入並
  JIT 約 17.7 萬個函式。混合模式（`RUOLEAN_JIT_TOOLCHAIN=0`，工具鏈用 libleanshared 的原生機器碼）
  暖啟動約 0.2–0.3 s（v1.25），接近原生 `lean`，比同一個驅動程式的原生執行檔 `leandriver`（0.75–0.87 s）快。
- **真實專案 leanai**（v1.26）：以 Lake 透過 ruolean（混合模式）從頭建置 188 個模組，產物與原生建置相同；
  JIT 執行純 Lean 的執行檔，數值程式約慢原生 2.6–4 倍（milpdemo 18 s 對 6.8 s、gpt 訓練 175 s 對 43 s）。
  v1.28 起使用者程式以 Cranelift 的 `opt_level=speed` 編譯（`RUOLEAN_OPT=none` 改回），
  bench 的 countPrimes 約 1.0–1.3 倍原生。v1.35 起 JIT 程式碼直接從空閒串列配置小物件：milpdemo 約 1.6 倍原生、
  gpt 訓練約 3.7 倍（見 `doc/roadmap.md`）。v1.36 起引用計數的編碼與 lean.h 相同：只有一條執行緒碰得到的物件（rc > 0）
  不用原子操作，交給其他執行緒（Task、跨執行緒的 Ref、GUI 派送）之前才標成跨執行緒物件（rc < 0）。
  v1.37 起閉包呼叫（`ap`）在參數剛好足夠時由 JIT 程式碼直接呼叫目標函式（gpt 訓練的指令數少約 9%）；
  v1.38 起小函式內嵌到呼叫端（Cranelift 的 `Context::inline`），gpt 訓練約 2.7 倍原生。
  v1.39 起多個 ruolean 行程（Lake 平行建置、同時執行的 `ruolean exe`）寫入機器碼快取與建置 FFI 快取時持有檔案鎖；
  `ruolean exe` 的機器碼快取預設開啟。v1.40 起 leanai 的 42 個執行檔中 37 個、`tests/` 的 29 個測試都與原生比對
  （其餘 5 個需要另外建置的 GUI shim 或下載的資料）；Int 的小數值運算不再經過大數（irnnconnect4 訓練快約 2 倍）。
  v1.41 起小物件的配置器按頁管理（同 mimalloc，釋放時放回所屬的頁），長時間執行後仍保有區域性：irnnconnect4 訓練再快約 1.85 倍（約 2.8 倍原生）。
  v1.46：快取以模組為單位，改了一個模組以後（`lake build +<模組>:olean` 再 `ruolean exe --lake`）第一次執行只多 0.4～1 s。
  v1.45：gpt 訓練約 1.78 倍原生、irnnconnect4 約 1.9 倍、milpdemo 約 1.3 倍；剩下的差距分散，見 `doc/roadmap.md` 的 v1.45 結論。
  找熱點：`RUOLEAN_PROF=1`（指令層級取樣，`scripts/prof.py`）、`RUOLEAN_DISASM=<函式>`（`scripts/jitdis.sh`）。
  v1.44 起不會出錯的內建運算之後不再檢查錯誤旗標：gpt 訓練約 1.85 倍原生、irnnconnect4 約 1.96 倍、milpdemo 約 1.4 倍。
  v1.43 起 JIT 機器碼緊密排列：全部 JIT 的前端冷啟動峰值約 1.35 GB（原本 2.5 GB），暖啟動約 1.0 GB。
  v1.42 起整數寬度轉換、Nat 與 UInt 的互轉、Float32 轉換、`ByteArray.push` 在 JIT 中展開：irnnconnect4 訓練約 2.46 倍原生、gpt 訓練約 2.25 倍。
  需要 FFI 的執行檔（TLS 網頁、資料庫、ffmpeg、Metal 張量）以 `leanffi` 包成 dylib 後 `ruolean run --native`
  執行，結果與原生相同（v1.27）。`scripts/leanai-check.sh` 重做全部比對。
- ruolean 的目標不是比原生 `lean` 快，而是**不依賴原生 Lean 編譯器／執行期**。

## Lean 4.36 的 IR 佈局（與 4.22 的差異）

`src/ir.rs` 依 Lean 4.36 的 `Lean.Compiler.IR.Basic` 查證：

- `IRType` 加了 `tagged`（12）與 `void`（13）。
- `FnBody` 移除了 `mdata`，`case`/`ret`/`jmp`/`unreachable` 整體前移為 9–12。
- `Decl.fdecl` 加了第 5 欄 `DeclInfo`（`sorryDep?`、`maxJp`、`maxVar`，解碼時忽略）。
- 執行期語意變更：`EStateM` 改為 `EST`（`EST.Out.ok`/`.error`，world 是 `Void`，執行期被消去，
  所以 `IO.getStdout` 直接回傳 `Stream`、IO 結果建構子只剩 1 個欄位）。
- `case` 的 `tid` 不再是型別名稱（變成 `obj`/`tobj`/純量型別名）；try/catch 攔截改以
  分支的建構子名稱（`EST.Out.error`）辨識。
- `String.trim` 已從核心移除（`String.Slice` 取代），samples 不再涵蓋。

```bash
cargo build && ./target/debug/ruolean ir-check "$LEAN_LIB/Init" 2>&1 | tail -3
```

## 已知的 Apple arm64 注意事項

- Apple arm64 的 ABI 要求小於 32 位元的整數參數做擴充；生成的簽名已標註 `uext`（v0.7），實機差分測試全綠。
- JIT 記憶體（v1.43）：macOS arm64 上機器碼放在 `MAP_JIT` 的區段，寫入的執行緒以 `pthread_jit_write_protect_np`
  切換可寫／可執行，惰性編譯的函式緊密排列（`src/jitmem.rs`）；cranelift-jit 預設每次 finalize 都從新的一頁開始，
  冷啟動的前端因此多用約 900 MB。`RUOLEAN_JIT_MEM=system` 改回預設。

## 除錯經驗

- **非決定性的失敗**：測試曾經因為 `HashMap` 的迭代順序不同，每次取樣到不同的函式，才暴露 `Float32` 零值的 bug。目前取樣已依名稱排序。
- 逐一隔離函式編譯時，用 `catch_unwind`，可以列出所有失敗的函式，而不是在第一個 panic 停止。
- `RUOLEAN_EACH=1 ruolean check ...` 會逐一獨立編譯，用來重現「同一程序中多次編譯」的問題。
- `RUOLEAN_TRACE=1 cargo test ... -- --nocapture` 會印出測試中每個被編譯的函式名稱。
- **JIT 程式碼當機**：`RUOLEAN_PERFMAP=1` 寫出 `/tmp/perf-<pid>.map`；macOS 的當機報告
  （`~/Library/Logs/DiagnosticReports/ruolean-*.ips`）中的位址可以對照它查出 JIT 函式。
- **堆積損壞**（在配置器裡當機）：原因通常在別處、更早。v1.15 以 `RUOLEAN_EXT_FIRST=名稱,…`
  二分搜尋 ruolean 自己的 extern 實作，找到 `Array.get!Internal` 錯誤地釋放了借用的參數。
  查借用標記時以 `lean.h` 的 `b_lean_obj_arg` 與 IR 的 `@&` 為準。
- **olean 與原生不同**：`cargo run --example olstat -- a.olean b.olean` 比較物件數量並找出第一個不同的節點
  （v1.15 由此找到建構子填充位元組未歸零）。

## 版本紀錄

- **v1.1（進行中）：跑實際專案（leangui）**
  - `ruolean run --native <dylib>`：dlopen 原生函式庫，把缺少的外部函式連到 dlsym 的符號；
    dylib 可匯出 `ruolean_compat_init` 接收執行期函式表（閉包套用、IO 結果、字串等），
    避免執行期被複製兩份（`src/native.rs`）。
  - `nativert/`：`ruolean_compat` cdylib，接上 leangui（Tauri/WebKit）的
    `leangui_run_lean`/`leangui_eval_lean`/`leangui_dispatch_lean`。
  - `@[extern "…"]` 的 C 符號名現在會從 olean 解碼（`ExternAttrData` 的消去編碼：
    List 本身 = cons[entry, tail]、nil = box(0)、opaque 條目 = 裝箱純量）。
  - 補上 4.36 核心的缺口：`ST.Prim.mkRef`/`Ref.get/take/put/swap/ptrEq`（IO.Ref）、
    `String.Slice.trimAscii/toString/pos!/slice!/posGE`、KMP `buildTable`、
    `Nat.ble`、`String.Pos.next`、`String.getUTF8Byte`、`Array.getInternalBorrowed`。
  - 引用計數改為原子操作（GUI 跨執行緒共享物件）。
  - 實測：macOS 上以 JIT 執行 leangui 的 `examples/Hello.lean` 的 `main`——
    Tauri/WebKit 視窗正常開啟（WebKit WebContent/Networking XPC 隨行程啟動）。
    注意：`--native` 時直接在主執行緒執行（GUI 事件迴圈的要求）。

- **v1.0（完成）：穩定性**
  - 解碼路徑不再 panic：olean 物件圖的越界讀取改回傳 `Result`（`read_u64`/`read_u16`/mpz）、
    `Jit::finalize` 回傳 `Result`、字串常數改用 lossy UTF-8。
  - 新增 `tests/fuzz.rs`：決定性隨機輸入的差分測試（500 迭代 × 5 個函式），以及
    `full_lib_decodes`（`cargo test -- --ignored`）：整個工具鏈 Init/Std/Lean/Lake
    共 2,580 模組、113,702 條 IR 全部解碼，失敗數 0。
  - `Cargo.toml` 版本號 1.0.0。

- **v0.8（完成）：Cranelift 升級 0.104 → 0.138**
  - API 遷移：`MemFlags` → `MemFlagsData`、block 參數改為 `BlockArg`、`finalize` 需傳
    `target_config`、變數宣告改為 `declare_var(ty)` 自行配置索引（改用 vmap 對應 IR 變數編號）、
    `StackSlotData::new` 加 align_shift、`*_imm` 改用 `_s` 變體。
  - 最低 rustc 提高至 1.97；hashbrown/indexmap 解除鎖定。

- **v0.4（完成）：Lean 4.36 支援（macOS arm64 全綠）**
  - IR 解碼改依 4.36 佈局（見上方「Lean 4.36 的 IR 佈局」），`ir-check` 在 4.36 的
    Init/Std/Lean/Lake 共 2,581 個模組、113,702 條 IR 宣告全部解碼成功。
  - 舊版（4.22）olean 會在解碼時明確報錯，不再默默解錯。
  - 新增外部函式：`String.toListImpl`、`String.ofList`、`String.decodeChar`、`String.Pos.set`
    （`Pos`/`Pos.Raw` 的單欄位包裝被 Lean 的最佳化消去，位置直接以位元組偏移的 `Nat` 傳入）。
  - IO 入口改為 4.36 語意：`IO.getStdout` 等直接回傳 `Stream`；`EST.Out.ok`/`.error`
    只剩值欄位（world 是 `Void`）。
  - try/catch 攔截改以分支的建構子名稱辨識（`EST.Out.error`），並用該分支的 cidx 具體化錯誤。
  - samples 移除 `String.trim` 案例（4.36 已從核心移除）；golden 以 4.36.0 重新產生（220 案例）。
  - `gen-golden.sh` 改用 `awk`（macOS 的 BSD grep 沒有 `-P`）。
  - 測試的 LEAN_LIB 預設路徑改為 v4.36.0；`tests/ir.rs` 的寫死數字改為 4.36 的值（889）。

- **v0.3（完成）：try/catch 攔截執行期錯誤**
  - 執行期錯誤（例如 `Nat.pow` 指數過大）原本只設定旗標並向上傳播，不經過 Lean 的 `case`，所以 `try/catch` 攔不到。
  - 新作法：呼叫之後若有待處理的錯誤，且從該呼叫到下一個 `case[EStateM.Result]` 之間只有直線程式碼，就跳到那個 case，並把錯誤具體化為 `EStateM.Result.error (IO.Error.userError msg)`。被跳過的指令不執行（包括 IO 呼叫）。
  - 安全條件：若該 case 的分支使用了路徑上定義的變數，就不攔截，改用原本的向上傳播（避免讀到未定義的值）。
  - 沒有 `try` 的錯誤仍在 IO 入口轉成 IO 錯誤（`run` 以代碼 1 結束）。
  - `IO.Error.toString` 補上原生實作（攔截處理器需要）。
  - 測試：`tryThenContinue` 攔截後繼續執行、正常路徑不變、未攔截的錯誤仍為 IO 錯誤（`tests/run.rs`）。標準輸出擷取用於比對精確輸出。
  - fallback 測試（`tryFallback`）：handler 使用了被跳過的變數時，攔截放棄、錯誤向上傳播，handler 不執行、不讀取未定義的值；正常輸入的路徑不受影響。
  - 限制：攔截只發生在 IO 函式內、且 `case[EStateM.Result]` 位於同一函式中；跨越更多非 IO 呼叫或分支的錯誤仍會向上傳播。

- **v0.2.2（完成）：核心 List / String 原生實作與差分擴充**
  - 新增原生實作（對應 Lean runtime 的 extern）：`List.append/appendTR/length/map/foldl/filter/zip/range/toString`、`String.splitOn/splitOnAux/extract/map/toList/intercalate/join/trim`、`Nat.toDigits`、`Char.toUpper`。
  - `List.zip`、`String.trim`、`String.map` 內聯後產生的 `_at_` 特化（`zipWith`、`Substring.takeWhileAux`、`mapAux`）各自以原生實作替代；特化的語意以 golden 測試驗證。
  - 差分案例 227 個（含 `splitOn` 的多字元分隔符與部分匹配案例）。
  - 修正：`splitOnAux` 的順序錯誤，以及對借用參數 `@&` 的錯誤釋放（造成堆積損壞）。
  - 檢查方法：比對每個 `rt_dec` 與 IR 借用標記是否一致。
  - 包裝函式（Samples）使用 `@[noinline]` 的高階輔助函式，避免編譯器內聯與特化；這是因為 golden 的參數格式無法表示閉包。

- **v0.2.1（完成）：差分測試框架**
  - 期望值由 Lean 官方執行環境產生：`samples/DiffGen.lean` 對每個案例求值，輸出 `tests/golden/samples.tsv`。
  - `tests/diff.rs` 讀取 golden 檔，用 JIT 執行同一函式，比對結果。測試時不需要 Lean。
  - 案例涵蓋 Nat、大數、UInt、Float、String、List、Array、Pt 純量欄位、閉包。
  - 重新產生期望值：`cd samples && ./gen-golden.sh`（使用 `lean-toolchain` 指定的版本）。
- **v0.2.0（完成）：名稱雜湊與 Lean 一致**
  - `String.hash` 為 MurmurHash64A，種子 11（`src/hash.rs`）。
  - `mixHash` 公式以反組譯 `libleanshared.so` 的 `lean_uint64_mix_hash` 確認（`k = a2*M; h = a1^k; t = (k>>47)^h^M; result = t*M`）。
  - 驗證：Init 全部名稱的 olean 內已存雜湊都能重算得到（`tests/name_hash.rs`）；執行期建立的 `Nat.add` 雜湊與 olean 相同。
  - 取得真實值的方法：用 `lean --eval` 查 `hash`/`mixHash`，或用 `cc -I $TC/include ... -lleanshared` 呼叫執行期函式。

## 未完成的項目

- 核心 Init 函式的覆蓋仍有限（List/String/Array 的常用函式已涵蓋，`Float32` 與其餘 Init 函式尚未）。

- `Float32` 的外部函式只做了部分，`Struct`/`Union` 尚未支援（4.36 的 olean 中未出現）。
- 核心 `List`、`String`、`Array` 函式在 IR 中多為 `extern`，差分測試覆蓋仍然有限。
- 4.36 的 `String.Slice` 型別尚未支援（`String.trimAscii` 等回傳 Slice 的函式無法編譯）。
