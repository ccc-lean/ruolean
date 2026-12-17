# ruolean 版本計劃（Roadmap）

> 更新日期：2026-12-17。基於 v1.46（Lean 4.37.0 與 4.36.0，macOS arm64 與 Linux 全綠，Cranelift 0.138，
> 已能以 JIT 執行 leangui 的 GUI 應用）。細節與背景見 `README.md` 的「版本紀錄」與「未完成的項目」。

## 現況摘要

- **已達成**：olean 讀取（含 mpz）、Name/ModuleData 解碼、Lean 4.36／4.37 IR 解碼與顯示、IR → Cranelift 降階與 JIT、
  執行期物件模型（引用計數、錯誤旗標）、核心 extern 原生實作（Nat/大數/UInt/Float/String/Array/List/IO/Name）、
  名稱雜湊與 Lean 一致、差分測試框架（469 案例）、try/catch 錯誤攔截（4.36 的 `EST.Out` 語意）、
  macOS Apple arm64（arm64 ABI 與 MAP_JIT 實機驗證通過）、全函式庫 IR 指令完整支援、Init 執行期完整（v1.7），
  並以 `ruolean run --native` 執行 leangui 的 Hello 與 Progress 範例（JSON 協定、背景 Task、主執行緒派送）。
- **主要缺口**：ruolean 自己沒有實作的 148 個 extern（kernel、LLVM、CaDiCaL 等）需要 Lean 執行期模式（libleanshared）；
  Linux 已驗證（Docker，v1.11），GUI 只在 macOS 實測；Task 沒有優先度排程（每個 Task 一條執行緒）。

## 下一階段計劃（2026-12-16 訂）

範圍：只支援 Lean 4.36 以後、先聚焦 macOS（Linux 之後另外處理）、Mathlib 暫緩。
目標依序是：**8 GB 的 Mac 上用得順**（記憶體）→ **能接進 Lake 的日常流程**（與 lake-plus 配合）→ **跑得快**（效能）。

| 版本 | 主題 | 內容 | 完成的標準 |
|---|---|---|---|
| v1.32 ✅ | `Name` 改用共用字串 | `Component::Str(String)` 改成全域共用（intern）的 `Arc<str>`，同樣的片段（`Lean`、`Elab`…）只存一份；`clone` 不再複製字串 | 冷啟動的宣告索引（約 650 MB）至少減半；全部 JIT 冷啟動峰值 < 3 GB |
| v1.33 ✅ | 冷啟動其餘部分 | 模組初始化時惰性編譯的約 4 萬個函式（約 800 MB）：編譯完就丟掉解碼後的 IR；可達性摘要與索引用完即放 | 全部 JIT 冷啟動峰值 < 2.5 GB，暖啟動 < 1.2 GB |
| v1.34 ✅ | 給 Lake 用的執行介面 | 配合 lake-plus 的 v0.7（`lake exe --jit`）：`ruolean run` 從 Lake 的建置目錄直接找模組與 `main`；專案的 FFI（`extern_lib`）自動用 `leanffi` 建成 dylib 並快取；固定命令列與結束碼的約定，寫成文件 | leanai 的所有執行檔都能以 `lake exe --jit <名稱>` 執行，輸出與原生相同（`leanai-check.sh` 加上這一項） |
| v1.35 ✅（gpt 未達標） | 配置器內嵌 | JIT 的程式碼直接從空閒串列配置／釋放小物件（每條執行緒一個執行期結構的指標，不必每次呼叫 `_tlv_get_addr`）；`Float`／`UInt64` 裝箱走這條快速路徑 | milpdemo 14.7 s → ≤ 11 s、gpt 訓練 ≤ 2.5 倍原生 |
| v1.36 ✅（效益小於預期） | 非原子引用計數 | 照 lean.h 的做法：rc > 0 是只有一條執行緒能碰到的物件，inc／dec 用一般的讀寫；rc < 0 是跨執行緒的物件，才用原子操作；rc = 0 是永久物件。物件交給別的執行緒時（`Task.spawn`／`IO.asTask`／`Task.map`／`bind` 的閉包與參數、`IO.Ref`／`Mutex` 的內容、GUI 回呼）先整棵標成跨執行緒（`lean_mark_mt`）。JIT 的 `emit_inc`／`emit_dec` 與執行期的 `rt_inc`／`drop_ref` 依符號分兩條路 | milpdemo ≤ 11 s；gpt 至少再快 15%；v1.11 的並行測試、leangui、leanai 的 TLS 伺服器與 `leanai-check.sh` 全過 |
| v1.37 ✅ | 閉包呼叫的快速路徑 | JIT 對 `ap f a₁…aₙ`（n ≤ 4）直接產生檢查：是閉包、固定參數 + n 剛好等於 arity，就從閉包讀出固定參數並間接呼叫函式指標（唯一引用時移交、否則 inc），不進 `rt_apply`／`apply_vec`／`call_fn`；其他情況才走原本的路 | gpt 取樣中 `apply_vec`＋`rt_apply`＋`call_fn`（v1.35 合計約 17%）降到 5% 以下 |
| v1.38 ✅（gpt 約 2.7 倍，未達 2.5 倍） | 函式內嵌 | 用 Cranelift 0.138 的 `Context::inline`（`cranelift_codegen::inline::Inline`）把小函式內嵌到呼叫端：`_boxed` 轉接函式、`_redArg`、`_lam_n`，以及 IR 指令數少於門檻的函式。小函式的 CLIF 在降階時保留一份；機器碼快取的鍵加上被內嵌函式的雜湊；惰性編譯時被呼叫端還沒降階就先降階 | gpt 訓練 ≤ 2.5 倍原生（v1.35 的目標）；冷啟動峰值不超過 v1.35 的 2.25 GB 加 10% |
| v1.39 ✅（共用實體記憶體做不到） | 多個 ruolean 行程同時執行 | Lake 平行建置或 `lake exe --jit` 會同時啟動多個 ruolean：機器碼快取與 FFI 快取的寫入加上檔案鎖（現在只靠原子 rename，兩個行程會重複編譯、後寫的覆蓋先寫的）；暖啟動的機器碼快取改成唯讀 mmap，讓多個行程共用同一份實體記憶體。lake-plus 排入 `lake exe --jit` 後，再做端對端驗收 | 4 個行程同時冷啟動不會損壞快取、只編譯一次；兩個行程同時暖啟動時，合計 RSS 比兩倍單一行程少 30% 以上 |
| ~~v1.41~~ | ~~物件不帶大小前綴~~（取消） | 先做的反向實驗：前綴加大到 16 位元組，gpt 的 cycles 不變（59.2G 對 59.0G），拿掉 8 位元組也賺不到 | — |
| v1.41 ✅ | 按頁的空閒串列 | irnnconnect4 換成 Lean 的配置器（`RUOLEAN_LEAN_RUNTIME=1`）cycles 從 608G 降到 293G、指令數不變：慢在記憶體區域性。ruolean 每個大小類別只有一條全域 LIFO 空閒串列，執行久了連續配置的物件散落各處。改成 mimalloc 式的頁：64 KB 對齊的頁只放一個大小類別，釋放時放回所屬的頁，配置時先用完目前的頁；JIT 內嵌配置的形狀不變 | irnnconnect4 訓練 ≤ 3 倍原生；gpt、milpdemo 不變差；跨執行緒的壓力測試與前端都相同 |
| v1.42 ✅ | 熱迴圈的程式碼品質 | 見下方 v1.42 的紀錄：gpt 2.25 倍、irnnconnect4 2.46 倍 | gpt、irnnconnect4 訓練 ≤ 2.5 倍原生 |
| v1.43 ✅ | 冷啟動的記憶體回到 2.5 GB 以下 | 見下方 v1.43 的紀錄：JIT 機器碼緊密排列，所有快取都空時 1.34 GB | 所有快取都空時峰值 < 2.5 GB；只有機器碼快取空時 < 2.3 GB；暖啟動不超過 1.1 GB |
| v1.44 ✅ | 呼叫後的錯誤檢查 | 見下方 v1.44 的紀錄：不會設定錯誤旗標的內建 extern 不再檢查，旗標位址每個函式算一次 | gpt 1500 步 143G → 118G |
| v1.45 ✅（未達 1.8 倍，見結論） | 熱迴圈再縮小差距 | 見下方 v1.45 的紀錄：指令層級的取樣工具、物件釋放的淺層快速路徑；剩下的差距分散 | gpt、irnnconnect4 ≤ 1.8 倍原生 |
| v1.46 ✅ | 快取以模組為單位 | 見下方 v1.46 的紀錄：改了一個模組以後，模組索引、可達性與機器碼只重做受影響的部分 | leanai 改一個模組後 ruolean 第一次執行 ≤ 3 s（v1.45：4.9～7.1 s） |
| 之後 | 全部 JIT 的 Lake 建置 | v1.43 之後每個行程峰值約 1.0～1.4 GB，8 GB 的機器可以同時跑 3～4 個：`ruolean-sysroot.sh` 的全部 JIT 模式以 `lake build -j 3`（或 Lake 的對應設定）建置 leanai，記錄牆鐘時間與峰值，產物與原生比對 | leanai 從頭建置成功、產物與混合模式的結果一致、全程系統記憶體不超過 7 GB |
| 之後 | 冷啟動其餘的 malloc | 冷、暖啟動的 malloc 還差約 340 MB：cranelift-jit 的 `compiled_functions` 在 finalize 之後仍保留每個函式的重定位，宣告表與名稱也各存一份。量出各項後削減最大的一項（例如 finalize 後清掉重定位需要的範圍） | 所有快取都空時峰值 < 1.2 GB |
| 等 lake-plus | `lake exe --jit` 端對端 | lake-plus 排入 ruolean 整合後：`lake exe --jit <名稱>` 呼叫 `ruolean exe`，ruolean 這邊補上需要的命令列選項與文件 | leanai 的執行檔都能以 `lake exe --jit` 執行，輸出與原生相同 |
| 隨時插隊 | 跟進新版 Lean | 新的 Lean 版本（4.38…）一發佈就升級預設工具鏈，舊版只保留到 4.36；`leanai-check.sh` 與全部測試在新版通過 | 新版發佈後一週內完成 |
| 之後 | Mathlib、Linux | Mathlib 的建置與比對（v1.14 已能解碼）；Linux 由其他工作階段處理 | — |

與 lake-plus（`ccc-lean/lean4` 的 `lake-plus` 分支）的關係：
- lake-plus 的 v0.5（CI 與發佈）、v0.6（rupm 索引與 semver 依賴）與 ruolean 無關，可以並行。
- 每個 ruolean 行程峰值約 1.0–1.4 GB（全部 JIT，v1.43），Lake 平行執行時要限制同時執行的數量；混合模式約 0.6 GB。
- ruolean 這邊的介面（v1.34 的 `ruolean exe`）已完成。lake-plus 的路線圖（`doc/ccc-claude/roadmap.md`）把
  ruolean 整合列為「選做，暫不排入」，原本的 v0.7 改成 `lake publish`／`lake remove`；`lake exe --jit` 等 lake-plus 排入後再做端對端驗收。

### 效能計劃的依據：gpt 的取樣（v1.35，2026-12-16）

`ruolean exe --lake gpt … 1500` 以 `RUOLEAN_PERFMAP=1` 執行，用 macOS 的 `sample` 取樣 15 秒，再以 perf map 對應 JIT 的位址；
原生的 `.lake/build/bin/gpt` 同樣取樣 8 秒。只算主執行緒忙碌的取樣，佔比如下：

| 項目 | JIT | 原生 | 說明 |
|---|---|---|---|
| 閉包呼叫（`apply_vec`＋`rt_apply`＋`call_fn`；原生是 `lean_apply_1`） | 17.5% | 10.5% | `Array.ofFn.go`、`Array.range` 等每個元素呼叫一次閉包 → v1.37 |
| 釋放物件（`release`、`rt_dec`、`rt_del`；原生是 `lean_dec_ref_cold`、`lean_del_core`、`mi_free`） | 17% | 22% | 比例相當，但絕對時間約原生的 2.7 倍；inc／dec 一律是原子操作 → v1.36 |
| JIT 產生的程式碼 | 55% | — | 最多的是 `Array.ofFn.go`（12%）與 `Tensor.NDArray` 的索引計算；`_boxed`、`_lam_0` 這類小函式各佔 1–2% → v1.38 |
| 配置（`alloc_obj`、`arr_push_owned`） | 4.5% | 5.4% | v1.35 已改善，暫不處理 |

結論：JIT 和原生的熱點分佈差不多，差在每一項都比較慢。原生 Lean 對只有一條執行緒碰得到的物件，引用計數不用原子操作；
ruolean 一律使用原子操作，這是影響最廣的一項，所以先做（v1.36）。

### v1.41 之後的依據：gpt 的取樣（v1.39，2026-12-17）

同樣的方法（`RUOLEAN_PERFMAP=1`＋`sample` 15 秒）。gpt 訓練約原生的 2.7 倍（cycles 1716 億對 640 億）。

| 項目 | 佔比 | 說明 |
|---|---|---|
| 釋放物件（`release`、`rt_release`、`rt_del`） | 約 21% | 原生約 22%，但我們總時間是 2.7 倍，絕對時間約原生的 2.5 倍 → v1.40 |
| 配置（`alloc_obj`、`arr_push_owned`） | 約 6% | → v1.40 |
| Rust 實作的 extern 呼叫閉包（`apply_vec`） | 3.5% | → v1.41 |
| JIT 程式碼 | 約 66% | `Array.ofFn` 12%、`broadcastIndex` 9.7%（原生同一函式約 5%，絕對時間約 5 倍）、`Array.zip` 5.7% … → v1.41 |

v1.36 的經驗：先用小實驗確認假設（例如「原子操作很貴」其實不成立），再全面改。

## 里程碑

### v1.46 — 快取以模組為單位 ✅（2026-12-17 完成）

動機：開發迴圈（改一個模組 → `lake build +<模組>:olean` → `ruolean exe --lake`）中，ruolean 改完第一次執行比之後慢 3～5 s，
因為模組索引、可達性與機器碼三份快取都以「整個程式」為鍵，任何一個模組改了就全部重來（見 `doc/compile-interp-jit.md`）。

- [x] **模組索引**（`src/progcache.rs`，格式 `RUOLPG07`）：表頭多存每個模組直接 import 的模組（索引）。快取過時時
  （`refresh_progcache`）只核對檔案身分，改了的模組重新開檔掃描，並確認它的 import 沒變（模組清單與順序就不變）；
  沒改的模組的本體原樣複製、雜湊表從位元組重算，不解碼（`encode_patched`，單元測試確認與整個重寫逐位元組相同）。
  條件不符（改了超過四分之一、import 變了）時照舊完整重建，但沒改的模組沿用快取的掃描結果。重建後直接以 mmap 使用，
  不再當場合併 41 萬個名稱的索引。
- [x] **工具鏈的 `initialize` 對應**：掃描時就從 `.olean`／`.olean.private` 讀出存進索引快取；`init_fn` 在索引建立前查
  快取的表頭。原本可達性重算時要開啟約 2,000 個工具鏈 `.olean`（約 0.8 s），還會因此建立整個宣告索引（約 0.9 s）。
- [x] **機器碼**（`src/codecache.rs`，格式 `RUOLCC04`）：檔案的鍵不再含模組內容（改用入口模組的路徑），檔頭存整個程式的
  fingerprint；每個函式另存一個 tag：所在模組的 trace（自己與 import 的模組的檔案身分，與 Lake 相同的做法）加上整個程式
  共同的設定（惰性與否、別名、初始化、原生與 C 實作、參數陣列轉接）。程式沒變時全部沿用；變了時只沿用 tag 相同的函式。
  一個函式的機器碼只依賴它與它 import 的模組（內嵌、呼叫的簽名都在其中；別名不內嵌，別名目標的模組 trace 算進共同設定）。
- [x] **惰性編譯的位址槽固定**：槽號直接寫在呼叫端的機器碼裡，所以上次就有的函式用同一個槽，新的接在後面，不見的留空槽
  （空槽太多時重排、全部重新編譯）。
- [x] 記憶體：連結名稱直接解析回宣告名稱（不另存全部名稱），槽的清單不複製；前端暖啟動峰值 1.05 GB（v1.45 1.03 GB）。

**結果**（leanai 的 gpt 100 步，牆鐘）：改 `GptMain` 後第一次執行 4.9～7.1 s → **2.55～2.74 s**（重新掃描 1 個模組、
沿用 639 個函式、重新編譯 144 個）；改底層的 `NN/Autograd` 後 5.2～5.3 s → **2.63～3.15 s**（重新掃描 11 個模組、
沿用 410 個、重新編譯 373 個）；不改程式時 2.14～2.18 s。verify 全部模式、前端冷／暖啟動、leanai-check 83 項通過。

### v1.45 — 指令層級的取樣與物件釋放 ✅（2026-12-17 完成；速度目標未全部達成）

**工具**（之後找熱點都用這些）：
- `RUOLEAN_PROF=1`（`src/prof.rs`）：行程內以 `ITIMER_PROF` 取樣被中斷的 PC，結束時寫 `/tmp/ruolean-prof-<pid>.txt`；
  `scripts/prof.py <檔> [perf map]` 依函式彙總，`--fn <名稱>` 列出最熱的指令（執行檔的函式附上反組譯）。
  macOS 的 `sample` 只能按函式彙總，沒有 Xcode 也不能用 `xctrace`。注意：系統呼叫（`stat`、`mach_vm_map`）
  會被高估（訊號在系統呼叫返回時才送達），以 `sample` 的牆鐘取樣對照。
- `RUOLEAN_DISASM=<函式>` 另寫出原始機器碼 `/tmp/ruolean-disasm-<pid>.bin`，`scripts/jitdis.sh` 反組譯，位移與
  `prof.py --fn` 相同（用 `RUOLEAN_CODE_CACHE=0 RUOLEAN_LAZY=0`；`RUOLEAN_PERFMAP` 也會關閉惰性編譯）。

**量測與排除**（gpt 1500 步，v1.44 = 116G）：
- 物件釋放約佔 gpt 的 20%：每 100 步 4500 萬次 `release_from`，多數是元素為純量的小陣列（平均 2.5 個元素）與
  欄位共用的建構子。單獨的小物件配置／釋放迴圈 ruolean 比原生快 2～3 倍，所以不是單次的成本，而是量大、
  加上每次都建立 64 格工作堆疊（592 位元組的框架、保存 12 個暫存器）。
- [x] `release_shallow`：子值直接處理，需要遞迴的才交給工作堆疊。gpt 116G → 114G。
- `RUOLEAN_LEAN_RUNTIME=1`（Init/Std 用原生編譯的程式碼、Lean 的配置器）gpt 90G，但 milpdemo 較慢
  （43.8G 對 32.6G）、irnnconnect4 的自我對弈也較慢，不改預設。
- 惰性編譯的間接呼叫只佔約 1%（`RUOLEAN_LAZY=0` 116.6G 對 118.1G）。
- 小物件上限從 256 提高到 4096 位元組（大陣列不經系統配置器）：gpt 不變，撤回。
- 物件的大小前綴：加大到 16 位元組時 irnnconnect4 慢 3.6%，所以拿掉前綴最多快幾個百分點；要改配置器、JIT 內嵌配置
  與 C 介面，不划算。
- irnnconnect4 最熱的 `toF32leBytes` 有 28% 的樣本在讀取裝箱 Float 的那一條指令（快取未命中）。

**結果**：gpt 1500 步 114G（原生 63.9G，約 1.78 倍）；irnnconnect4 約 225～235G（原生 117G，約 1.9～2.0 倍）；
milpdemo 約 33G（原生 25.3G，約 1.3 倍）。

**結論：再大幅加速很難**。剩下的差距分散在許多地方，每一項只有幾個百分點：
- Cranelift 與 clang -O3 的程式碼品質（暫存器配置後的重複載入、呼叫之間不做迴圈不變量外提）；
- 呼叫 Lean 函式與閉包之後的錯誤檢查（上限實驗約 3%，要做跨函式的「可能出錯」分析並存入可達性快取）；
- 物件的大小前綴（約 3%）與釋放時的記憶體延遲；
- 常數取值函式的呼叫（原生是直接讀全域變數）。
再往下要換更大的架構（例如自己的暫存器配置、物件不帶前綴的配置器），成本高、效益各只有幾個百分點。

### v1.44 — 呼叫後的錯誤檢查 ✅（2026-12-17 完成）

- 新增 `RUOLEAN_DISASM=<函式名稱>`：印出該函式的 CLIF 與機器碼（搭配 `RUOLEAN_CODE_CACHE=0 RUOLEAN_LAZY=0`）。
- gpt 取樣最熱的 JIT 函式 `Array.ofFn._redArg`（內嵌了 `go` 迴圈）的 CLIF：每個 `Fap`／`Ap` 之後都檢查錯誤旗標
  （取得 `rt:pending_any` 的位址、載入、分支），連內聯成一條指令的 `Nat.sub`、`UInt64.add` 也一樣；每個檢查各建
  一個全域值，位址無法共用。只有少數 extern 會設定旗標（`Nat.pow`、`Nat.shiftLeft` 數值過大、`String.Slice`、
  未實作的 stub、`sorryAx`、`Expr` 的幾個操作）。
- [x] `cannot_raise`：ruolean 內建實作（`ext:` 宣告）的 `Nat`、`Int`、`UInt*`、`USize`、`Float`、`Float32`、`Bool`、
  `Array`、`ByteArray`、`FloatArray` 運算（扣除名稱含 `pow`、`shiftLeft` 的）之後不檢查。
- [x] 旗標的位址在函式開頭算一次，每個檢查共用。
- 上限實驗：完全不檢查（不正確，只為量測）時 gpt 1500 步 114.6G；目前 118.1G，剩下的檢查在呼叫 Lean 函式與閉包之後。
- 結果（cycles，暖啟動）：gpt 1500 步 143.3G → 118.1G（原生 63.9G，約 1.85 倍）；irnnconnect4 訓練 287G → 230G
  （原生 117G，約 1.96 倍）；milpdemo 42.4G → 35.3G（原生 25.3G，約 1.40 倍）。gpt 的模型檔與原生逐位元組相同
  （600 步時原生自己兩次執行的結果就不同，比對用 1500 步）。

### v1.43 — JIT 機器碼緊密排列 ✅（2026-12-17 完成）

- `RUOLEAN_TIMING` 的記憶體欄位加上峰值（`rusage_info_v4` 的 lifetime_max_phys_footprint，同 `/usr/bin/time -l`）；
  機器碼快取寫回前後也印出記憶體。各階段的數字在多執行緒下會互相滲透（背景執行緒同時配置），只看峰值與結尾。
- 用 `vmmap -summary` 比較冷、暖啟動的結尾：malloc 只差約 340 MB，`VM_ALLOCATE` 冷啟動 968 MB（57948 個區塊）、
  暖啟動 141 MB（1320 個）。原因是 cranelift-jit 的 `SystemMemoryProvider`：每次 `finalize_definitions` 都結束
  目前的區塊（已設成可執行的頁不能再寫），下一個函式從新的一頁（16 KB）開始；惰性編譯每次只放入一兩個函式
  就 finalize，4.1 萬次惰性編譯各用掉至少一頁（程式碼與資料各一）。暖啟動時快取中的函式一次全部放入，沒有這個問題。
- [x] `src/jitmem.rs`：macOS arm64 上自己的 `JITMemoryProvider`。機器碼從 64 MB 的 `MAP_JIT` 區段遞增配置，
  寫入的執行緒在配置時以 `pthread_jit_write_protect_np(0)` 切到可寫，finalize 時清除寫過範圍的指令快取並切回
  可執行；其他執行緒同時執行同一頁的舊函式不受影響。資料從一般的讀寫區段配置。編譯中途出錯時
  （`compile_with` 回傳錯誤）切回可執行。`RUOLEAN_JIT_MEM=system` 改回 cranelift-jit 的預設。
- [x] 機器碼快取：新編譯的函式（已壓縮）寫到開啟後即刪除檔名的暫存檔，不留在記憶體到行程結束；寫回時 mmap
  暫存檔。寫回時不再複製常數池。
- 結果（`ruolean lean samples/Samples.lean`，峰值 phys_footprint）：所有快取都空 2.50 → 1.34 GB；只有機器碼快取空
  2.33 → 1.39 GB；暖啟動 1.05 → 1.03 GB；不用機器碼快取 2.11 → 1.27 GB。產物與原生 `lean` 相同。
  全部 JIT 的 Lake 建置每個行程從約 1.7 GB 降到約 1.0～1.4 GB。

### v1.42 — 轉換與 ByteArray.push 的內聯 ✅（2026-12-17 完成）

- 重新量測：v1.41 的配置器之後，gpt 訓練 1500 步 cycles 145.0G 對原生 64.3G（約 2.25 倍，v1.38 時 172G），v1.35 起的
  ≤ 2.5 倍目標已達成；長時間執行的程式受益於區域性（600 步看不出差別）。
- 取樣比較要用「整次執行」：只取一段時，兩邊所處的階段不同（irnnconnect4 的自我對弈與訓練用到的函式不同），
  比例會失真；self time 也會因內嵌方式不同而轉移，要看包含子呼叫的時間。irnnconnect4 裡 `toF32leBytes` 包含子呼叫
  約原生 2.75 倍，與整體相同，差距分散在每個元素的小操作上。
- 試過但沒效果、已撤回：常數取值函式的命中路徑把一般載入加 `fence` 改成 acquire 載入（irnnconnect4 不變）。
- [x] 新增 `conv_fast`（`src/lower.rs`），原本每次呼叫 Rust 函式的小操作改在 JIT 中展開（原生是 lean.h 的 inline 函式）：
  `UIntN.toUIntM`（截斷／零擴展，只限 `UInt*`/`USize`）、`UIntN.ofNat`（純量時取低位元）、`UIntN.toNat`（裝箱）、
  `Float.toFloat32`、`Float32.toFloat`、`Float(32).toBits`／`ofBits`、`ByteArray.push`（獨佔且容量足夠時原地寫入）。
  大數、不獨佔、容量不足時呼叫原本的 extern。`toBits` 同 Lean 把所有 NaN 換成標準 NaN：第一版只做位元轉型，
  差分測試的 `batFloat` 抓到 arm64 上超出定義域的 `asin` 產生負的 NaN（`0xFFF8…`），已修正。
- [x] 機器碼快取的鍵加上 `RUOLEAN_ARRAY_INLINE`（v1.26 起就漏了：同一個執行檔換這個開關會載入另一種設定的機器碼）。
- 結果（暖啟動）：irnnconnect4 訓練 cycles 329G → 288G（原生 117G，約 2.46 倍）；gpt、milpdemo 不變。
- 驗證：轉換的邊界值（大數的 `ofNat`、UInt64 最大值的 `toNat`、各寬度截斷、Float32 的 NaN／無窮大／次正規數、共享的
  ByteArray push）在 JIT、Lean 執行期模式、`lean --run` 都與原生相同；`cargo test` 全過、clippy 乾淨；各模式
  （含 `RUOLEAN_ARRAY_INLINE=0`）的差分測試、多 Task 壓力程式、前端產物都相同；`leanai-check.sh` 83 項通過。

### v1.41 — 按頁的空閒串列 ✅（2026-12-17 完成；原定的「物件不帶大小前綴」取消）

- 原定的 v1.41（拿掉物件前面 8 位元組的大小前綴）先做反向實驗：前綴加大到 16 位元組，gpt 600 步的 cycles 不變
  （59.2G 對 59.0G），所以拿掉也賺不到，取消。
- 找原因：irnnconnect4 訓練的指令數約原生 2 倍、cycles 約 5 倍。單獨測它的熱點 `toF32leBytes`，ruolean 反而比原生快 2.5 倍；
  先隨機順序釋放大量物件（打亂空閒串列）之後再測，ruolean 慢 2.2 倍、原生不受影響。irnnconnect4 改用 Lean 的配置器
  （`RUOLEAN_LEAN_RUNTIME=1`）cycles 從 608G 降到 293G、指令數不變：慢在記憶體區域性。
- [x] 配置器改成按頁（`src/rt.rs`）：小物件放在 64 KB、對齊 64 KB 的頁，每頁一個大小類別，標頭記擁有者、本頁的空閒區塊、
  其他執行緒釋放的區塊（CAS 推入）。釋放時放回所屬的頁；配置時先用完目前的頁，再依序改用其他執行緒釋放到目前頁的區塊、
  有空位的頁、有遠端釋放的頁、新的頁。每條執行緒的堆積永不釋放（頁的標頭記著擁有者）。主執行緒堆積的佈局不變，
  JIT 的內嵌配置不必改。
- 結果（暖啟動）：irnnconnect4 訓練 cycles 608G → 329G（原生 117G，約 2.8 倍）；gpt、milpdemo 不變（milpdemo 的 RSS
  34 MB → 13 MB）；前端冷啟動峰值 2.50 GB → 2.39 GB。
- 驗證：`cargo test` 全過、clippy 乾淨；各模式的差分測試、多 Task 壓力程式（連跑 8 次）、前端產物都相同；
  `leanai-check.sh run ffi exe par apps tests` 83 項通過。

### v1.40 — leanai 全部執行檔與測試的比對 ✅（2026-12-17 完成）

- [x] `leanai-check.sh` 新增 `apps`：其餘的執行檔以 `ruolean exe --lake` 執行並與原生比較。批次型 12 個（leanrepl、colabkernel、
  gymenv、videomlp、guiprotocoltest、irtest、irnnconnect4、world_ppo、irnngpt、imgtool、graphdrawdemo、gomoku）
  比較輸出與結束碼；網頁伺服器 10 個（snakedemo、phaserdemo、threedemo、snakeonline、rubixdemo、tetrisdemo、notebookdemo、
  colabapp、frameworkdemo、astardemo）比較各路徑的回應。不測的：guihello、guiprogress（需要另外建置的 GUI shim）；
  mnist、irnnmnist、llm（需要另外下載的資料）。
- [x] `leanai-check.sh` 新增 `tests`：leanai 所有 `tests/` 下有 `main` 的 29 個檔案，原生 `lean --run` 與 `ruolean lean --run`
  比較（原本只有 4 個）。沒有 `main` 的 5 個在編譯時檢查（`build` 步驟）。
- [x] 修正：Int 的加減乘、取負、`ofNat`、`natAbs`、比較一律經過 BigInt（每次配置記憶體）。改成兩邊都是裝箱純量時直接以 i64 計算，
  同 lean.h 的快速路徑。IRNN 的 im2col 索引每個元素做幾次 Int 運算：irnnconnect4 訓練 329 s → 167 s（指令數 4759G → 1316G；
  原生 30.8 s、615G），imgtool sobel 3.5 s → 0.63 s。
- [x] 修正：libleanshared 丟出、沒被接住的 C++ 例外（例如 `lean --run` 遇到「cannot evaluate `[init]` declaration … in the same
  module」）原本 abort（結束碼 134）。改成與原生 `lean` 相同：印出訊息、結束碼 1（`src/terminate.cpp`，`std::set_terminate`）。
- [x] 修正：`main` 以 IO 錯誤結束時印「uncaught exception: <訊息>」（同 Lean 編譯出的執行檔），原本是「錯誤: 執行失敗: main: …」。
- [x] leanai 本身的修正（leanai `c6dc71b`）：`gomoku` 的 `srcDir` 少一層；移除已退役的 `gomokudemo`、`pongdemo`（只剩 lakefile 設定）。
- 速度（暖啟動的 `ruolean exe`，user 時間）：irnnconnect4 訓練 5.4 倍原生、irnnconnect4 selftest 2.9 倍、irnngpt 2.2 倍、
  gomoku 4 倍、milpdemo 1.6 倍；只跑一下就結束的程式（gymenv、graphdrawdemo、world_ppo --selftest）與原生差距在 0.1 s 內。
  irnnconnect4 訓練的模型檔原生自己兩次也不同（GPU 計算的不確定性），只比較輸出文字。

### v1.39 — 多個 ruolean 行程同時執行 ✅（2026-12-17 完成；多行程共用機器碼的實體記憶體做不到）

- [x] 機器碼快取寫回時持有檔案鎖（`<快取>.lock`，`File::lock`）。另一個行程在我們載入之後已寫入、且函式不比我們少時，保留它的
  （兩個行程的常數池編號不同，不能逐項合併）；否則寫入我們的。原本各行程以自己的暫存檔加原子 rename 寫入，檔案不會損壞，
  但後寫的會蓋掉先寫的、可能比較完整的快取。`RUOLEAN_TIMING` 會印出「保留另一個行程寫入的」。
- [x] FFI 快取：共用執行期（`base-<版本>`）與專案 dylib（`proj-<雜湊>`）的建置持有檔案鎖，同時第一次使用時只建置一次，
  其他行程等它完成再取用。
- [x] `ruolean exe` 的機器碼快取改成預設開啟（`lake exe --jit` 會反覆執行同一個程式；`ruolean run` 仍預設關閉）。
- [x] `leanai-check.sh` 新增 `par` 步驟：空的快取下 3 個 `ruolean exe` 同時冷啟動（iterdemo、world），輸出都與原生相同，
  之後再執行一次要全部從快取載入。
- 驗證：
  - 混合模式的 `ruolean lean` 3 個同時編譯不同檔案（Lake 平行建置的情況，共用同一個快取檔）：產物與訊息都與原生 `lean` 相同，
    先寫完的留下快取、另外兩個保留它，之後的暖啟動從快取載入 296 個函式。每個行程約 760 MB。
  - 刪掉 FFI 快取後同時執行兩個 irnntest（需要 Metal FFI）：只有一個建置共用執行期，兩個輸出都與原生相同。
  - `cargo test` 全過、clippy 乾淨；各模式的差分測試、多 Task 壓力程式、前端產物都相同；`leanai-check.sh run ffi exe par` 35 項通過。
  - 前端（全部 JIT）的冷啟動峰值：只有機器碼快取是空的時約 2.4–2.5 GB；連模組索引快取也是空的時約 2.6 GB，
    v1.38 與 v1.39 相同；關掉 v1.37 的閉包快速路徑也沒有明顯差別。
- **沒有做到**：讓多個行程共用機器碼的實體記憶體。macOS arm64 的可執行頁面必須有簽章（只有 `MAP_JIT` 例外），
  不能把快取檔直接映射成可執行頁面，機器碼一定要複製到各行程的 JIT 記憶體。快取檔本身是唯讀 mmap，
  檔案頁面本來就由系統在行程間共用。
- 同時冷啟動時每個行程仍各自編譯一次（惰性編譯在整個執行期間都可能發生，不能讓其他行程一直等），所以「只編譯一次」也不成立。

### v1.38 — 函式內嵌 ✅（2026-12-16 完成；gpt 約 2.7 倍原生，未達成 ≤ 2.5 倍）

- [x] 用 Cranelift 0.138 的 `Context::inline` 把小函式內嵌到呼叫端：被呼叫的是一般的 Lean 函式（`fn:` 宣告，不含 extern、
  原生覆寫、常數與自己）、有參數、IR 本體不超過 24 個節點（`RUOLEAN_INLINE_MAX` 可調）。降階時對它們產生直接呼叫
  （惰性編譯時也不經過位址槽），函式降階完再內嵌；被內嵌函式自己的呼叫不再內嵌（一層）。
- [x] 被內嵌函式的 Cranelift IR 以「編譯代數＋FuncId」快取在各編譯執行緒；內嵌失敗時改用一般呼叫重新降階。
  `check_lowering` 每批也用新的代數（否則不同模組的 FuncId 會拿到別的函式本體）。
- [x] 只在最佳化等級不是 `none` 時做（JIT 工具鏈預設 `none`，冷啟動編譯時間優先）；`RUOLEAN_INLINE=0` 關閉。
  機器碼快取的鍵包含這些開關。`RUOLEAN_TIMING` 印出內嵌的呼叫數。
- 結果（這段時間機器常進入睡眠，牆上時間不可信，以 user time 與 cycles 為準）：
  - 驗證：`cargo test` 全過；差分與 run 測試在 `RUOLEAN_LEAN_RUNTIME=1`／`RUOLEAN_LAZY=0`／`RUOLEAN_INLINE_ALLOC=0`／`RUOLEAN_INLINE=0` 下全過；
    多 Task 壓力程式與原生相同；前端產物與訊息相同（冷啟動峰值 2.39 GB）；`leanai-check.sh run ffi exe` 33 項通過。
  - gpt 訓練 1500 步：cycles 2240 億 → 1716 億（−23%）、user 59.5 → 44.9 s；指令數只少約 5%，省下的主要是呼叫與分支。
    原生 640 億 cycles、user 17.3 s，**JIT 約 2.7 倍**（v1.35 是 3.7 倍）。門檻 12／24／40 的 cycles 為 1770／1716／1723 億，
    取 24。模型檔與 v1.37 逐位元組相同。
  - milpdemo：幾乎不變（熱點是 Rust 實作的 extern 與配置，不是小函式呼叫）。
- [ ] 後續：要到 2.5 倍以下，可能還要 (1) 去掉物件的 8 位元組大小前綴（見 v1.36），(2) 對 `Array.ofFn` 這類「每個元素呼叫一次閉包」的
  迴圈做特化（閉包的目標在編譯時已知時直接呼叫）。

### v1.37 — 閉包呼叫的快速路徑 ✅（2026-12-16 完成）

- [x] JIT 對 `ap f a₁…aₙ`（1 ≤ n ≤ 4）直接產生檢查：閉包已固定 c 個參數（c ≤ 3）且 c + n 等於 arity 時，從閉包讀出固定參數、
  以 `call_indirect` 呼叫函式指標，不進 `rt_apply`／`apply_vec`／`call_fn`；其他情況（參數不足、過多、c > 3）照舊呼叫 `rt_apply`。
- [x] 擁有權同 `lean_apply_n`：閉包是唯一引用時固定參數直接移交、呼叫後只釋放閉包本身（新的執行期函式 `rt_free_obj`）；
  否則固定參數各 inc 一次、呼叫後 dec 閉包。`RUOLEAN_AP_FAST=0` 可關閉（比較用）。
- 結果（機器負載高，以 `/usr/bin/time -l` 的指令數與 cycles 比較，不受負載影響的指令數為主）：
  - gpt 訓練 1500 步：指令數 −9.3%、cycles −6.4%（user time 71.0 → 64.0 s）；模型檔與 v1.36 逐位元組相同。
    取樣中閉包呼叫（`apply_vec`＋`rt_apply`＋`call_fn`）由約 17% 降到約 3%（剩下的是 Rust 實作的 extern 呼叫閉包）。
  - milpdemo 很少呼叫閉包，指令數幾乎不變；輸出與原生相同。
  - 前端（全部 JIT，Samples.lean）：冷啟動峰值 2.38 GB（v1.35 是 2.25 GB；機器碼略多），暖啟動 1.05 GB，產物與訊息相同。

### v1.36 — 非原子引用計數 ✅（2026-12-16 完成；效益小於預期）

- [x] 引用計數的編碼改成與 lean.h 相同：rc > 0 單執行緒（一般讀寫）、rc < 0 跨執行緒（原子操作，計數是負的）、rc = 0 永久。
  JIT 的 `emit_inc`／`emit_dec` 與執行期的 `rt_inc`／`drop_ref` 依符號分兩條路；`emit_dec` 遇到 rc == 1 直接呼叫 `rt_release`。
- [x] `mark_mt`：走訪整棵物件把 rc 改成負值（已是跨執行緒或永久的物件不再往下走）。呼叫的地方：
  Task 的閉包與參數（`Task.spawn`／`map`／`bind`、`IO.asTask`、`BaseIO.mapTask`／`bindTask` 與 lean.h 的 `lean_task_*_core`）、
  Task 的結果（`task_complete`，Promise 與 uv 的非同步結果也走這裡）、跨執行緒的 Ref 被 `put`／`swap` 進去的值、
  nativert 的 GUI 派送（`leangui_dispatch_lean`）、`Runtime.markMultiThreaded`。Task 物件一律是跨執行緒物件。
- [x] 跨執行緒的 thunk：搶到閉包的執行緒計算，其他執行緒等值出現（原本兩個執行緒可能各算一次）。
- [x] `mark_persistent` 跳過跨執行緒物件（同 Lean）。C 端的相容層（leanffi）補上 `lean_inc_ref_cold`／`lean_inc_ref_n_cold`，
  `lean_mark_mt` 不再是空函式；函式表（`CompatVtable`）在尾端附加 `mark_mt`。
- 驗證：`cargo test` 全過；差分與 run 測試在 `RUOLEAN_LEAN_RUNTIME=1`／`RUOLEAN_LAZY=1`／`RUOLEAN_INLINE_ALLOC=0` 下全過；
  16 個 Task 共享同一個串列與陣列、經由 Ref 傳遞、8 個 Task 同時取同一個 thunk 的壓力程式，JIT（含 Lean 執行期模式）
  各跑多次都與原生輸出相同；前端（全部 JIT）編譯 Samples.lean 的產物與訊息相同；`leanai-check.sh run ffi exe` 33 項通過。
- 結果（同一時段交替量測，機器負載高）：milpdemo user time 12.5 → 12.2 s（約 −2%），gpt 訓練 64.6 → 63.2 s（約 −2%），
  模型檔逐位元組相同。**未達成「milpdemo ≤ 11 s、gpt 再快 15%」**：arm64 上沒有競爭的原子加減（LSE 指令）本來就不貴，
  釋放物件的成本主要是讀取每個子物件標頭的快取未命中，不是原子操作。
- [ ] 後續：每個物件前面 8 位元組的大小前綴（建構子的大小其實已在標頭的 `m_cs_sz`）讓裝箱的 Float 從 16 變成 24 位元組，
  多出的記憶體流量可能才是釋放與配置比原生慢的原因，可列為之後的版本。

### v1.35 — 配置器內嵌 ✅（2026-12-16 完成；gpt 的目標未達成）

- [x] 主執行緒堆積（`rt::MAIN_HEAP`）：執行 Lean 程式的執行緒（512 MB 堆疊）的空閒串列放在全域。JIT 程式碼不必取得
  thread-local（macOS 每次都是 `_tlv_get_addr` 呼叫），而是比較堆疊指標是否落在這個執行緒的堆疊範圍內（Cranelift 的
  `get_stack_pointer`，幾個指令）。其他執行緒的堆疊不會落在這個範圍，判斷失敗就走一般的配置函式。
  Lean 執行期模式與 RC 除錯模式停用；`RUOLEAN_INLINE_ALLOC=0` 也可停用。
- [x] 建構子與 `Float`／`UInt64`／`USize` 裝箱：大小在編譯時已知，JIT 程式碼直接從空閒串列取出區塊、寫好前綴與標頭，
  串列空了才呼叫 `alloc_ctor`。執行期這一側同樣用堆疊範圍判斷，不再呼叫 `_tlv_get_addr`
  （退回 thread-local 的路徑另成 `#[cold]` 函式，否則 LLVM 會把位址計算提到函式開頭）。
- [x] 空閒串列空了一次切 16 KB 補滿該大小類別（原本逐個向系統配置）：同類別的物件連續放在一起，內嵌路徑也較常命中。
- [x] `apply`：閉包是唯一引用時直接移交固定參數並只釋放閉包本身（同 lean.h 的 `lean_apply`），
  不再對每個固定參數各做一次原子 inc 與 dec。
- [x] 試過但沒採用：在 JIT 的 `dec` 中內嵌葉節點（裝箱純量）的釋放。每個 `dec` 的程式碼變大，milpdemo 反而慢約 6%。
- 結果（同一時段交替量測；這台機器此時原生 milpdemo 7.5–8 s，比先前量的 6.8 s 慢）：
  - milpdemo：user time 17.0 s → 12.0 s（約 −30%），約原生的 1.6 倍（原本約 2.2 倍）。絕對時間 11.8–13 s，
    與「≤ 11 s」相比要看機器負載。輸出與原生相同。
  - gpt 訓練 1500 步：原生 16.9 s，JIT 70.7 s → 62.8 s（3.7 倍），**未達成 ≤ 2.5 倍**。剩下的主要是 JIT 程式碼本身
    （取樣約 43%，Cranelift 不做跨函式內嵌，clang -O3 會）以及釋放物件時的快取未命中（約 12%）。
    模型檔與原生逐位元組相同。
  - 前端（全部 JIT，Samples.lean）：冷啟動峰值 2.25 GB、暖啟動 3.6 s／1.05 GB，產物與訊息相同；bench 的 countPrimes 79 ms（原生 75 ms）。
- [ ] 後續：Cranelift 的函式內嵌（小函式、`@[inline]` 已在 IR 處理過的以外）與閉包呼叫的 JIT 快速路徑。

### v1.34 — 給 Lake 用的執行介面 ✅（2026-12-16 完成）

- [x] `ruolean exe`：在 Lake 專案根目錄執行某個 `lean_exe` 的 `main`。`--lake <名稱>` 從
  `.lake/build/bin/<名稱>.trace` 取根模組、`.rsp` 取連結參數；或明確給根模組與 `--rsp`／`--link`／`--lib`。
  依賴套件的建置目錄自動加入搜尋路徑。約定寫在 README「ruolean exe」，lake-plus 的 `lake exe --jit` 依此呼叫。
- [x] 專案的 FFI 自動處理（`src/ffi.rs`）：連結參數去掉 Lean 自己的部分後，以 `nm` 找出定義程式缺少的 extern
  的目的檔與函式庫，連結成專案 dylib（`-undefined dynamic_lookup`，產生一個參照這些符號的 C 檔把需要的目的檔拉進來）；
  lean.h 的執行期函式由共用的執行期 dylib（`leanffi/` 不含專案程式碼建一次）提供。都快取在 `~/.cache/ruolean/ffi/`。
  `leanffi/build.rs` 支援沒有 C shim 的情況。
- [x] `leanai-check.sh exe`：leanai 的 12 個執行檔（純 Lean 4 個；DB、TLS 網頁伺服器、ffmpeg、IR/Metal 8 個）
  以 `ruolean exe --lake <名稱>` 執行，輸出與結束碼都與原生相同，不需要手寫任何 leanffi 設定。
- [ ] `lake exe --jit` 本身在 lake-plus（v0.7）那邊做；這裡只提供它要呼叫的介面。

### v1.33 — 冷啟動其餘部分的記憶體 ✅（2026-12-16 完成）

- [x] 降階不再把函式的 IR 留在宣告快取：`Program::decl_for_lowering` 已解碼就借用，否則解碼一份用完即丟
  （每個函式只降階一次）。建立閉包要的參數數目改查 `Program::arity`（只記數字）。
- [x] 修正：`scalar_fast` 在比對名稱前綴（`UInt8.`、`Float.`…）之前就查宣告，等於每個被呼叫的函式都被解碼並保留。
- [x] 機器碼快取：新編譯的函式記錄時就編碼並壓縮（原本未壓縮的機器碼留到行程結束）；寫回時從舊檔原樣複製
  已載入的項目（不再解壓縮再壓縮），並以串流寫檔，不在記憶體裡組出整個約 160 MB 的檔案。
- [x] 全部 JIT 編譯 Samples.lean：第一次（寫快取）峰值 2.65 GB → 2.46 GB、關閉快取時 2.71 → 2.24 GB
  （目標 < 2.5 GB），冷啟動時間 27 s → 21–26 s；暖啟動 1.04 GB（目標 < 1.2 GB）。產物與訊息相同。

### v1.32 — `Name` 的字串片段全域共用 ✅（2026-12-16 完成）

- [x] `name::Component::Str` 從 `String` 改成經 `name::intern` 共用的 `Arc<str>`（64 個分片的全域表，
  平行解碼時不搶同一把鎖）。工具鏈 41 萬個名稱、加上解碼後 IR 裡的名稱，同樣的片段只存一份。
- [x] 全部 JIT 編譯 Samples.lean：冷啟動峰值 3.45 GB → 2.71 GB（目標 < 3 GB）、
  暖啟動峰值 1.44 GB → 1.04 GB；冷啟動的宣告索引階段 357 MB → 216 MB。產物與訊息相同。

### v1.20 — 啟動的其餘部分 ✅（2026-12-12 完成）

- [x] 快取可達性與宣告的結果（`src/reachcache.rs`）：暖啟動不再解碼 IR 重做兩趟 BFS，
  直接重放每個函式的參數、結果與是否為 extern。「解析缺少的 extern」3.8 s → 約 15 ms，
  「可達性與外部函式」2.45 s → 約 0.6 s；暖啟動 14.5 s → 10.7 s，輸出逐位元組相同。
- [x] 機器碼快取改為 mmap＋延遲解碼（`src/codecache.rs`）：只建立 name→offset 索引，
  `define_cached` 用到時才從映射切片、解析重定位，不再為每個函式另配 `Vec`；
  暖啟動再降到約 9.2–9.7 s。
- [x] `ruolean lean` 預設 `regalloc_algorithm=single_pass`（`RUOLEAN_REGALLOC` 可覆寫）：
  冷啟動 43–44 s → 約 34 s，輸出相同。
- [x] 快取檔每個函式獨立 zstd frame 壓縮（可隨機解壓）：前端快取 205 MB → 149 MB，
  冷啟動不變、暖啟動在誤差內；`RUOLEAN_CODE_CACHE_DAYS`（預設 7）清除過期快取與殘留暫存檔。

### v1.21 — 模組索引快取 ✅（2026-12-12 完成）

- [x] 新增 `src/progcache.rs`：以入口、搜尋路徑與每個模組檔的 fingerprint（大小、修改時間）為鍵，
  快取模組清單、每個宣告的（檔案、位址、是否原生、是否 extern、`@[extern]` 符號）、初始化項目與
  `@[export]` 對應。暖啟動只核對 fingerprint、不開啟任何模組檔（`Program::files` 改為延遲開啟的
  `FileSlot`），本體與 extern 屬性真正需要時才讀取。
- [x] 「開啟模組與 import」1.6 s → 約 0.7 s（讀 67 MB 快取、建 41 萬個名稱索引）、
  「索引宣告」1.4–1.7 s → 約 0；暖啟動再省約 2.3 s（同條件下約 9.1 s → 6.8–7 s）。
  冷啟動的 `@[export]` 掃描改成平行，略快或持平。

### v1.31 — 模組檔改用 mmap ✅（2026-12-16 完成）

- [x] `Olean::open` 以唯讀記憶體映射讀取模組檔（`olean::Bytes`），不再整個讀進記憶體：映射的是檔案的乾淨頁面，
  不算進行程的記憶體用量，記憶體不足時系統可以直接丟掉。工具鏈 2,485 個 `.ir` 檔約 437 MB。
- [x] 索引項目中解碼後的宣告改成用到時才配置（`OnceLock<Box<…>>`，每項省約 260 位元組）。
- [x] 修正：取函式位址（建立閉包）用的參照不再當作 colocated。aarch64 上 colocated 的位址是 `adrp`＋`add`，
  cranelift-jit 只接受 ±2 GB；改用 mmap 後，惰性編譯後來配置的程式碼頁離得更遠，重定位溢位而中止。
- [x] 全部 JIT 冷啟動編譯 Samples.lean 峰值 4.0 GB → 3.45 GB；空檔案冷啟動到初始化完成 3.1 → 2.6 GB。
  暖啟動不變（1.44 GB），混合模式 0.59 GB。產物相同，leanai 全套比對（`scripts/leanai-check.sh`）通過。

### v1.30 — 冷啟動的記憶體 ✅（2026-12-16 完成）

- [x] 兩趟可達性走訪（`unimplemented_externs`、`collect_reach`）不再把解碼後的 IR 留在宣告快取：
  改用 `Program::infos` 平行解碼出摘要（`DeclInfo`：簽名、是否 extern、本體是否為 ⊥、呼叫的函式），
  解碼後的本體立刻丟掉；摘要在兩趟走訪間共用，走訪完清掉。走訪改成逐層（順序與 FIFO 的 BFS 相同）。
  冷啟動「解析缺少的 extern」+1450 MB → +300 MB；編譯 Samples.lean 冷啟動峰值 5.5 GB → 4.0 GB，
  暖啟動不變（1.44 GB），產物相同。
- [ ] 剩下的冷啟動大項：41 萬個名稱的宣告索引約 650 MB（`Name` 是元件的 `Vec`，每個元件一個 `String`）、
  模組初始化時惰性編譯的 4 萬個函式約 800 MB。

### v1.29 — 全部 JIT 的記憶體 ✅（2026-12-16 完成）

- [x] `RUOLEAN_TIMING` 的每個階段附上行程的實體記憶體（macOS 的 phys_footprint，`lower::phys_footprint`），
  暖啟動分解：可達性 +390 MB、宣告 +310 MB、定義本體（快取的機器碼）+400 MB、宣告索引 +290 MB、
  模組初始化 +180 MB。
- [x] 全部 JIT 啟動時不再建立 41 萬個名稱的宣告索引：5191 個模組初始化各查一次參數數目，超過早期查詢上限
  4096 次就建立整個索引。上限改為 65536（每次查詢是模組清單快取的雜湊表二分搜尋）。
  暖啟動編譯 Samples.lean：峰值記憶體 1.92 GB → 1.44 GB，時間 9.25 s → 7.45 s；空檔案的記憶體 1.67 → 1.06 GB。
  之後的惰性編譯真正需要時才建立索引。
- [x] 冷啟動（第一次、或執行檔更新後快取失效）峰值仍有 4–5.5 GB → v1.30 降到約 4 GB。

### v1.28 — Cranelift 最佳化等級 ✅（2026-12-16 完成）

- [x] **`opt_level` 預設 `speed`**：之前從未設定，用的是 Cranelift 的預設 `none`（沒有 GVN、常數折疊、
  冗餘載入消除；milpdemo 的一個 10 行 IR 迴圈產生 4.5 KB 機器碼）。同條件（關閉快取）比較：
  bench 的 countPrimes 106–131 → 78–80 ms（原生 62–76 ms），milpdemo 16.9 → 14.7 s。
  JIT 工具鏈（`ruolean lean` 全部 JIT）預設仍是 `none`：冷啟動編譯 Samples.lean 25 s → 35 s，不划算
  （暖啟動走快取，兩者相同）。`RUOLEAN_OPT=none|speed|speed_and_size` 可覆寫。
- [x] 機器碼快取的鍵加入最佳化等級與暫存器配置演算法（之前改 `RUOLEAN_REGALLOC` 會讀到另一種設定的快取）。
- [x] `rt::release`：一次釋放只取一次 thread-local 的空閒串列（macOS 每次存取 thread-local 都是一次
  `_tlv_get_addr` 呼叫），沒有物件欄位的子物件（裝箱的 Float 等）直接釋放、不進工作堆疊。約 5%。
- [x] 實驗後放棄：單執行緒時以一般讀改寫取代原子的引用計數（建立 Task／載入原生函式庫後才改用原子）。
  Apple Silicon 上無競爭的 `ldadd` 很便宜，bench 與 milpdemo 都量不出差異，不值得增加的風險。
- [x] 驗證：全部 `cargo test`、diff 測試 5 種模式（含 `RUOLEAN_OPT=none`）、前端測試（olean 與原生相同）、
  clippy；全部 JIT 編譯 Samples.lean 在兩種等級下的 olean 與訊息都相同。

### v1.27 — leanai 需要 FFI 的執行檔 ✅（2026-12-16 完成）

- [x] 以 `leanffi` 把 leanai 的 C shim 與 Rust 靜態函式庫包成 dylib，`ruolean run --native <dylib>` 執行：
  TLS 網頁框架（`leanweb_tls.c`＋`libleantls.a`）、資料庫（`leanai_db.c`＋`libleanai_db_rs.a`）、
  ffmpeg（`leanai_ffmpeg_shim.c`＋Homebrew 的 libav*）、IR 張量後端（`leanai_ir.c`＋Rust JIT＋Metal/MPS）。
  dbtest（10 項）、dbdemo、`agent --help`、ffmpegtest（44 項）、irnntest、irnndemo 的輸出與結束碼都與原生相同
  （排除 x264 日誌的位址與計時行）；frozenlake、cartpole 的 human 模式網頁伺服器首頁相同。
- [x] `leanffi/build.rs` 新增 `RUOLEAN_FFI_CFLAGS`（例如 ffmpeg shim 需要 `-I/opt/homebrew/include`）。
- [x] **`scripts/leanai-check.sh [build] [run] [ffi]`**：複製 leanai 的 git 檔案到 `target/leanai-check`，
  做 v1.26 與 v1.27 的全部比對（Lake 建置產物、`lean --run` 腳本、純 Lean 執行檔、FFI 執行檔），
  依序執行以免記憶體不足。

### v1.26 — 跑通 leanai：Lake 以 ruolean 建置、執行檔加速 ✅（2026-12-16 完成）

目標專案 `leanai`（Lean 4.37.0，188 個模組、341 個建置工作）。只支援 Lean 4.36 以後，只在 macOS 驗證。

- [x] **`ruolean lean` 的命令列與 `lean` 相同**：`samples/LeanDriver.lean` 改成呼叫 `Lean.Shell`
  （4.37 的 `lean` 只在 C++ 切分參數，其餘都在 Lean 的 `ShellOptions.process`／`shellMain`）。
  驅動程式用 Lean 重寫參數切分（長短選項表同 `lean --help`），以 `@[extern "lean_shell_…"]` 呼叫
  （`Lean.Shell` 是 module 系統的私有宣告）。Lake 用的 `-o -i -c --setup --json`、`--githash` 都能用；
  預設平行展開（`Elab.async`）同 `lean`。`shellMain` 以 `IO.Process.exit` 結束，機器碼快取改在
  `atexit` 寫回（`codecache::finish_at_exit`）。
- [x] **`scripts/ruolean-sysroot.sh`**：建立 `bin/lean` 換成 ruolean 的工具鏈目錄，
  `LAKE_OVERRIDE_LEAN=1 LEAN_SYSROOT=<目錄> lake build` 就以 ruolean 編譯。預設混合模式（每個行程約 350 MB，
  原生 lean 約 320 MB）；全部 JIT 每個行程約 1.7 GB，Lake 平行執行時 8 GB 的機器會不夠。
  `ruolean lean` 把 `LEAN_SYSROOT` 解析回真正的工具鏈（否則建置驅動程式時會呼叫到自己）。
- [x] leanai 從頭建置（混合模式，2 分 40 秒；原生 1 分 42 秒）：644 個產物（`.olean`/`.ilean`/`.c`/`.hash`）
  中 638 個與原生建置逐位元組相同，訊息相同。另外 3 個 olean 不同是 Lean 本身在平行建置下的不確定性：
  單獨編譯時 ruolean 與原生 `lean` 的結果相同（原生 `lean` 單獨跑也與原生 lake 建置的結果不同）。
  全部 JIT 模式單獨編譯 `Lib.Regex` 也與原生相同（冷 31 s、暖 7.5 s）。
- [x] 修正：模組系統中私有宣告的 `@[export]` 屬性只在 `.olean.private`（例如 `lean_shell_main`），
  原本只讀 `.olean`，全部 JIT 時前向宣告連到 libleanshared 的原生版本（讀不到 JIT 這一份的搜尋路徑）。
  `module::module_export_entries` 兩個檔案都讀；模組清單快取格式改為 `RUOLPG05`。
  前向宣告與 export 定義的參數比對把 `obj`/`tobj` 視為相同（C 裡都是 `lean_object*`）。
- [x] 修正：早期查詢上限 64 次不夠新的驅動程式（262 個函式），混合模式暖啟動又建立了宣告索引
  （0.55 s、數百 MB）。v1.25 起每次查詢是雜湊表的二分搜尋，上限改為 4096：
  空檔案暖啟動 2.4 s／834 MB → 0.23 s／258 MB。
- [x] leanai 的 7 個 `lean --run` 測試腳本（tensor Demo、Rng/Zip、nn/ml/rplot/agent 的 Check）
  輸出與結束碼都與原生相同；以 `ruolean run` JIT 執行 8 個純 Lean 的執行檔（clidemo、optdemo、ctnpdemo、
  milpdemo、iterdemo、graphdrawdemo、world、gpt），輸出相同，gpt 訓練後寫出的權重檔也逐位元組相同。
- [x] **使用者程式碼加速**（取樣分析 milpdemo 與 gpt 找出）：
  - `rt::release` 每次釋放都配置 `Vec`（系統配置器佔數值程式約 40% 的時間）：改用堆疊上的固定陣列，
    葉節點直接釋放。
  - JIT 內聯 Array 運算（`uget`/`getInternal`/`get!Internal`（含 `…Borrowed`）/`size`/`usize`/
    `uset`/`set`/`set!`/`push`）：獨佔（rc = 1）且在範圍內時原地處理，否則呼叫原本的 extern。
    milpdemo 有 10 億次 `Array.uset`。`RUOLEAN_ARRAY_INLINE=0` 關閉。
  - 純量 extern 內聯成單一指令：UInt8–64/USize 的加減乘、位元運算、位移、比較，Float 的四則、負號、比較；
    裝箱的 UInt64/USize/Float 拆箱改為直接讀取。
  - `rt_apply`（套用閉包）不再為參數配置 `Vec`。
  - 結果：milpdemo 53 s → 18 s（原生 6.8 s）、gpt 訓練 200 步 >300 s → 175 s（原生 43 s）、
    bench 的 countPrimes 124 → 101 ms、listWork 27 → 23 ms。
- [x] 差分測試新增 `inlineBattery`（陣列獨佔／共享、越界、push 容量、UInt 溢位與位移、Float 的 NaN 與 -0），
  四種模式（預設、Lean 執行期、惰性、兩者）都通過；`tests/frontend.rs` 的原生 `leandriver` 改用 `-o`。
- [ ] 剩下的差距：每次 inc/dec 都是原子操作（獨立模式沒有像 Lean 那樣把跨執行緒的物件標成 MT），
  閉包套用（`apply_vec`）、Float 裝箱的配置。需要 FFI 的執行檔（TLS、DB、GUI、IR/Metal）這一版沒有測。

### v1.25 — 模組清單快取改用 mmap ✅（2026-12-16 完成）

- [x] `src/progcache.rs` 新格式（`RUOLPG04`）：前面是每個模組的表頭（路徑、版本、fingerprint、初始化項目、
  宣告數、本體位置），後面是本體（宣告、export）與依名稱雜湊（FNV-1a）排序的雜湊表。暖啟動 mmap 檔案、
  只解碼表頭；宣告查詢在雜湊表二分搜尋，再於映射上比對名稱編碼（不解碼其他宣告）；
  建立宣告索引時才平行解碼全部本體。
- [x] 「開啟模組與 import」216 ms → 37 ms，「解析缺少的 extern」22 ms → 10 ms。
  混合模式暖啟動：Samples.lean 0.50 s → 0.31 s、Basic.lean 0.39 s → 0.20 s（原生 `lean` 0.13–0.20 s）。
  全部 JIT 的暖啟動不變（約 4.6 s）。
- [x] 單元測試 `progcache::tests::mapped_find_matches_index_order`：查詢結果與宣告索引的覆蓋順序相同
  （後面的模組、同一模組中後面的宣告優先；沒有 IR 的模組不算），`into_scans` 解碼回原本內容。

### v1.24 — 混合模式的暖啟動 ✅（2026-12-16 完成）

- [x] 宣告索引延遲建立（`Program` 拆出 `Index`，`src/lower.rs`）：暖啟動從模組清單快取只記下啟動時
  需要的部分（模組路徑、專案的初始化項目、Lean 版本），41 萬個名稱的雜湊表第一次查詢宣告時才建立
  （約 0.4 s）。索引建立前，入口與初始化函式的簽名、缺少的 extern 的 C 符號以線性搜尋快取的模組清單
  取得，只解碼用到的宣告（最多 64 次，超過就建立索引）。計時訊息的宣告數改用不建立索引的估計值。
- [x] 修正每次執行都重新編譯 2 個函式並重寫快取檔：原生常數的資料符號 `lnat:…` 在
  `codecache::begin` 之後才宣告，載入時解析不到重定位目標；改成用到時再解析。
- [x] 混合模式（`RUOLEAN_JIT_TOOLCHAIN=0`）暖啟動：Samples.lean 0.86 s → 0.50 s、Basic.lean 0.72 s → 0.39 s，
  比原生 `leandriver`（0.65–0.87 s）快；原生 `lean` 0.13–0.21 s。全部 JIT 的暖啟動不變（4.1–4.7 s）。
- [x] `tests/cli.rs`：從快取載入時不可以建立宣告索引（停用線性搜尋時這個檢查會失敗）。

### v1.23 — 預設工具鏈改為 Lean 4.37.0 ✅（2026-12-16 完成）

- [x] 預設工具鏈從 4.37.0-rc2 改為正式版 4.37.0：`LEAN_VERSION`、`build.rs` 與 `leanffi/build.rs`
  找 `lean.h` 的預設路徑、測試的預設 `LEAN_LIB`、`samples/lean-toolchain`、`bench/run.sh`、
  `scripts/linux-test.sh`、CI。之前只裝 4.37.0 的機器上 `build.rs` 找不到 `lean.h`，只印警告就產生
  空的 leanrt 表，差分測試因 `lean_nat_pred` 等外部函式「缺少實作」而失敗。
- [x] 不設任何 `LEAN_*` 環境變數：`cargo test` 全部通過（差分 510/510，一般與惰性、兩種執行期模式），
  前端測試通過，clippy 乾淨；以 4.37.0 重新產生的 golden 與 rc2 的逐位元組相同。
  `samples/Samples.olean` 以 4.37.0 重新建置。4.36 的測試這次沒有跑（這台機器沒有 4.36 工具鏈）。
- [x] 速度（4.37.0，記憶體充足）：`bench/run.sh` 計算約慢原生 1.7–2 倍；前端 `Samples.lean`
  混合模式（`RUOLEAN_JIT_TOOLCHAIN=0`）0.84–0.99 s，原生 `leandriver` 0.62–0.69 s、原生 `lean` 0.21 s；
  全部 JIT 暖啟動 4.4–6.0 s、冷啟動約 21 s。

### v1.22 — 定義本體的小幅優化 ✅（2026-12-12 完成）

- [x] 機器碼快取解壓改用常駐的 `zstd::bulk::Decompressor` 與重複使用的緩衝，省下 17.7 萬次
  配置（`src/codecache.rs`）。暖啟動「定義本體」約 1.30 s → 1.13 s，冷啟動與暖啟動都在誤差內偏快。
- [x] 試過但**沒有採用**：把快取中的惰性函式延後到第一次呼叫才 `define_function_bytes`。
  實測反而變慢（暖 7.0–7.8 s vs 4.0–4.95 s、冷 30 s vs 24 s）：前端啟動時幾乎所有惰性函式
  都會被呼叫，逐次 define＋finalize 比一次性批次定義更貴。
- [ ] 剩下的成本：`main` 前的 5,191 個模組初始化（約 1.5 s）、宣告（約 0.8 s）、
  定義本體（約 1.1 s）、快取讀取（約 1 s）大致是固有成本。

### v1.19 — 機器碼快取 ✅（2026-12-10 完成）

- [x] 產生的程式碼不再內嵌行程相關的位址：洩漏的位元組（字串常數、大數的 limb、錯誤訊息、函式名稱）
  與常數取值函式的快取格放進常數池（`src/codecache.rs`），程式碼以資料符號 `rt:pool` 的重定位加位移取得；
  `PENDING_ANY`、惰性位址槽、libleanshared 的全域變數都改成具名資料符號的重定位。
  常數的快取格以「第幾次編譯＋本體名稱」識別（同一行程編譯兩個程式時不共用）。
- [x] 快取檔：每個函式的機器碼與重定位，名稱（函式、資料符號、libcall）都以名稱表的索引記錄，
  載入時依名稱解析，不依賴 `FuncId` 的編號；常數池一起存入、放回相同的索引。
  鍵：ruolean 執行檔、載入的每個模組檔案（路徑、大小、修改時間）、入口、一般／惰性與執行期模式等設定。
  寫入用暫存檔＋改名（多個行程同時執行也安全），新編譯的函式累加進去。
- [x] `RUOLEAN_CODE_CACHE`：`0` 關閉、`1` 開啟（`~/.cache/ruolean/code/`）、其他值為目錄；
  `ruolean lean` 預設開啟，`ruolean run` 預設關閉。
- [x] `RUOLEAN_CODE_CACHE_VERIFY=1`：不使用快取、重新編譯並逐位元組比較。一般模式編譯前端的全部
  310,578 個函式，在另一個行程中與快取完全相同。
- [x] 前端 T1（8 GB 的 Mac，記憶體吃緊時誤差很大）：

  | 模式 | 牆鐘 | CPU |
  |---|---|---|
  | 一般編譯 | 36–40 s | 103–107 s |
  | 惰性編譯 | 31–42 s | 41–42 s |
  | 惰性編譯＋快取（第二次起） | 19–27 s | 21–26 s |

  有快取時 `main` 只要 1.8 s（同一般編譯；沒有快取的惰性編譯是 11–15 s），讀取 175 MB 的快取檔約 0.6 s。
- [x] `tests/cli.rs`（`code_cache_round_trip`）：一般與惰性編譯各跑三次（寫入、驗證、從快取載入）；
  把 `PENDING_ANY` 改回內嵌位址時驗證會失敗。`tests/frontend.rs` 的案例跑兩次（第二次從快取）。

### v1.18 — 惰性編譯 ✅（2026-12-10 完成）

- [x] `ruolean run`／`ruolean lean` 預設惰性編譯（`RUOLEAN_LAZY=0` 關閉；`RUOLEAN_PERFMAP` 也會關閉）：
  一般函式與常數的本體在第一次被呼叫時才編譯。呼叫端讀「位址槽」，是 0 才呼叫 `rt_lazy_compile`
  （閉包取位址、常數的取值函式也一樣）。編譯在專用的執行緒（大堆疊）進行，降階只讀宣告表、
  不持模組的鎖。被非降階程式碼直接呼叫的（參數陣列轉接的目標、`initialize` 的函式）照常編譯。
- [x] Cranelift 的 IR 驗證器預設關閉（`RUOLEAN_VERIFY=1` 開啟）：每個函式的編譯時間少約三分之一。
- [x] 常數的取值函式也平行建構（v1.17 是單執行緒，6.5 s → 併入平行批次）。
- [x] 前端（8 核心、8 GB 的 Mac；機器忙碌時誤差約 ±5 s）：只編譯實際需要的約 5.7 萬個函式（全部 19.4 萬個）；
  牆鐘時間與一般編譯相當，CPU 時間約為四成。

  | 檔案 | 惰性：牆鐘／CPU | 一般：牆鐘／CPU |
  |---|---|---|
  | T1（`tests/frontend/Basic.lean`） | 31 s／41 s | 36 s／107 s |
  | `samples/Samples.lean` | 31 s／39 s | 30 s／103 s |
  | `samples/Batteries.lean` | 34 s／43 s | 38 s／113 s |

  寫出的 olean 兩種模式逐位元組相同。單執行緒的惰性編譯在關鍵路徑上（`main` 期間約 1.7 萬個大函式、約 10 s）。
  試過但沒有採用：一起編譯被呼叫者（cluster 32／256：多編譯 70%～3 倍，較慢）；背景執行緒預先編譯
  （依可達性順序，或剛編譯的函式的被呼叫者）：牆鐘時間沒有改善，CPU 多 15～50%。
  `RUOLEAN_REGALLOC=single_pass`（Cranelift 單趟暫存器配置）再快約 20%，但較少人用，維持預設。
- [x] `tests/diff.rs` 的 510 個案例一般編譯與惰性編譯各跑一次（獨立模式與 Lean 執行期模式）。
- [x] `RUOLEAN_TIMING=1` 另外印出惰性編譯的函式數、降階／程式碼產生／finalize 的時間與呼叫端等待的時間。

### v1.17 — `ruolean lean` 與平行編譯 ✅（2026-12-10 完成）

- [x] `ruolean lean <檔案.lean> [-o 輸出.olean]`：內建驅動程式原始碼，第一次使用時以工具鏈的 `lean`
  編譯一次，快取在 `~/.cache/ruolean/leandriver/<版本>/`（`RUOLEAN_LEAN_DRIVER` 可指定）；
  自動設定 `RUOLEAN_JIT_TOOLCHAIN=1`、`LEAN_SYSROOT`。
- [x] **平行編譯**：函式本體的降階（Lean IR → Cranelift IR）與機器碼產生分到所有核心（每批 8192 個，
  依原順序放入 JIT 記憶體）；降階只讀模組的宣告表（`import_func` 取代 `declare_func_in_func`）。
  模組掃描與 IR 解碼（可達性逐層預先解碼）也平行。
- [x] 前端啟動時間（8 GB 的 M 系列 Mac）：

  | 階段 | v1.15 | v1.17 |
  |---|---|---|
  | 載入／解碼 IR | 17 s | 7.7 s |
  | 編譯 19.4 萬個函式（含執行初始化） | 78 s | 25 s |
  | 整個 `ruolean lean T1.lean` | 約 100 s | 44 s |

  `RUOLEAN_TIMING=1` 印出各階段的時間。
- [x] `tests/borrow_audit.rs`：解析 `src/*.rs` 的 extern 登記表與實作，對照工具鏈 IR 的宣告
  （4.37 與 4.36）：參數個數要相同，借用（`@&`）的物件參數不可以 `rt_dec`。稽核 195 個實作，
  沒有其他錯誤；把 v1.15 的 `Array.get!Internal` 錯誤放回去時會失敗。
- [x] `tests/frontend.rs` 改用 `ruolean lean`（不需要先建置 samples）。

### v1.16 — Linux GUI（規劃）

- [ ] 在 Linux 建置 leangui 的 Tauri 原生層（WebKitGTK），以 Xvfb 在容器中跑 `scripts/gui-smoke*.sh`
  （nativert 與 leanffi；leanffi 的 Linux 匯出已在 v1.11 修好）。
- [ ] `leangui.sh` 的 Linux 路徑（`.so`）。

### v1.15 — 以 JIT 執行 Lean 編譯器前端 ✅（2026-12-10 完成）

`RUOLEAN_JIT_TOOLCHAIN=1`：Lean 執行期模式下，工具鏈中以 Lean 寫的部分（parser、elaborator、tactic、
程式碼產生）也由 ruolean JIT，只有 C/C++ 實作的部分（kernel、olean 讀寫、執行期）呼叫 libleanshared。

- [x] `samples/LeanDriver.lean`：呼叫 `Lean.Elab.runFrontend` 的驅動程式（同 `lean` 執行檔）。
  原生建置（`lake build leandriver`）是比對基準。
- [x] 以 JIT 的前端編譯檔案，**訊息與寫出的 olean 都與原生 lean 逐位元組相同**：
  `samples/Samples.lean`（690,936 位元組）與 `samples/Batteries.lean`（2,951,872 位元組，含 18 行警告）；
  def／遞迴／`decide`／`structure … deriving`／`#eval`／`omega`／`simp` 失敗訊息等。
- [x] 啟動時依 import 順序執行工具鏈全部 5,191 個模組的初始化（`builtin_initialize` 的項目只在 `.olean`）；
  JIT 這一份的環境擴充登記與 libleanshared 的完全相同（217 個持久擴充，順序一致）。
- [x] `@[extern "sym"]` 的前向宣告（例如 `runInitAttrs`）連到同名 `@[export sym]` 的 Lean 定義的 JIT 版本
  （原生版本讀寫的是另一份全域狀態）；參數的型別與借用標記不同時不連（`examples/aliases.rs` 檢查）。
- [x] **閉包的參數陣列慣例**：目標函式參數超過 16 個時，Lean 的 `lean_apply_*` 以 `f(args*)` 呼叫。
  ruolean 為這種函式產生的閉包改存「參數陣列」轉接函式，自己的 apply 也照這個慣例（前端的
  `BaseIO.asTask` 閉包有 20、29 個參數）。差分案例 `bigClosureBattery`（`Task.spawn`、`IO.asTask`）。
- [x] **`Array.get!Internal` 的借用錯誤**：預設值是借用的（`lean_array_get` 的 `b_lean_obj_arg`），
  ruolean 的實作卻在索引有效時釋放它；預設值是執行期建立的物件時會提早釋放，造成堆積損壞
  （以二分搜尋 extern 實作找到）。獨立模式也受影響。`tests/alloc.rs` 單元測試。
- [x] Lean 執行期模式下，`lean.h` 的 inline 函式（C 轉接層）優先於 ruolean 自己的 Rust 實作
  （物件由 Lean 的執行期擁有，容量、原地更新等細節完全相同）。
- [x] **建構子的填充位元組歸零**（同 `lean_alloc_ctor_memory`）：未初始化的填充讓 Lean 的共享最大化與
  olean compactor 把相同的物件當成不同，olean 變大且內容不確定。`tests/alloc.rs`。
- [x] Lean 執行期模式的 `lean_thunk_get_core`、`lean_mark_mt`、`lean_mark_persistent`、`lean_inc_heartbeat`
  交給 libleanshared（C 轉接層的 inline 函式呼叫它們時原本連到 ruolean 的版本）；
  JIT 常數的持久標記也用 Lean 的版本（不標記多執行緒物件）。
- [x] 除錯工具：`RUOLEAN_PERFMAP=1`（寫出 `/tmp/perf-<pid>.map`，從當機位址查 JIT 函式）、
  `RUOLEAN_EXTERN_LOG=1`（extern 的實作來源）、`RUOLEAN_EXT_FIRST=all|名稱,…`（改回 ruolean 自己的實作，二分搜尋用）、
  `examples/olstat.rs`（比較兩個 olean 的物件圖，找出第一個不同的節點）。
- [x] `tests/frontend.rs`（`RUOLEAN_FRONTEND_TEST=1` 時執行，要幾分鐘）。

### v1.14 — Mathlib ✅（2026-12-09 完成）

以官方快取（`lake exe cache get`，9,168 個檔案、7.3 GB）取得 Lean 4.37.0-rc2 的 Mathlib 建置：

- [x] `full-check`：8,769 個模組、含依賴 851,554 條宣告；Mathlib 與其依賴套件的 **440,874 條宣告降階失敗 0**；
  21 個沒有實作的 extern 全部由 libleanshared 提供（kernel 等）。
- [x] 以 ruolean 執行 Mathlib 自己的執行檔，輸出與原生相同：
  `cache lookup`（檔案與其 import 的雜湊）、`cache get`（9,168 個檔案的雜湊，沒有要下載的）、
  `mk_all`（全部檔案的 import 清單，"No update necessary"）、`lint-style Mathlib`（無錯誤，54 秒；原生 14 秒）、
  `mathlib_test_executable`（import 整個 Mathlib：載入 82 萬條宣告、執行全部模組初始化，35 秒、1.2 GB）。
- [x] import Mathlib 的程式（質因數、約數、totient、Fibonacci、ℚ、ZMod、Multiset、排列…）15 行輸出與 Lean 的
  `#eval` 相同；在完全獨立模式（不用 libleanshared，`RUOLEAN_LENIENT=1`）下也相同。
- [x] **模組系統專案的初始化**：Mathlib 等從 `.ir` 載入，`initialize` 項目在 `.ir`；v1.12 只在 `.olean` 找，
  所以沒有執行。沒有名稱的 `initialize act`（例如 `registerTraceClass`）是要執行的 IO 動作，現在也會執行。
  Lake（在工具鏈目錄但不在 libleanshared）的 `builtin_initialize` 項目只在 `.olean`，另外讀取。
- [x] **`IO.initializing`**：`ruolean run` 執行模組初始化期間為 true（環境擴充、屬性只能在這時登記），
  之後才結束初始化階段，同 Lean 編譯出的執行檔；Lean 執行期模式也延後 `lean_io_mark_end_initialization`。
- [x] 搜尋路徑自動加入 Lake 工作區的依賴套件（`.lake/packages/*/.lake/build/lib/lean`）。
- [x] `full-check` 的專案模式只從 `.olean` 載入（原本 `.olean` 與 `.ir` 都收，同一模組載入兩次，
  Mathlib 報出 35 萬個假的「重複名稱」）。
- [x] 新的 `tests/cli.rs`：`samples/InitRun.lean`（模組系統；具名與沒有名稱的 `initialize`、`IO.initializing`），
  期望值與 Lean 的原生執行檔相同；工作區套件的搜尋路徑。

### v1.13 — 升級到 Lean 4.37（同時保留 4.36）✅（2026-12-09 完成）

Mathlib 目前用 Lean 4.37.0-rc2，所以把 ruolean 的預設版本升級到 4.37.0-rc2；使用者的專案（leanai、
lean-minilib、leangui）還在 4.36，所以兩版並存：

- [x] **olean 檔頭 version 4**：0x58 多了「資料大小」，根物件移到 0x60（檔頭 0x68）；version 2 照舊支援。
- [x] **Expr 雜湊公式改變**：4.37 的雜湊是 32 位元，以新的 `mixHash32`（`lean_uint32_mix_hash`）混合，
  各建構子有固定種子（mdata 19、proj 23、lam 29、forallE 31、letE 37／nondep 41）；`mkAppData` 只混合
  兩邊的雜湊欄位。以 ctypes 呼叫 4.37 的 libleanshared 比對 2 萬組輸入確認。依載入的 `Init.Prelude`
  版本選公式（4.36 用舊公式）。
- [x] **新的執行期函式**：`Nat.extendedGcd`（與 Lean 的參考演算法及原生版本相同，3,000 組比對）、
  `Nat/Int.trailingZeros`、`lean_string_memcmp_lt/compare`（字串切片的比較）、`IO.FS.renameIfNew`
  （macOS `renamex_np`、Linux `renameat2`）、`Runtime.deepCopy`、`lean_nat_big_shiftl`（`Nat.shiftLeft`
  改成 inline）、`lean_nat_big_hash`（大 Nat 字面值的雜湊，反組譯 `mpz::hash64` 確認）、
  `lean_alloc_memory`/`lean_dealloc`。
- [x] `build.rs`：掃描 lean.h 時略過在 64 位元目標上為假的 `#if` 區塊（4.37 的 `lean_uint64_add_mod`
  只在沒有 128 位元整數時定義）。
- [x] **自動選工具鏈**：沒有設定 `LEAN_LIB` 時，`ruolean` 依要執行的 olean 記錄的 Lean 版本選 elan 的工具鏈；
  `leangui.sh`、`scripts/gui-smoke.sh` 依 leangui 的 `lean-toolchain`。預設版本集中在 `ruolean::LEAN_VERSION`。
- [x] 差分測試 508 → **510**（`v437Battery`、`v437IoBattery`）；4.37 的 510 個與 4.36 的 508 個
  （`RUOLEAN_SAMPLES_OLEAN`＋新的 `RUOLEAN_GOLDEN`）都全部通過，兩種模式皆然。
- [x] leanai 的 `irtest`/`irnntest`/`irnndemo`（4.36）仍與原生輸出相同；GUI 煙霧測試兩種原生層都通過；
  `lake new`＋`lake build` 在 ruolean 下以 4.37 執行成功。
- [x] `scripts/gui-smoke.sh`：改成等到所有回呼出現（最多 120 秒）才關閉視窗；原本固定 13 秒的逾時
  在 debug 組建啟動較慢時會誤判失敗（v1.12 也一樣）。

### v1.12 — 真實專案（leanai、lean-minilib）✅（2026-12-09 完成）

以兩個 Lean 4.36 專案測試，找出靜態檢查看不到、只有實際執行才會出現的問題：

| 專案 | 宣告 | 降階失敗 | 未實作 extern | 實際執行 |
|---|---|---|---|---|
| lean-minilib（數學函式庫，多為證明） | 666 | 0 | 0 | — |
| leanai | 24,659 | 0（另 21 個是多個執行檔 main 的名稱衝突） | 44（全是專案自己的 FFI） | `irtest`、`irnntest`、`irnndemo` 與原生執行檔輸出相同；`frozenlake` 正常執行 |

- [x] **閉包參數超過 6 個**：ruolean 套用閉包時只支援 6 個參數（Lean 的元程式碼很常超過；`Lean.Meta.Basic`
  的部分套用目標有一半超過 6 個）。改為逐一傳遞最多 32 個。
- [x] **`initialize`／`builtin_initialize`**：讀取 `regularInitAttr`/`builtinInitAttr`（依可見性在 `.olean`、
  `.olean.private` 或 `.ir`）；這類常數的本體是 ⊥，改為執行初始化函式並快取。`ruolean run` 在 main 之前依 import
  順序執行專案的全部初始化（同 Lean 編譯出的執行檔）；工具鏈的（例如 `IO.stdGenRef`）在第一次使用時初始化。
- [x] `main (args : List String)`：其餘命令列參數以字串清單傳入；`main : IO UInt32` 的值作為結束碼。
- [x] `ruolean run --native …` 誤判 IO 入口（以含 `--native` 的參數長度判斷）→ 修正；IO 錯誤顯示建構子中的訊息；
  「不可達」錯誤顯示所在函式。
- [x] `RUOLEAN_LENIENT=1`：沒有人提供的 extern 變成 stub（真的呼叫到才失敗），並列出警告。
- [x] `full-check <專案的建置目錄>`：專案模式——連同依賴載入，只檢查專案自己的宣告，列出可達的未實作 extern；
  降階中的 panic 也當成該宣告的錯誤。
- [x] leanffi：`RUOLEAN_FFI_LINK_ARGS`（例如 macOS framework）；以 leanai 的 C shim＋Rust JIT 後端＋Metal 建出
  dylib，`--native` 執行其 GPU／JIT 測試。
- [x] 差分測試 506 → **508**（`initBattery`、`closureBattery`：8 與 20 個參數、部分套用後補齊）；
  macOS 與 Linux（Docker）全部測試通過。
- [x] 版本號 1.12.0。

### v1.11 — 可攜性：Linux 與並行正確性 ✅（2026-12-09 完成）

- [x] `scripts/linux-test.sh`：在 Docker（官方 rust 映像＋elan 的 Lean 4.36.0）中複製原始碼、建置 samples、
  `cargo test --release --no-fail-fast`；cargo registry／Lean 工具鏈／target 放在 docker volume 快取。
  **Linux（aarch64，Rust 1.100.1）上全部測試通過**，含：
  - 差分測試 506 案例（預設與 `RUOLEAN_LEAN_RUNTIME=1` 兩種模式）
  - `tests/leanmode.rs`：經 `libleanshared.so` 呼叫 C++ kernel
  - libuv（TCP/UDP、計時器、訊號）、leanffi（見下）、Init 完整度測試
- [x] 平台相依的 golden：`tests/golden/samples.<os>.tsv` 依 id 覆蓋。Linux 上只有 `batFloat` 不同——
  glibc 與 macOS libm 的超越函式在最後一位（1 ULP）不同，Lean 在 Linux 上的輸出亦然（以容器中的 Lean 產生：
  `RUOLEAN_GEN_LINUX_GOLDEN=1 scripts/linux-test.sh`）。
- [x] **leanffi 的 Linux 匯出修正**：rustc 以 version script 把 cdylib 中非 Rust 的符號都變成 local，C shim 的函式
  （例如 `leangui_run_lean`）在 Linux 上無法被 dlsym 找到。改為以 objcopy 把 shim 符號改名，產生同名的 Rust
  naked 跳板（一個尾跳躍）匯出；macOS 維持 `-exported_symbol`。
- [x] 不需要 GUI 的 leanffi 測試：`tests/ffi/test_shim.c`（字串、陣列、閉包、IO 結果、外部物件與 finalize）＋
  `tests/native.rs::leanffi_lean_h_api_without_gui`；CI 新增建置步驟。這個測試找出 leanffi 缺少的
  `lean_register_external_class`、`lean_internal_panic_overflow`（已補上）。
- [x] `IO.Ref` 原子化：`take` 把格子換成空（其他執行緒等待），`get`/`swap`/`put` 皆為原子操作——並行的
  `ref.modify` 不再遺失更新。
- [x] Task 協作式取消：`IO.cancel` 設定旗標，`IO.checkCanceled` 讀取目前執行緒所在 Task 的旗標。
- [x] 差分測試 505 → 506（`refCancelBattery`：4 個 Task 各 `modify` 2000 次 → 8000；取消後 Task 結束）。
- [x] 版本號 1.11.0。

### v1.10 — Lean 執行期模式（libleanshared）✅（2026-12-09 完成）

剩下的 148 個 extern（kernel 型別檢查、instantiateMVars、evalConst、LLVM 綁定、CaDiCaL…）不移植，改為直接呼叫
工具鏈內附 `libleanshared` 中 Lean 自己的實作（全部 148 個都有匯出；初始化所有 Lean 模組約 92 ms）。

- [x] `src/leanmode.rs`：載入並初始化 libleanshared（`lean_initialize_runtime_module`、`lean_initialize`、
  Task 管理器）。啟用後 ruolean 的物件與 Lean 完全相容：
  - 配置／釋放改用 Lean 的配置器；最後一個引用由 `lean_dec_ref_cold` 釋放（認得所有 Lean 物件種類）。
  - 多執行緒物件（負的引用計數）交給 Lean：`rt_inc`/`rt_dec` 與 JIT 內聯的 inc/dec 都會轉交。
  - 大數是 Lean 的 mpz，只透過匯出函式建立與讀取（`lean_cstr_to_nat`、`mod 2^32`／`>> 32` 取段）。
  - Task／Promise 用 Lean 的（ruolean 自己的 Task 在此模式停用）。
- [x] **原生連結**：工具鏈（Init/Std/Lean）的宣告若在 libleanshared 中有符號（`l_` ＋ Lean 4.36 的 `Name.mangle`，
  或 `@[export]` 名稱），就直接呼叫已初始化的原生版本（函式：去掉 `void` 參數、保留 `◾`；常數：讀全域變數），
  不 JIT 編譯其本體——函式庫的全域狀態（`initialize` 的參照等）與 Lean 一致；只有使用者程式碼由 ruolean 編譯。
  `name::mangle` 以 Lean 產生的 C 符號驗證（`___at___00`、`_x3f` 等）。
- [x] extern 解析：此模式下 libleanshared 匯出的 C 符號優先（與 Lean 完全相同的語意）。
- [x] 自動啟用：`ruolean run` 在編譯後、配置任何物件前，若有 ruolean 沒實作但 libleanshared 有的 extern 就啟用；
  `RUOLEAN_LEAN_RUNTIME=1/0` 強制啟用／停用；`RUOLEAN_LEANSHARED` 指定函式庫路徑。
- [x] 驗證：
  - `tests/leanmode.rs`（`samples/KernelBattery.lean`）：建立環境、經 C++ kernel `addDeclCore` 加入公理與定義、
    `Kernel.whnf`/`isDefEq`/`check`、拒絕型別錯誤的定義、`addDeclWithoutChecking`——與 Lean 的輸出一致。
  - `RUOLEAN_LEAN_RUNTIME=1` 下整組差分測試（504 案例：大數、Task、IO、socket、Expr…）全數通過。
  - `full-check`：全函式庫 0 降階失敗；148 個沒有原生實作的 extern 全部由 libleanshared 提供（檢查通過）。
  - bench（Lean 模式）：listWork 30 → 19 ms（函式庫程式碼以原生速度執行）。
- [x] 獨立模式（預設、不需要 libleanshared 的程式）行為不變；所有既有測試與 GUI 煙霧測試通過。
- [x] 版本號 1.10.0。

### v1.9 — libuv 非同步 IO ✅（2026-12-09 完成）

- [x] `src/uv.rs`：`Std.Internal.UV.*`（73）與 `Std.Net.*`（5）全部實作——
  - TCP/UDP：直接用系統呼叫（bind、listen、accept 分開，同 libuv；socket 依位址族延遲建立）；
    connect/send/recv/accept/shutdown/waitReadable 等回傳 `IO.Promise`，由背景執行緒解決；
    阻塞操作以 poll 每 50 ms 檢查取消旗標（`cancelRecv`/`cancelAccept` → ECANCELED）。
  - 計時器、訊號：依 Lean 文件的狀態機（initial/running/finished；`next`/`reset`/`stop`/`cancel`）。
  - DNS（getaddrinfo/getnameinfo）、IP 位址解析與輸出、`interfaceAddresses`（getifaddrs，含 MAC）。
  - System：程序資訊、環境變數、uname、passwd/group、rusage、記憶體、hrtime、random 等。
- [x] 修正（由測試發現）：Lean 在啟動非同步操作後就放掉 socket／計時器的引用——背景執行緒必須持有
  socket（否則 fd 被關閉 → EBADF），單次計時器與訊號在沒有引用時仍照常觸發（同 libuv 的 handle）。
- [x] 驗證：差分測試 503 → **504**（`uvBattery`：TCP loopback 收發與 EOF、UDP 與來源位址、單次與重複計時器、
  DNS、IPv4/IPv6 解析、系統資訊，與 Lean 一致）。訊號：Lean 自己的 `lean` 行程中 `Signal.next` 回傳 EINVAL，
  無法產生 golden，改以 `tests/run.rs::uv_signal_is_delivered`（對自己送 SIGUSR1）驗證。
- [x] 全函式庫剩 148 個 extern：LLVM 82、CaDiCaL 46、kernel/元程式 20（v1.10、v1.11）。
- [x] 版本號 1.9.0。

### v1.8 — Expr／Level 執行期與小型 Lean 函式 ✅（2026-12-09 完成）

- [x] `src/expr.rs`：移植 C++ 的 Expr／Level 函式（22 個）——`Expr.mkData`/`mkAppData`、`Level.mkData`、
  `Level.beq`、`Expr.equal`/`eqv`、`lt`/`quickLt`（C++ 的全序：Name 逐段比、Level 依深度/種類/雜湊、
  letE 的 nonDep 先比）、`instantiate`/`instantiate1`/`instantiateRev`/`instantiateRange`/`instantiateRevRange`、
  `abstract`/`abstractRange`、`liftLooseBVars`/`lowerLooseBVars`/`hasLooseBVar`、`find?`/`findExt?`/`replace`、
  `dbgToString`。重建節點時依 Lean 原始碼的計算欄位公式算 data。
- [x] 以 Lean 的輸出確認的細節：`mkAppData` 混合的是完整 data 字（`mixHash fData aData`），不是雜湊欄位；
  letE 的 nonDep 參與相等與排序（false < true，先於 type/value/body）；套用閉包會消耗參數（find/replace 需先 inc）。
- [x] `Lean.Dynlib.load/get?/runAsInit`（dlopen/dlsym，外部物件）；Windows 時區兩個函式在其他平台回傳錯誤。
- [x] 驗證：差分測試 501 → **503**（`batExpr` ×2：22 個 Expr × 全部運算 × 484 組比較，全數與 Lean 一致）。
- [x] 全函式庫剩 226 個 extern（libuv 78、LLVM 84、CaDiCaL 46、kernel/元程式 18），分到 v1.9–v1.11。
- [x] 版本號 1.8.0。

### v1.7 — 完整的 IR 支援 ✅（2026-12-09 完成）

目標：工具鏈內所有 .olean/.ir 的 IR 指令都能執行，Init 的執行期完整。

| 範圍 | 宣告 | 降階失敗 | 沒有實作的 extern |
|---|---|---|---|
| Init | 38,568 | 0 | 413 → **0** |
| 整個函式庫（Init/Std/Lean/Lake） | 420,888 | 0 | 758 → 253（見 v1.8） |

- [x] `ruolean full-check <目錄>`：對每個有本體的宣告做完整降階與 Cranelift 程式碼生成（不執行）、列出沒有實作的
  extern（`RUOLEAN_VERBOSE=1` 列出名稱與 C 符號）；`lower::check_lowering`、`lower::missing_externs`。
  跨模組重複的名稱（例如 `LeanIR` 與 `LakeMain` 兩個執行檔的 main 模組）另計，不算失敗。
- [x] IR 指令逐一稽核：修正 `dec x n` 只減一次；`Struct`/`Union` 型別在 4.36 的 IR 中不出現（全函式庫 0 次）。
- [x] **leanrt**（`build.rs`）：自動把 lean.h 的約 590 個 `static inline` 函式包成 `ruolean_inl_*` 編進 ruolean，
  JIT 依 `@[extern "…"]` 的 C 符號名找到它們——Int8..ISize、UInt、Float 轉換、ByteArray、字串位置等直接使用
  Lean 自己的實作；它們呼叫的 72 個執行期函式（大數 Nat/Int、字串與陣列慢速路徑、Thunk、Task、mimalloc
  介面）在 `src/leanrt.rs` 以 Rust 實作，未實作者由自動產生的弱符號 stub 回報錯誤（目前 0 個）。
- [x] **C ABI 轉接**：Lean 的 C 介面去掉 `◾` 與 `void`（世界）參數；C 實作的 extern 經 JIT 產生的轉接函式呼叫。
- [x] `src/leanrt_fns.rs`：Float（toBits 回傳標準 NaN，同 4.36 的邏輯模型）、ByteArray/FloatArray、
  Nat（gcd/log2/powMod）、String/Slice/Substring、Name.beq、ShareCommon、dbg*、平台資訊等。
- [x] `src/io.rs`：檔案 Handle（lean.h 相容的外部物件，`lean_register_external_class`）、檔案系統、metadata、
  readDir、errno → `IO.Error`（Lean 的建構子佈局）、行程（spawn/wait/kill/takeStdin）、Promise、
  完整的標準串流（含 flush/read/write/isTty）與 `IO.setStdout` 等。
- [x] `src/leanrt_std.rs`：`Std.Mutex`/遞迴鎖/讀寫鎖/條件變數、`Timestamp.now`、`ByteSlice.beq`、
  Lean shell 與 FFI 設定查詢、建置資訊。
- [x] **`@[export]` 別名**：Lean 以 `@[extern "sym"]` + 另一模組的 `@[export sym]` 打破模組循環
  （`Lean.Meta.whnf` ↔ `whnfImp` 等 40 個）；讀 `.olean` 的 `Lean.exportAttr`，extern 直接使用目標宣告的編譯結果。
- [x] 移除近似的手寫原生版本（`IO.FS.readFile`、`IO.Error.toString`），改用 Lean 本身的實作（錯誤訊息與 Lean 相同）。
- [x] 驗證：差分測試 469 → **501**（全數與 Lean 一致）。新增 31 個「電池」案例（`samples/Batteries.lean`，
  由 `samples/gen/batteries.py` 產生），每個在執行期輸入上跑一整族運算：Int8..ISize 與 UInt8..USize 的所有運算
  與轉換、Float 的超越函式與轉換（位元級）、Int/Nat（含 30 位數大數）、String/Substring、ByteArray/FloatArray、
  IO（檔案、目錄、錯誤訊息、子行程、Promise、串流隔離）、Mutex＋Task；期望值約 1 MB，由 Lean 產生。
  `tests/run.rs::init_is_fully_supported`（release 預設執行）鎖定 Init 0 缺口、0 降階失敗。
- [x] 版本號 1.7.0。

### v1.6 — 效能 ✅（2026-12-09 完成）

基準（`bench/run.sh`，n = 300000，macOS arm64，release）：

| 工作 | leanc -O3 | v1.5 | v1.6 | v1.6 倍數 |
|---|---|---|---|---|
| countPrimes（Nat 迴圈） | 64 ms | 260 ms | 104 ms | ~1.6× |
| listWork（List/String/閉包配置） | 15 ms | 78 ms | 24 ms | ~1.6× |
| 啟動（載入 + 編譯） | — | ~1.8 s | 0.25 s | — |

- [x] 延遲解碼：載入時只建「名稱 → (檔案, 位址)」索引，函式本體第一次 `get` 才解碼；`.ir` 存在時只讀
  `.ir`（實測 `.olean` 的宣告是 `.ir` 的子集），不再讀兩份；模組只讀 import 與 IR 陣列，不解碼常數名。
  載入 1.2 s → 0.24 s；`tests/run.rs` 28 s → 9 s。`RUOLEAN_TIMING=1` 印出載入/編譯時間。
- [x] 每次呼叫後的錯誤檢查：先讀全域計數 `PENDING_ANY`（一次記憶體讀取），非零才呼叫 `rt_pending`
  （原本每次呼叫都進執行期查 thread-local）。
- [x] 小 Nat 內聯快速路徑：`Nat.add/sub/mul/div/mod/decEq/decLt/decLe/beq/blt/ble` 兩參數皆為裝箱純量時
  直接在 JIT 內計算，溢位或大數才呼叫 extern。`isShared` 內聯。
- [x] 小物件配置器：≤ 256 位元組的物件用 thread-local 的分級空閒串列（區塊大小在前綴，跨執行緒釋放安全）。
- [x] `Nat.reprFast` 小數不經 BigUint；`String.intercalate` 不先複製每段字串；`apply_vec` 用堆疊緩衝區。
- [x] **正確性修正**：JIT 內聯的 `inc`/`dec` 原本是一般的讀-加-寫（v1.3 只把 Rust 端改成原子），
  與 Task 執行緒共享物件時會遺失計數；改為 `atomic_rmw`（減到 0 時呼叫 `rt_release`），實測無額外成本。
- [x] `ruolean run` 的 IO 入口印出 IO 的值（Unit 不印），不再印 `<建構子 tag=0, 1 個欄位>`。
- [x] 版本號 1.6.0。

注意：延遲解碼後，宣告在第一次使用時才解碼，解碼錯誤在編譯時回報（`Program::try_get`）。
有原生實作的宣告一律使用原生版本（原本只有 `.olean` 中是 extern 的才如此）；差分測試全數通過。

### v1.5 — 通用 FFI、String.Slice、效能基準 ✅（2026-12-09 完成）

- [x] `leanffi/`（`ruolean_leanffi` cdylib）：匯出 lean.h 需要的 `lean_*` 執行期符號（配置、`lean_dec_ref_cold`、
  `lean_apply_1..4/n`、字串、IO 錯誤、panic/assert），轉接 ruolean 執行期；`build.rs` 以 `cc` 編譯專案**原本的
  C shim**（`RUOLEAN_FFI_C`）並 whole-archive 連結、把 shim 的全域符號加入匯出清單。leangui 的
  `leangui_shim.c` 不改一行即可執行——不必再為每個專案手寫 Rust 膠水層。
  - 相容性：物件標頭、裝箱、建構子/閉包/陣列/字串佈局與 lean.h 相同；ruolean 的 RC 一律正數且原子，
    `lean_mark_mt` 不改成負數（C 端 inline 的正數 inc/dec 是非原子的，見 `leanffi/src/lib.rs` 說明）。
  - `CompatVtable` 尾端附加 7 個欄位（`apply_n`、`alloc_object` …），舊的 nativert 仍相容。
  - `RUOLEAN_TRACE_CALLBACK=1` 追蹤 C 端的 `lean_apply_2` 字串回呼（與 nativert 相同格式）。
- [x] 驗證：`RUOLEAN_FFI=leanffi scripts/gui-smoke.sh`（60 次點擊）與 `scripts/gui-smoke-progress.sh`
  （進度 0..100、17984）皆通過；`tests/native.rs` 新增 `leanffi_lean_h_ownership`（lean_apply_2 擁有 f、
  C 端配置的物件由 ruolean 釋放、存活物件數不變）。`leangui.sh` 以 `RUOLEAN_FFI` 選擇原生層。
- [x] `String.Slice`：載入 `.ir` 後 Slice 函式有本體即可執行（drop/split/takeWhile/replace/startsWith），
  samples 與 `tests/run.rs::string_slice_functions` 鎖定。
- [x] 效能基準 `bench/run.sh`（`bench/Bench.lean`，規模由 `BENCH_N` 讀入以免被編譯期預先計算），結果見 v1.6。
- [x] 新增 IO：`IO.getEnv`、`IO.monoMsNow`、`IO.monoNanosNow`。
- [ ] Linux 驗證：本機 Docker daemon 未啟動，未能實測 → 移到 v1.7。
- [x] 版本號 1.5.0。

### v1.4 — 跑完整 leangui（Progress 範例）✅（2026-12-09 完成）

- [x] Lean 4.36 模組系統的多段檔案：`.ir` 是 `[.ir.sig, .ir]` 的第二段、`.olean.server/.private` 接在
  `.olean` 之後，後段的指標會指向前段。`Olean::open` 自動載入前段並跨段解析位址。
- [x] `Program::add_olean` 一併載入同名 `.ir`（完整 IR；`.olean` 多半只剩無本體簽名，例如
  `Init/Data/List/Basic` 162 → 562 個本體、`Lean/Data/Json/Basic` 0 → 241）。已有內建原生實作的
  extern 保留原生版本（已經過差分測試）。`ir-check` 涵蓋 `.ir`：5,179 個檔案、534,664 條 IR，失敗 0。
- [x] 依 olean 的 `imports` 自動載入依賴（`Program::add_olean_with_deps`；搜尋 `LEAN_PATH`、`LEAN_LIB`
  與檔案所在的 `…/build/lib/lean`）。`ruolean run` 只需給專案的 olean，`leangui.sh` 不再手動列依賴。
- [x] Task API（`src/task.rs`）：`Task.pure/spawn/get/map/bind`、`BaseIO.asTask/mapTask/bindTask`、
  `IO.asTask`、`EIO.asTask`、`IO.wait/waitAny/cancel/checkCanceled`、`Task.Priority.*`；每個 Task 一條
  執行緒（256 MB 堆疊），Task 物件 tag 252。
- [x] 多執行緒安全：常數取值函式改為「先讀旗標、fence 後讀值」（原本 arm64 上可能讀到旗標已設但值仍為 0）。
- [x] IO：`IO.sleep`、`IO.FS.readFile`。
- [x] 執行期原語（`src/prim.rs`，`.ir` 本體會用到）：Int（ofNat/neg/add/sub/mul/natAbs/decEq/decLt/decLe；
  小整數 = 裝箱 i32、大整數 = mpz + 標頭符號位元）、`String.Pos.Raw.*`、`String.Internal.*`、
  `String.compare`、`memcmpStr`、`Array.pop/ugetBorrowed`、`ByteArray.mk/get`、`panicCore` 等。
- [x] 修正：`Array.getInternalBorrowed` 回傳借用值時多做了 inc（IR 自己會 inc → 每次呼叫漏一個引用）；
  `del` 遇到 `◾`（4.36 的 reset/reuse 在物件共享時傳入裝箱 0）改為無作用，除錯模式下會印出所在函式。
- [x] `runJson` 與 Progress 實測：`scripts/gui-smoke-progress.sh` 自動點擊，檢查進度回報 0..100（21 次）
  與結果 17984（20 萬以內的素數個數）。
- [x] 測試：samples 新增 `taskSum`/`taskPure`/`taskError`/`readLen`，`tests/run.rs` 對應 2 個測試。
- [x] 版本號 1.4.0。

注意：載入 `.ir` 後 Init 的宣告數變多，`tests/run.rs` 由約 9 秒變為約 21 秒。

### v1.3 — 原生層與執行期正確性 ✅（2026-12-09 完成）

目標：讓 FFI 膠水層的所有權錯誤在測試中就被抓到。

- [x] `tests/native.rs`：經 nativert 匯出的 `ruolean_compat_lean_callback` 走與 Tauri 點擊相同的回呼路徑，
  150 次呼叫（inc / greet 錯誤路徑 / 未知命令）檢查回傳值、handler 閉包 RC 不變、存活物件數不變。
  已驗證：換回 v1.2 之前的錯誤寫法時此測試崩潰。
- [x] `scripts/gui-smoke.sh [N]`：產生自動點擊版 Hello（只編譯到暫存目錄），開視窗點擊 N 輪，
  以 `RUOLEAN_TRACE_CALLBACK=1` 的回呼紀錄檢查次數與結果、確認沒有崩潰（需圖形環境，未放進 CI）。
- [x] RC 除錯模式（debug 組建或 `--features rc-debug`）：`rt::live_objects()` 存活物件計數；
  `rt_inc`/`rt_dec` 的 null 檢查只在此模式啟用。
- [x] `rt_dec` 改為以 `fetch_sub` 判斷最後一個引用（含 release 的子物件），兩個執行緒同時放掉引用時
  恰好一方釋放——為 v1.4 的 Task API 做準備。
- [x] 清理：移除 nativert 多餘的 import、clippy 全清；刪除 `examples/t4.rs`（由 tests/native.rs 取代）與 `t5.rs`。
- [x] `leangui.sh [範例] [--debug]`：預設 release 組建，可指定範例，工作目錄切到 leangui 專案。
- [x] CI 的 Rust 版本由 1.75 改為 1.97（v0.8 起 Cranelift 0.138 需要 1.97，CI 之前無法建置）。
- [x] 版本號 1.3.0。

### v1.2 — leangui 點擊閃退修正 ✅（2026-12-09 完成）

- [x] `nativert` 的 `lean_callback` 重複釋放 IO 結果：`io_take_value` 已消耗 r，之後又 `dec(r)`，破壞 malloc freelist（點按鈕即閃退）。
- [x] 同處修正：多餘的 `inc(f)`（vtable 的 `apply1/apply2` 是借用 f，不同於 C 的 `lean_apply_*`）每次呼叫漏一個引用；取出的值 v 未釋放。
- [x] `CompatVtable` 註解標明各函式的所有權語意。
- [x] 驗證：自動點擊 60 次（+1 與問候交替）回傳全部正確、無崩潰。

### v1.1 — 跑實際專案（leangui）✅（2026-12-09 完成主要目標）

目標：用 JIT 執行 `/Users/Shared/ccc/lean/leangui` 的 GUI 應用。

- [x] `ruolean run --native <dylib>`：dlopen + dlsym 解析專案的 FFI extern；
  `ruolean_compat_init` 注入執行期函式表（閉包、IO 結果、字串）。
- [x] `nativert/`（`ruolean_compat` cdylib）：接上 leangui 的 Tauri 原生層。
- [x] `ExternAttrData` 解碼（`@[extern "…"]` 的 C 符號名；List 消去編碼）。
- [x] 4.36 核心缺口：IO.Ref（`ST.Prim.mkRef`/get/take/put/swap/ptrEq）、
  `String.Slice.trimAscii/toString/pos!/slice!/posGE`、KMP buildTable 等 14 個 extern。
- [x] 引用計數原子化。
- [x] 實測：Hello 視窗在 macOS 開啟（Tauri + WebKit XPC 啟動、事件迴圈運行）。
- [x] 點擊 → handler → eval 回頁面（v1.2 修正閃退後）。

未完成項目移至 v1.3–v1.5。

### v1.0 — 穩定性 ✅（2026-12-08 完成）

- [x] 解碼路徑不再 panic：olean 物件圖越界讀取改回傳 `Result`；`Jit::finalize` 回傳 `Result`。
- [x] `tests/fuzz.rs`：決定性隨機輸入差分測試（500 迭代 × subSat/mulTwo/sumTo/greet/strLen）。
- [x] `full_lib_decodes`（`--ignored` 長測試）：Init/Std/Lean/Lake 2,580 模組、113,702 條 IR，
  失敗 0、無 panic。
- [x] `Cargo.toml` 版本號 1.0.0。
- [ ] 公開 API 的文件註解持續補齊（多數 pub 項目已有；隨新增補上）。

### v0.8 — Cranelift 升級 ✅（2026-12-08 完成）

- [x] Cranelift 0.104 → 0.138、hashbrown/indexmap 解除鎖定；最低 rustc 提高至 1.97。
- [x] API 遷移：`MemFlagsData`、`BlockArg`、`finalize(target_config)`、`declare_var(ty)`
  自行配置索引（新增 vmap 對應 IR 變數）、`StackSlotData` align_shift、`*_imm_s`。
- [x] `cargo test` 40 全綠、clippy 0 警告、`ir-check` Init 0 失敗。

### v0.7 — 工程化與發佈 ✅（2026-12-08 完成）

- [x] 生成的函式簽名標註 `uext`（小於 32 位元的整數參數與回傳值，Apple ABI）。
- [x] GitHub Actions：Linux + macOS 矩陣（clippy + lake build + cargo test）、tag 觸發的 release binary。
- [x] `cargo clippy` 全清（lib 與 tests 0 警告）。
- [x] `Cargo.toml` 版本號對齊里程碑（0.7.0）。
- [x] README 補英文 CLI 用法。

驗收：`cargo test` 40 全綠、clippy 0 警告；push 後 CI 矩陣應全綠；打 tag 有 binary artifact。

### v0.6 — 覆蓋率擴充 ✅（2026-12-08 完成）

- [x] `Float32` 外部函式 70+（算術、比較、轉換、scaleB、三角/超越、toBits/ofBits、fma、nan/inf）；
  `box_f32`/`unbox_f32` 執行期輔助；Int 執行期表示（4.36 小整數 = box 的 32 位元二補數）。
- [x] 差分案例 220 → 469（Float32 164 個，含三角函式的位元級比對；Nat/UInt/String 邊界）。
- [x] `coverage` 盤點：其餘缺口是 tactic 證明（`Lean.mkAtom`，41 個 `._auto_N`）與 macro 展開器
  （`Lean.Syntax.*` 等）——非執行期目標，不處理。
- [ ] `String.Slice` 型別（`trimAscii` 等回傳 Slice 的函式）→ 視需求另立版本。
- [ ] `Struct`/`Union`（4.36 的 Init olean 仍未出現，暫緩）。

驗收：差分測試 469/469 全綠；coverage 的核心缺口僅剩上述非執行期項目。

### v0.5 — Apple arm64 / macOS 執行 ✅（隨 v0.4 完成）

- [x] `cranelift-jit` 0.104 在 Apple Silicon（MAP_JIT）實機運作正常。
- [x] 差分測試 220 案例與 `tests/run.rs` 在 macOS arm64 全綠。
- [ ] 生成的函式簽名標註 `uext`/`sext`（小於 32 位元的整數參數）——目前未標註但實機全綠，
  移到 v0.7 一併處理（防禦性修正）。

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

## 不在本計劃內（暫緩）

- Lean 4.36 之前版本的 olean 支援（已決策放棄；升級 Lean 時重新查證佈局即可）。
- 完整 Lean 型別系統/dependent type 的表示——只解碼執行所需的 IR。
- 多執行緒的 JIT 編譯（Task API 本身在 v1.4 實作）。
- Windows 支援。

## 風險

| 風險 | 影響 | 對策 |
|---|---|---|
| Lean 新版又改 IR 格式或執行期語意 | 升級成本（如 v0.4） | 以 `ir-check` 全函式庫掃描快速定位；版本差異記錄在 README |
| Lean 新版的 samples 編譯失敗（API 變更） | 測試無法重建 | samples 盡量用穩定 API；golden 可重新產生 |
| FFI 膠水層的所有權語意與 lean.h 不同 | 重複釋放/洩漏，症狀是隨機閃退（如 v1.2） | vtable 註明所有權；v1.3 的回呼迴歸測試與 RC 除錯模式 |
| Apple arm64 只有單機可測 | 無法穩定驗證 | 以差分測試（golden 檔不需 Lean）做迴歸防護 |