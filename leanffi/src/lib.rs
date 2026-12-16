//! `ruolean_leanffi`：通用的 lean.h 相容層。
//!
//! 專案原本為 Lean 寫的 C shim（`#include <lean/lean.h>`）大多只用到 lean.h 的 inline 函式，
//! 外加少數由 Lean 執行期（libleanshared）提供的符號。這個 dylib 匯出那些符號，轉接到
//! ruolean 的執行期（經 `ruolean_compat_init` 注入的函式表），再把 C shim 一起連結進來——
//! 不必再為每個專案手寫 Rust 版膠水層（對照 `nativert/`）。
//!
//! 相容性前提（ruolean 與 lean.h 相同）：物件標頭（rc:i32, cs_sz:u16, other:u8, tag:u8）、
//! 裝箱純量、建構子/閉包/陣列/字串的欄位佈局、4.36 的 IO 結果（ctor 0/1 各一個欄位）。
//! 引用計數的編碼也相同（v1.36）：rc > 0 單執行緒（非原子）、rc < 0 跨執行緒（原子）、rc 0 永久；
//! 物件交給其他執行緒之前要 `lean_mark_mt`。

// 這些函式只由 C 程式依 lean.h 的約定呼叫
#![allow(clippy::missing_safety_doc)]

use std::ffi::{c_char, c_int, c_void, CStr};

/// 與 ruolean `src/native.rs` 的 `CompatVtable` 相同（含 v1.5 附加的欄位）。
#[repr(C)]
#[derive(Clone, Copy)]
pub struct CompatVtable {
    pub apply1: unsafe extern "C" fn(f: u64, x: u64) -> u64,
    pub apply2: unsafe extern "C" fn(f: u64, a: u64, b: u64) -> u64,
    pub inc: unsafe extern "C" fn(o: u64, n: u64),
    pub dec: unsafe extern "C" fn(o: u64, n: u64),
    pub mk_string: unsafe extern "C" fn(cstr: *const c_char) -> u64,
    pub string_data: unsafe extern "C" fn(o: u64) -> *const c_char,
    pub box0: unsafe extern "C" fn() -> u64,
    pub io_ok: unsafe extern "C" fn(v: u64) -> u64,
    pub io_is_ok: unsafe extern "C" fn(r: u64) -> u8,
    pub io_take_value: unsafe extern "C" fn(r: u64) -> u64,
    pub io_error: unsafe extern "C" fn(cstr: *const c_char) -> u64,
    pub free_cstring: unsafe extern "C" fn(ptr: *mut c_char),
    pub apply_n: unsafe extern "C" fn(f: u64, args: *const u64, n: usize) -> u64,
    pub alloc_object: unsafe extern "C" fn(size: usize) -> u64,
    pub free_object: unsafe extern "C" fn(o: u64),
    pub mark_persistent: unsafe extern "C" fn(o: u64),
    pub mk_string_bytes: unsafe extern "C" fn(p: *const u8, len: usize) -> u64,
    pub mk_user_error: unsafe extern "C" fn(msg: u64) -> u64,
    pub io_show_error: unsafe extern "C" fn(r: u64),
    pub mark_mt: unsafe extern "C" fn(o: u64),
}

static mut VT: Option<CompatVtable> = None;

#[no_mangle]
pub unsafe extern "C" fn ruolean_compat_init(vt: *const CompatVtable) {
    VT = Some(*vt);
}

#[inline]
unsafe fn vt() -> &'static CompatVtable {
    #[allow(static_mut_refs)]
    VT.as_ref().expect("ruolean_compat_init 尚未呼叫")
}

type Obj = *mut c_void;

// ───────────── 配置與引用計數 ─────────────

#[no_mangle]
pub unsafe extern "C" fn lean_alloc_small_object_core(sz: u32) -> Obj {
    (vt().alloc_object)(sz as usize) as Obj
}
#[no_mangle]
pub unsafe extern "C" fn lean_alloc_object(sz: usize) -> Obj {
    (vt().alloc_object)(sz) as Obj
}
#[no_mangle]
pub unsafe extern "C" fn lean_free_object(o: Obj) {
    (vt().free_object)(o as u64)
}
/// inline 的 `lean_dec_ref` 在計數為 1 時呼叫：交給 ruolean 釋放（含子物件）。
#[no_mangle]
pub unsafe extern "C" fn lean_dec_ref_cold(o: Obj) {
    (vt().dec)(o as u64, 1)
}
#[no_mangle]
pub unsafe extern "C" fn lean_inc_ref_huge_n(o: Obj, n: usize) {
    (vt().inc)(o as u64, n as u64)
}
/// inline 的 `lean_inc_ref`／`lean_inc_ref_n` 遇到跨執行緒物件（rc < 0）時呼叫。
#[no_mangle]
pub unsafe extern "C" fn lean_inc_ref_cold(o: Obj) {
    (vt().inc)(o as u64, 1)
}
#[no_mangle]
pub unsafe extern "C" fn lean_inc_ref_n_cold(o: Obj, n: u32) {
    (vt().inc)(o as u64, n as u64)
}
/// 同 lean.h：rc > 0 是單執行緒物件、rc < 0 是跨執行緒物件（v1.36 起 ruolean 也是這個編碼）。
#[no_mangle]
pub unsafe extern "C" fn lean_mark_mt(o: Obj) {
    (vt().mark_mt)(o as u64)
}
#[no_mangle]
pub unsafe extern "C" fn lean_mark_persistent(o: Obj) {
    (vt().mark_persistent)(o as u64)
}
#[no_mangle]
pub extern "C" fn lean_inc_heartbeat() {}

// ───────────── 閉包套用（lean_apply_n 擁有 f 與參數） ─────────────

#[no_mangle]
pub unsafe extern "C" fn lean_apply_1(f: Obj, a: Obj) -> Obj {
    (vt().apply_n)(f as u64, [a as u64].as_ptr(), 1) as Obj
}
#[no_mangle]
pub unsafe extern "C" fn lean_apply_2(f: Obj, a: Obj, b: Obj) -> Obj {
    let msg = if trace_enabled() { as_str(a as u64) } else { None };
    let r = (vt().apply_n)(f as u64, [a as u64, b as u64].as_ptr(), 2);
    if let Some(m) = msg {
        // 與 nativert 相同的格式：字串參數 → IO 結果的字串值
        let out = if (vt().io_is_ok)(r) != 0 {
            as_str(*((r + 8) as *const u64)).unwrap_or_else(|| "<非字串>".into())
        } else {
            "error: Lean handler failed".into()
        };
        eprintln!("[ruolean_compat] {m:?} -> {out:?}");
    }
    r as Obj
}

/// `RUOLEAN_TRACE_CALLBACK=1`：追蹤 C 端以字串參數呼叫 Lean 閉包（GUI 回呼）的結果。
fn trace_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("RUOLEAN_TRACE_CALLBACK").is_some_and(|v| v != "0"))
}

/// 物件是 String（tag 249）時取出內容。
unsafe fn as_str(o: u64) -> Option<String> {
    if o & 1 == 1 || *((o + 7) as *const u8) != 249 {
        return None;
    }
    Some(CStr::from_ptr((vt().string_data)(o)).to_string_lossy().into_owned())
}
#[no_mangle]
pub unsafe extern "C" fn lean_apply_3(f: Obj, a: Obj, b: Obj, c: Obj) -> Obj {
    (vt().apply_n)(f as u64, [a as u64, b as u64, c as u64].as_ptr(), 3) as Obj
}
#[no_mangle]
pub unsafe extern "C" fn lean_apply_4(f: Obj, a: Obj, b: Obj, c: Obj, d: Obj) -> Obj {
    (vt().apply_n)(f as u64, [a as u64, b as u64, c as u64, d as u64].as_ptr(), 4) as Obj
}
#[no_mangle]
pub unsafe extern "C" fn lean_apply_n(f: Obj, n: u32, args: *const Obj) -> Obj {
    (vt().apply_n)(f as u64, args as *const u64, n as usize) as Obj
}

// ───────────── 字串與 IO ─────────────

#[no_mangle]
pub unsafe extern "C" fn lean_mk_string(s: *const c_char) -> Obj {
    (vt().mk_string)(s) as Obj
}
#[no_mangle]
pub unsafe extern "C" fn lean_mk_string_from_bytes(s: *const u8, sz: usize) -> Obj {
    (vt().mk_string_bytes)(s, sz) as Obj
}
#[no_mangle]
pub unsafe extern "C" fn lean_mk_string_unchecked(s: *const u8, sz: usize, _len: usize) -> Obj {
    (vt().mk_string_bytes)(s, sz) as Obj
}
#[no_mangle]
pub unsafe extern "C" fn lean_mk_io_user_error(msg: Obj) -> Obj {
    (vt().mk_user_error)(msg as u64) as Obj
}
#[no_mangle]
pub unsafe extern "C" fn lean_io_result_show_error(r: Obj) {
    (vt().io_show_error)(r as u64)
}

// ───────────── panic / assert ─────────────

#[no_mangle]
pub unsafe extern "C" fn lean_notify_assert(file: *const c_char, line: c_int, cond: *const c_char) {
    eprintln!(
        "INTERNAL PANIC: assertion violation: {} ({}:{line})",
        CStr::from_ptr(cond).to_string_lossy(),
        CStr::from_ptr(file).to_string_lossy()
    );
    std::process::abort();
}
#[no_mangle]
pub unsafe extern "C" fn lean_internal_panic(msg: *const c_char) -> ! {
    eprintln!("INTERNAL PANIC: {}", CStr::from_ptr(msg).to_string_lossy());
    std::process::abort();
}
#[no_mangle]
pub extern "C" fn lean_internal_panic_out_of_memory() -> ! {
    eprintln!("INTERNAL PANIC: out of memory");
    std::process::abort();
}
/// `lean_panic_fn default msg`：印出訊息並回傳預設值（擁有兩者）。
#[no_mangle]
pub unsafe extern "C" fn lean_panic_fn(dflt: Obj, msg: Obj) -> Obj {
    eprintln!("{}", CStr::from_ptr((vt().string_data)(msg as u64)).to_string_lossy());
    (vt().dec)(msg as u64, 1);
    dflt
}

#[no_mangle]
pub extern "C" fn lean_internal_panic_overflow() -> ! {
    eprintln!("INTERNAL PANIC: arithmetic overflow");
    std::process::abort();
}

/// lean.h 的外部物件類別（與 ruolean 的 `io::ExternalClass` 佈局相同；ruolean 釋放時呼叫 finalize）。
#[repr(C)]
pub struct ExternalClass {
    pub finalize: unsafe extern "C" fn(*mut c_void),
    pub foreach: unsafe extern "C" fn(*mut c_void, Obj),
}
#[no_mangle]
pub extern "C" fn lean_register_external_class(
    finalize: unsafe extern "C" fn(*mut c_void),
    foreach: unsafe extern "C" fn(*mut c_void, Obj),
) -> *mut ExternalClass {
    Box::into_raw(Box::new(ExternalClass { finalize, foreach }))
}

// Linux：C shim 符號的匯出跳板（見 build.rs；macOS 上為空）
include!(concat!(env!("OUT_DIR"), "/trampolines.rs"));
