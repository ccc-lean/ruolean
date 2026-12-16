//! 原生 FFI：載入 dylib，把 Lean 的 `@[extern]` 連到 dlsym 取得的符號。
//!
//! 用法：`ruolean run --native <dylib> <oleans...> <函式>`。
//! dylib 需匯出與 Lean extern 同名的 C 符號；若它需要操作 ruolean 的執行期物件
//!（回呼 Lean 閉包、建立 IO 結果等），應匯出 `ruolean_compat_init`，載入時
//! 會把 [`CompatVtable`]（宿主行程的執行期函式指標）傳進去，避免執行期被複製兩份。

use crate::lower::Program;
use std::collections::HashMap;
use std::ffi::{c_char, c_int, c_void, CStr, CString};

extern "C" {
    fn dlopen(path: *const c_char, mode: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    fn dlclose(handle: *mut c_void) -> c_int;
}
// macOS 與 Linux 的 RTLD_NOW 都是 2；加上 GLOBAL 讓 dylib 的依賴符號可互相解析
const RTLD_NOW: c_int = 2;
const RTLD_GLOBAL: c_int = 0x100;

/// 宿主執行期提供的函式表（與 nativert 的定義保持 C ABI 一致）。
#[repr(C)]
pub struct CompatVtable {
    /// 對單參數閉包套用（借用 f：內部自行增加引用計數，呼叫端不必先 inc）
    pub apply1: extern "C" fn(f: u64, x: u64) -> u64,
    /// 對雙參數閉包套用（同上，借用 f）
    pub apply2: extern "C" fn(f: u64, a: u64, b: u64) -> u64,
    pub inc: extern "C" fn(o: u64, n: u64),
    pub dec: extern "C" fn(o: u64, n: u64),
    /// 由 NUL 結尾的 C 字串建立 Lean String（擁有權轉交）
    pub mk_string: extern "C" fn(cstr: *const c_char) -> u64,
    /// Lean String 的 NUL 結尾資料指標（字串內容含 UTF-8；有效到字串結尾）
    pub string_data: extern "C" fn(o: u64) -> *const c_char,
    /// 裝箱的 0（Unit、world 等）
    pub box0: extern "C" fn() -> u64,
    /// `EST.Out.ok`（擁有 v 的所有權）
    pub io_ok: extern "C" fn(v: u64) -> u64,
    /// IO 結果是否為 ok（tag 0）
    pub io_is_ok: extern "C" fn(r: u64) -> u8,
    /// 取出 IO 結果的值欄位（擁有權轉交；會釋放 r）
    pub io_take_value: extern "C" fn(r: u64) -> u64,
    /// `EST.Out.error (IO.Error.userError msg)`（擁有 msg 的所有權）
    pub io_error: extern "C" fn(cstr: *const c_char) -> u64,
    /// 釋放回呼結果字串（與 `CString::into_raw` 配對，由宿主 free）
    pub free_cstring: extern "C" fn(ptr: *mut c_char),
    // ── v1.5：lean.h 相容層（leanffi）用；只能附加在尾端，舊的 dylib 只讀前面的欄位 ──
    /// 對閉包套用 n 個參數（**擁有** f，同 lean_apply_n）
    pub apply_n: extern "C" fn(f: u64, args: *const u64, n: usize) -> u64,
    /// 原始配置（設 m_cs_sz；標頭其餘由 C 端設定）
    pub alloc_object: extern "C" fn(size: usize) -> u64,
    /// 只釋放物件記憶體
    pub free_object: extern "C" fn(o: u64),
    pub mark_persistent: extern "C" fn(o: u64),
    /// 由位元組建立 String（不需 NUL 結尾）
    pub mk_string_bytes: extern "C" fn(p: *const u8, len: usize) -> u64,
    /// `IO.Error.userError msg`（擁有 msg）
    pub mk_user_error: extern "C" fn(msg: u64) -> u64,
    /// 把 IO 錯誤結果印到 stderr（借用 r）
    pub io_show_error: extern "C" fn(r: u64),
    // ── v1.36 ──
    /// 物件交給其他執行緒之前呼叫（同 lean.h 的 `lean_mark_mt`）
    pub mark_mt: extern "C" fn(o: u64),
}

/// 已載入的原生函式庫。
#[derive(Default)]
pub struct NativeLibs {
    handles: Vec<*mut c_void>,
    symbols: HashMap<String, usize>,
}

impl NativeLibs {
    pub fn new() -> NativeLibs {
        NativeLibs {
            handles: Vec::new(),
            symbols: HashMap::new(),
        }
    }

    /// 載入一個 dylib；若它匯出 `ruolean_compat_init`，先注入執行期函式表。
    pub fn load(&mut self, path: &str) -> Result<(), String> {
        let c = CString::new(path).map_err(|e| e.to_string())?;
        let h = unsafe { dlopen(c.as_ptr(), RTLD_NOW | RTLD_GLOBAL) };
        if h.is_null() {
            return Err(format!("dlopen {path} 失敗（{:?}）", unsafe {
                err_str()
            }));
        }
        self.handles.push(h);
        // 注入執行期函式表（若 dylib 有匯出）
        if let Some(init) = self.sym_raw("ruolean_compat_init") {
            let init: extern "C" fn(*const CompatVtable) = unsafe { std::mem::transmute(init) };
            init(&vtable());
        }
        Ok(())
    }

    fn sym_raw(&self, name: &str) -> Option<*mut c_void> {
        let c = CString::new(name).ok()?;
        for &h in &self.handles {
            let p = unsafe { dlsym(h, c.as_ptr()) };
            if !p.is_null() {
                return Some(p);
            }
        }
        None
    }

    /// 從 dylib 解析一個符號並快取。
    pub fn resolve(&mut self, name: &str) -> Option<usize> {
        if let Some(p) = self.symbols.get(name) {
            return Some(*p);
        }
        let p = self.sym_raw(name)?;
        self.symbols.insert(name.to_string(), p as usize);
        Some(p as usize)
    }

    /// 找出程式中未實作、且 dylib 可提供的外部函式。
    /// 嘗試的符號名：`@[extern "…"]` 指定的 C 符號，以及宣告名本身。
    /// 成功時兩個名字都會進快取（編譯器以宣告名查表）。
    pub fn resolve_missing(&mut self, prog: &Program, roots: &[crate::name::Name]) -> Vec<String> {
        let missing = crate::lower::unimplemented_externs(prog, roots);
        let mut still = Vec::new();
        for m in missing {
            let name = crate::name::parse_name(&m);
            let sym = prog.extern_symbol(&name);
            let found = if let Some(p) = self.sym_raw(&sym) {
                self.symbols.insert(m.clone(), p as usize);
                self.symbols.insert(sym, p as usize);
                Some(p as usize)
            } else if let Some(p) = self.sym_raw(&m) {
                self.symbols.insert(m.clone(), p as usize);
                Some(p as usize)
            } else {
                None
            };
            if found.is_none() {
                still.push(m);
            }
        }
        still
    }

    /// 已解析的符號表（給編譯器註冊用）。
    pub fn symbols(&self) -> &HashMap<String, usize> {
        &self.symbols
    }
}

impl Drop for NativeLibs {
    fn drop(&mut self) {
        for &h in &self.handles {
            unsafe { dlclose(h) };
        }
    }
}

unsafe fn err_str() -> String {
    extern "C" {
        fn dlerror() -> *const c_char;
    }
    let p = dlerror();
    if p.is_null() {
        "?".into()
    } else {
        CStr::from_ptr(p).to_string_lossy().into_owned()
    }
}

/// 宿主端的函式表實例。
fn vtable() -> CompatVtable {
    CompatVtable {
        apply1: v_apply1,
        apply2: v_apply2,
        inc: v_inc,
        dec: v_dec,
        mk_string: v_mk_string,
        string_data: v_string_data,
        box0: v_box0,
        io_ok: v_io_ok,
        io_is_ok: v_io_is_ok,
        io_take_value: v_io_take_value,
        io_error: v_io_error,
        free_cstring: v_free_cstring,
        apply_n: v_apply_n,
        alloc_object: v_alloc_object,
        free_object: v_free_object,
        mark_persistent: v_mark_persistent,
        mk_string_bytes: v_mk_string_bytes,
        mk_user_error: v_mk_user_error,
        io_show_error: v_io_show_error,
        mark_mt: crate::rt::rt_mark_mt,
    }
}

extern "C" fn v_apply1(f: u64, x: u64) -> u64 {
    crate::ext::apply1(f, x)
}
extern "C" fn v_apply2(f: u64, a: u64, b: u64) -> u64 {
    crate::ext::apply2(f, a, b)
}
extern "C" fn v_inc(o: u64, n: u64) {
    crate::rt::rt_inc(o, n)
}
extern "C" fn v_dec(o: u64, n: u64) {
    for _ in 0..n {
        crate::rt::rt_dec(o);
    }
}
extern "C" fn v_mk_string(cstr: *const c_char) -> u64 {
    let s = unsafe { CStr::from_ptr(cstr) }.to_string_lossy();
    unsafe { crate::rt::alloc_string(&s) }
}
extern "C" fn v_string_data(o: u64) -> *const c_char {
    // Lean String 佈局：size @8（含 NUL）、資料 @32，結尾有 NUL
    (o + 32) as *const c_char
}
extern "C" fn v_box0() -> u64 {
    crate::rt::box_nat(0)
}
extern "C" fn v_io_ok(v: u64) -> u64 {
    unsafe { crate::ext::io_ok(v, crate::rt::box_nat(0)) }
}
extern "C" fn v_io_is_ok(r: u64) -> u8 {
    (!crate::rt::is_scalar(r) && unsafe { crate::rt::tag_of(r) } == 0) as u8
}
extern "C" fn v_io_take_value(r: u64) -> u64 {
    unsafe {
        let v = crate::rt::rd(r, 8);
        crate::rt::rt_inc(v, 1);
        crate::rt::rt_dec(r);
        v
    }
}
extern "C" fn v_io_error(cstr: *const c_char) -> u64 {
    let s = unsafe { CStr::from_ptr(cstr) }.to_string_lossy();
    crate::rt::io_error_result(&s, 1)
}
extern "C" fn v_free_cstring(ptr: *mut c_char) {
    if !ptr.is_null() {
        unsafe { drop(CString::from_raw(ptr)) };
    }
}

extern "C" fn v_apply_n(f: u64, args: *const u64, n: usize) -> u64 {
    let a = unsafe { std::slice::from_raw_parts(args, n) };
    crate::rt::apply_vec(f, a)
}
extern "C" fn v_alloc_object(size: usize) -> u64 {
    unsafe { crate::rt::alloc_raw(size) }
}
extern "C" fn v_free_object(o: u64) {
    unsafe { crate::rt::free_raw(o) }
}
extern "C" fn v_mark_persistent(o: u64) {
    crate::rt::rt_mark_persistent(o)
}
extern "C" fn v_mk_string_bytes(p: *const u8, len: usize) -> u64 {
    let b = unsafe { std::slice::from_raw_parts(p, len) };
    unsafe { crate::rt::alloc_string(&String::from_utf8_lossy(b)) }
}
extern "C" fn v_mk_user_error(msg: u64) -> u64 {
    unsafe {
        let e = crate::rt::alloc_ctor(18, 1, 0); // IO.Error.userError
        crate::rt::wr(e, 8, msg);
        e
    }
}
extern "C" fn v_io_show_error(r: u64) {
    eprintln!("uncaught exception: {}", crate::rt::io_error_message(r));
}
