//! IR → Cranelift 降階，以及 JIT 編譯。
//!
//! 每個 IR 宣告對應一個 Cranelift 函式：
//! - 變數用 Cranelift 的 `Variable`（SSA 由前端建構）。
//! - `jdecl` 的 join point 是帶區塊參數的基本區塊；`jmp` 是跳轉。
//! - `case` 讀取標籤（裝箱純量直接取值，物件讀取標頭的 tag）後做條件分支。
//! - 指向自身的尾呼叫（`let r := f xs; ret r`）改成跳回函式開頭，不增加棧深度。
//! - 無參數的宣告是常數：第一次存取時計算並快取（之後標記為持久物件）。
//! - 外部函式以 `ext:<名稱>` 符號連結到 `ext.rs` 的 Rust 實作；執行期輔助函式以 `rt:<名稱>` 連結。

use crate::ext;
use num_traits::ToPrimitive;
use crate::ir::{decode_decl, Alt, Arg, Decl, DeclKind, Expr, FnBody, IrType, LitVal, Param, VarId};
use crate::name::Name;
use crate::olean::Olean;
use crate::rt;
use cranelift_codegen::ir::{ BlockArg,
    condcodes::{FloatCC, IntCC}, types, AbiParam, Block, FuncRef, InstBuilder, MemFlagsData, Signature,
    StackSlotData, StackSlotKind, Type, Value,
};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_codegen::Context;
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Variable};
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{FuncId, Linkage, Module};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;

// ───────────────────── 程式表 ─────────────────────

/// 從 olean 載入的所有 IR 宣告。
///
/// 載入時只建立「名稱 → (檔案, 位址)」的索引；函式本體在第一次 `get` 時才解碼
///（一個程式通常只用到所載入宣告中的極少數，例如 bench 的 38,597 條中只編譯 46 個）。
#[derive(Default)]
pub struct Program {
    /// 宣告索引。暖啟動（v1.24）時先不建立：模組索引快取的內容放在 `pending`，第一次查詢宣告時才建立
    ///（41 萬個名稱的雜湊表約 0.4 s；可達性與機器碼快取都命中時根本用不到）。
    ix: std::sync::OnceLock<Index>,
    pending: std::sync::Mutex<Option<crate::progcache::Mapped>>,
    /// 各模組的 `.olean`（`@[export]` 屬性在這裡，`.ir` 沒有）
    olean_paths: Vec<std::path::PathBuf>,
    /// C 符號 → 帶 `@[export 符號]` 的宣告（第一次需要時才讀取）
    exports: std::sync::OnceLock<HashMap<String, Name>>,
    /// 專案模組（非工具鏈）的 `initialize` 項目：(宣告, 初始化函式)，依載入（import）順序
    project_inits: Vec<(Name, Name)>,
    toolchain_inits: std::sync::OnceLock<HashMap<Name, Name>>,
    /// 宣告索引建立前：模組索引快取中全部模組的初始化項目（v1.46）
    head_inits: std::sync::OnceLock<HashMap<Name, Name>>,
    /// 各模組（IR 檔路徑）的 trace：自己與 import 的模組的檔案身分（v1.46，機器碼快取以模組為單位沿用）
    traces: HashMap<std::path::PathBuf, u64>,
    /// 索引建立前個別查到的宣告（見 [`Program::try_get`]；程式活到行程結束，數量很少）
    early: std::sync::Mutex<HashMap<Name, &'static Decl>>,
    /// 索引建立前做過的線性搜尋次數
    early_lookups: std::sync::atomic::AtomicUsize,
    /// 可達性走訪用的宣告摘要（見 [`Program::infos`]），兩趟走訪之間共用，走訪完清掉
    info_memo: std::sync::Mutex<HashMap<Name, std::sync::Arc<DeclInfo>>>,
    /// 宣告的參數數目（見 [`Program::arity`]；只為了這個不保留解碼後的整個宣告）
    arity_memo: std::sync::Mutex<HashMap<Name, usize>>,
    /// 宣告是否夠小、可以內嵌到呼叫端（見 [`Program::inlinable`]，v1.38）
    inline_memo: std::sync::Mutex<HashMap<Name, bool>>,
}

/// 可達性走訪需要的宣告資訊（v1.30）：冷啟動時走訪約 20 萬個宣告，若把解碼後的 IR 都留在
/// 宣告快取裡要 1.4 GB 以上，真正編譯的只有其中一部分；摘要只留簽名與呼叫的函式。
#[derive(Debug, Clone)]
pub struct DeclInfo {
    pub params: Vec<Param>,
    pub result: IrType,
    pub is_extern: bool,
    /// 本體是 `⊥`（`initialize x : T ← act` 的 x）
    pub unreachable: bool,
    pub callees: Vec<Name>,
}

impl DeclInfo {
    fn of(d: &Decl) -> DeclInfo {
        let mut callees_v = Vec::new();
        let (is_extern, unreachable) = match &d.kind {
            DeclKind::Extern => (true, false),
            DeclKind::Fn(body) => {
                callees(body, &mut callees_v);
                (false, matches!(body, FnBody::Unreachable))
            }
        };
        DeclInfo { params: d.params.clone(), result: d.result.clone(), is_extern, unreachable, callees: callees_v }
    }
}

/// 索引建立前，最多在快取的模組清單中直接查這麼多次宣告；再多就建立索引。
/// v1.25 起每次查詢是雜湊表上的二分搜尋（微秒級），建立索引則要約 0.5 秒與數百 MB：
/// v1.26 的驅動程式（lean 相容的命令列）有 262 個函式、查詢數百次，原本的 64 次不夠。
const EARLY_LOOKUPS: usize = 1 << 16;

/// 快取的模組清單中一個宣告的位置：(IR 檔, 位址, 改用原生實作, extern, `@[extern]` 符號)。
type EarlyHit = crate::progcache::Hit;

/// 宣告索引（見 [`Program`]）。
#[derive(Default)]
struct Index {
    /// 已開啟的模組檔案（索引指向這裡）；暖啟動時延遲開啟，只在真正解碼本體或查詢屬性時才讀檔。
    files: Vec<FileSlot>,
    decls: HashMap<Name, Entry>,
    /// 已載入的 olean（正規化路徑），避免重複載入
    loaded: HashSet<std::path::PathBuf>,
    /// 索引的檔案（與 `files` 對應）是否屬於 Lean 工具鏈中編進 libleanshared 的模組（Init/Std/Lean）
    toolchain_files: Vec<bool>,
    /// extern 宣告的 `@[extern "sym"]` 符號（暖啟動從快取填入，避免開檔解碼屬性）
    extern_syms: HashMap<Name, String>,
    /// 宣告 → 初始化函式（專案模組在載入時填入；工具鏈的在需要時才從 .olean 讀取）
    init_fns: HashMap<Name, Name>,
    /// 在不同模組重複定義的名稱（例如兩個執行檔的 `main` 模組各自的私有特化）；
    /// 真正的程式不會同時載入它們，全函式庫檢查時分開報告。
    duplicates: HashSet<Name>,
    /// 模組索引快取中的 `@[export]` 對應（沒有時第一次需要才讀檔）
    cached_exports: Option<HashMap<String, Name>>,
}

/// 這個模組的 `initialize` 項目是否由 ruolean 在啟動時執行（專案模組；JIT 工具鏈時也包括 Init/Std/Lean）。
fn runs_inits(src: &Path) -> bool {
    crate::leanmode::jit_toolchain() || !is_toolchain_path(src)
}

/// 模組索引快取過時、但只有少數模組改了且它們的 import 沒變時：只重新掃描這些模組，
/// 沒改的模組的快取內容原樣沿用（v1.46）。條件不符時回傳 `None`，由呼叫端完整重建。
fn refresh_progcache(key: u64, root: &Path, search: &[std::path::PathBuf]) -> Option<crate::progcache::Mapped> {
    let stale = crate::progcache::load_stale(key)?;
    let n = stale.heads.len();
    if stale.heads.last()?.path != root {
        return None;
    }
    let bad: Vec<usize> = (0..n).filter(|&i| !stale.valid(i)).collect();
    if bad.is_empty() || bad.len() * 4 > n {
        return None;
    }
    let mut patch: Vec<Option<crate::progcache::FileScan>> = (0..n).map(|_| None).collect();
    for &i in &bad {
        let h = &stale.heads[i];
        let src = ir_source(&h.path);
        let olean = Olean::open(&src).ok()?;
        let (imports, _) = crate::module::imports_and_ir_entries(&olean).ok()?;
        // import 的模組要與快取記錄的相同（同一組檔案），模組清單與順序才不變
        let mut now: Vec<std::path::PathBuf> = Vec::with_capacity(imports.len());
        for imp in &imports {
            let rel = module_rel_path(imp);
            now.push(search.iter().map(|r| r.join(&rel)).find(|c| c.exists())?);
        }
        let mut before: Vec<&Path> = h.imports.iter().map(|&j| stale.heads[j as usize].path.as_path()).collect();
        let mut now_ref: Vec<&Path> = now.iter().map(|p| p.as_path()).collect();
        before.sort();
        before.dedup();
        now_ref.sort();
        now_ref.dedup();
        if before != now_ref {
            return None;
        }
        let scan = scan_module(&olean, &src, true).ok()?;
        let has_ir = scan.is_some();
        let (decls, inits, exports) = match scan {
            Some(s) => (s.decls, s.inits, s.exports),
            None => (Vec::new(), Vec::new(), Vec::new()),
        };
        patch[i] = Some(crate::progcache::FileScan {
            path: h.path.clone(),
            src: src.clone(),
            lean_version: olean.header.lean_version.clone(),
            has_ir,
            decls,
            inits,
            exports,
            fingerprints: crate::progcache::make_fingerprints(&h.path, &src),
            imports: h.imports.clone(),
        });
    }
    crate::progcache::store_patched(key, &stale, &patch)
}

/// 每個程式都會載入 Init.Prelude：以它的版本決定版本相依的行為（例如 Expr 的雜湊公式）。
fn note_version(src: &Path, lean_version: &str) {
    if src.ends_with("Init/Prelude.ir") || src.ends_with("Init.Prelude.olean") {
        crate::expr::note_lean_version(lean_version);
    }
}

impl Index {
    /// 把 `scan_module` 的結果加入索引（依載入順序，在單一執行緒）；回傳宣告數。
    fn merge(&mut self, slot: FileSlot, src: &Path, scan: Scan) -> usize {
        let file = self.files.len();
        self.toolchain_files.push(is_toolchain_path(src));
        let n = scan.decls.len();
        for (name, addr, native, extern_, sym) in scan.decls {
            if self.decls.get(&name).is_some_and(|e| e.file != file) {
                self.duplicates.insert(name.clone());
            }
            if let Some(s) = sym {
                self.extern_syms.insert(name.clone(), s);
            }
            self.decls.insert(name, Entry { file, addr, native, external: extern_, decl: std::sync::OnceLock::new() });
        }
        for (d, f) in scan.inits {
            self.init_fns.insert(d, f);
        }
        self.files.push(slot);
        n
    }

    /// 把快取或掃描好的模組清單加入索引（`opened` 是冷啟動已開啟的檔案，避免重開）。
    /// 路徑清單、專案的初始化項目與 Lean 版本由 [`Program::note_scans`] 另外記錄。
    fn merge_owned(
        &mut self,
        files: Vec<crate::progcache::FileScan>,
        opened: &mut HashMap<std::path::PathBuf, Olean>,
    ) {
        let mut exports: Vec<(Name, String)> = Vec::new();
        for f in files {
            let crate::progcache::FileScan { path, src, has_ir, decls, inits, exports: ex, .. } = f;
            self.loaded.insert(path.canonicalize().unwrap_or(path));
            let slot = match opened.remove(&src) {
                Some(o) => FileSlot::ready(src.clone(), o),
                None => FileSlot::lazy(src.clone()),
            };
            exports.extend(ex);
            if has_ir {
                self.merge(slot, &src, Scan { decls, inits, exports: Vec::new() });
            }
        }
        if self.cached_exports.is_none() {
            let map = exports.into_iter().filter(|(d, _)| self.decls.contains_key(d)).map(|(d, s)| (s, d)).collect();
            self.cached_exports = Some(map);
        }
    }
}

/// 一個模組檔案：暖啟動時只記路徑，第一次需要內容才開啟。
struct FileSlot {
    src: std::path::PathBuf,
    olean: std::sync::OnceLock<Result<Olean, String>>,
}

impl FileSlot {
    fn lazy(src: std::path::PathBuf) -> FileSlot {
        FileSlot { src, olean: std::sync::OnceLock::new() }
    }

    fn ready(src: std::path::PathBuf, olean: Olean) -> FileSlot {
        let slot = FileSlot::lazy(src);
        let _ = slot.olean.set(Ok(olean));
        slot
    }

    fn get(&self) -> Result<&Olean, String> {
        self.olean
            .get_or_init(|| Olean::open(&self.src).map_err(|e| format!("{}: {e}", self.src.display())))
            .as_ref()
            .map_err(|e| e.clone())
    }
}

struct Entry {
    file: usize,
    addr: u64,
    /// 已有內建原生實作：即使 `.ir` 有本體也當作 extern（原生版本經過差分測試，
    /// 且本體常用到更底層、尚未實作的執行期原語）
    native: bool,
    /// 宣告是 extern（沒有本體）；用來避免為了查 `@[extern]` 而開啟檔案
    external: bool,
    /// 解碼後的宣告（用到時才配置：41 萬個項目中多數從不解碼，內嵌的話每項多 260 位元組）
    decl: std::sync::OnceLock<Box<Result<Decl, String>>>,
}

/// 一個模組檔案的宣告與 `initialize` 項目（`scan_module` 只讀檔案，可以平行執行）。
struct Scan {
    /// (名稱, 物件位址, 是否改用內建原生實作, 是否為 extern, `@[extern]` 符號名)
    decls: Vec<(Name, u64, bool, bool, Option<String>)>,
    inits: Vec<(Name, Name)>,
    exports: Vec<(Name, String)>,
}

fn scan_module(olean: &Olean, src: &Path, want_exports: bool) -> Result<Option<Scan>, String> {
    let err = |e: crate::olean::OleanError| format!("{}: {e}", src.display());
    let (_, entries) = crate::module::imports_and_ir_entries(olean).map_err(err)?;
    let Some(entries) = entries else {
        return Ok(None);
    };
    let addrs = olean.array(entries).map_err(err)?;
    let from_ir = src.extension().is_some_and(|x| x == "ir");
    let mut decls = Vec::with_capacity(addrs.len());
    for &a in &addrs {
        let (name, is_extern) = crate::ir::decl_name(olean, a).map_err(err)?;
        // `.olean` 的 extern 多半只是 `.ir` 本體的簽名；有原生實作時一律優先
        let native = !is_extern && from_ir && ext::lookup(&name.to_string()).is_some();
        let sym = if is_extern { crate::ir::extern_symbol(olean, a).ok().flatten() } else { None };
        decls.push((name, a, native, is_extern, sym));
    }
    // `initialize` 項目（非模組系統的專案 olean 直接帶有；工具鏈的在 .olean，需要時才讀）
    // （模組系統的檔案：項目可能在 .olean、.olean.private 或 .ir，視可見性而定）
    let mut inits = crate::module::init_entries(olean).unwrap_or_default();
    // `builtin_initialize` 的項目只在 `.olean`（不在 `.ir`）。工具鏈中不在 libleanshared 的模組
    // （Lake）由 ruolean 自己執行，所以要讀它們的 `.olean.private`（含前面的 `.olean` 部分）
    // （`RUOLEAN_JIT_TOOLCHAIN=1` 時 Init/Std/Lean 也一樣）。公開的 `.olean` 就有全部項目。
    let jit_tc = crate::leanmode::jit_toolchain();
    let in_lib = (jit_tc || !is_toolchain_path(src)) && src.parent().is_some_and(is_toolchain_dir);
    if from_ir && inits.is_empty() && in_lib {
        if let Ok(o) = Olean::open(src.with_extension("olean")) {
            inits = crate::module::init_entries(&o).unwrap_or_default();
        }
    } else if from_ir && inits.is_empty() && is_toolchain_path(src) {
        // 編進 libleanshared 的工具鏈模組：項目不由 ruolean 執行，但可達性要知道 `initialize` 的值由哪個函式產生。
        // v1.46 起掃描時就讀出來存進模組索引快取（原本第一次需要時開啟全部約 2,000 個工具鏈 `.olean`，約 0.8 s）
        let p = src.with_extension("olean");
        for part in [p.clone(), p.with_extension("olean.private")] {
            if let Ok(o) = Olean::open(&part) {
                inits.extend(crate::module::init_entries(&o).unwrap_or_default());
            }
        }
    }
    // `@[export]` 屬性只在 `.olean`（`.ir` 沒有），所以從 `.ir` 掃描時另外開同名的 `.olean`；
    // 平行執行，暖啟動直接從快取取得。
    let exports = if !want_exports {
        Vec::new()
    } else {
        crate::module::module_export_entries(&src.with_extension("olean"))
    };
    Ok(Some(Scan { decls, inits, exports }))
}

impl Program {
    pub fn new() -> Program {
        Program::default()
    }

    /// 載入一個模組的 IR 宣告，回傳宣告數。
    /// Lean 4.36 的模組系統把完整 IR 放在同名的 `.ir` 檔（`.olean` 只有其中一部分、多半是
    /// 無本體的簽名），`.ir` 存在時只讀它。
    pub fn add_olean(&mut self, path: &Path) -> Result<usize, String> {
        let key = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        if !self.ix_mut().loaded.insert(key) {
            return Ok(0);
        }
        let src = ir_source(path);
        let olean = Olean::open(&src).map_err(|e| format!("{}: {e}", src.display()))?;
        self.olean_paths.push(path.to_path_buf());
        self.index(olean, &src)
    }

    /// `@[extern "sym"]` 的另一端：帶 `@[export sym]` 的 Lean 宣告（Lean 用這種方式打破模組循環，
    /// 例如 `Lean.Meta.whnf` ↔ `Lean.Meta.whnfImp`）。第一次呼叫時讀取所有模組的 export 屬性。
    pub fn export_target(&self, sym: &str) -> Option<&Name> {
        let map = self.exports.get_or_init(|| {
            if let Some(m) = &self.ix().cached_exports {
                return m.clone();
            }
            let mut m = HashMap::new();
            for p in &self.olean_paths {
                for (decl, sym) in crate::module::module_export_entries(p) {
                    if self.ix().decls.contains_key(&decl) {
                        m.insert(sym, decl);
                    }
                }
            }
            m
        });
        map.get(sym)
    }

    /// 宣告的 `@[export sym]` 符號名（Lean 編譯成 C 時用它取代 `l_…`）。
    pub fn export_name(&self, n: &Name) -> Option<String> {
        static REV: std::sync::OnceLock<HashMap<Name, String>> = std::sync::OnceLock::new();
        let _ = self.export_target("");
        let rev = REV.get_or_init(|| {
            self.exports.get().map(|m| m.iter().map(|(s, d)| (d.clone(), s.clone())).collect()).unwrap_or_default()
        });
        rev.get(n).cloned()
    }

    /// 宣告索引（暖啟動時第一次用到才從 `pending` 建立）。
    fn ix(&self) -> &Index {
        self.ix.get_or_init(|| {
            let t = std::time::Instant::now();
            let mut ix = Index::default();
            if let Some(mapped) = self.pending.lock().unwrap().take() {
                let files = mapped.into_scans();
                if std::env::var_os("RUOLEAN_DEBUG_INDEX").is_some() {
                    eprintln!("[ruolean] 建立宣告索引：{}", std::backtrace::Backtrace::force_capture());
                }
                ix.merge_owned(files, &mut HashMap::new());
                if std::env::var_os("RUOLEAN_TIMING").is_some() {
                    eprintln!("[timing]   建立宣告索引（延遲） {:?}{}", t.elapsed(), footprint_note());
                }
            }
            ix
        })
    }

    fn ix_mut(&mut self) -> &mut Index {
        self.ix();
        self.ix.get_mut().expect("剛建立")
    }

    /// 記錄一個模組中啟動時就需要的部分（路徑、專案的初始化項目、Lean 版本），不建立宣告索引。
    fn note_module(&mut self, path: &Path, src: &Path, lean_version: &str, has_ir: bool, inits: &[(Name, Name)]) {
        self.olean_paths.push(path.to_path_buf());
        note_version(src, lean_version);
        if has_ir && runs_inits(src) {
            self.project_inits.extend(inits.iter().cloned());
        }
    }

    /// 把一個已開啟的模組檔案加入索引。
    fn index(&mut self, olean: Olean, src: &Path) -> Result<usize, String> {
        let scan = scan_module(&olean, src, false)?;
        note_version(src, &olean.header.lean_version);
        let Some(scan) = scan else { return Ok(0) };
        if runs_inits(src) {
            self.project_inits.extend(scan.inits.iter().cloned());
        }
        Ok(self.ix_mut().merge(FileSlot::ready(src.to_path_buf(), olean), src, scan))
    }

    /// 載入一個 olean 及其所有（遞迴的）`import`，在 `search` 的各個根目錄中找
    /// `A/B/C.olean`。依賴先於被依賴者載入。回傳載入的模組數。
    pub fn add_olean_with_deps(&mut self, path: &Path, search: &[std::path::PathBuf]) -> Result<usize, String> {
        let mut tph = std::time::Instant::now();
        let tag = if crate::leanmode::jit_toolchain() { "jit" } else { "rt" };
        let cache_key = crate::progcache::key(path, search, tag);
        // 暖啟動：模組清單直接從快取取得，不開啟任何檔案；宣告索引第一次查詢時才建立（v1.24）
        if self.olean_paths.is_empty() && self.ix.get().is_none() {
            if let Some(mapped) = crate::progcache::load(cache_key) {
                let n = mapped.heads.len();
                for h in &mapped.heads {
                    self.note_module(&h.path, &h.src, &h.lean_version, h.has_ir, &h.inits);
                }
                self.traces = mapped.traces_by_src();
                *self.pending.lock().unwrap() = Some(mapped);
                phase("開啟模組與 import", &mut tph);
                phase("索引宣告（快取）", &mut tph);
                return Ok(n);
            }
            // v1.46：只有少數模組改了、import 關係沒變：只重新掃描改了的模組，其餘沿用（不開啟其他檔案）
            if let Some(mapped) = refresh_progcache(cache_key, path, search) {
                let n = mapped.heads.len();
                for h in &mapped.heads {
                    self.note_module(&h.path, &h.src, &h.lean_version, h.has_ir, &h.inits);
                }
                self.traces = mapped.traces_by_src();
                *self.pending.lock().unwrap() = Some(mapped);
                phase("開啟模組與 import", &mut tph);
                phase("索引宣告（只更新改了的模組）", &mut tph);
                return Ok(n);
            }
        }
        // 後序 DFS：先收集順序，再依序加入索引（已開啟的檔案直接沿用）
        let mut order: Vec<(std::path::PathBuf, std::path::PathBuf)> = Vec::new();
        let mut opened: HashMap<std::path::PathBuf, Olean> = HashMap::new();
        let mut seen: HashSet<std::path::PathBuf> = HashSet::new();
        let mut stack: Vec<(std::path::PathBuf, bool)> = vec![(path.to_path_buf(), false)];
        // 各模組直接 import 的模組（正規化路徑）
        let mut import_keys: HashMap<std::path::PathBuf, Vec<std::path::PathBuf>> = HashMap::new();
        while let Some((p, expanded)) = stack.pop() {
            let key = p.canonicalize().unwrap_or_else(|_| p.clone());
            if expanded {
                order.push((key, p));
                continue;
            }
            if !seen.insert(key.clone()) || self.ix_mut().loaded.contains(&key) {
                continue;
            }
            stack.push((p.clone(), true));
            let src = ir_source(&p);
            let olean = Olean::open(&src).map_err(|e| format!("{}: {e}", src.display()))?;
            let (imports, _) =
                crate::module::imports_and_ir_entries(&olean).map_err(|e| format!("{}: {e}", src.display()))?;
            opened.insert(key.clone(), olean);
            let mut deps = Vec::with_capacity(imports.len());
            for imp in imports.iter().rev() {
                let rel = module_rel_path(imp);
                let found = search.iter().map(|r| r.join(&rel)).find(|c| c.exists());
                match found {
                    Some(c) => {
                        deps.push(c.canonicalize().unwrap_or_else(|_| c.clone()));
                        stack.push((c, false))
                    }
                    None => return Err(format!("{}: 找不到依賴模組 {imp}（搜尋路徑：{search:?}）", p.display())),
                }
            }
            import_keys.insert(key, deps);
        }
        phase("開啟模組與 import", &mut tph);
        let loaded = &mut self.ix_mut().loaded;
        let order: Vec<_> = order.into_iter().filter(|(key, _)| loaded.insert(key.clone())).collect();
        let files: Vec<(Olean, std::path::PathBuf)> =
            order.iter().map(|(key, p)| (opened.remove(key).expect("已開啟"), ir_source(p))).collect();
        let pos: HashMap<&std::path::PathBuf, u32> = order.iter().enumerate().map(|(i, (k, _))| (k, i as u32)).collect();
        let imports_of: Vec<Vec<u32>> = order
            .iter()
            .map(|(k, _)| import_keys.get(k).map(|d| d.iter().filter_map(|x| pos.get(x).copied()).collect()).unwrap_or_default())
            .collect();
        // v1.46：快取過時（有模組改了）時，沒改的模組沿用快取的掃描結果，只重新掃描改了的
        let stale = if self.olean_paths.is_empty() { crate::progcache::load_stale(cache_key) } else { None };
        let mut reuse: Vec<Option<crate::progcache::FileScan>> = match &stale {
            Some(m) => {
                let by_path: HashMap<&std::path::Path, usize> =
                    m.heads.iter().enumerate().map(|(i, h)| (h.path.as_path(), i)).collect();
                order.iter().map(|(_, p)| by_path.get(p.as_path()).filter(|&&i| m.valid(i)).and_then(|&i| m.scan_of(i))).collect()
            }
            None => (0..order.len()).map(|_| None).collect(),
        };
        drop(stale);
        let reused = reuse.iter().filter(|r| r.is_some()).count();
        // 各檔案的掃描互相獨立：平行執行，再依載入順序合併
        let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
        let next = std::sync::atomic::AtomicUsize::new(0);
        let reuse_flags: Vec<bool> = reuse.iter().map(|r| r.is_some()).collect();
        let mut scans: Vec<(usize, Result<Option<Scan>, String>)> = std::thread::scope(|sc| {
            let hs: Vec<_> = (0..threads)
                .map(|_| {
                    let (files, next, reuse_ref) = (&files, &next, &reuse_flags);
                    sc.spawn(move || {
                        let mut out = Vec::new();
                        loop {
                            let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            let Some((o, src)) = files.get(i) else { break };
                            if reuse_ref[i] {
                                continue;
                            }
                            out.push((i, scan_module(o, src, true)));
                        }
                        out
                    })
                })
                .collect();
            hs.into_iter().flat_map(|h| h.join().expect("掃描執行緒")).collect()
        });
        scans.sort_unstable_by_key(|(i, _)| *i);
        let mut scans = scans.into_iter().peekable();
        let mut file_scans = Vec::with_capacity(order.len());
        let mut ready: HashMap<std::path::PathBuf, Olean> = HashMap::new();
        for (i, ((_, p), (olean, src))) in order.into_iter().zip(files).enumerate() {
            if let Some(mut f) = reuse[i].take() {
                f.imports = imports_of[i].clone();
                if f.has_ir {
                    ready.insert(src.clone(), olean);
                }
                file_scans.push(f);
                continue;
            }
            let scan = match scans.next() {
                Some((j, scan)) if j == i => scan,
                _ => return Err(format!("{}: 掃描結果遺失", src.display())),
            };
            let scan = scan?;
            let lean_version = olean.header.lean_version.clone();
            let fingerprints = crate::progcache::make_fingerprints(&p, &src);
            let has_ir = scan.is_some();
            let (decls, inits, exports) = match scan {
                Some(s) => (s.decls, s.inits, s.exports),
                None => (Vec::new(), Vec::new(), Vec::new()),
            };
            if has_ir {
                ready.insert(src.clone(), olean);
            }
            file_scans.push(crate::progcache::FileScan {
                path: p,
                src,
                lean_version,
                has_ir,
                decls,
                inits,
                exports,
                fingerprints,
                imports: imports_of[i].clone(),
            });
        }
        // 寫入快取（下次只核對 fingerprint），再把宣告加入索引
        crate::progcache::store(cache_key, &file_scans);
        let count = file_scans.len();
        if std::env::var_os("RUOLEAN_TIMING").is_some() {
            eprintln!("[progcache] 沿用 {reused} 個模組的掃描結果，重新掃描 {} 個", count - reused);
        }
        // 剛寫好的快取直接以 mmap 使用（與暖啟動相同：宣告索引第一次查詢時才建立，不必現在合併 41 萬個名稱）
        if self.olean_paths.is_empty() && self.ix.get().is_some_and(|ix| ix.files.is_empty()) {
            if let Some(mapped) = crate::progcache::load(cache_key) {
                if mapped.heads.len() == count {
                    self.ix = std::sync::OnceLock::new();
                    for h in &mapped.heads {
                        self.note_module(&h.path, &h.src, &h.lean_version, h.has_ir, &h.inits);
                    }
                    self.traces = mapped.traces_by_src();
                *self.pending.lock().unwrap() = Some(mapped);
                    phase("索引宣告", &mut tph);
                    return Ok(count);
                }
            }
        }
        for f in &file_scans {
            self.note_module(&f.path, &f.src, &f.lean_version, f.has_ir, &f.inits);
        }
        self.ix_mut().merge_owned(file_scans, &mut ready);
        phase("索引宣告", &mut tph);
        Ok(count)
    }

    /// 遞迴載入目錄下所有 olean。
    pub fn add_dir(&mut self, dir: &Path) -> Result<usize, String> {
        let mut files = Vec::new();
        collect_oleans(dir, &mut files).map_err(|e| format!("{}: {e}", dir.display()))?;
        files.sort();
        let mut total = 0;
        for f in &files {
            total += self.add_olean(f)?;
        }
        Ok(total)
    }

    /// 宣告是否來自工具鏈中編進 libleanshared 的模組（Init/Std/Lean）。
    pub fn is_toolchain(&self, n: &Name) -> bool {
        let ix = self.ix();
        ix.decls.get(n).is_some_and(|e| ix.toolchain_files.get(e.file).copied().unwrap_or(false))
    }

    /// 專案模組的 `initialize` 項目（依 import 順序；執行 main 前要全部執行）。
    pub fn project_inits(&self) -> &[(Name, Name)] {
        &self.project_inits
    }

    /// 宣告的初始化函式（`initialize x : T ← act` 的 act）。
    pub fn init_fn(&self, n: &Name) -> Option<&Name> {
        // 索引還沒建立（暖啟動或模組索引快取剛更新）：查快取的模組表頭，不為此建立 41 萬個名稱的索引
        if self.ix.get().is_none() {
            let m = self.head_inits.get_or_init(|| {
                let g = self.pending.lock().unwrap();
                g.as_ref().map(|m| m.heads.iter().flat_map(|h| h.inits.iter().cloned()).collect()).unwrap_or_default()
            });
            if self.ix.get().is_none() && !m.is_empty() {
                return m.get(n);
            }
        }
        if let Some(f) = self.ix().init_fns.get(n) {
            return Some(f);
        }
        if !self.is_toolchain(n) {
            return None;
        }
        let map = self.toolchain_inits.get_or_init(|| {
            let mut m = HashMap::new();
            for p in &self.olean_paths {
                if !is_toolchain_path(p) {
                    continue;
                }
                for part in [p.clone(), p.with_extension("olean.private")] {
                    if !part.exists() {
                        continue;
                    }
                    let Ok(o) = Olean::open(&part) else { continue };
                    for (d, f) in crate::module::init_entries(&o).unwrap_or_default() {
                        m.insert(d, f);
                    }
                }
            }
            m
        });
        map.get(n)
    }

    /// 在多個模組重複定義的名稱。
    pub fn duplicates(&self) -> &HashSet<Name> {
        &self.ix().duplicates
    }

    /// 取得宣告（第一次取用時解碼）。解碼失敗時回傳 None；要錯誤訊息用 [`Program::try_get`]。
    pub fn get(&self, n: &Name) -> Option<&Decl> {
        self.try_get(n).ok().flatten()
    }

    /// 取得宣告；不存在回傳 `Ok(None)`，解碼失敗回傳錯誤。
    pub fn try_get(&self, n: &Name) -> Result<Option<&Decl>, String> {
        if let Some(d) = self.early_get(n) {
            return d;
        }
        let ix = self.ix();
        let Some(e) = ix.decls.get(n) else { return Ok(None) };
        let r = e.decl.get_or_init(|| Box::new((|| {
            let o = ix.files[e.file].get().map_err(|err| format!("解碼 {n} 失敗: {err}"))?;
            let mut d = decode_decl(o, e.addr).map_err(|err| format!("解碼 {n} 失敗: {err}"))?;
            if e.native {
                d.kind = DeclKind::Extern;
            }
            Ok(d)
        })()));
        r.as_ref().as_ref().map(Some).map_err(|e| e.clone())
    }

    /// 宣告的摘要；宣告還沒解碼時暫時解碼、不留在宣告快取（見 [`DeclInfo`]）。
    fn info_uncached(&self, n: &Name) -> Result<Option<DeclInfo>, String> {
        if self.ix.get().is_none() {
            return Ok(self.try_get(n)?.map(DeclInfo::of));
        }
        let ix = self.ix();
        let Some(e) = ix.decls.get(n) else { return Ok(None) };
        if let Some(r) = e.decl.get() {
            return r.as_ref().as_ref().map(|d| Some(DeclInfo::of(d))).map_err(|e| e.clone());
        }
        let o = ix.files[e.file].get().map_err(|err| format!("解碼 {n} 失敗: {err}"))?;
        let mut d = decode_decl(o, e.addr).map_err(|err| format!("解碼 {n} 失敗: {err}"))?;
        if e.native {
            d.kind = DeclKind::Extern;
        }
        Ok(Some(DeclInfo::of(&d)))
    }

    /// 取得宣告來降階：已解碼（或索引還沒建立）時借用快取的版本，否則解碼一份用完即丟的（v1.33）。
    /// 每個函式只降階一次，把解碼後的 IR 留在宣告快取裡只會佔記憶體（冷啟動時數萬個函式、數百 MB）。
    pub fn decl_for_lowering(&self, n: &Name) -> Result<Option<std::borrow::Cow<'_, Decl>>, String> {
        if self.ix.get().is_none() {
            return Ok(self.try_get(n)?.map(std::borrow::Cow::Borrowed));
        }
        let ix = self.ix();
        let Some(e) = ix.decls.get(n) else { return Ok(None) };
        if let Some(r) = e.decl.get() {
            return r.as_ref().as_ref().map(|d| Some(std::borrow::Cow::Borrowed(d))).map_err(|e| e.clone());
        }
        let o = ix.files[e.file].get().map_err(|err| format!("解碼 {n} 失敗: {err}"))?;
        let mut d = decode_decl(o, e.addr).map_err(|err| format!("解碼 {n} 失敗: {err}"))?;
        if e.native {
            d.kind = DeclKind::Extern;
        }
        Ok(Some(std::borrow::Cow::Owned(d)))
    }

    /// 宣告的參數數目（不保留解碼後的宣告）。
    /// 函式本體是否小到可以內嵌到呼叫端（v1.38）：有參數、有 IR 本體、節點數不超過 `inline_max_nodes()`。
    pub fn inlinable(&self, n: &Name) -> bool {
        if let Some(k) = self.inline_memo.lock().unwrap().get(n) {
            return *k;
        }
        let k = match self.decl_for_lowering(n) {
            Ok(Some(d)) => !d.params.is_empty() && matches!(&d.kind, DeclKind::Fn(b) if body_size(b, inline_max_nodes()) <= inline_max_nodes()),
            _ => false,
        };
        self.inline_memo.lock().unwrap().insert(n.clone(), k);
        k
    }

    pub fn arity(&self, n: &Name) -> Option<usize> {
        if let Some(k) = self.arity_memo.lock().unwrap().get(n) {
            return Some(*k);
        }
        let k = self.decl_for_lowering(n).ok().flatten()?.params.len();
        self.arity_memo.lock().unwrap().insert(n.clone(), k);
        Some(k)
    }

    /// 一批宣告的摘要（平行解碼，結果記在 `info_memo`）。`None` 表示沒有這個宣告。
    pub fn infos(&self, names: &[Name]) -> Result<Vec<Option<std::sync::Arc<DeclInfo>>>, String> {
        let todo: Vec<&Name> = {
            let memo = self.info_memo.lock().unwrap();
            let mut seen = HashSet::new();
            names.iter().filter(|n| !memo.contains_key(*n) && seen.insert(*n)).collect()
        };
        let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
        let results: Vec<(Name, Result<Option<DeclInfo>, String>)> = if todo.len() < 64 || threads < 2 {
            todo.iter().map(|n| ((*n).clone(), self.info_uncached(n))).collect()
        } else {
            let next = std::sync::atomic::AtomicUsize::new(0);
            std::thread::scope(|sc| {
                let hs: Vec<_> = (0..threads)
                    .map(|_| {
                        sc.spawn(|| {
                            let mut out = Vec::new();
                            loop {
                                let i = next.fetch_add(32, std::sync::atomic::Ordering::Relaxed);
                                let Some(part) = todo.get(i..(i + 32).min(todo.len())) else { break };
                                out.extend(part.iter().map(|n| ((*n).clone(), self.info_uncached(n))));
                            }
                            out
                        })
                    })
                    .collect();
                hs.into_iter().flat_map(|h| h.join().expect("解碼執行緒")).collect()
            })
        };
        let mut memo = self.info_memo.lock().unwrap();
        let mut absent = HashSet::new();
        for (n, r) in results {
            match r? {
                Some(i) => {
                    memo.insert(n, std::sync::Arc::new(i));
                }
                None => {
                    absent.insert(n);
                }
            }
        }
        Ok(names.iter().map(|n| if absent.contains(n) { None } else { memo.get(n).cloned() }).collect())
    }

    /// 清掉可達性走訪的摘要（走訪結束後不再需要）。
    pub fn clear_infos(&self) {
        *self.info_memo.lock().unwrap() = HashMap::new();
    }

    /// 索引還沒建立時（暖啟動），在快取的模組清單中直接找宣告並只解碼它：啟動時只查入口與初始化
    /// 函式的簽名，不值得為此建立 41 萬個名稱的索引。查詢次數超過 [`EARLY_LOOKUPS`] 時回傳 None
    ///（改用索引）。
    fn early_get(&self, n: &Name) -> Option<Result<Option<&Decl>, String>> {
        if self.ix.get().is_some() {
            return None;
        }
        if let Some(d) = self.early.lock().unwrap().get(n) {
            return Some(Ok(Some(*d)));
        }
        let hit = self.early_find(n)?;
        let mut early = self.early.lock().unwrap();
        let Some((src, addr, native, _, _)) = hit else { return Some(Ok(None)) };
        let decoded = Olean::open(&src).map_err(|e| format!("{}: {e}", src.display())).and_then(|o| {
            decode_decl(&o, addr).map_err(|err| format!("解碼 {n} 失敗: {err}"))
        });
        Some(decoded.map(|mut d| {
            if native {
                d.kind = DeclKind::Extern;
            }
            let d: &'static Decl = Box::leak(Box::new(d));
            early.insert(n.clone(), d);
            Some(d)
        }))
    }

    /// 在快取的模組清單中查詢宣告（索引尚未建立、次數未超過 [`EARLY_LOOKUPS`] 時）。
    /// 外層 None：改用索引；內層 None：沒有這個宣告。
    fn early_find(&self, n: &Name) -> Option<Option<EarlyHit>> {
        let pending = self.pending.lock().unwrap();
        let files = pending.as_ref()?;
        if self.early_lookups.fetch_add(1, std::sync::atomic::Ordering::Relaxed) >= EARLY_LOOKUPS {
            return None;
        }
        Some(files.find(n))
    }

    pub fn len(&self) -> usize {
        self.ix().decls.len()
    }

    /// 宣告數（計時訊息用）：索引還沒建立時以模組清單估計（重複定義的名稱會多算），不為此建立索引。
    pub fn len_hint(&self) -> usize {
        if self.ix.get().is_none() {
            if let Some(m) = self.pending.lock().unwrap().as_ref() {
                return m.decl_count();
            }
        }
        self.len()
    }

    /// 宣告所在模組的 trace（見 [`crate::progcache::Mapped::traces`]）；不知道時 `None`。
    pub fn module_trace(&self, n: &Name) -> Option<u64> {
        if self.traces.is_empty() {
            return None;
        }
        let src = match self.ix.get() {
            Some(ix) => ix.decls.get(n).map(|e| ix.files[e.file].src.clone()),
            None => {
                let hit = self.pending.lock().unwrap().as_ref().map(|m| m.find(n));
                match hit {
                    Some(h) => h.map(|h| h.0),
                    // 另一條執行緒剛把模組清單拿去建立索引
                    None => {
                        let ix = self.ix();
                        ix.decls.get(n).map(|e| ix.files[e.file].src.clone())
                    }
                }
            }
        }?;
        self.traces.get(&src).copied()
    }

    /// 入口模組（最後載入的）。
    pub fn root_path(&self) -> Option<&Path> {
        self.olean_paths.last().map(|p| p.as_path())
    }

    /// 載入的模組檔案的身分（路徑、大小、修改時間），機器碼快取的鍵用。
    pub fn fingerprint(&self, h: &mut impl std::hash::Hasher) {
        for p in &self.olean_paths {
            crate::codecache::hash_file(h, p);
            crate::codecache::hash_file(h, &ir_source(p));
        }
    }

    /// 以多執行緒預先解碼這些宣告（結果快取在各自的 `OnceLock`，之後的 `get` 不再解碼）。
    pub fn prefetch(&self, names: &[Name]) {
        let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
        if names.len() < 256 || threads < 2 {
            return;
        }
        let next = std::sync::atomic::AtomicUsize::new(0);
        std::thread::scope(|sc| {
            for _ in 0..threads {
                sc.spawn(|| loop {
                    let i = next.fetch_add(64, std::sync::atomic::Ordering::Relaxed);
                    let Some(part) = names.get(i..(i + 64).min(names.len())) else { break };
                    for n in part {
                        let _ = self.try_get(n);
                    }
                });
            }
        });
    }

    pub fn is_empty(&self) -> bool {
        self.ix().decls.is_empty()
    }

    pub fn names(&self) -> Vec<Name> {
        self.ix().decls.keys().cloned().collect()
    }

    /// extern 宣告的 C 符號名（`@[extern "…"]`）；沒有記錄時回傳宣告名本身。
    pub fn extern_symbol(&self, n: &Name) -> String {
        if self.ix.get().is_none() {
            if let Some(hit) = self.early_find(n) {
                return match hit {
                    Some((src, addr, _, true, sym)) => sym
                        .or_else(|| Olean::open(&src).ok().and_then(|o| crate::ir::extern_symbol(&o, addr).ok().flatten()))
                        .unwrap_or_else(|| n.to_string()),
                    _ => n.to_string(),
                };
            }
        }
        let ix = self.ix();
        let Some(e) = ix.decls.get(n) else { return n.to_string() };
        if !e.external {
            return n.to_string();
        }
        if let Some(s) = ix.extern_syms.get(n) {
            return s.clone();
        }
        ix.files[e.file]
            .get()
            .ok()
            .and_then(|o| crate::ir::extern_symbol(o, e.addr).ok().flatten())
            .unwrap_or_else(|| n.to_string())
    }
}

/// extern 宣告的實作位址：ruolean 的原生實作 → lean.h 的 inline 函式（依 `@[extern "…"]`
/// 的 C 符號名，見 `leanrt`）→ 系統 C 函式庫（libm 等）。
pub fn extern_impl(prog: &Program, n: &Name) -> Option<usize> {
    extern_impl_abi(prog, n).map(|(p, _)| p)
}

/// 同 [`extern_impl`]，另外回傳實作是否為 C ABI（lean.h／C 函式庫／leanrt 的 C 命名函式）：
/// Lean 的 C 介面會去掉 `◾` 與 `void`（世界）參數，呼叫時必須照做；ruolean 的原生實作則照 IR 簽名。
pub fn extern_impl_abi(prog: &Program, n: &Name) -> Option<(usize, bool)> {
    let sym = prog.extern_symbol(n);
    // Lean 執行期模式：libleanshared 匯出的函式優先（與 Lean 完全相同的語意與物件）
    if let Some(p) = crate::leanmode::lookup(&sym) {
        return Some((p, true));
    }
    // Lean 執行期模式：物件由 Lean 的執行期擁有，lean.h 的 inline 函式（C 轉接層）優先於 ruolean 自己的實作
    //（容量、原地更新、多執行緒標記等細節與 Lean 完全相同）
    if crate::leanmode::enabled() && !ext_first(n) {
        if let Some(p) = crate::leanrt::inline_lookup(&sym) {
            return Some((p, true));
        }
    }
    if let Some(p) = ext::lookup(&n.to_string()) {
        if std::env::var_os("RUOLEAN_EXTERN_LOG").is_some() {
            let inl = if crate::leanrt::inline_lookup(&sym).is_some() { " inline" } else { "" };
            eprintln!("[extern] ext {n} ({sym}){inl}");
        }
        return Some((p, false));
    }
    if std::env::var_os("RUOLEAN_EXTERN_LOG").is_some() {
        eprintln!("[extern] rt {n} ({sym})");
    }
    crate::leanrt::lookup(&sym)
        .or_else(|| crate::leanrt::libc_lookup(&sym))
        .map(|p| (p, true))
}

/// 除錯用：`RUOLEAN_EXT_FIRST=all` 或 `=名稱1,名稱2`：Lean 執行期模式下這些 extern 仍優先用 ruolean 自己的實作。
fn ext_first(n: &Name) -> bool {
    static V: std::sync::OnceLock<Option<HashSet<String>>> = std::sync::OnceLock::new();
    match V.get_or_init(|| std::env::var("RUOLEAN_EXT_FIRST").ok().map(|v| v.split(',').map(str::to_string).collect())) {
        None => false,
        Some(set) => set.contains("all") || set.contains(&n.to_string()),
    }
}

/// Lean 執行期模式：工具鏈宣告在 libleanshared 中的原生符號（`l_` ＋ `Name.mangle`）。
/// 超過 16 個參數的 `_boxed` 版本在 C 中改用陣列傳參，不使用。
fn lean_native_symbol(prog: &Program, n: &Name, nparams: usize) -> Option<usize> {
    if !crate::leanmode::enabled() || crate::leanmode::jit_toolchain() || !prog.is_toolchain(n) {
        return None;
    }
    if nparams > 16 {
        return None;
    }
    let sym = prog.export_name(n).unwrap_or_else(|| crate::name::mangle(n, "l_"));
    crate::leanmode::symbol(&sym)
}

/// 原生 Lean 函式的 C 簽名：去掉 `void`（世界）參數，保留 `◾`。
fn native_signature(module: &JITModule, params: &[Param], result: &IrType) -> Result<Signature, String> {
    let ps: Vec<Param> = params.iter().filter(|p| !matches!(p.ty, IrType::Void)).cloned().collect();
    signature(module, &ps, result)
}

/// 原生函式的轉接：IR 簽名進，去掉 `void` 參數後呼叫。
fn define_native_adapter(
    module: &mut JITModule,
    ctx: &mut Context,
    fbctx: &mut FunctionBuilderContext,
    params: &[Param],
    result: &IrType,
    id: FuncId,
    target: FuncId,
) -> Result<(), String> {
    ctx.func.signature = signature(module, params, result)?;
    {
        let mut fb = FunctionBuilder::new(&mut ctx.func, fbctx);
        let entry = fb.create_block();
        fb.append_block_params_for_function_params(entry);
        fb.switch_to_block(entry);
        let vals: Vec<Value> = fb.block_params(entry).to_vec();
        let args: Vec<Value> = params.iter().zip(vals).filter(|(p, _)| !matches!(p.ty, IrType::Void)).map(|(_, v)| v).collect();
        let fr = module.declare_func_in_func(target, fb.func);
        let call = fb.ins().call(fr, &args);
        let r = fb.inst_results(call)[0];
        fb.ins().return_(&[r]);
        fb.seal_all_blocks();
        fb.finalize(module.target_config());
    }
    define_ctx(module, ctx, id, "原生轉接函式")?;
    Ok(())
}

/// 原生常數：讀取 libleanshared 中已初始化的全域變數。
fn define_native_constant(
    module: &mut JITModule,
    ctx: &mut Context,
    fbctx: &mut FunctionBuilderContext,
    result: &IrType,
    id: FuncId,
    name: &Name,
) -> Result<(), String> {
    ctx.func.signature = signature(module, &[], result)?;
    // 全域變數的位址：資料符號 `lnat:名稱` 的重定位（`jb.symbol` 登記了位址）
    let data = module.declare_data(&format!("lnat:{name}"), Linkage::Import, false, false).map_err(|e| e.to_string())?;
    {
        let mut fb = FunctionBuilder::new(&mut ctx.func, fbctx);
        let entry = fb.create_block();
        fb.switch_to_block(entry);
        let a = data_addr(&mut fb, data, 0);
        let v = fb.ins().load(cl(result)?, MemFlagsData::trusted(), a, 0);
        fb.ins().return_(&[v]);
        fb.seal_all_blocks();
        fb.finalize(module.target_config());
    }
    define_ctx(module, ctx, id, "原生常數")?;
    Ok(())
}

/// Lean 的閉包慣例：目標函式的參數超過這個數目時，`lean_apply_*` 以 `f(lean_object** args)` 呼叫
///（`LEAN_CLOSURE_MAX_ARGS`）。
pub const MAX_CLOSURE_ARGS: usize = 16;

/// `ap` 快速路徑（v1.37）處理的參數數上限與閉包已固定參數數的上限。
const AP_FAST_ARGS: usize = 4;
const AP_FAST_FIXED: usize = 3;

/// 影響產生的機器碼的開關（機器碼快取的鍵要包含它們）。
pub fn codegen_switches() -> String {
    format!(
        "ap_fast={} inline={} inline_max={} arr_inline={}",
        ap_fast_enabled(),
        inline_enabled(),
        inline_max_nodes(),
        arr_inline_enabled()
    )
}

/// 內嵌的函式本體最多幾個 IR 節點（v1.38）；`RUOLEAN_INLINE_MAX` 可調整。
fn inline_max_nodes() -> usize {
    static N: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *N.get_or_init(|| std::env::var("RUOLEAN_INLINE_MAX").ok().and_then(|v| v.parse().ok()).unwrap_or(24))
}

/// 是否把小函式內嵌到呼叫端（v1.38）：`RUOLEAN_INLINE=0` 關閉；最佳化等級 `none`（JIT 工具鏈的預設，
/// 冷啟動要編譯 6 萬個函式）也不做，編譯時間優先。
fn inline_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("RUOLEAN_INLINE").as_deref() != Ok("0") && opt_level() != "none")
}

/// 函式本體的 IR 節點數（超過 `limit` 就提早停止）。
fn body_size(b: &FnBody, limit: usize) -> usize {
    let mut n = 0;
    let mut stack = vec![b];
    while let Some(b) = stack.pop() {
        n += 1;
        if n > limit {
            return n;
        }
        match b {
            FnBody::VDecl { b, .. }
            | FnBody::Set { b, .. }
            | FnBody::SetTag { b, .. }
            | FnBody::USet { b, .. }
            | FnBody::SSet { b, .. }
            | FnBody::Inc { b, .. }
            | FnBody::Dec { b, .. }
            | FnBody::Del { b, .. } => stack.push(b),
            FnBody::JDecl { v, b, .. } => {
                stack.push(v);
                stack.push(b);
            }
            FnBody::Case { alts, .. } => {
                for a in alts {
                    stack.push(match a {
                        Alt::Ctor(_, b) | Alt::Default(b) => b,
                    });
                }
            }
            FnBody::Ret(_) | FnBody::Jmp(..) | FnBody::Unreachable => {}
        }
    }
    n
}

/// `RUOLEAN_AP_FAST=0` 關閉 `ap` 的快速路徑（比較用）。
fn ap_fast_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("RUOLEAN_AP_FAST").as_deref() != Ok("0"))
}

/// 「參數陣列」轉接函式：`(args: *const u64) -> u64`，依序讀出 `n` 個參數後呼叫 `target`。
/// 參數超過 16 個的函式做成閉包時存它，libleanshared 與 ruolean 的 apply 才能正確呼叫。
fn define_array_adapter(
    module: &mut JITModule,
    ctx: &mut Context,
    fbctx: &mut FunctionBuilderContext,
    n: usize,
    id: FuncId,
    target: FuncId,
) -> Result<(), String> {
    ctx.func.signature.params.push(AbiParam::new(types::I64));
    ctx.func.signature.returns.push(AbiParam::new(types::I64));
    {
        let mut fb = FunctionBuilder::new(&mut ctx.func, fbctx);
        let entry = fb.create_block();
        fb.append_block_params_for_function_params(entry);
        fb.switch_to_block(entry);
        let base = fb.block_params(entry)[0];
        let args: Vec<Value> =
            (0..n).map(|k| fb.ins().load(types::I64, MemFlagsData::trusted(), base, 8 * k as i32)).collect();
        let fr = module.declare_func_in_func(target, fb.func);
        let call = fb.ins().call(fr, &args);
        let r = fb.inst_results(call)[0];
        fb.ins().return_(&[r]);
        fb.seal_all_blocks();
        fb.finalize(module.target_config());
    }
    define_ctx(module, ctx, id, "參數陣列轉接函式")?;
    Ok(())
}

/// C ABI 的參數（去掉 `◾` 與 `void`）。
fn c_abi_params(params: &[Param]) -> Vec<Param> {
    params.iter().filter(|p| !matches!(p.ty, IrType::Irrelevant | IrType::Void)).cloned().collect()
}

/// C ABI 的簽名：去掉 `◾`/`void` 參數；回傳 `void` 時沒有回傳值。
fn c_signature(module: &JITModule, params: &[Param], result: &IrType) -> Result<Signature, String> {
    let mut sig = signature(module, &c_abi_params(params), &IrType::Object)?;
    sig.returns.clear();
    if !matches!(result, IrType::Void) {
        sig.returns = signature(module, &[], result)?.returns;
    }
    Ok(sig)
}

/// 定義 C ABI extern 的轉接函式：IR 簽名進、去掉 `◾`/`void` 後呼叫 C 實作。
fn define_c_adapter(
    module: &mut JITModule,
    ctx: &mut Context,
    fbctx: &mut FunctionBuilderContext,
    params: &[Param],
    result: &IrType,
    id: FuncId,
    target: FuncId,
) -> Result<(), String> {
    ctx.func.signature = signature(module, params, result)?;
    {
        let mut fb = FunctionBuilder::new(&mut ctx.func, fbctx);
        let entry = fb.create_block();
        fb.append_block_params_for_function_params(entry);
        fb.switch_to_block(entry);
        let vals: Vec<Value> = fb.block_params(entry).to_vec();
        let args: Vec<Value> = params
            .iter()
            .zip(vals)
            .filter(|(p, _)| !matches!(p.ty, IrType::Irrelevant | IrType::Void))
            .map(|(_, v)| v)
            .collect();
        let fr = module.declare_func_in_func(target, fb.func);
        let call = fb.ins().call(fr, &args);
        let r = match fb.inst_results(call).first() {
            Some(v) => *v,
            None => fb.ins().iconst(types::I64, 1), // void → 裝箱的 0
        };
        fb.ins().return_(&[r]);
        fb.seal_all_blocks();
        fb.finalize(module.target_config());
    }
    define_ctx(module, ctx, id, "C 轉接函式")?;
    Ok(())
}

/// 可內聯快速路徑的 Nat 運算。
#[derive(Clone, Copy)]
enum NatOp {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Eq,
    Lt,
    Le,
}

fn nat_fast_op(c: &Name) -> Option<NatOp> {
    Some(match c.to_string().as_str() {
        "Nat.add" => NatOp::Add,
        "Nat.sub" => NatOp::Sub,
        "Nat.mul" => NatOp::Mul,
        "Nat.div" => NatOp::Div,
        "Nat.mod" => NatOp::Mod,
        "Nat.decEq" | "Nat.beq" => NatOp::Eq,
        "Nat.decLt" | "Nat.blt" => NatOp::Lt,
        "Nat.decLe" | "Nat.ble" => NatOp::Le,
        _ => return None,
    })
}

/// 可內聯快速路徑的 Array 運算（v1.26）：物件佈局同 lean.h 的 `lean_array_object`
/// （大小 @8、容量 @16、元素 @24）。原生 Lean 的這些操作是 lean.h 的 inline 函式；ruolean 原本每次都
/// 呼叫 extern，數值程式（leanai 的 milpdemo 有 10 億次 `Array.uset`）因此慢了數倍。
#[derive(Clone, Copy, PartialEq)]
enum ArrOp {
    /// `Array.uget (◾) (a @&) (i : usize) (◾)`
    Uget,
    /// `Array.getInternal (◾) (a @&) (i @& Nat) (◾)`：索引已證明在範圍內
    GetInternal,
    /// `Array.get!Internal (◾) (default @&) (a @&) (i @& Nat)`
    GetBang,
    /// `Array.size (◾) (a @&)`：裝箱的 Nat
    Size,
    /// `Array.usize (◾) (a @&)`
    Usize,
    /// `Array.uset (◾) (a) (i : usize) (v) (◾)`
    Uset,
    /// `Array.set (◾) (a) (i @& Nat) (v) (◾)`：索引已證明在範圍內
    Set,
    /// `Array.set! (◾) (a) (i @& Nat) (v)`
    SetBang,
    /// `Array.push (◾) (a) (v)`
    Push,
}

/// `RUOLEAN_ARRAY_INLINE=0` 關閉陣列內聯（除錯、比較用）。
fn arr_inline_enabled() -> bool {
    static V: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *V.get_or_init(|| std::env::var("RUOLEAN_ARRAY_INLINE").as_deref() != Ok("0"))
}

/// (運算, 結果是否為借用)：`…Borrowed` 版本（4.37）回傳借用的元素，不 inc。
fn arr_fast_op(c: &Name, nargs: usize) -> Option<(ArrOp, bool)> {
    let s = c.to_string();
    let borrowed = s.ends_with("Borrowed");
    let (op, n) = match s.trim_end_matches("Borrowed") {
        "Array.uget" => (ArrOp::Uget, 4),
        "Array.getInternal" => (ArrOp::GetInternal, 4),
        "Array.get!Internal" => (ArrOp::GetBang, 4),
        "Array.size" => (ArrOp::Size, 2),
        "Array.usize" => (ArrOp::Usize, 2),
        "Array.uset" => (ArrOp::Uset, 5),
        "Array.set" => (ArrOp::Set, 5),
        "Array.set!" => (ArrOp::SetBang, 4),
        "Array.push" => (ArrOp::Push, 3),
        _ => return None,
    };
    (n == nargs).then_some((op, borrowed))
}

/// 目錄是否在工具鏈的 lib/lean 之下。
pub fn is_toolchain_dir(d: &Path) -> bool {
    let lib = crate::default_lean_lib();
    match (d.canonicalize(), lib.canonicalize()) {
        (Ok(a), Ok(b)) => a.starts_with(b),
        _ => false,
    }
}

/// 是否為工具鏈 lib/lean 下的 Init、Std 或 Lean 模組（這些編進 libleanshared）。
fn is_toolchain_path(p: &Path) -> bool {
    static LIB: std::sync::OnceLock<Option<std::path::PathBuf>> = std::sync::OnceLock::new();
    let lib = LIB.get_or_init(|| {
        let l = crate::default_lean_lib();
        l.canonicalize().ok()
    });
    let Some(lib) = lib else { return false };
    let p = p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    let Ok(rel) = p.strip_prefix(lib) else { return false };
    let first = rel.components().next().map(|c| c.as_os_str().to_string_lossy().into_owned()).unwrap_or_default();
    ["Init", "Std", "Lean", "Init.ir", "Std.ir", "Lean.ir", "Init.olean", "Std.olean", "Lean.olean"].contains(&first.as_str())
}

/// 模組的 IR 來源檔：同名 `.ir` 存在時用它，否則用 `.olean` 本身。
fn ir_source(path: &Path) -> std::path::PathBuf {
    if path.extension().is_some_and(|x| x == "olean") {
        let ir = path.with_extension("ir");
        if ir.exists() {
            return ir;
        }
    }
    path.to_path_buf()
}

/// 模組名 `A.B.C` → 相對路徑 `A/B/C.olean`。
fn module_rel_path(m: &Name) -> std::path::PathBuf {
    let mut p = std::path::PathBuf::new();
    for c in &m.0 {
        match c {
            crate::name::Component::Str(s) => p.push(&**s),
            crate::name::Component::Num(n) => p.push(n.to_string()),
        }
    }
    p.set_extension("olean");
    p
}

/// 預設的模組搜尋路徑：`LEAN_PATH`（冒號分隔）、`LEAN_LIB`（或 elan 的 LEAN_VERSION 工具鏈），
/// 以及每個給定 olean 檔所在的 `…/build/lib/lean` 根目錄（lake 專案）與該工作區的依賴套件
/// （`.lake/packages/*/.lake/build/lib/lean`）。
pub fn default_search_path(files: &[&Path]) -> Vec<std::path::PathBuf> {
    let mut v: Vec<std::path::PathBuf> = Vec::new();
    if let Ok(lp) = std::env::var("LEAN_PATH") {
        v.extend(lp.split(':').filter(|s| !s.is_empty()).map(std::path::PathBuf::from));
    }
    let lib = crate::default_lean_lib();
    v.push(lib);
    for f in files {
        let f = f.canonicalize().unwrap_or_else(|_| f.to_path_buf());
        if let Some(root) = f.ancestors().find(|a| a.ends_with("build/lib/lean")) {
            if !v.contains(&root.to_path_buf()) {
                v.push(root.to_path_buf());
            }
            // Lake 工作區（`<ws>/.lake/build/lib/lean`）：依賴套件在 `<ws>/.lake/packages/*/.lake/build/lib/lean`
            if let Some(lake) = root.ancestors().nth(3).filter(|d| d.ends_with(".lake")) {
                let mut pkgs: Vec<_> = std::fs::read_dir(lake.join("packages"))
                    .into_iter()
                    .flatten()
                    .flatten()
                    .map(|e| e.path().join(".lake/build/lib/lean"))
                    .filter(|p| p.is_dir())
                    .collect();
                pkgs.sort();
                for p in pkgs {
                    if !v.contains(&p) {
                        v.push(p);
                    }
                }
            }
        }
    }
    v
}

fn collect_oleans(dir: &Path, out: &mut Vec<std::path::PathBuf>) -> std::io::Result<()> {
    for e in std::fs::read_dir(dir)? {
        let p = e?.path();
        if p.is_dir() {
            collect_oleans(&p, out)?;
        } else if p.extension().is_some_and(|x| x == "olean") {
            out.push(p);
        }
    }
    Ok(())
}

// ───────────────────── 型別對應 ─────────────────────

fn cl(t: &IrType) -> Result<Type, String> {
    Ok(match t {
        IrType::Float => types::F64,
        IrType::Float32 => types::F32,
        IrType::UInt8 => types::I8,
        IrType::UInt16 => types::I16,
        IrType::UInt32 => types::I32,
        IrType::UInt64 | IrType::USize => types::I64,
        IrType::Irrelevant | IrType::Object | IrType::TObject | IrType::Tagged | IrType::Void => {
            types::I64
        }
        IrType::Struct { .. } | IrType::Union { .. } => {
            return Err("結構與聯合型別尚不支援".into())
        }
    })
}

fn is_obj(t: &IrType) -> bool {
    matches!(
        t,
        IrType::Irrelevant | IrType::Object | IrType::TObject | IrType::Tagged | IrType::Void
    )
}

/// 指定型別的零值。浮點數不能用整數常數產生（驗證器會拒絕），必須用 fconst。
fn zero_of(fb: &mut FunctionBuilder, t: Type) -> Value {
    match t {
        types::F64 => fb.ins().f64const(0.0),
        types::F32 => fb.ins().f32const(0.0),
        _ => fb.ins().iconst(t, 0),
    }
}

fn signature(module: &JITModule, params: &[Param], result: &IrType) -> Result<Signature, String> {
    signature_cc(module.isa().default_call_conv(), params, result)
}

fn signature_cc(cc: cranelift_codegen::isa::CallConv, params: &[Param], result: &IrType) -> Result<Signature, String> {
    let mut sig = Signature::new(cc);
    // Apple arm64 的 ABI 要求小於 32 位元的整數參數與回傳值做擴充；
    // 我們的純量型別都是無號數，一律用 uext。
    let abi = |t: &IrType| -> Result<AbiParam, String> {
        let a = AbiParam::new(cl(t)?);
        Ok(match a.value_type {
            types::I8 | types::I16 | types::I32 => a.uext(),
            _ => a,
        })
    };
    for p in params {
        sig.params.push(abi(&p.ty)?);
    }
    sig.returns.push(abi(result)?);
    Ok(sig)
}

// ───────────────────── 執行期輔助函式的登錄 ─────────────────────

struct RtHelper {
    name: &'static str,
    ptr: usize,
    params: Vec<Type>,
    ret: Option<Type>,
}

fn rt_helpers() -> Vec<RtHelper> {
    let i = types::I64;
    let h = |name, ptr: usize, params: Vec<Type>, ret| RtHelper { name, ptr, params, ret };
    vec![
        h("alloc_ctor", rt::rt_alloc_ctor as *const () as usize, vec![i, i, i], Some(i)),
        h("inc", rt::rt_inc as *const () as usize, vec![i, i], None),
        h("dec", rt::rt_dec as *const () as usize, vec![i], None),
        h("release", rt::rt_release as *const () as usize, vec![i], None),
        h("del", rt::rt_del as *const () as usize, vec![i, i], None),
        h("reset", rt::rt_reset as *const () as usize, vec![i, i], Some(i)),
        h("reuse", rt::rt_reuse as *const () as usize, vec![i, i, i, i, i], Some(i)),
        h("closure", rt::rt_closure as *const () as usize, vec![i, i, i], Some(i)),
        h("lazy_compile", rt_lazy_compile as *const () as usize, vec![i], Some(i)),
        h("apply", rt::rt_apply as *const () as usize, vec![i, i, i], Some(i)),
        h("mk_string", rt::rt_mk_string as *const () as usize, vec![i, i], Some(i)),
        h("is_shared", rt::rt_is_shared as *const () as usize, vec![i], Some(i)),
        h("box_u64", rt::rt_box_u64 as *const () as usize, vec![i], Some(i)),
        h("unbox_u64", rt::rt_unbox_u64 as *const () as usize, vec![i], Some(i)),
        h("box_f64", rt::rt_box_f64 as *const () as usize, vec![types::F64], Some(i)),
        h("unbox_f64", rt::rt_unbox_f64 as *const () as usize, vec![i], Some(types::F64)),
        h("box_f32", rt::rt_box_f32 as *const () as usize, vec![types::F32], Some(i)),
        h("unbox_f32", rt::rt_unbox_f32 as *const () as usize, vec![i], Some(types::F32)),
        h("mark_persistent", rt::rt_mark_persistent as *const () as usize, vec![i], None),
        h("mk_big", crate::ext::rt_mk_big as *const () as usize, vec![i, i], Some(i)),
        h("pending", rt::rt_pending as *const () as usize, vec![], Some(i)),
        h("init_value", rt::rt_init_value as *const () as usize, vec![i], Some(i)),
        h("take_io_error", rt::rt_take_io_error as *const () as usize, vec![i], Some(i)),
        h("fail", rt::rt_fail as *const () as usize, vec![i, i], None),
        h("free_obj", rt::rt_free_obj as *const () as usize, vec![i], None),
    ]
}

// ───────────────────── 編譯 ─────────────────────

/// 已編譯並 finalize 的程式。
pub struct Compiled {
    module: Mod,
    fns: HashMap<Name, FuncId>,
    /// 外部函式的實作位址（它們不是 JIT 編譯的，只是 import）。
    externs: HashMap<Name, usize>,
    /// 惰性編譯的函式（FuncId → 位址槽）
    lazy: Option<HashMap<FuncId, usize>>,
}

enum Mod {
    Own(Box<JITModule>),
    /// 惰性編譯：模組由編譯執行緒與 `entry` 共用
    Lazy(&'static std::sync::Mutex<SendModule>),
}

impl Compiled {
    /// 取得宣告的可呼叫位址。常數回傳其取值函式（無參數）；外部函式回傳 Rust 實作。
    pub fn entry(&self, name: &Name) -> Option<*const u8> {
        if let Some(p) = self.externs.get(name) {
            return Some(*p as *const u8);
        }
        let id = *self.fns.get(name)?;
        if let Some(&k) = self.lazy.as_ref().and_then(|m| m.get(&id)) {
            return Some(rt_lazy_compile(k as u64) as *const u8);
        }
        Some(match &self.module {
            Mod::Own(m) => m.get_finalized_function(id),
            Mod::Lazy(m) => m.lock().unwrap().0.get_finalized_function(id),
        })
    }

    /// 編譯（或匯入）的宣告數。
    pub fn len(&self) -> usize {
        self.fns.len()
    }

    pub fn is_empty(&self) -> bool {
        self.fns.is_empty()
    }
}

/// 收集一段 IR 中呼叫到的宣告名稱（fap 與 pap）。
pub fn callees_pub(body: &FnBody, out: &mut Vec<Name>) {
    callees(body, out)
}

/// 收集一段 IR 中呼叫到的宣告名稱（fap 與 pap）。
fn callees(body: &FnBody, out: &mut Vec<Name>) {
    let mut cur = body;
    loop {
        match cur {
            FnBody::VDecl { e, b, .. } => {
                if let Expr::Fap(c, _) | Expr::Pap(c, _) = e {
                    out.push(c.clone());
                }
                cur = b;
            }
            FnBody::JDecl { v, b, .. } => {
                callees(v, out);
                cur = b;
            }
            FnBody::Set { b, .. }
            | FnBody::SetTag { b, .. }
            | FnBody::USet { b, .. }
            | FnBody::SSet { b, .. }
            | FnBody::Inc { b, .. }
            | FnBody::Dec { b, .. }
            | FnBody::Del { b, .. } => cur = b,
            FnBody::Case { alts, .. } => {
                for a in alts {
                    match a {
                        Alt::Ctor(_, b) | Alt::Default(b) => callees(b, out),
                    }
                }
                return;
            }
            _ => return,
        }
    }
}

/// 收集一段 IR 中出現的所有變數與其型別。
fn collect_vars(body: &FnBody, tys: &mut HashMap<VarId, Type>) -> Result<(), String> {
    let mut cur = body;
    loop {
        match cur {
            FnBody::VDecl { x, ty, b, .. } => {
                tys.insert(*x, cl(ty)?);
                cur = b;
            }
            FnBody::JDecl { params, v, b, .. } => {
                for p in params {
                    tys.insert(p.x, cl(&p.ty)?);
                }
                collect_vars(v, tys)?;
                cur = b;
            }
            FnBody::Set { b, .. }
            | FnBody::SetTag { b, .. }
            | FnBody::USet { b, .. }
            | FnBody::SSet { b, .. }
            | FnBody::Inc { b, .. }
            | FnBody::Dec { b, .. }
            | FnBody::Del { b, .. } => cur = b,
            FnBody::Case { alts, .. } => {
                for a in alts {
                    match a {
                        Alt::Ctor(_, b) | Alt::Default(b) => collect_vars(b, tys)?,
                    }
                }
                return Ok(());
            }
            _ => return Ok(()),
        }
    }
}

/// 跨函式共用的資訊。
struct Shared<'a> {
    prog: &'a Program,
    fns: &'a HashMap<Name, FuncId>,
    rts: &'a HashMap<&'static str, FuncId>,
    /// 參數超過 16 個的函式的「參數陣列」轉接（閉包要存它，見 `define_array_adapter`）
    arrs: &'a HashMap<Name, FuncId>,
    /// 惰性編譯的函式：FuncId → 位址槽的索引（見 `emit_lazy_addr`）
    lazy: Option<&'a HashMap<FuncId, usize>>,
    /// 這個行程中第幾次編譯：常數的快取格以它區分（同一行程編譯兩個程式時不共用）
    gen: usize,
}

static COMPILE_GEN: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

impl Shared<'_> {
    fn lazy_slot(&self, id: FuncId) -> Option<usize> {
        self.lazy.and_then(|m| m.get(&id).copied())
    }
}

/// 每批平行處理的函式數：夠大才值得分給多條執行緒，又不會同時保留太多機器碼。
const BATCH: usize = 8192;

/// 一個要 JIT 的 Lean 函式本體（`compile_with` 收集後交給 `compile_parallel`）。
/// 這裡只存名稱：本體在機器碼快取沒有命中時才解碼（暖啟動時完全不用解碼 IR）。
struct Job<'p> {
    name: &'p Name,
    id: FuncId,
    is_const: bool,
    /// 有值時這是常數的取值函式（呼叫這個本體），不是本體
    getter_of: Option<FuncId>,
}

/// 平行地降階並產生機器碼，再依序放進 JIT 模組（`define_function_bytes`）。降階只讀模組的宣告
/// （`import_func`），程式碼產生只需要目標 ISA，所以每條執行緒各用自己的 `Context`。
fn compile_parallel(module: &mut JITModule, sh: &Shared, jobs: &[Job]) -> Result<(), String> {
    type Out = Code;
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    // 機器碼快取中有的直接放入（v1.19）
    let mut rest: Vec<&Job> = Vec::with_capacity(jobs.len());
    for j in jobs {
        if !crate::codecache::define_cached(module, j.id)? {
            rest.push(j);
        }
    }
    for batch in rest.chunks(BATCH) {
        let t = std::time::Instant::now();
        let m = Env::of(module);
        let next = std::sync::atomic::AtomicUsize::new(0);
        let outs: Vec<Result<Vec<(usize, Out)>, String>> = std::thread::scope(|sc| {
            let hs: Vec<_> = (0..threads)
                .map(|_| {
                    let next = &next;
                    sc.spawn(move || -> Result<Vec<(usize, Out)>, String> {
                        let mut ctx = Context::new();
                        let mut fbctx = FunctionBuilderContext::new();
                        let mut cp = cranelift_codegen::control::ControlPlane::default();
                        let mut out = Vec::new();
                        loop {
                            let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            let Some(j) = batch.get(i) else { break };
                            ctx.clear();
                            let d = sh.prog.decl_for_lowering(j.name)?.ok_or_else(|| format!("找不到 IR 宣告: {}", j.name))?;
                            match j.getter_of {
                                Some(bid) => build_getter(m, &mut ctx, &mut fbctx, sh, &d.result, bid)?,
                                None => {
                                    let DeclKind::Fn(body) = &d.kind else { return Err(format!("{} 不是函式", j.name)) };
                                    build_body(m, &mut ctx, &mut fbctx, sh, j.name, &d.params, &d.result, body, j.is_const)?
                                }
                            }
                            out.push((i, codegen(m, &mut ctx, &mut cp, j.name, j.id)?));
                        }
                        Ok(out)
                    })
                })
                .collect();
            hs.into_iter().map(|h| h.join().unwrap_or_else(|_| Err("降階執行緒 panic".into()))).collect()
        });
        let mut all = Vec::with_capacity(batch.len());
        for o in outs {
            all.extend(o?);
        }
        // 依原本的順序放入（JIT 記憶體的佈局與單執行緒時相同）
        all.sort_unstable_by_key(|(i, _)| *i);
        for (_, (id, align, bytes, relocs)) in &all {
            module.define_function_bytes(*id, *align, bytes, relocs).map_err(|e| format!("{e:?}"))?;
        }
        let codes: Vec<Code> = all.into_iter().map(|(_, c)| c).collect();
        crate::codecache::record(module.declarations(), &codes);
        CODEGEN_NS.fetch_add(t.elapsed().as_nanos() as u64, std::sync::atomic::Ordering::Relaxed);
    }
    Ok(())
}

/// 降階需要的模組部分（`JITModule` 不能跨執行緒共用，它的宣告表與 ISA 可以）。
#[derive(Clone, Copy)]
struct Env<'m> {
    decls: &'m cranelift_module::ModuleDeclarations,
    isa: &'m dyn cranelift_codegen::isa::TargetIsa,
    data: RtData,
}

impl<'m> Env<'m> {
    fn of(module: &'m JITModule) -> Self {
        Env { decls: module.declarations(), isa: module.isa(), data: RtData::of(module) }
    }
}

/// 程式碼引用的執行期資料符號（v1.19：以重定位取代內嵌的行程位址，機器碼才能快取）。
#[derive(Clone, Copy)]
struct RtData {
    /// 常數池（`codecache::pool_base`）
    pool: cranelift_module::DataId,
    /// 惰性編譯的位址槽
    slots: cranelift_module::DataId,
    /// `rt::PENDING_ANY`
    pending: cranelift_module::DataId,
    /// `rt::MAIN_HEAP`（v1.35 內嵌配置）
    heap: cranelift_module::DataId,
}

const RT_DATA: [&str; 4] = ["rt:pool", "rt:lazy_slots", "rt:pending_any", "rt:main_heap"];

impl RtData {
    fn declare(module: &mut JITModule) -> Result<(), String> {
        for n in RT_DATA {
            module.declare_data(n, Linkage::Import, true, false).map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    fn of(module: &JITModule) -> Self {
        let d = |n: &str| match module.get_name(n) {
            Some(cranelift_module::FuncOrDataId::Data(d)) => d,
            _ => panic!("未宣告的資料符號 {n}"),
        };
        RtData { pool: d(RT_DATA[0]), slots: d(RT_DATA[1]), pending: d(RT_DATA[2]), heap: d(RT_DATA[3]) }
    }
}

/// 資料符號的位址加上位移（重定位，不內嵌行程位址）。
fn data_addr(fb: &mut FunctionBuilder, id: cranelift_module::DataId, offset: i64) -> Value {
    let r = fb.func.declare_imported_user_function(cranelift_codegen::ir::UserExternalName { namespace: 1, index: id.as_u32() });
    let gv = fb.create_global_value(cranelift_codegen::ir::GlobalValueData::Symbol {
        name: cranelift_codegen::ir::ExternalName::user(r),
        offset: cranelift_codegen::ir::immediates::Imm64::new(offset),
        colocated: false,
        tls: false,
    });
    fb.ins().symbol_value(types::I64, gv)
}

/// 永久保存的位元組的位址（放在常數池，程式碼從池中讀取）。
fn pool_bytes(fb: &mut FunctionBuilder, env: Env, b: &[u8]) -> Value {
    let k = crate::codecache::intern_bytes(b);
    let a = data_addr(fb, env.data.pool, 8 * k as i64);
    fb.ins().load(types::I64, MemFlagsData::trusted(), a, 0)
}

/// 定義函式：快取中有就直接放入機器碼，否則編譯 `ctx.func` 並記錄到快取。
fn define_ctx(module: &mut JITModule, ctx: &mut Context, id: FuncId, what: &str) -> Result<(), String> {
    if crate::codecache::define_cached(module, id).map_err(|e| format!("{what}: {e}"))? {
    } else {
        let mut cp = cranelift_codegen::control::ControlPlane::default();
        let code = codegen(Env::of(module), ctx, &mut cp, &Name::anonymous(), id).map_err(|e| format!("{what}: {e}"))?;
        module.define_function_bytes(code.0, code.1, &code.2, &code.3).map_err(|e| format!("{what}: {e:?}"))?;
        crate::codecache::record(module.declarations(), std::slice::from_ref(&code));
    }
    module.clear_context(ctx);
    Ok(())
}

/// 一個函式的機器碼與重定位（之後以 `define_function_bytes` 放進模組）。
type Code = (FuncId, u64, Vec<u8>, Vec<cranelift_module::ModuleReloc>);

/// 為 `ctx.func`（已降階）產生機器碼。
fn codegen(env: Env, ctx: &mut Context, cp: &mut cranelift_codegen::control::ControlPlane, name: &Name, id: FuncId) -> Result<Code, String> {
    // `RUOLEAN_DISASM=<名稱>`：印出這個函式的 CLIF 與機器碼（除錯用；機器碼快取命中的函式不會重新編譯）
    let disasm = std::env::var("RUOLEAN_DISASM").ok().is_some_and(|d| name.to_string() == d);
    if disasm {
        ctx.set_disasm(true);
        eprintln!("==== CLIF {name}\n{}", ctx.func.display());
    }
    let align = ctx.compile(env.isa, cp).map_err(|e| format!("{name}: 編譯失敗: {:?}", e.inner))?.buffer.min_alignment as u64;
    if disasm {
        let cc = ctx.compiled_code().expect("剛編譯");
        eprintln!("==== 機器碼 {name}\n{}", cc.vcode.as_deref().unwrap_or(""));
        // 原始位元組（`scripts/jitdis.sh` 組成目的檔後以 objdump 反組譯，位移與 `RUOLEAN_PROF` 的相同）
        let _ = std::fs::write(format!("/tmp/ruolean-disasm-{}.bin", std::process::id()), cc.code_buffer());
        ctx.set_disasm(false);
    }
    let cc = ctx.compiled_code().expect("剛編譯");
    let code = cc.code_buffer().to_vec();
    let relocs = cc.buffer.relocs().iter().map(|r| cranelift_module::ModuleReloc::from_mach_reloc(r, &ctx.func, id)).collect();
    Ok((id, align, code, relocs))
}

/// `Module::declare_func_in_func`，但只讀宣告表（可以在多條執行緒同時降階）。
fn import_func(env: Env, id: FuncId, func: &mut cranelift_codegen::ir::Function) -> FuncRef {
    import_func_with(env, id, func, true)
}

/// `import_func`；`near = false` 時不當作 colocated。取函式位址（`func_addr`）一定要用這個：
/// aarch64 上 colocated 的位址是 `adrp`＋`add`（±4 GB，cranelift-jit 只接受 ±2 GB），惰性編譯後來
/// 配置的程式碼頁可能離得更遠（v1.31 改用 mmap 讀模組檔之後就遇到了）；呼叫則有 veneer 處理距離。
fn import_func_with(env: Env, id: FuncId, func: &mut cranelift_codegen::ir::Function, near: bool) -> FuncRef {
    let decl = env.decls.get_function_decl(id);
    let signature = func.import_signature(decl.signature.clone());
    let user = func.declare_imported_user_function(cranelift_codegen::ir::UserExternalName { namespace: 0, index: id.as_u32() });
    func.import_function(cranelift_codegen::ir::ExtFuncData {
        name: cranelift_codegen::ir::ExternalName::user(user),
        signature,
        colocated: near && decl.linkage.is_final(),
        patchable: false,
    })
}

struct Lower<'a, 'b> {
    fb: FunctionBuilder<'b>,
    module: Env<'a>,
    sh: &'a Shared<'a>,
    self_name: Name,
    is_const: bool,
    ret: IrType,
    params: Vec<Param>,
    header: Block,
    /// 錯誤旗標計數（`rt:pending_any`）的位址：函式開頭算一次，每個呼叫後的檢查共用（v1.44）
    pending_addr: Option<Value>,
    refs: HashMap<FuncId, FuncRef>,
    jps: HashMap<u64, (Block, Vec<Type>)>,
    case_blocks: HashMap<usize, Block>,
    /// IR 變數編號 → Cranelift Variable（0.138 的 declare_var 自行配置索引）
    vmap: HashMap<VarId, Variable>,
    /// 是否可以對小函式產生之後要內嵌的直接呼叫（v1.38）
    inline: bool,
    /// 要內嵌的呼叫目標：FuncId 的編號 → 宣告名稱
    inline_calls: HashMap<u32, Name>,
}

impl<'a, 'b> Lower<'a, 'b> {
    fn fref(&mut self, id: FuncId) -> FuncRef {
        if let Some(r) = self.refs.get(&id) {
            return *r;
        }
        let r = import_func(self.module, id, self.fb.func);
        self.refs.insert(id, r);
        r
    }

    fn call_id(&mut self, id: FuncId, args: &[Value]) -> Option<Value> {
        if let Some(k) = self.sh.lazy_slot(id) {
            let p = emit_lazy_addr(&mut self.fb, self.module, self.sh, k);
            let sig = self.fb.import_signature(self.module.decls.get_function_decl(id).signature.clone());
            let inst = self.fb.ins().call_indirect(sig, p, args);
            return self.fb.inst_results(inst).first().copied();
        }
        let r = self.fref(id);
        let inst = self.fb.ins().call(r, args);
        self.fb.inst_results(inst).first().copied()
    }

    /// 呼叫執行期輔助函式；沒有回傳值時回傳 None。
    fn rt(&mut self, name: &str, args: &[Value]) -> Option<Value> {
        let id = self.sh.rts[name];
        self.call_id(id, args)
    }

    /// 配置建構子物件（v1.35）：在主執行緒堆積的執行緒上、該大小類別的空閒串列不空時，直接在 JIT 程式碼中
    /// 取出區塊並寫好前綴與標頭；否則呼叫 `alloc_ctor`。大小在編譯時已知。
    fn alloc_ctor_inline(&mut self, tag: u32, nobj: u32, ssz: u32) -> Value {
        let i = types::I64;
        let raw = 8 + 8 * nobj as u64 + ssz as u64;
        let size = (raw + 7) & !7;
        let total = size + rt::PREFIX as u64;
        if total as usize > rt::INLINE_ALLOC_MAX || tag > 255 || nobj > 255 || ssz > 4096 {
            let (t, n, s) = (self.fb.ins().iconst(i, tag as i64), self.fb.ins().iconst(i, nobj as i64), self.fb.ins().iconst(i, ssz as i64));
            return self.rt_val("alloc_ctor", &[t, n, s]);
        }
        let check = self.fb.create_block();
        let fast = self.fb.create_block();
        let slow = self.fb.create_block();
        let done = self.fb.create_block();
        self.fb.append_block_param(done, i);
        let heap = data_addr(&mut self.fb, self.module.data.heap, 0);
        let flags = MemFlagsData::trusted();
        let lo = self.fb.ins().load(i, flags, heap, 0);
        let sz = self.fb.ins().load(i, flags, heap, 8);
        let sp = self.fb.ins().get_stack_pointer(i);
        let d = self.fb.ins().isub(sp, lo);
        let inside = self.fb.ins().icmp(IntCC::UnsignedLessThan, d, sz);
        self.fb.ins().brif(inside, check, &[], slow, &[]);
        self.fb.switch_to_block(check);
        let slot = rt::MAIN_HEAP_FREE + 8 * (total / 8) as i32;
        let head = self.fb.ins().load(i, flags, heap, slot);
        self.fb.ins().brif(head, fast, &[], slow, &[]);
        self.fb.switch_to_block(fast);
        let next = self.fb.ins().load(i, flags, head, rt::PREFIX as i32);
        self.fb.ins().store(flags, next, heap, slot);
        let tot = self.fb.ins().iconst(i, total as i64);
        self.fb.ins().store(flags, tot, head, 0);
        let o = self.fb.ins().iadd_imm_s(head, rt::PREFIX as i64);
        // 標頭：rc=1、m_cs_sz=size、m_other=nobj、m_tag=tag（與 rt::set_hdr 相同）
        let hdr = 1u64 | (size << 32) | ((nobj as u64) << 48) | ((tag as u64) << 56);
        let h = self.fb.ins().iconst(i, hdr as i64);
        self.fb.ins().store(flags, h, o, 0);
        if size > raw {
            // 同 rt::alloc_ctor：最後一個字組的填充歸零
            let z = self.fb.ins().iconst(i, 0);
            self.fb.ins().store(flags, z, o, (size - 8) as i32);
        }
        self.fb.ins().jump(done, &[o.into()]);
        self.fb.switch_to_block(slow);
        let (t, n, s) = (self.fb.ins().iconst(i, tag as i64), self.fb.ins().iconst(i, nobj as i64), self.fb.ins().iconst(i, ssz as i64));
        let p = self.rt_val("alloc_ctor", &[t, n, s]);
        self.fb.ins().jump(done, &[p.into()]);
        self.fb.switch_to_block(done);
        self.fb.block_params(done)[0]
    }

    /// `ap f a₁…aₙ` 的快速路徑（v1.37）：f 是閉包、已固定 c 個參數（c ≤ `AP_FAST_FIXED`）且 c + n 剛好等於 arity 時，
    /// 從閉包讀出固定參數直接間接呼叫目標函式，不經過 `rt_apply`／`apply_vec`／`call_fn`；其他情況呼叫 `rt_apply`。
    /// 擁有 f（同 `lean_apply_n`）：f 是唯一引用時固定參數的引用直接移交、呼叫後只釋放閉包本身；
    /// 否則固定參數各 inc 一次、呼叫後 dec f。
    fn ap_fast(&mut self, f: Value, vals: &[Value]) -> Value {
        let i = types::I64;
        let n = vals.len();
        let flags = MemFlagsData::trusted();
        let done = self.fb.create_block();
        self.fb.append_block_param(done, i);
        let slow = self.fb.create_block();
        let merge = self.fb.create_block();
        self.fb.append_block_param(merge, i);
        // 閉包的佈局（同 lean.h）：函式指標 @8、arity:u16 @16、固定參數數:u16 @18、固定參數 @24
        let ar = self.fb.ins().uload16(i, flags, f, 16);
        let nf = self.fb.ins().uload16(i, flags, f, 18);
        let fun = self.fb.ins().load(i, flags, f, 8);
        let rc = self.load_at(types::I32, f, 0);
        let uniq = self.fb.ins().icmp_imm_s(IntCC::Equal, rc, 1);
        let total = self.fb.ins().iadd_imm_s(nf, n as i64);
        let ok = self.fb.ins().icmp(IntCC::Equal, ar, total);
        let dispatch = self.fb.create_block();
        self.fb.ins().brif(ok, dispatch, &[], slow, &[]);
        self.fb.switch_to_block(dispatch);
        for c in 0..=AP_FAST_FIXED {
            let case = self.fb.create_block();
            let next = if c == AP_FAST_FIXED { slow } else { self.fb.create_block() };
            let is_c = self.fb.ins().icmp_imm_s(IntCC::Equal, nf, c as i64);
            self.fb.ins().brif(is_c, case, &[], next, &[]);
            self.fb.switch_to_block(case);
            let mut args: Vec<Value> = (0..c).map(|k| self.fb.ins().load(i, flags, f, 24 + 8 * k as i32)).collect();
            let call = self.fb.create_block();
            if c > 0 {
                let incs = self.fb.create_block();
                self.fb.ins().brif(uniq, call, &[], incs, &[]);
                self.fb.switch_to_block(incs);
                for a in args.clone() {
                    self.emit_inc(a, 1);
                }
            }
            self.fb.ins().jump(call, &[]);
            self.fb.switch_to_block(call);
            args.extend_from_slice(vals);
            let mut sig = Signature::new(self.module.isa.default_call_conv());
            sig.params.extend((0..c + n).map(|_| AbiParam::new(i)));
            sig.returns.push(AbiParam::new(i));
            let sref = self.fb.import_signature(sig);
            let inst = self.fb.ins().call_indirect(sref, fun, &args);
            let r = self.fb.inst_results(inst)[0];
            self.fb.ins().jump(merge, &[r.into()]);
            if c < AP_FAST_FIXED {
                self.fb.switch_to_block(next);
            }
        }
        // 放掉 f
        self.fb.switch_to_block(merge);
        let r = self.fb.block_params(merge)[0];
        let fr = self.fb.create_block();
        let dd = self.fb.create_block();
        self.fb.ins().brif(uniq, fr, &[], dd, &[]);
        self.fb.switch_to_block(fr);
        self.rt("free_obj", &[f]);
        self.fb.ins().jump(done, &[r.into()]);
        self.fb.switch_to_block(dd);
        self.emit_dec(f);
        self.fb.ins().jump(done, &[r.into()]);
        // 一般情況
        self.fb.switch_to_block(slow);
        let slot = self.fb.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 8 * n as u32, 0));
        let base = self.fb.ins().stack_addr(i, slot, 0);
        for (k, v) in vals.iter().enumerate() {
            self.store_at(*v, base, 8 * k as u64);
        }
        let cnt = self.fb.ins().iconst(i, n as i64);
        let r2 = self.rt_val("apply", &[f, cnt, base]);
        self.fb.ins().jump(done, &[r2.into()]);
        self.fb.switch_to_block(done);
        self.fb.block_params(done)[0]
    }

    fn rt_val(&mut self, name: &str, args: &[Value]) -> Value {
        match self.rt(name, args) {
            Some(v) => v,
            None => self.fb.ins().iconst(types::I64, 0),
        }
    }

    /// 回傳型別的預設值（錯誤路徑用；呼叫端在檢查旗標後不會檢視它）。
    fn default_ret(&mut self) -> Value {
        if is_obj(&self.ret) {
            return self.fb.ins().iconst(types::I64, 1); // box(0)
        }
        let ty = cl(&self.ret).unwrap_or(types::I64);
        zero_of(&mut self.fb, ty)
    }

    /// 這個呼叫不會設定錯誤旗標（v1.44）：ruolean 內建實作的數值與陣列 extern（`ext:` 宣告；未實作的 stub、
    /// C ABI 轉接都不算），扣除會 `raise` 的 `pow`、`shiftLeft`（數值過大）。原本每個呼叫之後都檢查旗標，
    /// 連內聯成一條指令的 `Nat.sub`、`UInt64.add` 也要多一次載入與分支。
    fn cannot_raise(&self, c: &Name) -> bool {
        let s = c.to_string();
        let Some((prefix, op)) = s.split_once('.') else { return false };
        if !matches!(
            prefix,
            "Nat" | "Int" | "UInt8" | "UInt16" | "UInt32" | "UInt64" | "USize" | "Float" | "Float32" | "Bool" | "Array" | "ByteArray" | "FloatArray"
        ) || op.contains("pow")
            || op.contains("shiftLeft")
            || op.contains('.')
        {
            return false;
        }
        let Some(id) = self.sh.fns.get(c) else { return false };
        let decl = self.module.decls.get_function_decl(*id);
        decl.name.as_deref().is_some_and(|n| n.starts_with("ext:"))
    }

    /// 呼叫之後檢查錯誤旗標。
    /// 有錯誤時：若從這裡到下一個 `case[EStateM.Result]` 的路徑只有直線程式碼，就跳到那個 case，
    /// 並以具體化的 IO 錯誤作為 scrutinee（讓 try/catch 能攔截）；否則立即回傳預設值（向上傳播）。
    fn check_call(&mut self, v: Value, b: &FnBody) -> Value {
        let target = find_error_target(b);
        let ty = self.fb.func.dfg.value_type(v);
        let errb = self.fb.create_block();
        let okb = self.fb.create_block();
        let join = self.fb.create_block();
        let maybe = self.fb.create_block();
        self.fb.append_block_param(join, ty);
        // 快速路徑：全域計數為 0 表示沒有任何執行緒有待處理錯誤（一次讀取，不呼叫執行期）
        let ga = match self.pending_addr {
            Some(a) => a,
            None => data_addr(&mut self.fb, self.module.data.pending, 0),
        };
        let any = self.fb.ins().load(types::I64, MemFlagsData::trusted(), ga, 0);
        self.fb.ins().brif(any, maybe, &[], okb, &[]);
        self.fb.switch_to_block(maybe);
        let p = self.rt_val("pending", &[]);
        self.fb.ins().brif(p, errb, &[], okb, &[]);
        self.fb.switch_to_block(errb);
        match target {
            Some((cidx, node)) => {
                let blk = self.case_block(node);
                let c = self.fb.ins().iconst(types::I64, cidx as i64);
                let e = self.rt_val("take_io_error", &[c]);
                self.fb.ins().jump(blk, &[e.into()]);
            }
            None => {
                let d = self.default_ret();
                self.fb.ins().return_(&[d]);
            }
        }
        self.fb.switch_to_block(okb);
        self.fb.ins().jump(join, &[v.into()]);
        self.fb.switch_to_block(join);
        self.fb.block_params(join)[0]
    }

    /// `case[EStateM.Result]` 節點的分派區塊（參數為 scrutinee）。正常路徑與錯誤路徑都會跳到這裡。
    fn case_block(&mut self, node: &FnBody) -> Block {
        let key = node as *const FnBody as usize;
        if let Some(b) = self.case_blocks.get(&key) {
            return *b;
        }
        let blk = self.fb.create_block();
        self.fb.append_block_param(blk, types::I64);
        self.case_blocks.insert(key, blk);
        blk
    }

    /// 執行期發現的錯誤（例如不可達的分支）：設定旗標並回傳。
    fn raise_and_return(&mut self, msg: &str) {
        let ptr = pool_bytes(&mut self.fb, self.module, msg.as_bytes());
        let len = self.fb.ins().iconst(types::I64, msg.len() as i64);
        self.rt("fail", &[ptr, len]);
        let d = self.default_ret();
        self.fb.ins().return_(&[d]);
    }

    /// 內嵌的 inc（同 lean.h，v1.36）：純量跳過；rc > 0（單執行緒物件）一般的加法；
    /// rc < 0（跨執行緒物件）交給執行期做原子操作；rc = 0（永久物件）不變。
    fn emit_inc(&mut self, v: Value, n: u64) {
        let cont = self.fb.create_block();
        let chk = self.fb.create_block();
        let upd = self.fb.create_block();
        let low = self.fb.ins().band_imm_s(v, 1);
        self.fb.ins().brif(low, cont, &[], chk, &[]);
        self.fb.switch_to_block(chk);
        let rc = self.load_at(types::I32, v, 0);
        let pos = self.fb.ins().icmp_imm_s(IntCC::SignedGreaterThan, rc, 0);
        let nonpos = self.fb.create_block();
        let mt = self.fb.create_block();
        self.fb.ins().brif(pos, upd, &[], nonpos, &[]);
        self.fb.switch_to_block(nonpos);
        let neg = self.fb.ins().icmp_imm_s(IntCC::SignedLessThan, rc, 0);
        self.fb.ins().brif(neg, mt, &[], cont, &[]);
        self.fb.switch_to_block(mt);
        let k = self.fb.ins().iconst(types::I64, n as i64);
        self.rt("inc", &[v, k]);
        self.fb.ins().jump(cont, &[]);
        self.fb.switch_to_block(upd);
        let nrc = self.fb.ins().iadd_imm_s(rc, n as i64);
        self.fb.ins().store(MemFlagsData::trusted(), nrc, v, 0);
        self.fb.ins().jump(cont, &[]);
        self.fb.switch_to_block(cont);
    }

    /// 內嵌的 dec（同 lean.h，v1.36）：rc > 1 一般的減法；rc == 1 是最後一個引用，交給執行期釋放；
    /// rc < 0（跨執行緒物件）交給執行期做原子操作；純量與永久物件（rc = 0）不動。
    fn emit_dec(&mut self, v: Value) {
        let cont = self.fb.create_block();
        let chk = self.fb.create_block();
        let c2 = self.fb.create_block();
        let dec1 = self.fb.create_block();
        let c3 = self.fb.create_block();
        let last = self.fb.create_block();
        let mt = self.fb.create_block();
        let low = self.fb.ins().band_imm_s(v, 1);
        self.fb.ins().brif(low, cont, &[], chk, &[]);
        self.fb.switch_to_block(chk);
        let rc = self.load_at(types::I32, v, 0);
        let gt1 = self.fb.ins().icmp_imm_s(IntCC::SignedGreaterThan, rc, 1);
        self.fb.ins().brif(gt1, dec1, &[], c2, &[]);
        self.fb.switch_to_block(dec1);
        let nrc = self.fb.ins().iadd_imm_s(rc, -1);
        self.fb.ins().store(MemFlagsData::trusted(), nrc, v, 0);
        self.fb.ins().jump(cont, &[]);
        self.fb.switch_to_block(c2);
        let is1 = self.fb.ins().icmp_imm_s(IntCC::Equal, rc, 1);
        self.fb.ins().brif(is1, last, &[], c3, &[]);
        self.fb.switch_to_block(last);
        self.rt("release", &[v]);
        self.fb.ins().jump(cont, &[]);
        self.fb.switch_to_block(c3);
        let neg = self.fb.ins().icmp_imm_s(IntCC::SignedLessThan, rc, 0);
        self.fb.ins().brif(neg, mt, &[], cont, &[]);
        self.fb.switch_to_block(mt);
        self.rt("dec", &[v]);
        self.fb.ins().jump(cont, &[]);
        self.fb.switch_to_block(cont);
    }

    /// 小 Nat（兩個參數都是裝箱純量）的內聯快速路徑；大數或溢位時呼叫原本的 extern。
    fn nat_fast(&mut self, op: NatOp, a: Value, b: Value, id: FuncId) -> Value {
        let i = types::I64;
        let cmp = matches!(op, NatOp::Eq | NatOp::Lt | NatOp::Le);
        let rty = if cmp { types::I8 } else { i };
        let fast = self.fb.create_block();
        let slow = self.fb.create_block();
        let done = self.fb.create_block();
        self.fb.append_block_param(done, rty);
        let both = self.fb.ins().band(a, b);
        let low = self.fb.ins().band_imm_s(both, 1);
        self.fb.ins().brif(low, fast, &[], slow, &[]);

        self.fb.switch_to_block(fast);
        if cmp {
            // 裝箱是單調的：直接比較裝箱值
            let cc = match op {
                NatOp::Eq => IntCC::Equal,
                NatOp::Lt => IntCC::UnsignedLessThan,
                _ => IntCC::UnsignedLessThanOrEqual,
            };
            let r = self.fb.ins().icmp(cc, a, b);
            self.fb.ins().jump(done, &[r.into()]);
        } else {
            let ua = self.fb.ins().ushr_imm_s(a, 1);
            let ub = self.fb.ins().ushr_imm_s(b, 1);
            let zero = self.fb.ins().iconst(i, 0);
            let one = self.fb.ins().iconst(i, 1);
            // (r, 溢位旗標)：溢位時改走慢速路徑（結果需要大數）
            let (r, ovf) = match op {
                NatOp::Add => {
                    let r = self.fb.ins().iadd(ua, ub);
                    (r, Some(self.fb.ins().ushr_imm_s(r, 63)))
                }
                NatOp::Sub => {
                    let lt = self.fb.ins().icmp(IntCC::UnsignedLessThan, ua, ub);
                    let d = self.fb.ins().isub(ua, ub);
                    (self.fb.ins().select(lt, zero, d), None)
                }
                NatOp::Mul => {
                    let lo = self.fb.ins().imul(ua, ub);
                    let hi = self.fb.ins().umulhi(ua, ub);
                    let top = self.fb.ins().ushr_imm_s(lo, 63);
                    (lo, Some(self.fb.ins().bor(hi, top)))
                }
                NatOp::Div | NatOp::Mod => {
                    // x / 0 = 0、x % 0 = x
                    let z = self.fb.ins().icmp_imm_s(IntCC::Equal, ub, 0);
                    let d = self.fb.ins().select(z, one, ub);
                    let r = if matches!(op, NatOp::Div) {
                        let q = self.fb.ins().udiv(ua, d);
                        self.fb.ins().select(z, zero, q)
                    } else {
                        let m = self.fb.ins().urem(ua, d);
                        self.fb.ins().select(z, ua, m)
                    };
                    (r, None)
                }
                _ => unreachable!(),
            };
            let sh = self.fb.ins().ishl_imm_s(r, 1);
            let boxed = self.fb.ins().bor_imm_s(sh, 1);
            match ovf {
                Some(o) => {
                    self.fb.ins().brif(o, slow, &[], done, &[boxed.into()]);
                }
                None => {
                    self.fb.ins().jump(done, &[boxed.into()]);
                }
            }
        }

        self.fb.switch_to_block(slow);
        let v = self.call_id(id, &[a, b]).expect("Nat 運算有回傳值");
        self.fb.ins().jump(done, &[v.into()]);
        self.fb.switch_to_block(done);
        self.fb.block_params(done)[0]
    }

    /// 純量 extern 的內聯（v1.26）：UInt8/16/32/64、USize 的算術、位元運算、比較，以及 Float 的
    /// 四則運算、負號、比較，直接產生一條指令（原生 Lean 是 lean.h 的 inline 函式；ruolean 原本每次呼叫
    /// Rust 函式）。只在 extern 宣告的參數型別都符合時套用。除法與餘數（除以 0 的語意）照舊呼叫。
    fn scalar_fast(&mut self, c: &Name, vals: &[Value]) -> Option<Value> {
        if !arr_inline_enabled() {
            return None;
        }
        let s = c.to_string();
        let (prefix, op) = s.split_once('.')?;
        let want = match prefix {
            "UInt8" => IrType::UInt8,
            "UInt16" => IrType::UInt16,
            "UInt32" => IrType::UInt32,
            "UInt64" => IrType::UInt64,
            "USize" => IrType::USize,
            "Float" => IrType::Float,
            _ => return None,
        };
        // 名稱前綴符合才查宣告（查宣告會解碼並保留它，不能對每個呼叫都查）
        let d = self.sh.prog.get(c)?;
        if !matches!(d.kind, DeclKind::Extern) {
            return None;
        }
        let unary = op == "neg";
        let n = if unary { 1 } else { 2 };
        if vals.len() != n || d.params.len() != n || d.params.iter().any(|p| p.ty != want) {
            return None;
        }
        let cmp = matches!(op, "decEq" | "decLt" | "decLe" | "beq");
        if cmp && d.result != IrType::UInt8 || !cmp && d.result != want {
            return None;
        }
        let ins = self.fb.ins();
        let (a, b) = (vals[0], vals[n - 1]);
        Some(if want == IrType::Float {
            match op {
                "add" => ins.fadd(a, b),
                "sub" => ins.fsub(a, b),
                "mul" => ins.fmul(a, b),
                "div" => ins.fdiv(a, b),
                "neg" => ins.fneg(a),
                "decLt" => ins.fcmp(FloatCC::LessThan, a, b),
                "decLe" => ins.fcmp(FloatCC::LessThanOrEqual, a, b),
                "beq" => ins.fcmp(FloatCC::Equal, a, b),
                _ => return None,
            }
        } else {
            match op {
                "add" => ins.iadd(a, b),
                "sub" => ins.isub(a, b),
                "mul" => ins.imul(a, b),
                "land" => ins.band(a, b),
                "lor" => ins.bor(a, b),
                "xor" => ins.bxor(a, b),
                // Lean：位移量取模位元數；Cranelift 的 ishl/ushr 也是
                "shiftLeft" => ins.ishl(a, b),
                "shiftRight" => ins.ushr(a, b),
                "decEq" => ins.icmp(IntCC::Equal, a, b),
                "decLt" => ins.icmp(IntCC::UnsignedLessThan, a, b),
                "decLe" => ins.icmp(IntCC::UnsignedLessThanOrEqual, a, b),
                _ => return None,
            }
        })
    }

    /// 轉換與 ByteArray.push 的內聯（v1.42）：原生 Lean 是 lean.h 的 inline 函式，ruolean 原本每次呼叫 Rust 函式。
    /// - `UIntN.toUIntM`：截斷或零擴展（只限 `UInt*`/`USize`：`IntN` 在 IR 中也是 UIntN 型別，但要符號延伸）
    /// - `UIntN.ofNat`／`USize.ofNat`（借用的 Nat）：純量時取低位元，大數時呼叫原本的 extern
    /// - `UIntN.toNat`：裝箱（UInt64/USize 超過裝箱純量的範圍時呼叫原本的 extern）
    /// - `Float.toFloat32`、`Float32.toFloat`、`Float(32).toBits`（NaN 換成標準 NaN）／`ofBits`
    /// - `ByteArray.push`：獨佔且容量足夠時原地寫入
    fn conv_fast(&mut self, c: &Name, vals: &[Value], id: FuncId) -> Option<Value> {
        if !arr_inline_enabled() {
            return None;
        }
        let s = c.to_string();
        let (prefix, op) = s.split_once('.')?;
        if !matches!(prefix, "UInt8" | "UInt16" | "UInt32" | "UInt64" | "USize" | "Float" | "Float32" | "ByteArray") {
            return None;
        }
        let d = self.sh.prog.get(c)?;
        if !matches!(d.kind, DeclKind::Extern) || d.params.len() != vals.len() {
            return None;
        }
        let pty = d.params.first()?.ty.clone();
        let rty = d.result.clone();
        let bits = |t: &IrType| match t {
            IrType::UInt8 => Some(8),
            IrType::UInt16 => Some(16),
            IrType::UInt32 => Some(32),
            IrType::UInt64 | IrType::USize => Some(64),
            _ => None,
        };
        let i64t = types::I64;
        if prefix == "ByteArray" {
            if op != "push" || vals.len() != 2 || d.params[1].ty != IrType::UInt8 {
                return None;
            }
            return Some(self.byte_array_push_fast(vals[0], vals[1], id));
        }
        if vals.len() != 1 {
            return None;
        }
        let v = vals[0];
        match (bits(&pty), bits(&rty)) {
            // UIntN → UIntM
            (Some(a), Some(b)) if op.starts_with("toUInt") || op == "toUSize" => {
                if prefix == "Float" || prefix == "Float32" {
                    return None;
                }
                let tb = cl(&rty).ok()?;
                return Some(match a.cmp(&b) {
                    std::cmp::Ordering::Greater => self.fb.ins().ireduce(tb, v),
                    std::cmp::Ordering::Less => self.fb.ins().uextend(tb, v),
                    std::cmp::Ordering::Equal => v,
                });
            }
            // Nat → UIntN
            (None, Some(b)) if op == "ofNat" && matches!(pty, IrType::Object | IrType::TObject) && d.params[0].borrow => {
                let tb = cl(&rty).ok()?;
                let fast = self.fb.create_block();
                let slow = self.fb.create_block();
                let done = self.fb.create_block();
                self.fb.append_block_param(done, tb);
                let sc = self.fb.ins().band_imm_s(v, 1);
                self.fb.ins().brif(sc, fast, &[], slow, &[]);
                self.fb.switch_to_block(fast);
                let u = self.fb.ins().ushr_imm_s(v, 1);
                let r = if b == 64 { u } else { self.fb.ins().ireduce(tb, u) };
                self.fb.ins().jump(done, &[r.into()]);
                self.fb.switch_to_block(slow);
                let r2 = self.call_id(id, &[v])?;
                self.fb.ins().jump(done, &[r2.into()]);
                self.fb.switch_to_block(done);
                return Some(self.fb.block_params(done)[0]);
            }
            // UIntN → Nat
            (Some(a), None) if op == "toNat" && matches!(rty, IrType::Object | IrType::TObject) => {
                let w = if a == 64 { v } else { self.fb.ins().uextend(i64t, v) };
                if a < 64 {
                    let sh = self.fb.ins().ishl_imm_s(w, 1);
                    return Some(self.fb.ins().bor_imm_s(sh, 1));
                }
                // 裝箱純量最多 63 位元
                let fast = self.fb.create_block();
                let slow = self.fb.create_block();
                let done = self.fb.create_block();
                self.fb.append_block_param(done, i64t);
                let big = self.fb.ins().ushr_imm_s(w, 63);
                self.fb.ins().brif(big, slow, &[], fast, &[]);
                self.fb.switch_to_block(fast);
                let sh = self.fb.ins().ishl_imm_s(w, 1);
                let r = self.fb.ins().bor_imm_s(sh, 1);
                self.fb.ins().jump(done, &[r.into()]);
                self.fb.switch_to_block(slow);
                let r2 = self.call_id(id, &[v])?;
                self.fb.ins().jump(done, &[r2.into()]);
                self.fb.switch_to_block(done);
                return Some(self.fb.block_params(done)[0]);
            }
            _ => {}
        }
        // 浮點轉換。`toBits` 同 Lean（`lean_float_to_bits`）把所有 NaN 換成標準 NaN：
        // 不同運算產生的 NaN 符號與酬載不同（例如 arm64 上超出定義域的 asin 是負的 NaN）
        let (ity, canon) = match (prefix, op, &pty, &rty) {
            ("Float", "toBits", IrType::Float, IrType::UInt64) => (types::I64, 0x7FF8_0000_0000_0000i64),
            ("Float32", "toBits", IrType::Float32, IrType::UInt32) => (types::I32, 0x7FC0_0000i64),
            _ => (types::INVALID, 0),
        };
        if ity != types::INVALID {
            let bits = self.fb.ins().bitcast(ity, MemFlagsData::new(), v);
            let nan = self.fb.ins().fcmp(FloatCC::Unordered, v, v);
            let c = self.fb.ins().iconst(ity, canon);
            return Some(self.fb.ins().select(nan, c, bits));
        }
        let ins = self.fb.ins();
        Some(match (prefix, op, &pty, &rty) {
            ("Float", "toFloat32", IrType::Float, IrType::Float32) => ins.fdemote(types::F32, v),
            ("Float32", "toFloat", IrType::Float32, IrType::Float) => ins.fpromote(types::F64, v),
            ("Float32", "ofBits", IrType::UInt32, IrType::Float32) => ins.bitcast(types::F32, MemFlagsData::new(), v),
            ("Float", "ofBits", IrType::UInt64, IrType::Float) => ins.bitcast(types::F64, MemFlagsData::new(), v),
            _ => return None,
        })
    }

    /// `ByteArray.push a b`（擁有 a）：a 獨佔（rc == 1）且大小 < 容量時原地寫入（`lean_sarray_object`：
    /// 大小 @8、容量 @16、資料 @24）；否則呼叫原本的 extern。
    fn byte_array_push_fast(&mut self, a: Value, b: Value, id: FuncId) -> Value {
        let i64t = types::I64;
        let fast = self.fb.create_block();
        let check = self.fb.create_block();
        let slow = self.fb.create_block();
        let done = self.fb.create_block();
        self.fb.append_block_param(done, i64t);
        let rc = self.load_at(types::I32, a, 0);
        let uniq = self.fb.ins().icmp_imm_s(IntCC::Equal, rc, 1);
        self.fb.ins().brif(uniq, check, &[], slow, &[]);
        self.fb.switch_to_block(check);
        let n = self.load_at(i64t, a, 8);
        let cap = self.load_at(i64t, a, 16);
        let room = self.fb.ins().icmp(IntCC::UnsignedLessThan, n, cap);
        self.fb.ins().brif(room, fast, &[], slow, &[]);
        self.fb.switch_to_block(fast);
        let p = self.fb.ins().iadd(a, n);
        self.fb.ins().store(MemFlagsData::trusted(), b, p, 24);
        let n1 = self.fb.ins().iadd_imm_s(n, 1);
        self.fb.ins().store(MemFlagsData::trusted(), n1, a, 8);
        self.fb.ins().jump(done, &[a.into()]);
        self.fb.switch_to_block(slow);
        let r = self.call_id(id, &[a, b]).expect("ByteArray.push 有回傳值");
        self.fb.ins().jump(done, &[r.into()]);
        self.fb.switch_to_block(done);
        self.fb.block_params(done)[0]
    }

    /// 元素 `i`（未裝箱的索引）的位址減 24：`a + 8i`，配合 `load_at(.., 24)`。
    fn arr_slot(&mut self, a: Value, i: Value) -> Value {
        let off = self.fb.ins().ishl_imm_s(i, 3);
        self.fb.ins().iadd(a, off)
    }

    /// Array 運算的內聯快速路徑（見 [`ArrOp`]）；不符合條件時呼叫原本的 extern。
    /// 讀取：載入元素並 inc（結果是擁有的；`…Borrowed` 版本不 inc）。寫入：陣列獨佔（rc == 1，同 `lean_is_exclusive`）且
    /// 索引在範圍內時原地寫入並 dec 舊元素；push 另外要有剩餘容量。
    fn arr_fast(&mut self, op: ArrOp, borrowed: bool, vals: &[Value], id: FuncId) -> Value {
        let i64t = types::I64;
        match op {
            ArrOp::Size => {
                let n = self.load_at(i64t, vals[1], 8);
                let sh = self.fb.ins().ishl_imm_s(n, 1);
                return self.fb.ins().bor_imm_s(sh, 1);
            }
            ArrOp::Usize => return self.load_at(i64t, vals[1], 8),
            ArrOp::Uget | ArrOp::GetInternal => {
                let i = if op == ArrOp::Uget { vals[2] } else { self.fb.ins().ushr_imm_s(vals[2], 1) };
                let p = self.arr_slot(vals[1], i);
                let v = self.load_at(i64t, p, 24);
                if !borrowed {
                    self.emit_inc(v, 1);
                }
                return v;
            }
            _ => {}
        }
        let fast = self.fb.create_block();
        let slow = self.fb.create_block();
        let done = self.fb.create_block();
        self.fb.append_block_param(done, i64t);
        // 條件：(索引是純量且在範圍內) 且 (寫入時陣列獨佔)
        let (a, idx) = match op {
            ArrOp::GetBang => (vals[2], Some(vals[3])),
            ArrOp::Uset => (vals[1], None),
            ArrOp::Set => (vals[1], None),
            ArrOp::SetBang => (vals[1], Some(vals[2])),
            ArrOp::Push => (vals[1], None),
            _ => unreachable!(),
        };
        let mut ok = None;
        if let Some(ix) = idx {
            let sc = self.fb.ins().band_imm_s(ix, 1);
            let u = self.fb.ins().ushr_imm_s(ix, 1);
            let size = self.load_at(i64t, a, 8);
            let inb = self.fb.ins().icmp(IntCC::UnsignedLessThan, u, size);
            let inb = self.fb.ins().uextend(i64t, inb);
            ok = Some(self.fb.ins().band(sc, inb));
        }
        if op != ArrOp::GetBang {
            let rc = self.load_at(types::I32, a, 0);
            let ex = self.fb.ins().icmp_imm_s(IntCC::Equal, rc, 1);
            let mut ex = self.fb.ins().uextend(i64t, ex);
            if op == ArrOp::Push {
                let size = self.load_at(i64t, a, 8);
                let cap = self.load_at(i64t, a, 16);
                let room = self.fb.ins().icmp(IntCC::UnsignedLessThan, size, cap);
                let room = self.fb.ins().uextend(i64t, room);
                ex = self.fb.ins().band(ex, room);
            }
            ok = Some(match ok {
                Some(o) => self.fb.ins().band(o, ex),
                None => ex,
            });
        }
        let ok = ok.expect("條件");
        self.fb.ins().brif(ok, fast, &[], slow, &[]);

        self.fb.switch_to_block(fast);
        let r = match op {
            ArrOp::GetBang => {
                let u = self.fb.ins().ushr_imm_s(vals[3], 1);
                let p = self.arr_slot(a, u);
                let v = self.load_at(i64t, p, 24);
                if !borrowed {
                    self.emit_inc(v, 1);
                }
                v
            }
            ArrOp::Uset | ArrOp::Set | ArrOp::SetBang => {
                let u = if op == ArrOp::Uset { vals[2] } else { self.fb.ins().ushr_imm_s(vals[2], 1) };
                let v = vals[3];
                let p = self.arr_slot(a, u);
                let old = self.load_at(i64t, p, 24);
                self.store_at(v, p, 24);
                self.emit_dec(old);
                a
            }
            ArrOp::Push => {
                let size = self.load_at(i64t, a, 8);
                let p = self.arr_slot(a, size);
                self.store_at(vals[2], p, 24);
                let n1 = self.fb.ins().iadd_imm_s(size, 1);
                self.store_at(n1, a, 8);
                a
            }
            _ => unreachable!(),
        };
        self.fb.ins().jump(done, &[r.into()]);

        self.fb.switch_to_block(slow);
        let v = self.call_id(id, vals).expect("Array 運算有回傳值");
        self.fb.ins().jump(done, &[v.into()]);
        self.fb.switch_to_block(done);
        self.fb.block_params(done)[0]
    }

    fn use_var(&mut self, x: VarId) -> Value {
        let v = self.vmap[&x];
        self.fb.use_var(v)
    }

    fn arg(&mut self, a: &Arg) -> Value {
        match a {
            Arg::Var(x) => self.use_var(*x),
            Arg::Irrelevant => self.fb.ins().iconst(types::I64, 1),
        }
    }

    fn arg_vals(&mut self, args: &[Arg]) -> Vec<Value> {
        args.iter().map(|a| self.arg(a)).collect()
    }

    fn store_at(&mut self, v: Value, base: Value, off: u64) {
        self.fb.ins().store(MemFlagsData::trusted(), v, base, off as i32);
    }

    fn load_at(&mut self, ty: Type, base: Value, off: u64) -> Value {
        self.fb.ins().load(ty, MemFlagsData::trusted(), base, off as i32)
    }

    fn run(&mut self, body: &FnBody) -> Result<(), String> {
        let mut tys: HashMap<VarId, Type> = HashMap::new();
        for p in &self.params {
            tys.insert(p.x, cl(&p.ty)?);
        }
        collect_vars(body, &mut tys)?;
        // 依變數編號排序宣告（0.138 的 declare_var 依宣告順序配置 Variable 索引）
        let mut sorted: Vec<(VarId, Type)> = tys.iter().map(|(x, t)| (*x, *t)).collect();
        sorted.sort_by_key(|(x, _)| *x);
        for (x, t) in sorted {
            let v = self.fb.declare_var(t);
            self.vmap.insert(x, v);
        }

        let entry = self.fb.create_block();
        self.fb.append_block_params_for_function_params(entry);
        self.fb.switch_to_block(entry);
        let arg_vals: Vec<Value> = self.fb.block_params(entry).to_vec();

        self.header = self.fb.create_block();
        let ptys: Vec<Type> = self.params.iter().map(|p| cl(&p.ty)).collect::<Result<_, _>>()?;
        for t in &ptys {
            self.fb.append_block_param(self.header, *t);
        }
        self.pending_addr = Some(data_addr(&mut self.fb, self.module.data.pending, 0));
        let ba: Vec<BlockArg> = arg_vals.iter().map(|v| BlockArg::Value(*v)).collect();
        self.fb.ins().jump(self.header, &ba);
        self.fb.switch_to_block(self.header);
        let hv: Vec<Value> = self.fb.block_params(self.header).to_vec();
        for (i, v) in hv.into_iter().enumerate() {
            let x = self.params[i].x;
            self.fb.def_var(self.vmap[&x], v);
        }

        self.lower_body(body)?;
        self.fb.seal_all_blocks();
        Ok(())
    }

    fn lower_body(&mut self, body: &FnBody) -> Result<(), String> {
        match body {
            FnBody::VDecl { x, ty, e, b } => {
                // 自我尾呼叫：改成跳回函式開頭
                if let (Expr::Fap(c, args), FnBody::Ret(Arg::Var(r))) = (e, b.as_ref()) {
                    if r == x && *c == self.self_name && !self.is_const && args.len() == self.params.len() {
                        let vals: Vec<BlockArg> = self.arg_vals(args).iter().map(|v| BlockArg::Value(*v)).collect();
                        let h = self.header;
                        self.fb.ins().jump(h, &vals);
                        return Ok(());
                    }
                }
                let mut v = self.lower_expr(e, ty)?;
                let checked = match e {
                    Expr::Fap(c, _) => !self.cannot_raise(c),
                    Expr::Ap(..) => true,
                    _ => false,
                };
                if checked {
                    v = self.check_call(v, b);
                }
                self.fb.def_var(self.vmap[x], v);
                self.lower_body(b)
            }
            FnBody::JDecl { j, params, v, b } => {
                let tys: Vec<Type> = params.iter().map(|p| cl(&p.ty)).collect::<Result<_, _>>()?;
                let jb = self.fb.create_block();
                for t in &tys {
                    self.fb.append_block_param(jb, *t);
                }
                self.jps.insert(*j, (jb, tys));
                self.lower_body(b)?;
                self.fb.switch_to_block(jb);
                let pv: Vec<Value> = self.fb.block_params(jb).to_vec();
                for (p, val) in params.iter().zip(pv) {
                    self.fb.def_var(self.vmap[&p.x], val);
                }
                self.lower_body(v)
            }
            FnBody::Set { x, i, y, b } => {
                let p = self.use_var(*x);
                let w = self.arg(y);
                self.store_at(w, p, 8 + 8 * i);
                self.lower_body(b)
            }
            FnBody::SetTag { x, cidx, b } => {
                let p = self.use_var(*x);
                let c = self.fb.ins().iconst(types::I8, *cidx as i64);
                self.store_at(c, p, 7);
                self.lower_body(b)
            }
            FnBody::USet { x, i, y, b } => {
                let p = self.use_var(*x);
                let w = self.use_var(*y);
                self.store_at(w, p, 8 + 8 * i);
                self.lower_body(b)
            }
            FnBody::SSet { x, i, offset, y, b, .. } => {
                let p = self.use_var(*x);
                let w = self.use_var(*y);
                self.store_at(w, p, 8 + 8 * i + offset);
                self.lower_body(b)
            }
            FnBody::Inc { x, n, b, .. } => {
                let v = self.use_var(*x);
                self.emit_inc(v, *n);
                self.lower_body(b)
            }
            FnBody::Dec { x, n, b, .. } => {
                // `dec x n`：減 n 次（原本只減一次）
                let v = self.use_var(*x);
                for _ in 0..(*n).max(1) {
                    self.emit_dec(v);
                }
                self.lower_body(b)
            }
            FnBody::Del { x, b } => {
                let v = self.use_var(*x);
                // 第二個參數：所在函式名（除錯模式下錯誤的 del 會印出來）
                let name = format!("{}\0", self.self_name);
                let w = pool_bytes(&mut self.fb, self.module, name.as_bytes());
                self.rt("del", &[v, w]);
                self.lower_body(b)
            }
            FnBody::Case { tid, x, xty, alts }
                if tid.to_string() == "EStateM.Result" || io_result_error_cidx(alts).is_some() =>
            {
                let blk = self.case_block(body);
                let cur = self.use_var(*x);
                self.fb.ins().jump(blk, &[cur.into()]);
                self.fb.switch_to_block(blk);
                let scrut = self.fb.block_params(blk)[0];
                self.fb.def_var(self.vmap[x], scrut);
                self.lower_case(*x, xty, alts)
            }
            FnBody::Case { x, xty, alts, .. } => self.lower_case(*x, xty, alts),
            FnBody::Ret(a) => {
                let v = self.arg(a);
                self.fb.ins().return_(&[v]);
                Ok(())
            }
            FnBody::Jmp(j, ys) => {
                let (jb, _) = self
                    .jps
                    .get(j)
                    .cloned()
                    .ok_or_else(|| format!("未宣告的 join point block_{j}"))?;
                let vals: Vec<BlockArg> = self.arg_vals(ys).iter().map(|v| BlockArg::Value(*v)).collect();
                self.fb.ins().jump(jb, &vals);
                Ok(())
            }
            FnBody::Unreachable => {
                let msg = format!("執行到不可達的程式碼（unreachable，在 {}）", self.self_name);
                self.raise_and_return(&msg);
                Ok(())
            }
        }
    }

    fn lower_case(&mut self, x: VarId, xty: &IrType, alts: &[Alt]) -> Result<(), String> {
        let xv = self.use_var(x);
        let tag: Value = if is_obj(xty) {
            // 裝箱純量：標籤即值；否則讀取標頭的 tag 欄位
            let join = self.fb.create_block();
            self.fb.append_block_param(join, types::I64);
            let sc = self.fb.create_block();
            let ob = self.fb.create_block();
            let low = self.fb.ins().band_imm_s(xv, 1);
            self.fb.ins().brif(low, sc, &[], ob, &[]);
            self.fb.switch_to_block(sc);
            let t1 = self.fb.ins().ushr_imm_s(xv, 1);
            self.fb.ins().jump(join, &[t1.into()]);
            self.fb.switch_to_block(ob);
            let t8 = self.load_at(types::I8, xv, 7);
            let t2 = self.fb.ins().uextend(types::I64, t8);
            self.fb.ins().jump(join, &[t2.into()]);
            self.fb.switch_to_block(join);
            self.fb.block_params(join)[0]
        } else {
            let t = cl(xty)?;
            if t == types::I64 {
                xv
            } else {
                self.fb.ins().uextend(types::I64, xv)
            }
        };

        let mut default: Option<&FnBody> = None;
        for alt in alts {
            match alt {
                Alt::Ctor(info, body) => {
                    let yes = self.fb.create_block();
                    let no = self.fb.create_block();
                    let c = self.fb.ins().icmp_imm_s(IntCC::Equal, tag, info.cidx as i64);
                    self.fb.ins().brif(c, yes, &[], no, &[]);
                    self.fb.switch_to_block(yes);
                    self.lower_body(body)?;
                    self.fb.switch_to_block(no);
                }
                Alt::Default(body) => default = Some(body),
            }
        }
        match default {
            Some(body) => self.lower_body(body),
            None => {
                self.raise_and_return("case 沒有符合的分支");
                Ok(())
            }
        }
    }

    fn lower_expr(&mut self, e: &Expr, ty: &IrType) -> Result<Value, String> {
        let i = types::I64;
        Ok(match e {
            Expr::Ctor(info, args) => {
                if info.size == 0 && info.usize == 0 && info.ssize == 0 {
                    // 沒有欄位的建構子是裝箱純量
                    self.fb.ins().iconst(i, rt::box_nat(info.cidx) as i64)
                } else {
                    let p = {
                        let c = |v: u64| u32::try_from(v).unwrap_or(u32::MAX);
                        self.alloc_ctor_inline(c(info.cidx), c(info.size), c(info.usize * 8 + info.ssize))
                    };
                    for (k, a) in args.iter().enumerate() {
                        let v = self.arg(a);
                        self.store_at(v, p, 8 + 8 * k as u64);
                    }
                    p
                }
            }
            Expr::Reset(n, x) => {
                let v = self.use_var(*x);
                let k = self.fb.ins().iconst(i, *n as i64);
                self.rt_val("reset", &[v, k])
            }
            Expr::Reuse { x, info, update_header, args } => {
                let v = self.use_var(*x);
                let tag = self.fb.ins().iconst(i, info.cidx as i64);
                let nobj = self.fb.ins().iconst(i, info.size as i64);
                let ssz = self.fb.ins().iconst(i, (info.usize * 8 + info.ssize) as i64);
                let upd = self.fb.ins().iconst(i, *update_header as i64);
                let p = self.rt_val("reuse", &[v, tag, nobj, ssz, upd]);
                for (k, a) in args.iter().enumerate() {
                    let w = self.arg(a);
                    self.store_at(w, p, 8 + 8 * k as u64);
                }
                p
            }
            Expr::Proj(k, x) | Expr::UProj(k, x) => {
                let p = self.use_var(*x);
                self.load_at(i, p, 8 + 8 * k)
            }
            Expr::SProj(n, off, x) => {
                let p = self.use_var(*x);
                let t = cl(ty)?;
                self.load_at(t, p, 8 + 8 * n + off)
            }
            Expr::Fap(c, args) => {
                let vals = self.arg_vals(args);
                let id = *self
                    .sh
                    .fns
                    .get(c)
                    .ok_or_else(|| format!("未編譯的宣告: {c}"))?;
                if vals.len() == 2 {
                    if let Some(op) = nat_fast_op(c) {
                        if self.sh.prog.get(c).is_some_and(|d| matches!(d.kind, DeclKind::Extern)) {
                            return Ok(self.nat_fast(op, vals[0], vals[1], id));
                        }
                    }
                }
                if let Some(v) = self.scalar_fast(c, &vals) {
                    return Ok(v);
                }
                if let Some(v) = self.conv_fast(c, &vals, id) {
                    return Ok(v);
                }
                if let Some((op, borrowed)) = arr_fast_op(c, vals.len()) {
                    if self.sh.prog.get(c).is_some_and(|d| matches!(d.kind, DeclKind::Extern)) && arr_inline_enabled() {
                        return Ok(self.arr_fast(op, borrowed, &vals, id));
                    }
                }
                // 小函式：產生直接呼叫，函式降階完再由 `inline_calls` 內嵌（惰性編譯時也不經過位址槽）
                if self.inline && *c != self.self_name && self.module.decls.get_function_decl(id).name.as_deref() == Some(&format!("fn:{c}")) && self.sh.prog.inlinable(c) {
                    self.inline_calls.insert(id.as_u32(), c.clone());
                    let r = self.fref(id);
                    let inst = self.fb.ins().call(r, &vals);
                    return self.fb.inst_results(inst).first().copied().ok_or_else(|| format!("{c}: 沒有回傳值"));
                }
                // 常數（無參數）呼叫的是取值函式，參數為空，正好符合
                self.call_id(id, &vals).ok_or_else(|| format!("{c}: 沒有回傳值"))?
            }
            Expr::Pap(c, args) => {
                let id = *self
                    .sh
                    .fns
                    .get(c)
                    .ok_or_else(|| format!("未編譯的宣告: {c}"))?;
                let arity = self
                    .sh
                    .prog
                    .arity(c)
                    .ok_or_else(|| format!("找不到宣告: {c}"))?;
                let target = if arity > MAX_CLOSURE_ARGS { self.sh.arrs.get(c).copied().unwrap_or(id) } else { id };
                let addr = match self.sh.lazy_slot(target) {
                    Some(k) => emit_lazy_addr(&mut self.fb, self.module, self.sh, k),
                    None => {
                        let r = import_func_with(self.module, target, self.fb.func, false);
                        self.fb.ins().func_addr(i, r)
                    }
                };
                let ar = self.fb.ins().iconst(i, arity as i64);
                let nf = self.fb.ins().iconst(i, args.len() as i64);
                let clo = self.rt_val("closure", &[addr, ar, nf]);
                for (k, a) in args.iter().enumerate() {
                    let v = self.arg(a);
                    self.store_at(v, clo, 24 + 8 * k as u64);
                }
                clo
            }
            Expr::Ap(x, args) => {
                let f = self.use_var(*x);
                let vals = self.arg_vals(args);
                if (1..=AP_FAST_ARGS).contains(&vals.len()) && ap_fast_enabled() {
                    return Ok(self.ap_fast(f, &vals));
                }
                let n = vals.len().max(1) as u32;
                let slot = self
                    .fb
                    .create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 8 * n, 0));
                let base = self.fb.ins().stack_addr(i, slot, 0);
                for (k, v) in vals.iter().enumerate() {
                    self.store_at(*v, base, 8 * k as u64);
                }
                let cnt = self.fb.ins().iconst(i, vals.len() as i64);
                self.rt_val("apply", &[f, cnt, base])
            }
            Expr::Box(src, x) => {
                let v = self.use_var(*x);
                match src {
                    IrType::UInt8 | IrType::UInt16 | IrType::UInt32 => {
                        let e64 = self.fb.ins().uextend(i, v);
                        let sh = self.fb.ins().ishl_imm_s(e64, 1);
                        self.fb.ins().bor_imm_s(sh, 1)
                    }
                    IrType::UInt64 | IrType::USize | IrType::Float => {
                        let o = self.alloc_ctor_inline(0, 0, 8);
                        self.store_at(v, o, 8);
                        o
                    }
                    IrType::Float32 => self.rt_val("box_f32", &[v]),
                    _ => v,
                }
            }
            Expr::Unbox(x) => {
                let v = self.use_var(*x);
                match ty {
                    IrType::UInt8 | IrType::UInt16 | IrType::UInt32 => {
                        let sh = self.fb.ins().ushr_imm_s(v, 1);
                        self.fb.ins().ireduce(cl(ty)?, sh)
                    }
                    // 裝箱的 UInt64/USize/Float/Float32：建構子（0 個物件欄位）的純量區 @8（同 lean.h）
                    IrType::UInt64 | IrType::USize => self.load_at(types::I64, v, 8),
                    IrType::Float => self.load_at(types::F64, v, 8),
                    IrType::Float32 => self.load_at(types::F32, v, 8),
                    _ => v,
                }
            }
            Expr::Lit(LitVal::Num(n)) => {
                if is_obj(ty) {
                    match n.to_u64() {
                        Some(v) if v <= rt::MAX_SMALL_NAT => self.fb.ins().iconst(i, rt::box_nat(v) as i64),
                        _ => {
                            // 大數：limb 永久保存，執行期建立大數物件
                            let limbs = n.to_u64_digits();
                            let bytes: Vec<u8> = limbs.iter().flat_map(|l| l.to_ne_bytes()).collect();
                            let ptr = pool_bytes(&mut self.fb, self.module, &bytes);
                            let len = self.fb.ins().iconst(i, limbs.len() as i64);
                            self.rt_val("mk_big", &[ptr, len])
                        }
                    }
                } else {
                    let v = n.to_u64().ok_or("標量字面值超過 64 位元")?;
                    self.fb.ins().iconst(cl(ty)?, v as i64)
                }
            }
            Expr::Lit(LitVal::Str(s)) => {
                // 字串常數的位元組永久保存（程式碼產生時配置，不釋放）
                let ptr = pool_bytes(&mut self.fb, self.module, s.as_bytes());
                let len = self.fb.ins().iconst(i, s.len() as i64);
                self.rt_val("mk_string", &[ptr, len])
            }
            Expr::IsShared(x) => {
                // 內聯（同 rt_is_shared）：純量視為共享；否則 rc != 1
                let v = self.use_var(*x);
                let obj = self.fb.create_block();
                let done = self.fb.create_block();
                self.fb.append_block_param(done, types::I8);
                let low = self.fb.ins().band_imm_s(v, 1);
                let one = self.fb.ins().iconst(types::I8, 1);
                self.fb.ins().brif(low, done, &[one.into()], obj, &[]);
                self.fb.switch_to_block(obj);
                let rc = self.load_at(types::I32, v, 0);
                let r = self.fb.ins().icmp_imm_s(IntCC::NotEqual, rc, 1);
                self.fb.ins().jump(done, &[r.into()]);
                self.fb.switch_to_block(done);
                self.fb.block_params(done)[0]
            }
        })
    }
}

/// 定義一個函式本體（一般函式，或常數的取值本體）。
#[allow(clippy::too_many_arguments)]
fn define_body(
    module: &mut JITModule,
    ctx: &mut Context,
    fbctx: &mut FunctionBuilderContext,
    sh: &Shared,
    name: &Name,
    params: &[Param],
    result: &IrType,
    body: &FnBody,
    id: FuncId,
    is_const: bool,
) -> Result<(), String> {
    build_body(Env::of(module), ctx, fbctx, sh, name, params, result, body, is_const)?;
    define_ctx(module, ctx, id, &format!("{name}"))?;
    Ok(())
}

/// 把一個函式本體降階成 `ctx.func` 中的 Cranelift IR；小函式的呼叫內嵌到這裡（v1.38）。
#[allow(clippy::too_many_arguments)]
fn build_body(
    module: Env,
    ctx: &mut Context,
    fbctx: &mut FunctionBuilderContext,
    sh: &Shared,
    name: &Name,
    params: &[Param],
    result: &IrType,
    body: &FnBody,
    is_const: bool,
) -> Result<(), String> {
    let inline = inline_enabled();
    let calls = lower_body(module, ctx, fbctx, sh, name, params, result, body, is_const, inline)?;
    if calls.is_empty() {
        return Ok(());
    }
    match inline_calls(module, ctx, sh, &calls) {
        Ok(()) => Ok(()),
        Err(e) => {
            // 內嵌失敗（例如被呼叫的函式降階失敗）：改成一般的呼叫重新降階
            if std::env::var_os("RUOLEAN_INLINE_DEBUG").is_some() {
                eprintln!("內嵌失敗（{name}）: {e}");
            }
            ctx.clear();
            lower_body(module, ctx, fbctx, sh, name, params, result, body, is_const, false).map(|_| ())
        }
    }
}

/// 降階一個函式本體；回傳要內嵌的直接呼叫目標（`inline` 為 false 時一定是空的）。
#[allow(clippy::too_many_arguments)]
fn lower_body(
    module: Env,
    ctx: &mut Context,
    fbctx: &mut FunctionBuilderContext,
    sh: &Shared,
    name: &Name,
    params: &[Param],
    result: &IrType,
    body: &FnBody,
    is_const: bool,
    inline: bool,
) -> Result<HashMap<u32, Name>, String> {
    ctx.func.signature = signature_cc(module.isa.default_call_conv(), params, result)?;
    let fb = FunctionBuilder::new(&mut ctx.func, fbctx);
    let mut l = Lower {
        fb,
        module,
        sh,
        self_name: name.clone(),
        is_const,
        ret: result.clone(),
        params: params.to_vec(),
        header: Block::from_u32(0),
        pending_addr: None,
        refs: HashMap::new(),
        jps: HashMap::new(),
        case_blocks: HashMap::new(),
        vmap: HashMap::new(),
        inline,
        inline_calls: HashMap::new(),
    };
    l.run(body).map_err(|e| format!("{name}: {e}"))?;
    let calls = std::mem::take(&mut l.inline_calls);
    l.fb.finalize(module.isa.frontend_config());
    Ok(calls)
}

thread_local! {
    /// 被內嵌函式的 Cranelift IR（以編譯代數與 FuncId 為鍵；同一執行緒的後續函式共用）
    static INLINE_BODIES: std::cell::RefCell<(usize, HashMap<u32, std::rc::Rc<cranelift_codegen::ir::Function>>)> =
        std::cell::RefCell::new((usize::MAX, HashMap::new()));
}

/// 把 `ctx.func` 中對 `calls` 的直接呼叫內嵌（一層：被內嵌函式自己的呼叫不再內嵌）。
fn inline_calls(module: Env, ctx: &mut Context, sh: &Shared, calls: &HashMap<u32, Name>) -> Result<(), String> {
    // 先準備好所有被呼叫函式的 IR
    let mut bodies: HashMap<u32, std::rc::Rc<cranelift_codegen::ir::Function>> = HashMap::new();
    INLINE_BODIES.with(|c| -> Result<(), String> {
        let mut c = c.borrow_mut();
        if c.0 != sh.gen || c.1.len() > 20_000 {
            *c = (sh.gen, HashMap::new());
        }
        for (&k, n) in calls {
            if let Some(f) = c.1.get(&k) {
                bodies.insert(k, f.clone());
                continue;
            }
            let d = sh.prog.decl_for_lowering(n)?.ok_or_else(|| format!("找不到 IR 宣告: {n}"))?;
            let DeclKind::Fn(body) = &d.kind else { return Err(format!("{n} 不是函式")) };
            let mut cctx = Context::new();
            let mut fbc = FunctionBuilderContext::new();
            lower_body(module, &mut cctx, &mut fbc, sh, n, &d.params, &d.result, body, false, false)?;
            let f = std::rc::Rc::new(cctx.func);
            c.1.insert(k, f.clone());
            bodies.insert(k, f);
        }
        Ok(())
    })?;
    struct Inliner<'x> {
        bodies: &'x HashMap<u32, std::rc::Rc<cranelift_codegen::ir::Function>>,
        done: usize,
    }
    impl cranelift_codegen::inline::Inline for Inliner<'_> {
        fn inline(
            &mut self,
            caller: &cranelift_codegen::ir::Function,
            _inst: cranelift_codegen::ir::Inst,
            _op: cranelift_codegen::ir::Opcode,
            callee: FuncRef,
            _args: &[Value],
        ) -> cranelift_codegen::inline::InlineCommand<'_> {
            use cranelift_codegen::inline::InlineCommand;
            let cranelift_codegen::ir::ExternalName::User(r) = &caller.dfg.ext_funcs[callee].name else {
                return InlineCommand::KeepCall;
            };
            let idx = caller.params.user_named_funcs()[*r].index;
            match self.bodies.get(&idx) {
                Some(f) => {
                    self.done += 1;
                    InlineCommand::Inline { callee: std::borrow::Cow::Borrowed(&**f), visit_callee: false }
                }
                None => InlineCommand::KeepCall,
            }
        }
    }
    let mut inl = Inliner { bodies: &bodies, done: 0 };
    ctx.inline(&mut inl).map_err(|e| format!("{e:?}"))?;
    INLINED.fetch_add(inl.done, std::sync::atomic::Ordering::Relaxed);
    Ok(())
}

/// 內嵌過的呼叫數（`RUOLEAN_TIMING`）。
pub static INLINED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// `initialize` 常數的本體：以世界參數呼叫初始化函式，取出 IO 結果的值（錯誤則設定執行期錯誤）。
fn define_init_body(
    module: &mut JITModule,
    ctx: &mut Context,
    fbctx: &mut FunctionBuilderContext,
    result: &IrType,
    id: FuncId,
    init: FuncId,
    rts: &HashMap<&'static str, FuncId>,
) -> Result<(), String> {
    ctx.func.signature = signature(module, &[], result)?;
    {
        let mut fb = FunctionBuilder::new(&mut ctx.func, fbctx);
        let entry = fb.create_block();
        fb.switch_to_block(entry);
        let w = fb.ins().iconst(types::I64, 1); // 世界：裝箱的 0
        let fr = module.declare_func_in_func(init, fb.func);
        let call = fb.ins().call(fr, &[w]);
        let r = fb.inst_results(call)[0];
        let hr = module.declare_func_in_func(rts["init_value"], fb.func);
        let c2 = fb.ins().call(hr, &[r]);
        let v = fb.inst_results(c2)[0];
        // 結果型別若是純量（例如 initialize n : UInt8），取出裝箱值
        let out = match cl(result)? {
            types::I64 => v,
            t if t.is_int() => {
                let sh = fb.ins().ushr_imm_s(v, 1);
                fb.ins().ireduce(t, sh)
            }
            _ => v,
        };
        fb.ins().return_(&[out]);
        fb.seal_all_blocks();
        fb.finalize(module.target_config());
    }
    define_ctx(module, ctx, id, "初始化本體")?;
    Ok(())
}

/// 定義常數的取值函式：第一次呼叫時計算、快取，並把結果標記為持久。
fn define_getter(
    module: &mut JITModule,
    ctx: &mut Context,
    fbctx: &mut FunctionBuilderContext,
    sh: &Shared,
    result: &IrType,
    id: FuncId,
    body_id: FuncId,
) -> Result<(), String> {
    build_getter(Env::of(module), ctx, fbctx, sh, result, body_id)?;
    define_ctx(module, ctx, id, "取值函式")?;
    Ok(())
}

/// 常數的取值函式：第一次呼叫時執行本體並快取（只讀模組的宣告表，可以平行建構）。
fn build_getter(
    module: Env,
    ctx: &mut Context,
    fbctx: &mut FunctionBuilderContext,
    sh: &Shared,
    result: &IrType,
    body_id: FuncId,
) -> Result<(), String> {
    let i = types::I64;
    let t = cl(result)?;
    ctx.func.signature = signature_cc(module.isa.default_call_conv(), &[], result)?;
    // 快取格放在常數池，以本體的名稱識別（機器碼快取載入時仍指向同一格）
    let bname = module.decls.get_function_decl(body_id).name.clone().unwrap_or_default();
    let val_cell = crate::codecache::named_cell(&format!("{}:val:{bname}", sh.gen));
    let flag_cell = crate::codecache::named_cell(&format!("{}:flag:{bname}", sh.gen));
    let obj = is_obj(result);
    {
        let mut fb = FunctionBuilder::new(&mut ctx.func, fbctx);
        let entry = fb.create_block();
        let done = fb.create_block();
        fb.append_block_param(done, t);
        let comp = fb.create_block();
        fb.switch_to_block(entry);
        // 多執行緒（Task）可能同時第一次取值：先讀旗標、fence（acquire）後才讀值；
        // 寫入端先寫值、fence（release）後才設旗標。兩個執行緒同時計算時各自得到有效值
        //（值已標為永久物件，晚到的那份只是不被快取）。
        let fa = data_addr(&mut fb, module.data.pool, 8 * flag_cell as i64);
        let flag = fb.ins().load(i, MemFlagsData::trusted(), fa, 0);
        let va = data_addr(&mut fb, module.data.pool, 8 * val_cell as i64);
        let hit = fb.create_block();
        fb.ins().brif(flag, hit, &[], comp, &[]);

        fb.switch_to_block(hit);
        fb.ins().fence();
        let cached = fb.ins().load(t, MemFlagsData::trusted(), va, 0);
        fb.ins().jump(done, &[cached.into()]);

        fb.switch_to_block(comp);
        let inst = match sh.lazy_slot(body_id) {
            Some(k) => {
                let p = emit_lazy_addr(&mut fb, module, sh, k);
                let sig = fb.import_signature(module.decls.get_function_decl(body_id).signature.clone());
                fb.ins().call_indirect(sig, p, &[])
            }
            None => {
                let bref = import_func(module, body_id, fb.func);
                fb.ins().call(bref, &[])
            }
        };
        let v = fb.inst_results(inst)[0];
        // 本體失敗時不快取，直接把錯誤往上回傳
        let pr = sh.rts["pending"];
        let pref = import_func(module, pr, fb.func);
        let pinst = fb.ins().call(pref, &[]);
        let pend = fb.inst_results(pinst)[0];
        let errb = fb.create_block();
        let okb = fb.create_block();
        fb.ins().brif(pend, errb, &[], okb, &[]);
        fb.switch_to_block(errb);
        let dflt = if obj { fb.ins().iconst(i, 1) } else { zero_of(&mut fb, t) };
        fb.ins().return_(&[dflt]);
        fb.switch_to_block(okb);
        if obj {
            let mp = sh.rts["mark_persistent"];
            let r = import_func(module, mp, fb.func);
            fb.ins().call(r, &[v]);
        }
        fb.ins().store(MemFlagsData::trusted(), v, va, 0);
        fb.ins().fence();
        let one = fb.ins().iconst(i, 1);
        fb.ins().store(MemFlagsData::trusted(), one, fa, 0);
        fb.ins().jump(done, &[v.into()]);

        fb.switch_to_block(done);
        let r = fb.block_params(done)[0];
        fb.ins().return_(&[r]);
        fb.seal_all_blocks();
        fb.finalize(module.isa.frontend_config());
    }
    Ok(())
}

/// 嚴格編譯：若有未實作的外部函式，回傳錯誤並列出名稱（不會等到執行時才失敗）。
pub fn compile(prog: &Program, roots: &[Name]) -> Result<Compiled, String> {
    compile_native(prog, roots, &HashMap::new())
}

/// 編譯，並把 `native` 中的符號位址（來自 dlsym 的 dylib）當作外部函式實作。
pub fn compile_native(
    prog: &Program,
    roots: &[Name],
    native: &HashMap<String, usize>,
) -> Result<Compiled, String> {
    compile_with(prog, roots, false, native, false)
}

/// 同 `compile_native`，但函式第一次被呼叫時才編譯（v1.18）。每個行程只能用一次
///（之後的呼叫退回一般編譯）；程式要活到行程結束。
pub fn compile_native_lazy(
    prog: &'static Program,
    roots: &[Name],
    native: &HashMap<String, usize>,
    lenient: bool,
) -> Result<Compiled, String> {
    compile_with(prog, roots, lenient, native, true)
}

/// 寬鬆編譯＋dylib 符號：未實作的外部函式變成 stub（被呼叫時才設定執行期錯誤）。
pub fn compile_native_lenient(prog: &Program, roots: &[Name], native: &HashMap<String, usize>) -> Result<Compiled, String> {
    compile_with(prog, roots, true, native, false)
}

/// 寬鬆編譯：未實作的外部函式變成 stub，被呼叫時才設定「未實作」的執行期錯誤。
pub fn compile_lenient(prog: &Program, roots: &[Name]) -> Result<Compiled, String> {
    compile_with(prog, roots, true, &HashMap::new(), false)
}

/// 行程目前的實體記憶體用量（macOS 的 phys_footprint，與「活動監視器」的「記憶體」欄相同）；
/// 其他平台回傳 `None`。
pub fn phys_footprint() -> Option<u64> {
    #[cfg(target_os = "macos")]
    {
        extern "C" {
            fn proc_pid_rusage(pid: i32, flavor: i32, buffer: *mut u64) -> i32;
        }
        // rusage_info_v2：uuid（16 位元組）之後依序是 user_time、system_time、pkg_idle_wkups、
        // interrupt_wkups、pageins、wired_size、resident_size、phys_footprint …（都是 u64）
        let mut buf = [0u64; 64];
        let r = unsafe { proc_pid_rusage(std::process::id() as i32, 2, buf.as_mut_ptr()) };
        if r == 0 {
            return Some(buf[2 + 7]);
        }
    }
    None
}

/// 行程到目前為止的最大 phys_footprint（`rusage_info_v4` 的 lifetime_max_phys_footprint，與
/// `/usr/bin/time -l` 的 peak memory footprint 相同）；其他平台回傳 `None`。
pub fn peak_footprint() -> Option<u64> {
    #[cfg(target_os = "macos")]
    {
        extern "C" {
            fn proc_pid_rusage(pid: i32, flavor: i32, buffer: *mut u64) -> i32;
        }
        let mut buf = [0u64; 64];
        let r = unsafe { proc_pid_rusage(std::process::id() as i32, 4, buf.as_mut_ptr()) };
        if r == 0 {
            return Some(buf[30]);
        }
    }
    None
}

/// `RUOLEAN_TIMING` 的記憶體註記（「［記憶體 123 MB，峰值 456 MB］」）。
pub fn footprint_note() -> String {
    match (phys_footprint(), peak_footprint()) {
        (Some(b), Some(p)) => format!("［記憶體 {} MB，峰值 {} MB］", b >> 20, p >> 20),
        (Some(b), None) => format!("［記憶體 {} MB］", b >> 20),
        _ => String::new(),
    }
}

/// `RUOLEAN_TIMING`：函式本體在 Cranelift 程式碼產生（`define_function`）花的時間。
static CODEGEN_NS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub fn phase(name: &str, t: &mut std::time::Instant) {
    if std::env::var_os("RUOLEAN_TIMING").is_some() {
        eprintln!("[timing]   {name} {:?}{}", t.elapsed(), footprint_note());
    }
    *t = std::time::Instant::now();
}

/// 可達性走訪的結果。
struct Reach {
    order: Vec<Name>,
    aliases: HashMap<Name, Name>,
    lean_natives: HashMap<Name, usize>,
    init_decls: HashMap<Name, Name>,
    meta: HashMap<Name, crate::reachcache::Meta>,
    missing: Vec<String>,
}

/// 走訪可達宣告（BFS），或從 [`reachcache`](crate::reachcache) 重放（暖啟動）。
fn collect_reach(
    prog: &Program,
    roots: &[Name],
    lenient: bool,
    lazy: bool,
    native: &HashMap<String, usize>,
) -> Result<Reach, String> {
    let key = crate::reachcache::plan_key(prog, roots, lenient, lazy, native);
    if let Some(p) = crate::reachcache::load(key) {
        let mut lean_natives = HashMap::new();
        let mut ok = true;
        for (n, sym) in p.lean_natives {
            match crate::leanmode::symbol(&sym) {
                Some(a) => {
                    lean_natives.insert(n, a);
                }
                None => {
                    ok = false;
                    break;
                }
            }
        }
        if ok {
            prog.clear_infos();
            return Ok(Reach {
                order: p.order,
                aliases: p.aliases.into_iter().collect(),
                lean_natives,
                init_decls: p.init_decls.into_iter().collect(),
                meta: p.meta.into_iter().collect(),
                missing: p.missing,
            });
        }
    }

    let mut p = crate::reachcache::Plan::default();
    let mut order: Vec<Name> = Vec::new();
    let mut seen: HashSet<Name> = HashSet::new();
    let mut queue: VecDeque<Name> = roots.iter().cloned().collect();
    let mut aliases: HashMap<Name, Name> = HashMap::new();
    let mut lean_natives: HashMap<Name, usize> = HashMap::new();
    let mut init_decls: HashMap<Name, Name> = HashMap::new();
    let mut meta: HashMap<Name, crate::reachcache::Meta> = HashMap::new();
    // 逐層走訪（與 FIFO 的 BFS 順序相同）：每一層的宣告摘要平行解碼，不保留解碼後的 IR（v1.30）
    let mut layer: Vec<Name> = queue.drain(..).collect();
    while !layer.is_empty() {
        let cand: Vec<Name> = layer.iter().filter(|n| !seen.contains(*n)).cloned().collect();
        let infos: HashMap<Name, Option<std::sync::Arc<DeclInfo>>> = cand.iter().cloned().zip(prog.infos(&cand)?).collect();
        let mut next: Vec<Name> = Vec::new();
        for n in std::mem::take(&mut layer) {
            if !seen.insert(n.clone()) {
                continue;
            }
            let info = infos.get(&n).cloned().flatten().ok_or_else(|| format!("找不到 IR 宣告: {n}"))?;
            meta.insert(
                n.clone(),
                crate::reachcache::Meta { params: info.params.clone(), result: info.result.clone(), is_extern: info.is_extern },
            );
            // Lean 執行期模式：工具鏈的宣告直接連到 libleanshared 中編譯好、已初始化的版本（不編譯其本體）
            if let Some(a) = lean_native_symbol(prog, &n, info.params.len()) {
                let sym = prog.export_name(&n).unwrap_or_else(|| crate::name::mangle(&n, "l_"));
                lean_natives.insert(n.clone(), a);
                p.lean_natives.push((n.clone(), sym));
                order.push(n);
                continue;
            }
            if info.is_extern {
                // 前向宣告（例如 `@[extern "lean_run_init_attrs"] opaque runInitAttrs`，本體在別的模組以
                // `@[export lean_run_init_attrs]` 定義）：JIT 工具鏈時一定要呼叫 JIT 的版本，
                // libleanshared 的原生版本讀寫的是原生那一份全域狀態
                if crate::leanmode::jit_toolchain() {
                    // 參數（個數、型別、借用標記）要一致；例如有 `◾` 型別參數的 extern 與其 export 定義不同。
                    // `obj` 與 `tobj` 在 C 裡都是 `lean_object*`，視為相同（例如以 opaque 型別宣告的
                    // `@[extern "lean_shell_main"]`，參數是 `tobj`，`Lean.Shell` 的定義是 `obj`）
                    let obj_like = |t: &IrType| matches!(t, IrType::Object | IrType::TObject);
                    let same_ty = |a: &IrType, b: &IrType| a == b || (obj_like(a) && obj_like(b));
                    let same = |t: &Name| {
                        prog.get(t).is_some_and(|td| {
                            td.params.len() == info.params.len()
                                && td.params.iter().zip(&info.params).all(|(a, b)| same_ty(&a.ty, &b.ty) && a.borrow == b.borrow)
                        })
                    };
                    if let Some(t) = prog.export_target(&prog.extern_symbol(&n)).filter(|t| same(t)) {
                        aliases.insert(n.clone(), t.clone());
                        p.aliases.push((n.clone(), t.clone()));
                        next.push(t.clone());
                        order.push(n);
                        continue;
                    }
                }
                if extern_impl(prog, &n).is_none() && !native.contains_key(&n.to_string()) {
                    match prog.export_target(&prog.extern_symbol(&n)) {
                        Some(t) => {
                            aliases.insert(n.clone(), t.clone());
                            p.aliases.push((n.clone(), t.clone()));
                            next.push(t.clone());
                        }
                        None => p.missing.push(n.to_string()),
                    }
                }
            } else {
                // `initialize x : T ← act`：x 的本體是 ⊥，值由初始化函式產生
                if info.params.is_empty() && info.unreachable {
                    if let Some(f) = prog.init_fn(&n).cloned() {
                        init_decls.insert(n.clone(), f.clone());
                        p.init_decls.push((n.clone(), f.clone()));
                        next.push(f.clone());
                        order.push(n);
                        continue;
                    }
                }
                next.extend(info.callees.iter().cloned());
            }
            order.push(n);
        }
        layer = next;
    }
    prog.clear_infos();
    p.order = order.clone();
    p.meta = meta.iter().map(|(n, m)| (n.clone(), m.clone())).collect();
    crate::reachcache::store(key, &p);
    Ok(Reach { order, aliases, lean_natives, init_decls, meta, missing: p.missing })
}

fn compile_with(
    prog: &Program,
    roots: &[Name],
    lenient: bool,
    native: &HashMap<String, usize>,
    lazy: bool,
) -> Result<Compiled, String> {
    let r = compile_with_inner(prog, roots, lenient, native, lazy);
    if r.is_err() {
        // 中途出錯時沒有走到 finalize：讓這條執行緒回到可執行（見 `jitmem`）
        crate::jitmem::exec_mode();
    }
    r
}

fn compile_with_inner(
    prog: &Program,
    roots: &[Name],
    lenient: bool,
    native: &HashMap<String, usize>,
    lazy: bool,
) -> Result<Compiled, String> {
    let gen = COMPILE_GEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let mut tph = std::time::Instant::now();
    // 1. 收集可達宣告（暖啟動時直接重放 `reachcache` 的結果，不解碼 IR）
    let Reach { order, aliases, lean_natives, init_decls, meta, missing } =
        collect_reach(prog, roots, lenient, lazy, native)?;
    if !missing.is_empty() && !lenient {
        return Err(format!("缺少外部函式實作: {}", missing.join(", ")));
    }
    let is_extern = |n: &Name| meta.get(n).map(|m| m.is_extern).unwrap_or(false);
    let stubs: HashSet<Name> = order
        .iter()
        .filter(|n| {
            is_extern(n)
                && extern_impl(prog, n).is_none()
                && !native.contains_key(&n.to_string())
                && !aliases.contains_key(n)
                && !lean_natives.contains_key(n)
        })
        .cloned()
        .collect();
    // 2. JIT 模組與符號表
    let mut flags = settings::builder();
    flags.set("use_colocated_libcalls", "false").map_err(|e| e.to_string())?;
    flags.set("is_pic", "false").map_err(|e| e.to_string())?;
    // 暫存器配置：`RUOLEAN_REGALLOC` 可指定；`ruolean lean`（JIT 工具鏈）預設用 single_pass
    // （Cranelift 單趟配置，冷啟動編譯快約 20%；生成碼仍經全部測試驗證）。
    let regalloc = regalloc_algorithm();
    if let Some(a) = &regalloc {
        flags.set("regalloc_algorithm", a).map_err(|e| e.to_string())?;
    }
    flags.set("opt_level", &opt_level()).map_err(|e| e.to_string())?;
    if std::env::var("RUOLEAN_VERIFY").as_deref() != Ok("1") {
        flags.set("enable_verifier", "false").map_err(|e| e.to_string())?;
    }
    let isa = cranelift_native::builder()
        .map_err(|e| e.to_string())?
        .finish(settings::Flags::new(flags))
        .map_err(|e| e.to_string())?;
    let isa_keep = isa.clone();
    let mut jb = JITBuilder::with_isa(isa, cranelift_module::default_libcall_names());
    if let Some(p) = crate::jitmem::provider() {
        jb.memory_provider(p);
    }
    let helpers = rt_helpers();
    for h in &helpers {
        jb.symbol(format!("rt:{}", h.name), h.ptr as *const u8);
    }
    jb.symbol(RT_DATA[0], crate::codecache::pool_base());
    jb.symbol(RT_DATA[2], &rt::PENDING_ANY as *const _ as *const u8);
    jb.symbol(RT_DATA[3], &rt::MAIN_HEAP as *const _ as *const u8);
    // 位址槽在宣告之後才配置：finalize 時才查
    jb.symbol_lookup_fn(Box::new(|n| match n {
        "rt:lazy_slots" => LAZY_SLOTS.get().map(|s| s.as_ptr() as *const u8),
        _ => None,
    }));
    let mut externs: HashMap<Name, usize> = HashMap::new();
    // C ABI 且有 ◾/void 參數的 extern：經轉接函式呼叫
    let mut cabi: HashSet<Name> = HashSet::new();
    for n in &order {
        let Some(m) = meta.get(n) else { continue };
        if let Some(p) = lean_natives.get(n) {
            jb.symbol(format!("lnat:{n}"), *p as *const u8);
            continue;
        }
        if m.is_extern && !stubs.contains(n) && !aliases.contains_key(n) {
            // 優先使用內建實作，其次 dylib（dlsym）的符號位址
            let (p, c) = match extern_impl_abi(prog, n) {
                Some(pc) => pc,
                None => (
                    *native.get(&n.to_string()).ok_or_else(|| format!("缺少外部函式實作: {n}"))?,
                    false,
                ),
            };
            if c && m.params.iter().any(|p| matches!(p.ty, IrType::Irrelevant | IrType::Void)) {
                jb.symbol(format!("cext:{n}"), p as *const u8);
                cabi.insert(n.clone());
            } else {
                jb.symbol(format!("ext:{n}"), p as *const u8);
                externs.insert(n.clone(), p);
            }
        }
    }
    let mut module = JITModule::new(jb);
    RtData::declare(&mut module)?;

    phase("可達性與外部函式", &mut tph);
    // 3. 宣告所有函式（前向參照需要先宣告）
    let mut rts: HashMap<&'static str, FuncId> = HashMap::new();
    for h in &helpers {
        let mut sig = module.make_signature();
        for t in &h.params {
            sig.params.push(AbiParam::new(*t));
        }
        if let Some(r) = h.ret {
            sig.returns.push(AbiParam::new(r));
        }
        let id = module
            .declare_function(&format!("rt:{}", h.name), Linkage::Import, &sig)
            .map_err(|e| e.to_string())?;
        rts.insert(h.name, id);
    }
    let mut fns: HashMap<Name, FuncId> = HashMap::new();
    let mut bodies: HashMap<Name, FuncId> = HashMap::new();
    let mut cimports: HashMap<Name, FuncId> = HashMap::new();
    // 原生函式：import（C 簽名：去掉 void 參數）＋ IR 簽名的轉接函式；常數：讀取全域變數的取值函式
    let mut native_imports: HashMap<Name, FuncId> = HashMap::new();
    for n in &order {
        if aliases.contains_key(n) {
            continue;
        }
        let m = meta.get(n).expect("已檢查");
        let sig = signature(&module, &m.params, &m.result)?;
        if lean_natives.contains_key(n) {
            let local = module
                .declare_function(&format!("lnative:{n}"), Linkage::Local, &sig)
                .map_err(|e| e.to_string())?;
            if !m.params.is_empty() {
                let csig = native_signature(&module, &m.params, &m.result)?;
                let imp = module
                    .declare_function(&format!("lnat:{n}"), Linkage::Import, &csig)
                    .map_err(|e| e.to_string())?;
                native_imports.insert(n.clone(), imp);
            }
            fns.insert(n.clone(), local);
            continue;
        }
        let id = if m.is_extern {
            if stubs.contains(n) {
                module
                    .declare_function(&format!("stub:{n}"), Linkage::Local, &sig)
                    .map_err(|e| e.to_string())?
            } else if cabi.contains(n) {
                let csig = c_signature(&module, &m.params, &m.result)?;
                let cid = module
                    .declare_function(&format!("cext:{n}"), Linkage::Import, &csig)
                    .map_err(|e| e.to_string())?;
                cimports.insert(n.clone(), cid);
                module
                    .declare_function(&format!("adapt:{n}"), Linkage::Local, &sig)
                    .map_err(|e| e.to_string())?
            } else {
                module
                    .declare_function(&format!("ext:{n}"), Linkage::Import, &sig)
                    .map_err(|e| e.to_string())?
            }
        } else if m.params.is_empty() {
            let bid = module
                .declare_function(&format!("body:{n}"), Linkage::Local, &sig)
                .map_err(|e| e.to_string())?;
            bodies.insert(n.clone(), bid);
            module
                .declare_function(&format!("get:{n}"), Linkage::Local, &sig)
                .map_err(|e| e.to_string())?
        } else {
            module
                .declare_function(&format!("fn:{n}"), Linkage::Local, &sig)
                .map_err(|e| e.to_string())?
        };
        fns.insert(n.clone(), id);
    }

    for (n, t) in &aliases {
        let id = *fns.get(t).ok_or_else(|| format!("export 目標未宣告: {t}"))?;
        fns.insert(n.clone(), id);
    }

    // 參數超過 16 個的函式：閉包改存「參數陣列」轉接函式（Lean 的閉包慣例）
    let mut arrs: HashMap<Name, FuncId> = HashMap::new();
    let mut arr_sig = module.make_signature();
    arr_sig.params.push(AbiParam::new(types::I64));
    arr_sig.returns.push(AbiParam::new(types::I64));
    for n in &order {
        let Some(m) = meta.get(n) else { continue };
        if m.params.len() <= MAX_CLOSURE_ARGS || !fns.contains_key(n) {
            continue;
        }
        let sig = signature(&module, &m.params, &m.result)?;
        if !sig.params.iter().chain(sig.returns.iter()).all(|p| p.value_type == types::I64) || sig.returns.len() != 1 {
            continue; // 不會成為閉包的目標（閉包目標的參數與結果都是物件）
        }
        let id = module.declare_function(&format!("arr:{n}"), Linkage::Local, &arr_sig).map_err(|e| e.to_string())?;
        arrs.insert(n.clone(), id);
    }

    phase("宣告", &mut tph);
    // 惰性編譯：一般函式與常數的本體先不編譯，第一次呼叫時才編譯（`rt_lazy_compile`）。
    // 被非降階的程式碼直接呼叫的（參數陣列轉接的目標、`initialize` 的函式）照常編譯。
    let lazy = lazy && LAZY_SLOTS.get().is_none();
    // 機器碼快取（v1.19；v1.46 起以模組為單位沿用）：檔案的鍵是入口與影響降階的設定，不含模組內容
    let prog_fp = {
        use std::hash::Hasher;
        let mut h = std::collections::hash_map::DefaultHasher::new();
        prog.fingerprint(&mut h);
        h.finish()
    };
    let prev_slots = {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        prog.root_path().hash(&mut h);
        roots.hash(&mut h);
        (lenient, lazy, crate::leanmode::enabled(), crate::leanmode::jit_toolchain()).hash(&mut h);
        for v in ["RUOLEAN_EXT_FIRST", "RUOLEAN_REGALLOC", "RUOLEAN_LEAN_RUNTIME"] {
            std::env::var(v).ok().hash(&mut h);
        }
        let mut nk: Vec<&String> = native.keys().collect();
        nk.sort();
        nk.hash(&mut h);
        crate::codecache::open(h.finish())
    };
    // 惰性編譯的位址槽（槽號寫在呼叫端的機器碼裡）：上次就有的函式用同一個槽，新的接在後面，不見的留下空槽
    let mut lazy_jobs: Vec<Option<(Name, FuncId, bool)>> = Vec::new();
    let mut slot_names: Vec<String> = Vec::new();
    let mut slots_reset = false;
    let link = |module: &JITModule, id: FuncId| module.declarations().get_function_decl(id).name.clone().unwrap_or_default();
    let lazy_ids: Option<HashMap<FuncId, usize>> = if lazy {
        let eager: HashSet<&Name> = arrs.keys().chain(init_decls.values()).collect();
        let mut cands: Vec<(Name, FuncId, bool)> = Vec::new();
        for n in &order {
            if stubs.contains(n) || cimports.contains_key(n) || lean_natives.contains_key(n) || init_decls.contains_key(n) || eager.contains(n) {
                continue;
            }
            let Some(m) = meta.get(n) else { continue };
            if m.is_extern {
                continue;
            }
            let (id, is_const) = if m.params.is_empty() { (bodies[n], true) } else { (fns[n], false) };
            cands.push((n.clone(), id, is_const));
        }
        let decls = module.declarations();
        let mut by_link: HashMap<&str, usize> =
            cands.iter().enumerate().filter_map(|(i, c)| Some((decls.get_function_decl(c.1).name.as_deref()?, i))).collect();
        let mut taken = vec![false; cands.len()];
        let holes = prev_slots.iter().filter(|s| !by_link.contains_key(s.as_str())).count();
        // 空槽太多（例如換了程式）：重新排，快取的機器碼全部不用
        if holes * 2 > prev_slots.len().max(1) {
            slots_reset = !prev_slots.is_empty();
        } else {
            for s in prev_slots {
                match by_link.remove(s.as_str()) {
                    Some(i) => {
                        taken[i] = true;
                        lazy_jobs.push(Some(cands[i].clone()));
                        slot_names.push(s);
                    }
                    None => {
                        lazy_jobs.push(None);
                        slot_names.push(String::new());
                    }
                }
            }
        }
        for (i, c) in cands.into_iter().enumerate() {
            if !taken[i] {
                slot_names.push(link(&module, c.1));
                lazy_jobs.push(Some(c));
            }
        }
        let lmap: HashMap<FuncId, usize> =
            lazy_jobs.iter().enumerate().filter_map(|(k, j)| j.as_ref().map(|j| (j.1, k))).collect();
        let slots: Box<[std::sync::atomic::AtomicU64]> = (0..lazy_jobs.len()).map(|_| Default::default()).collect();
        let _ = LAZY_SLOTS.set(slots);
        Some(lmap)
    } else {
        None
    };
    {
        // 整個程式共同的設定：哪些函式是惰性的、別名、初始化、原生與 C 的實作。它們變了，所有函式都重新編譯
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        let sorted = |v: Vec<String>| {
            let mut v = v;
            v.sort();
            v
        };
        sorted(aliases.iter().map(|(a, b)| format!("{a}>{b}:{:?}", prog.module_trace(b))).collect()).hash(&mut h);
        sorted(init_decls.iter().map(|(a, b)| format!("{a}>{b}")).collect()).hash(&mut h);
        sorted(lean_natives.keys().map(|n| n.to_string()).collect()).hash(&mut h);
        sorted(stubs.iter().map(|n| n.to_string()).collect()).hash(&mut h);
        sorted(cimports.keys().map(|n| n.to_string()).collect()).hash(&mut h);
        sorted(arrs.keys().map(|n| n.to_string()).collect()).hash(&mut h);
        let global = h.finish();
        // 連結名稱是「種類:宣告名稱」：tag 是宣告所在模組的 trace 加上共同設定
        let static_prog: &'static Program = unsafe { &*(prog as *const Program) };
        // 名稱從連結名稱解析回來（不另存一份全部的名稱）；解析後印不回同一個字串的不給 tag（程式改了就重新編譯）
        let tagger: crate::codecache::Tagger = Box::new(move |link: &str| {
            let (_, decl) = link.split_once(':')?;
            let n = crate::name::parse_name(decl);
            if n.to_string() != decl {
                return None;
            }
            let t = static_prog.module_trace(&n)?;
            let mut h = std::collections::hash_map::DefaultHasher::new();
            (global, t).hash(&mut h);
            Some(h.finish())
        });
        crate::codecache::begin(&module, slot_names, slots_reset, prog_fp, tagger);
    }
    // 4. 定義函式本體
    let shared = Shared {
        prog,
        fns: &fns,
        rts: &rts,
        arrs: &arrs,
        lazy: lazy_ids.as_ref(),
        gen,
    };
    let mut ctx = module.make_context();
    let mut fbctx = FunctionBuilderContext::new();
    let mut jobs: Vec<Job> = Vec::new();
    for (n, &id) in &arrs {
        define_array_adapter(&mut module, &mut ctx, &mut fbctx, meta.get(n).expect("已檢查").params.len(), id, fns[n])?;
    }
    for n in &order {
        let m = meta.get(n).expect("已檢查");
        if stubs.contains(n) {
            define_stub(&mut module, &mut ctx, &mut fbctx, n, &m.params, &m.result, fns[n], &rts)?;
            continue;
        }
        if let Some(cid) = cimports.get(n) {
            define_c_adapter(&mut module, &mut ctx, &mut fbctx, &m.params, &m.result, fns[n], *cid)?;
            continue;
        }
        if lean_natives.contains_key(n) {
            match native_imports.get(n) {
                Some(imp) => define_native_adapter(&mut module, &mut ctx, &mut fbctx, &m.params, &m.result, fns[n], *imp)?,
                None => define_native_constant(&mut module, &mut ctx, &mut fbctx, &m.result, fns[n], n)?,
            }
            continue;
        }
        if m.is_extern {
            continue;
        }
        if let Some(f) = init_decls.get(n) {
            let bid = bodies[n];
            define_init_body(&mut module, &mut ctx, &mut fbctx, &m.result, bid, fns[f], &rts)?;
            define_getter(&mut module, &mut ctx, &mut fbctx, &shared, &m.result, fns[n], bid)?;
            continue;
        }
        let is_lazy = |id: FuncId| lazy_ids.as_ref().is_some_and(|m| m.contains_key(&id));
        if m.params.is_empty() {
            let bid = bodies[n];
            if !is_lazy(bid) {
                jobs.push(Job { name: n, id: bid, is_const: true, getter_of: None });
            }
            jobs.push(Job { name: n, id: fns[n], is_const: false, getter_of: Some(bid) });
        } else if !is_lazy(fns[n]) {
            jobs.push(Job { name: n, id: fns[n], is_const: false, getter_of: None });
        }
    }

    compile_parallel(&mut module, &shared, &jobs)?;
    if std::env::var_os("RUOLEAN_TIMING").is_some() {
        let cg = std::time::Duration::from_nanos(CODEGEN_NS.load(std::sync::atomic::Ordering::Relaxed));
        eprintln!("[timing]   定義本體 {:?}（其中 Cranelift 程式碼產生 {cg:?}）{}", tph.elapsed(), footprint_note());
    }
    // 快取中有的惰性函式直接放入，finalize 後填位址槽
    let mut lazy_cached = Vec::new();
    for (k, job) in lazy_jobs.iter().enumerate() {
        let Some((_, id, _)) = job else { continue };
        if crate::codecache::define_cached(&mut module, *id)? {
            lazy_cached.push((k, *id));
        }
    }
    tph = std::time::Instant::now();
    module.finalize_definitions().map_err(|e| e.to_string())?;
    if let Some(slots) = LAZY_SLOTS.get().filter(|_| lazy_ids.is_some()) {
        for (k, id) in lazy_cached {
            slots[k].store(module.get_finalized_function(id) as u64, std::sync::atomic::Ordering::Release);
        }
    }
    phase("finalize", &mut tph);
    if std::env::var_os("RUOLEAN_PERFMAP").is_some() {
        write_perf_map(&module, fns.iter().chain(bodies.iter()));
    }
    let Some(ids) = lazy_ids else {
        return Ok(Compiled { module: Mod::Own(Box::new(module)), fns, externs, lazy: None });
    };
    // 惰性編譯的狀態交給編譯執行緒（行程結束前一直存在；`compile_native_lazy` 要求 `'static` 的 Program）
    let prog: &'static Program = unsafe { &*(prog as *const Program) };
    let leak = |x| -> &'static _ { Box::leak(Box::new(x)) };
    let st = LazyState {
        prog,
        fns: leak(fns.clone()),
        rts: Box::leak(Box::new(rts)),
        arrs: Box::leak(Box::new(arrs)),
        ids: Box::leak(Box::new(ids.clone())),
        jobs: lazy_jobs,
        gen,
    };
    let _ = LAZY_MODULE.set(std::sync::Mutex::new(SendModule(module)));
    let isa: &'static dyn cranelift_codegen::isa::TargetIsa = &**Box::leak(Box::new(isa_keep));
    // SAFETY：模組放在靜態的 Mutex 裡，之後不會移動；宣告表在宣告階段後不再改變
    //（惰性編譯只定義函式），所以編譯執行緒可以不持鎖讀取它。
    let (decls, data): (&'static cranelift_module::ModuleDeclarations, RtData) = {
        let g = LAZY_MODULE.get().expect("剛設定").lock().unwrap();
        (unsafe { &*(g.0.declarations() as *const _) }, RtData::of(&g.0))
    };
    let lz: &'static Lazy = Box::leak(Box::new(Lazy { st, env: Env { decls, isa, data } }));
    let (tx, rx) = std::sync::mpsc::channel();
    let _ = LAZY_TX.set(std::sync::Mutex::new(tx));
    std::thread::Builder::new()
        .name("ruolean-lazy-jit".into())
        .stack_size(256 * 1024 * 1024)
        .spawn(move || lazy_thread(lz, rx))
        .map_err(|e| e.to_string())?;
    Ok(Compiled { module: Mod::Lazy(LAZY_MODULE.get().expect("剛設定")), fns, externs, lazy: Some(ids) })
}

// ───────────────────── 惰性編譯（v1.18） ─────────────────────

/// 惰性編譯函式的位址槽（0 表示還沒編譯）。每個行程只有一個惰性編譯的程式。
static LAZY_SLOTS: std::sync::OnceLock<Box<[std::sync::atomic::AtomicU64]>> = std::sync::OnceLock::new();
static LAZY_MODULE: std::sync::OnceLock<std::sync::Mutex<SendModule>> = std::sync::OnceLock::new();
type LazyRequest = (usize, std::sync::mpsc::SyncSender<u64>);
static LAZY_TX: std::sync::OnceLock<std::sync::Mutex<std::sync::mpsc::Sender<LazyRequest>>> = std::sync::OnceLock::new();
/// 惰性編譯過的函式數（`RUOLEAN_TIMING`）。
pub static LAZY_COMPILED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
/// 惰性編譯花的時間（奈秒）：降階與程式碼產生、finalize。
pub static LAZY_BUILD_NS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub static LAZY_NS: [std::sync::atomic::AtomicU64; 4] = [const { std::sync::atomic::AtomicU64::new(0) }; 4];

/// `JITModule` 有裸指標，不是 `Send`；它只在持有鎖時使用。
struct SendModule(JITModule);
unsafe impl Send for SendModule {}

struct LazyState {
    prog: &'static Program,
    fns: &'static HashMap<Name, FuncId>,
    rts: &'static HashMap<&'static str, FuncId>,
    arrs: &'static HashMap<Name, FuncId>,
    ids: &'static HashMap<FuncId, usize>,
    /// 位址槽索引 → (宣告, 要定義的 FuncId, 是否為常數的本體)
    jobs: Vec<Option<(Name, FuncId, bool)>>,
    gen: usize,
}

/// Cranelift 的最佳化等級（v1.28）：`RUOLEAN_OPT` 可指定（`none`/`speed`/`speed_and_size`）。
/// 預設 `speed`（egraph：GVN、常數折疊、冗餘載入消除，數值程式快 13–25%）；
/// JIT 工具鏈（`ruolean lean` 全部 JIT）預設 `none`，冷啟動編譯 6 萬個函式時 `speed` 慢約 40%。
pub fn opt_level() -> String {
    std::env::var("RUOLEAN_OPT")
        .unwrap_or_else(|_| if crate::leanmode::jit_toolchain() { "none" } else { "speed" }.to_string())
}

/// 暫存器配置演算法（`RUOLEAN_REGALLOC`；JIT 工具鏈預設 `single_pass`，其他用 Cranelift 的預設）。
pub fn regalloc_algorithm() -> Option<String> {
    std::env::var("RUOLEAN_REGALLOC")
        .ok()
        .or_else(|| crate::leanmode::jit_toolchain().then(|| "single_pass".to_string()))
}

/// 是否啟用惰性編譯（`RUOLEAN_LAZY=0` 關閉；`RUOLEAN_PERFMAP` 需要全部的位址，也關閉）。
pub fn lazy_enabled() -> bool {
    std::env::var("RUOLEAN_LAZY").as_deref() != Ok("0") && std::env::var_os("RUOLEAN_PERFMAP").is_none()
}

/// 取得惰性函式 `k` 的位址：先讀位址槽，沒有就請編譯執行緒編譯（JIT 程式碼的慢路徑呼叫它）。
extern "C" fn rt_lazy_compile(k: u64) -> u64 {
    let slots = LAZY_SLOTS.get().expect("惰性編譯的位址槽");
    let v = slots[k as usize].load(std::sync::atomic::Ordering::Acquire);
    if v != 0 {
        return v;
    }
    let t = std::time::Instant::now();
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    LAZY_TX.get().expect("惰性編譯執行緒").lock().unwrap().send((k as usize, tx)).expect("惰性編譯執行緒");
    let r = rx.recv().expect("惰性編譯執行緒");
    LAZY_NS[2].fetch_add(t.elapsed().as_nanos() as u64, std::sync::atomic::Ordering::Relaxed);
    LAZY_NS[3].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    r
}

/// 惰性編譯的狀態（編譯執行緒擁有）。
///
/// 試過但沒有採用的做法（T1 實測，8 核心）：一起編譯被呼叫者（`cluster` 32、256：多編譯 70%～3 倍，較慢）；
/// 背景執行緒依可達性順序編譯全部（與主程式搶 CPU，較慢）；背景預先編譯剛編譯的函式的被呼叫者
///（深度 1、2：牆鐘時間相同，CPU 多 15～50%）。
struct Lazy {
    st: LazyState,
    env: Env<'static>,
}

impl Lazy {
    fn shared(&self) -> Shared<'static> {
        let st: &'static LazyState = unsafe { &*(&self.st as *const LazyState) };
        Shared { prog: st.prog, fns: st.fns, rts: st.rts, arrs: st.arrs, lazy: Some(st.ids), gen: st.gen }
    }

    /// 降階並產生 `k` 的機器碼（不持模組的鎖）。
    fn build(&self, ctx: &mut Context, fbctx: &mut FunctionBuilderContext, cp: &mut cranelift_codegen::control::ControlPlane, k: usize) -> Code {
        let Some((n, id, is_const)) = &self.st.jobs[k] else {
            eprintln!("惰性編譯失敗：位址槽 {k} 是空槽");
            std::process::exit(1)
        };
        let d = self.st.prog.decl_for_lowering(n).ok().flatten().expect("已檢查");
        let DeclKind::Fn(body) = &d.kind else { unreachable!() };
        ctx.clear();
        let t = std::time::Instant::now();
        let r = build_body(self.env, ctx, fbctx, &self.shared(), n, &d.params, &d.result, body, *is_const).and_then(|_| {
            LAZY_BUILD_NS.fetch_add(t.elapsed().as_nanos() as u64, std::sync::atomic::Ordering::Relaxed);
            codegen(self.env, ctx, cp, n, *id)
        });
        r.unwrap_or_else(|e| {
            eprintln!("惰性編譯失敗: {e}");
            std::process::exit(1)
        })
    }

    /// 把機器碼放進模組、finalize，再填位址槽。
    fn install(&self, ks: &[usize], codes: Vec<Code>) {
        use std::sync::atomic::Ordering;
        let t = std::time::Instant::now();
        let slots = LAZY_SLOTS.get().expect("惰性編譯的位址槽");
        let mut guard = LAZY_MODULE.get().expect("惰性編譯的模組").lock().unwrap();
        let module = &mut guard.0;
        for (id, align, bytes, relocs) in &codes {
            if let Err(e) = module.define_function_bytes(*id, *align, bytes, relocs) {
                eprintln!("惰性編譯失敗: {e}");
                std::process::exit(1);
            }
        }
        crate::codecache::record(module.declarations(), &codes);
        if let Err(e) = module.finalize_definitions() {
            eprintln!("惰性編譯失敗: {e}");
            std::process::exit(1);
        }
        for &k in ks {
            let id = self.st.jobs[k].as_ref().expect("不是空槽").1;
            slots[k].store(module.get_finalized_function(id) as u64, Ordering::Release);
        }
        LAZY_COMPILED.fetch_add(ks.len(), Ordering::Relaxed);
        LAZY_NS[1].fetch_add(t.elapsed().as_nanos() as u64, Ordering::Relaxed);
    }
}

/// 編譯執行緒：處理被呼叫、還沒編譯的函式（呼叫端在等，優先處理）。
fn lazy_thread(lz: &'static Lazy, rx: std::sync::mpsc::Receiver<LazyRequest>) {
    use std::sync::atomic::Ordering;
    let slots = LAZY_SLOTS.get().expect("惰性編譯的位址槽");
    let mut ctx = Context::new();
    let mut fbctx = FunctionBuilderContext::new();
    let mut cp = cranelift_codegen::control::ControlPlane::default();
    while let Ok((k, reply)) = rx.recv() {
        // 同一函式可能被多個執行緒同時請求：已編譯的直接回覆
        if slots[k].load(Ordering::Acquire) == 0 {
            let t = std::time::Instant::now();
            let code = lz.build(&mut ctx, &mut fbctx, &mut cp, k);
            LAZY_NS[0].fetch_add(t.elapsed().as_nanos() as u64, Ordering::Relaxed);
            lz.install(&[k], vec![code]);
        }
        let _ = reply.send(slots[k].load(Ordering::Acquire));
    }
}

/// 產生「取得惰性函式 `k` 的位址」的程式碼：讀位址槽，是 0 才呼叫 `rt_lazy_compile`。
fn emit_lazy_addr(fb: &mut FunctionBuilder, env: Env, sh: &Shared, k: usize) -> Value {
    let i = types::I64;
    let a = data_addr(fb, env.data.slots, 8 * k as i64);
    let p = fb.ins().load(i, MemFlagsData::trusted(), a, 0);
    let slow = fb.create_block();
    let done = fb.create_block();
    fb.append_block_param(done, i);
    fb.ins().brif(p, done, &[p.into()], slow, &[]);
    fb.switch_to_block(slow);
    fb.set_cold_block(slow);
    let f = import_func(env, sh.rts["lazy_compile"], fb.func);
    let kk = fb.ins().iconst(i, k as i64);
    let c = fb.ins().call(f, &[kk]);
    let q = fb.inst_results(c)[0];
    fb.ins().jump(done, &[q.into()]);
    fb.switch_to_block(done);
    fb.block_params(done)[0]
}

/// `RUOLEAN_PERFMAP=1`：寫出 `/tmp/perf-<pid>.map`（`起點 長度 名稱`，perf、samply 等工具讀取的格式），
/// 除錯時從當機位址查出是哪個 JIT 函式。長度取到下一個函式的起點。
fn write_perf_map<'a>(module: &JITModule, ids: impl Iterator<Item = (&'a Name, &'a FuncId)>) {
    let mut v: Vec<(usize, String)> =
        ids.filter(|(_, id)| module.declarations().get_function_decl(**id).linkage != Linkage::Import)
            .map(|(n, id)| (module.get_finalized_function(*id) as usize, n.to_string()))
            .collect();
    v.sort();
    let mut out = String::new();
    for (i, (a, n)) in v.iter().enumerate() {
        let len = v.get(i + 1).map_or(0x1000, |(b, _)| b - a);
        out.push_str(&format!("{a:x} {len:x} {n}\n"));
    }
    let path = format!("/tmp/perf-{}.map", std::process::id());
    match std::fs::write(&path, out) {
        Ok(()) => eprintln!("[perfmap] {} 個函式 → {path}", v.len()),
        Err(e) => eprintln!("[perfmap] 無法寫入 {path}: {e}"),
    }
}

/// 降階檢查：對 `names` 中每個有本體的宣告執行完整的降階與 Cranelift 程式碼生成
///（不 finalize、不執行），回傳失敗的宣告與錯誤訊息。被呼叫者只宣告為未解析的匯入，
/// 不需要可達性分析，可以逐塊檢查整個函式庫。
pub fn check_lowering(prog: &Program, names: &[Name]) -> Vec<(Name, String)> {
    let mut errors = Vec::new();
    let isa = {
        let mut flags = settings::builder();
        flags.set("use_colocated_libcalls", "false").expect("flag");
        flags.set("is_pic", "false").expect("flag");
        cranelift_native::builder().expect("isa").finish(settings::Flags::new(flags)).expect("isa")
    };
    let mut jb = JITBuilder::with_isa(isa, cranelift_module::default_libcall_names());
    if let Some(p) = crate::jitmem::provider() {
        jb.memory_provider(p);
    }
    let mut module = JITModule::new(jb);
    RtData::declare(&mut module).expect("資料符號");
    let helpers = rt_helpers();
    let mut rts: HashMap<&'static str, FuncId> = HashMap::new();
    for h in &helpers {
        let mut sig = module.make_signature();
        sig.params.extend(h.params.iter().map(|t| AbiParam::new(*t)));
        sig.returns.extend(h.ret.iter().map(|t| AbiParam::new(*t)));
        rts.insert(h.name, module.declare_function(&format!("rt:{}", h.name), Linkage::Import, &sig).expect("rt"));
    }
    // 宣告：要檢查的宣告（Local）與它們的直接被呼叫者（Import）
    let mut fns: HashMap<Name, FuncId> = HashMap::new();
    let mut bodies: Vec<(Name, FuncId, Option<FuncId>)> = Vec::new();
    let declare = |module: &mut JITModule, fns: &mut HashMap<Name, FuncId>, n: &Name, local: bool| -> Result<Option<FuncId>, String> {
        if fns.contains_key(n) && !local {
            return Ok(None);
        }
        let d = prog.try_get(n)?.ok_or_else(|| format!("找不到 IR 宣告: {n}"))?;
        let sig = signature(module, &d.params, &d.result)?;
        let is_fn = matches!(d.kind, DeclKind::Fn(_));
        if local && is_fn {
            let id = module.declare_function(&format!("fn:{n}"), Linkage::Local, &sig).map_err(|e| e.to_string())?;
            fns.insert(n.clone(), id);
            if d.params.is_empty() {
                let bid = module.declare_function(&format!("body:{n}"), Linkage::Local, &sig).map_err(|e| e.to_string())?;
                return Ok(Some(bid));
            }
            return Ok(Some(id));
        }
        let id = module.declare_function(&format!("imp:{n}"), Linkage::Import, &sig).map_err(|e| e.to_string())?;
        fns.insert(n.clone(), id);
        Ok(None)
    };
    for n in names {
        match prog.try_get(n) {
            Ok(Some(d)) if matches!(d.kind, DeclKind::Fn(_)) => {}
            Ok(_) => continue,
            Err(e) => {
                errors.push((n.clone(), e));
                continue;
            }
        }
        match declare(&mut module, &mut fns, n, true) {
            Ok(Some(bid)) => {
                let id = fns[n];
                bodies.push((n.clone(), bid, (bid != id).then_some(id)));
            }
            Ok(None) => {}
            Err(e) => errors.push((n.clone(), e)),
        }
    }
    let mut bad: HashSet<Name> = HashSet::new();
    for (n, _, _) in &bodies {
        let Some(DeclKind::Fn(body)) = prog.get(n).map(|d| &d.kind) else { continue };
        let mut cs = Vec::new();
        callees(body, &mut cs);
        for c in cs {
            if let Err(e) = declare(&mut module, &mut fns, &c, false) {
                errors.push((n.clone(), format!("被呼叫者 {c}: {e}")));
                bad.insert(n.clone());
            }
        }
    }
    let no_arrs = HashMap::new();
    let shared = Shared { prog, fns: &fns, rts: &rts, arrs: &no_arrs, lazy: None, gen: COMPILE_GEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed) };
    let mut ctx = module.make_context();
    let mut fbctx = FunctionBuilderContext::new();
    for (n, bid, getter) in &bodies {
        if bad.contains(n) {
            continue;
        }
        let d = prog.get(n).expect("已檢查");
        let DeclKind::Fn(body) = &d.kind else { continue };
        // 降階中的 panic（例如 Cranelift 的型別檢查）也當成該宣告的錯誤
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            define_body(&mut module, &mut ctx, &mut fbctx, &shared, n, &d.params, &d.result, body, *bid, getter.is_some())
                .and_then(|_| match getter {
                    Some(g) => define_getter(&mut module, &mut ctx, &mut fbctx, &shared, &d.result, *g, *bid),
                    None => Ok(()),
                })
        }))
        .unwrap_or_else(|p| {
            let msg = p.downcast_ref::<String>().cloned().or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or_default();
            fbctx = FunctionBuilderContext::new();
            Err(format!("{n}: panic: {msg}"))
        });
        if let Err(e) = r {
            module.clear_context(&mut ctx);
            errors.push((n.clone(), e));
        }
    }
    unsafe { module.free_memory() };
    errors
}

/// 程式中所有 extern 宣告（含有原生實作而當作 extern 的）裡，沒有內建實作的名稱。
pub fn missing_externs(prog: &Program) -> Vec<Name> {
    let mut v: Vec<Name> = prog
        .names()
        .into_iter()
        .filter(|n| {
            prog.get(n).is_some_and(|d| matches!(d.kind, DeclKind::Extern))
                && extern_impl(prog, n).is_none()
                && prog.export_target(&prog.extern_symbol(n)).is_none()
        })
        .collect();
    v.sort_by_key(|n| n.to_string());
    v
}

/// 回傳從 `roots` 可達、但尚未實作的外部函式名稱（不編譯）。
/// 結果會以 [`reachcache`](crate::reachcache) 快取（鍵：程式檔案與 roots），暖啟動不必再解碼 IR。
pub fn unimplemented_externs(prog: &Program, roots: &[Name]) -> Vec<String> {
    let key = crate::reachcache::missing_key(prog, roots);
    if let Some(m) = crate::reachcache::load_missing(key) {
        return m;
    }
    let mut seen: HashSet<Name> = HashSet::new();
    let mut missing: Vec<String> = Vec::new();
    // 逐層走訪：每一層的宣告摘要平行解碼（第一次走訪工具鏈時，解碼是主要的時間）。
    // 摘要留在 `info_memo` 給接著的 `collect_reach` 用；不保留解碼後的 IR（v1.30）
    let mut layer: Vec<Name> = roots.to_vec();
    while !layer.is_empty() {
        layer.retain(|n| !seen.contains(n));
        let infos = match prog.infos(&layer) {
            Ok(v) => v,
            Err(_) => layer.iter().map(|_| None).collect(),
        };
        let mut next: Vec<Name> = Vec::new();
        for (n, info) in std::mem::take(&mut layer).into_iter().zip(infos) {
            if !seen.insert(n.clone()) {
                continue;
            }
            let Some(info) = info else {
                missing.push(format!("{n}（找不到）"));
                continue;
            };
            if info.is_extern {
                if extern_impl(prog, &n).is_none() {
                    match prog.export_target(&prog.extern_symbol(&n)) {
                        Some(t) => next.push(t.clone()),
                        None => missing.push(n.to_string()),
                    }
                }
            } else {
                next.extend(info.callees.iter().cloned());
            }
        }
        layer = next;
    }
    crate::reachcache::store_missing(key, &missing);
    missing
}

/// 未實作外部函式的 stub：被呼叫時設定執行期錯誤並回傳預設值。
#[allow(clippy::too_many_arguments)]
fn define_stub(
    module: &mut JITModule,
    ctx: &mut Context,
    fbctx: &mut FunctionBuilderContext,
    name: &Name,
    params: &[Param],
    result: &IrType,
    id: FuncId,
    rts: &HashMap<&'static str, FuncId>,
) -> Result<(), String> {
    ctx.func.signature = signature(module, params, result)?;
    let msg = format!("未實作的外部函式: {name}");
    {
        let mut fb = FunctionBuilder::new(&mut ctx.func, fbctx);
        let entry = fb.create_block();
        fb.append_block_params_for_function_params(entry);
        fb.switch_to_block(entry);
        let ptr = pool_bytes(&mut fb, Env::of(module), msg.as_bytes());
        let len = fb.ins().iconst(types::I64, msg.len() as i64);
        let fr = module.declare_func_in_func(rts["fail"], fb.func);
        fb.ins().call(fr, &[ptr, len]);
        let d = if is_obj(result) {
            fb.ins().iconst(types::I64, 1)
        } else {
            zero_of(&mut fb, cl(result)?)
        };
        fb.ins().return_(&[d]);
        fb.seal_all_blocks();
        fb.finalize(module.target_config());
    }
    define_ctx(module, ctx, id, "stub")?;
    Ok(())
}

/// 收集一段 IR 的變數使用（用於判斷錯誤路徑是否安全）。
fn uses_in_expr(e: &Expr, out: &mut HashSet<VarId>) {
    let arg = |a: &Arg, out: &mut HashSet<VarId>| {
        if let Arg::Var(x) = a {
            out.insert(*x);
        }
    };
    match e {
        Expr::Ctor(_, ys) | Expr::Fap(_, ys) | Expr::Pap(_, ys) => ys.iter().for_each(|a| arg(a, out)),
        Expr::Reuse { x, args, .. } => {
            out.insert(*x);
            args.iter().for_each(|a| arg(a, out));
        }
        Expr::Ap(x, ys) => {
            out.insert(*x);
            ys.iter().for_each(|a| arg(a, out));
        }
        Expr::Reset(_, x) | Expr::Proj(_, x) | Expr::UProj(_, x) | Expr::SProj(_, _, x) => {
            out.insert(*x);
        }
        Expr::Box(_, x) | Expr::Unbox(x) | Expr::IsShared(x) => {
            out.insert(*x);
        }
        Expr::Lit(_) => {}
    }
}

fn uses_in_body(body: &FnBody, out: &mut HashSet<VarId>) {
    let mut cur = body;
    loop {
        match cur {
            FnBody::VDecl { e, b, .. } => {
                uses_in_expr(e, out);
                cur = b;
            }
            FnBody::JDecl { v, b, .. } => {
                uses_in_body(v, out);
                cur = b;
            }
            FnBody::Set { x, y, b, .. } => {
                out.insert(*x);
                if let Arg::Var(y) = y {
                    out.insert(*y);
                }
                cur = b;
            }
            FnBody::SetTag { x, b, .. } | FnBody::Inc { x, b, .. } | FnBody::Dec { x, b, .. } | FnBody::Del { x, b } => {
                out.insert(*x);
                cur = b;
            }
            FnBody::USet { x, y, b, .. } | FnBody::SSet { x, y, b, .. } => {
                out.insert(*x);
                out.insert(*y);
                cur = b;
            }
            FnBody::Case { x, alts, .. } => {
                out.insert(*x);
                for a in alts {
                    match a {
                        Alt::Ctor(_, b) | Alt::Default(b) => uses_in_body(b, out),
                    }
                }
                return;
            }
            FnBody::Ret(a) => {
                if let Arg::Var(x) = a {
                    out.insert(*x);
                }
                return;
            }
            FnBody::Jmp(_, ys) => {
                for a in ys {
                    if let Arg::Var(x) = a {
                        out.insert(*x);
                    }
                }
                return;
            }
            FnBody::Unreachable => return,
        }
    }
}

/// 判斷 case 的分支是否為 IO 結果的分派（4.22 的 `EStateM.Result` 或 4.36 的 `EST.Out`），
/// 回傳 error 分支的建構子編號。
fn io_result_error_cidx(alts: &[Alt]) -> Option<u64> {
    alts.iter().find_map(|a| match a {
        Alt::Ctor(info, _) => {
            let n = info.name.to_string();
            (n.ends_with(".error")
                && (n.starts_with("EStateM.Result") || n.starts_with("EST.Out")))
            .then_some(info.cidx)
        }
        Alt::Default(_) => None,
    })
}

/// 從呼叫之後的程式碼 `b` 找出錯誤的目標：下一個 IO 結果的 case。
/// 路徑上只允許直線程式碼；若 case 的分支使用了路徑上定義的變數，回傳 None（不攔截）。
fn find_error_target(b: &FnBody) -> Option<(u64, &FnBody)> {
    let mut defined: HashSet<VarId> = HashSet::new();
    let mut cur = b;
    loop {
        match cur {
            FnBody::VDecl { x, b: nb, .. } => {
                defined.insert(*x);
                cur = nb;
            }
            FnBody::Inc { b: nb, .. }
            | FnBody::Dec { b: nb, .. }
            | FnBody::Del { b: nb, .. }
            | FnBody::Set { b: nb, .. }
            | FnBody::SetTag { b: nb, .. }
            | FnBody::USet { b: nb, .. }
            | FnBody::SSet { b: nb, .. } => cur = nb,
            FnBody::Case { x, alts, .. } => {
                let cidx = io_result_error_cidx(alts)?;
                // scrutinee 由錯誤路徑重新提供，不算「被跳過的定義」
                defined.remove(x);
                let mut used = HashSet::new();
                for a in alts {
                    match a {
                        Alt::Ctor(_, body) | Alt::Default(body) => uses_in_body(body, &mut used),
                    }
                }
                if used.iter().any(|u| defined.contains(u)) {
                    return None;
                }
                return Some((cidx, cur));
            }
            _ => return None,
        }
    }
}
