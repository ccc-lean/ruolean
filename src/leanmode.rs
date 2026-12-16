//! Lean 執行期模式：載入工具鏈的 `libleanshared`（Lean 自己的 C/C++ 執行期與編譯好的 Lean 函式庫），
//! 讓 ruolean 的物件與它完全相容，然後直接呼叫其中的 extern（kernel 型別檢查、instantiateMVars、
//! evalConst、LLVM 綁定、CaDiCaL 等 ruolean 沒有實作的部分）。
//!
//! 相容的條件（啟用後）：
//! - 配置與釋放都用 Lean 的配置器（`lean_alloc_small_object_core`／`lean_alloc_object`／
//!   `lean_free_object`）；最後一個引用由 `lean_dec_ref_cold` 釋放（它認得所有 Lean 物件種類）。
//! - 多執行緒物件（負的引用計數）交給 Lean 處理（`rt_inc`/`rt_dec` 與 JIT 的內聯 inc/dec 都會轉交）。
//! - 大數一律是 Lean 的 mpz 物件；只透過匯出函式建立與讀取（不依賴其內部佈局）。
//! - Task／Promise 用 Lean 的（ruolean 自己的 Task 實作在此模式停用）。
//!
//! 必須在配置任何物件之前啟用（`ruolean run` 在編譯後、執行前依需要自動啟用）。

#![allow(clippy::missing_safety_doc)]

use std::ffi::{c_char, c_int, c_void, CString};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

type Obj = u64;

/// 是否已啟用（熱路徑上讀取）。
pub static ENABLED: AtomicBool = AtomicBool::new(false);

#[inline(always)]
pub fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

pub struct Rt {
    handle: usize,
    pub alloc_small: unsafe extern "C" fn(u32) -> Obj,
    pub alloc_object: unsafe extern "C" fn(usize) -> Obj,
    pub free_object: unsafe extern "C" fn(Obj),
    pub dec_ref_cold: unsafe extern "C" fn(Obj),
    pub cstr_to_nat: unsafe extern "C" fn(*const c_char) -> Obj,
    pub nat_big_mod: unsafe extern "C" fn(Obj, Obj) -> Obj,
    pub nat_big_shiftr: unsafe extern "C" fn(Obj, Obj) -> Obj,
    pub int_big_neg: unsafe extern "C" fn(Obj) -> Obj,
    pub int_big_nonneg: unsafe extern "C" fn(Obj) -> bool,
    pub big_int64_to_int: unsafe extern "C" fn(i64) -> Obj,
    pub task_spawn_core: unsafe extern "C" fn(Obj, u32, bool) -> Obj,
    pub task_get: unsafe extern "C" fn(Obj) -> Obj,
    pub task_map_core: unsafe extern "C" fn(Obj, Obj, u32, bool, bool) -> Obj,
    pub task_bind_core: unsafe extern "C" fn(Obj, Obj, u32, bool, bool) -> Obj,
    // lean.h 的 inline 函式（由 C 轉接層編進 ruolean）會呼叫以下函式；連結時解析到 ruolean 的同名實作，
    // 所以 Lean 執行期模式下要在那些實作中轉給 libleanshared（多執行緒標記、thunk 同步、heartbeat 計數）
    pub thunk_get_core: unsafe extern "C" fn(Obj) -> Obj,
    pub mark_mt: unsafe extern "C" fn(Obj),
    pub mark_persistent: unsafe extern "C" fn(Obj),
    pub inc_heartbeat: unsafe extern "C" fn(),
}

static RT: OnceLock<Rt> = OnceLock::new();

pub fn rt() -> &'static Rt {
    RT.get().expect("Lean 執行期模式尚未啟用")
}

extern "C" {
    fn dlopen(path: *const c_char, mode: c_int) -> *mut c_void;
    fn dlsym(h: *mut c_void, s: *const c_char) -> *mut c_void;
    fn dlerror() -> *const c_char;
}

/// `libleanshared` 的位置：`RUOLEAN_LEANSHARED`，或 `LEAN_LIB`（預設 elan 的 LEAN_VERSION）下的同名檔。
pub fn library_path() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("RUOLEAN_LEANSHARED") {
        return Some(PathBuf::from(p));
    }
    let lib = crate::default_lean_lib();
    let name = if cfg!(target_os = "macos") { "libleanshared.dylib" } else { "libleanshared.so" };
    let p = lib.join(name);
    p.exists().then_some(p)
}

/// 只開啟函式庫（不初始化）：用來查詢符號是否存在。
fn open() -> Option<usize> {
    static H: OnceLock<usize> = OnceLock::new();
    let h = *H.get_or_init(|| {
        let Some(p) = library_path() else { return 0 };
        let c = CString::new(p.to_string_lossy().as_bytes()).unwrap_or_default();
        // RTLD_NOW | RTLD_LOCAL：不讓它的符號蓋過 ruolean 自己的
        unsafe { dlopen(c.as_ptr(), 2) as usize }
    });
    (h != 0).then_some(h)
}

/// 依 C 符號名在 libleanshared 中查詢位址（不論是否已啟用）。
pub fn symbol(sym: &str) -> Option<usize> {
    let h = open()?;
    let c = CString::new(sym).ok()?;
    let p = unsafe { dlsym(h as *mut c_void, c.as_ptr()) };
    (!p.is_null()).then_some(p as usize)
}

/// 啟用後的符號查詢（extern 解析用）。
pub fn lookup(sym: &str) -> Option<usize> {
    if enabled() {
        symbol(sym)
    } else {
        None
    }
}

/// 符號位址 → 函式指標（T 必須是 `extern "C" fn` 型別）。
unsafe fn func<T: Copy>(addr: usize) -> T {
    debug_assert_eq!(std::mem::size_of::<T>(), std::mem::size_of::<usize>());
    std::mem::transmute_copy::<usize, T>(&addr)
}

fn req(sym: &str) -> Result<usize, String> {
    symbol(sym).ok_or_else(|| format!("libleanshared 缺少符號 {sym}"))
}

/// 載入並初始化 Lean 執行期（執行期模組、所有 Lean 模組、Task 管理器）。只能在配置物件前呼叫。
pub fn enable() -> Result<(), String> {
    if enabled() {
        return Ok(());
    }
    let h = open().ok_or_else(|| {
        let e = unsafe { dlerror() };
        let msg = if e.is_null() { "找不到 libleanshared".into() } else { unsafe { std::ffi::CStr::from_ptr(e) }.to_string_lossy().into_owned() };
        format!("無法載入 libleanshared（{msg}）；可用 RUOLEAN_LEANSHARED 指定路徑")
    })?;
    unsafe {
        macro_rules! f {
            ($s:literal) => {
                func(req($s)?)
            };
        }
        let rt = Rt {
            handle: h,
            alloc_small: f!("lean_alloc_small_object_core"),
            alloc_object: f!("lean_alloc_object"),
            free_object: f!("lean_free_object"),
            dec_ref_cold: f!("lean_dec_ref_cold"),
            cstr_to_nat: f!("lean_cstr_to_nat"),
            nat_big_mod: f!("lean_nat_big_mod"),
            nat_big_shiftr: f!("lean_nat_big_shiftr"),
            int_big_neg: f!("lean_int_big_neg"),
            int_big_nonneg: f!("lean_int_big_nonneg"),
            big_int64_to_int: f!("lean_big_int64_to_int"),
            task_spawn_core: f!("lean_task_spawn_core"),
            task_get: f!("lean_task_get"),
            task_map_core: f!("lean_task_map_core"),
            task_bind_core: f!("lean_task_bind_core"),
            thunk_get_core: f!("lean_thunk_get_core"),
            mark_mt: f!("lean_mark_mt"),
            mark_persistent: f!("lean_mark_persistent"),
            inc_heartbeat: f!("lean_inc_heartbeat"),
        };
        let init_rt: extern "C" fn() = f!("lean_initialize_runtime_module");
        let init: extern "C" fn() = f!("lean_initialize");
        let init_tasks: extern "C" fn() = f!("lean_init_task_manager");
        let end_init: extern "C" fn() = f!("lean_io_mark_end_initialization");
        init_rt();
        init();
        init_tasks();
        if DEFER_END_INIT.load(Ordering::SeqCst) {
            // `ruolean run`：先執行專案的初始化，再結束初始化階段（同 Lean 編譯出的執行檔）
            let _ = END_INIT.set(end_init);
        } else {
            end_init();
        }
        let _ = RT.set(rt);
    }
    crate::rt::disable_main_heap();
    ENABLED.store(true, Ordering::SeqCst);
    Ok(())
}

/// `RUOLEAN_JIT_TOOLCHAIN=1`：Lean 執行期模式下，工具鏈中以 Lean 寫的函式（parser、elaborator、tactic…）
/// 也由 ruolean JIT，只有 C/C++ 實作的外部函式（kernel、olean 載入、執行期）呼叫 libleanshared。
/// 這時工具鏈的模組初始化也由 ruolean 在啟動時執行（JIT 的程式碼有自己的一份全域狀態）。
pub fn jit_toolchain() -> bool {
    static V: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *V.get_or_init(|| std::env::var("RUOLEAN_JIT_TOOLCHAIN").as_deref() == Ok("1"))
}

static DEFER_END_INIT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static END_INIT: std::sync::OnceLock<extern "C" fn()> = std::sync::OnceLock::new();

/// 啟用 Lean 執行期模式時先不結束初始化階段（`IO.initializing` 維持 true），
/// 直到呼叫 [`end_initialization`]。要在啟用之前呼叫。
pub fn defer_end_initialization() {
    DEFER_END_INIT.store(true, Ordering::SeqCst);
    crate::io::set_initializing(true);
}

/// 結束初始化階段：之後 `IO.initializing` 為 false（環境擴充、屬性等不能再登記）。
pub fn end_initialization() {
    if let Some(f) = END_INIT.get() {
        f();
    }
    crate::io::set_initializing(false);
}

impl Rt {
    pub fn handle(&self) -> usize {
        self.handle
    }
}

// ───────────── 配置 ─────────────

/// Lean 配置器的小物件上限（mimalloc 的 MI_SMALL_SIZE_MAX）。
const SMALL_MAX: usize = 128 * 8;

/// 配置 `size` 位元組的物件（無前綴；`m_cs_sz` 由 Lean 設定）。
#[inline]
pub unsafe fn alloc(size: usize) -> Obj {
    let sz = (size + 7) & !7;
    if sz <= SMALL_MAX {
        (rt().alloc_small)(sz as u32)
    } else {
        (rt().alloc_object)(sz)
    }
}

// ───────────── 大數（只透過匯出函式） ─────────────

/// 由十進位字串建立 Nat（夠小時是裝箱純量）。
pub fn nat_from_decimal(s: &str) -> Obj {
    let c = CString::new(s).unwrap_or_default();
    unsafe { (rt().cstr_to_nat)(c.as_ptr()) }
}

/// 讀取 Lean 的大數 Nat（借用）：以 `mod 2^32`／`>> 32` 逐段取出。
pub fn nat_limbs(o: Obj) -> Vec<u32> {
    let mut limbs = Vec::new();
    let base = crate::rt::box_nat(1 << 32);
    let shift = crate::rt::box_nat(32);
    let mut x = o;
    crate::rt::rt_inc(x, 1);
    while !crate::rt::is_scalar(x) {
        unsafe {
            let low = (rt().nat_big_mod)(x, base);
            limbs.push(crate::rt::unbox(low) as u32);
            let next = (rt().nat_big_shiftr)(x, shift);
            crate::rt::rt_dec(x);
            x = next;
        }
    }
    let mut v = crate::rt::unbox(x);
    while v != 0 {
        limbs.push(v as u32);
        v >>= 32;
    }
    limbs
}

/// Int（大數）的符號與大小。
pub fn int_parts(o: Obj) -> (bool, Vec<u32>) {
    unsafe {
        if (rt().int_big_nonneg)(o) {
            (false, nat_limbs(o))
        } else {
            let n = (rt().int_big_neg)(o);
            let l = nat_limbs(n);
            crate::rt::rt_dec(n);
            (true, l)
        }
    }
}

/// 建立大數 Int（值超出 i32 時）。
pub fn int_from(neg: bool, mag_decimal: &str, small: Option<i64>) -> Obj {
    unsafe {
        if let Some(v) = small {
            return (rt().big_int64_to_int)(v);
        }
        let n = nat_from_decimal(mag_decimal);
        if neg {
            let r = (rt().int_big_neg)(n);
            crate::rt::rt_dec(n);
            r
        } else {
            n
        }
    }
}

/// 依需要啟用：`missing` 是 ruolean 無法提供的 extern（宣告名）；全部能從 libleanshared 取得時啟用並
/// 回傳 Ok(true)。環境變數 `RUOLEAN_LEAN_RUNTIME=1` 強制啟用、`=0` 停用。
pub fn enable_if_needed(prog: &crate::lower::Program, missing: &[String]) -> Result<bool, String> {
    match std::env::var("RUOLEAN_LEAN_RUNTIME").as_deref() {
        Ok("0") => return Ok(false),
        Ok("1") => return enable().map(|_| true),
        _ => {}
    }
    if missing.is_empty() {
        return Ok(false);
    }
    let unresolved: Vec<&String> = missing
        .iter()
        .filter(|m| symbol(&prog.extern_symbol(&crate::name::parse_name(m))).is_none())
        .collect();
    if !unresolved.is_empty() {
        let list = unresolved.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ");
        // RUOLEAN_LENIENT=1：沒有實作的 extern 變成 stub（真的呼叫到才回報錯誤）
        if std::env::var("RUOLEAN_LENIENT").as_deref() == Ok("1") {
            eprintln!("警告：以下外部函式沒有實作，呼叫時會失敗：{list}");
            let need = missing.len() > unresolved.len();
            return if need { enable().map(|_| true) } else { Ok(false) };
        }
        return Err(format!(
            "缺少外部函式（libleanshared 也沒有）: {list}\n提示：以 --native 提供專案的原生函式庫，或設 RUOLEAN_LENIENT=1 讓它們在被呼叫時才失敗"
        ));
    }
    enable().map(|_| true)
}
