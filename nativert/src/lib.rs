//! `ruolean_compat`：原生專案的 FFI 相容層。
//!
//! 以 cdylib 建置，匯出與 Lean `@[extern]` 同名的 C 符號；宿主 `ruolean run --native`
//! 會 dlopen 此檔，先呼叫 `ruolean_compat_init` 注入執行期函式表（避免執行期被複製兩份），
//! 之後 JIT 以 dlsym 解析的位址呼叫這些函式。
//!
//! 目前支援 leangui（Tauri）：`leangui_run_lean`、`leangui_eval_lean`、`leangui_dispatch_lean`。

// 這些 extern "C" 函式只由 C/宿主依 FFI 約定呼叫，安全條件即「參數為有效的 Lean 物件/C 字串」
#![allow(clippy::missing_safety_doc)]

use std::ffi::{c_char, c_void, CStr, CString};

/// 宿主執行期函式表（與 ruolean `src/native.rs` 的 `CompatVtable` 保持一致）。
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
    /// v1.5 附加給 leanffi 的 7 個欄位（這裡不用）
    _v15: [usize; 7],
    /// v1.36：物件交給其他執行緒之前呼叫（同 lean.h 的 `lean_mark_mt`）
    pub mark_mt: unsafe extern "C" fn(o: u64),
}

static mut VT: Option<CompatVtable> = None;

#[no_mangle]
pub unsafe extern "C" fn ruolean_compat_init(vt: *const CompatVtable) {
    {
        VT = Some(*vt);
    }
}

#[inline]
unsafe fn vt() -> &'static CompatVtable {
    #[allow(static_mut_refs)]
    VT.as_ref().expect("ruolean_compat_init 尚未呼叫")
}

// ───────────────────── leangui（Tauri） ─────────────────────

unsafe extern "C" {
    // 來自 libleangui_native.a（Tauri 靜態函式庫，由 native/build.sh 建置）
    fn leangui_run(
        title: *const c_char,
        html: *const c_char,
        asset_dir: *const c_char,
        cb: *mut c_void,
        ctx: *mut c_void,
    ) -> i32;
    fn leangui_eval(js: *const c_char) -> i32;
    fn leangui_dispatch(f: unsafe extern "C" fn(ctx: *mut c_void), ctx: *mut c_void) -> i32;
}

/// 由 Rust（Tauri）呼叫：把訊息交給 Lean 的處理函式，回傳 C 字串（宿主負責釋放）。
/// 匯出為 `ruolean_compat_lean_callback`，讓 ruolean 的測試能走同一條回呼路徑。
#[export_name = "ruolean_compat_lean_callback"]
pub unsafe extern "C" fn lean_callback(ctx: *mut c_void, msg: *const c_char) -> *mut c_char {
    let f = ctx as u64;
    let s = (vt().mk_string)(msg);
    // 注意：宿主的 apply2 是「借用」f（內部自己 inc），不同於 C 的 lean_apply_2，
    // 所以這裡不能先 inc f（否則每次呼叫都漏一個引用）。
    let r = (vt().apply2)(f, s, (vt().box0)());
    let out = if (vt().io_is_ok)(r) != 0 {
        // io_take_value 會消耗 r 並轉交 v 的所有權：之後不可再 dec r，但要 dec v
        let v = (vt().io_take_value)(r);
        // 複製一份（宿主會以 free 釋放）
        let o = CStr::from_ptr((vt().string_data)(v)).to_owned();
        (vt().dec)(v, 1);
        o
    } else {
        (vt().dec)(r, 1);
        CString::new("error: Lean handler failed").unwrap()
    };
    if trace_enabled() {
        eprintln!("[ruolean_compat] {:?} -> {:?}", CStr::from_ptr(msg), out);
    }
    out.into_raw() as *mut c_char
}

/// `RUOLEAN_TRACE_CALLBACK=1` 時把每次回呼的訊息與結果印到 stderr（GUI 煙霧測試用）。
fn trace_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("RUOLEAN_TRACE_CALLBACK").is_some_and(|v| v != "0"))
}

/// 對應 `leangui_shim.c` 的 `leangui_run_lean`。
/// 參數 title/html/asset_dir 是 Lean String 物件（不是 C 字串）。
#[no_mangle]
pub unsafe extern "C" fn leangui_run_lean(
    title: *const c_char,
    html: *const c_char,
    asset_dir: *const c_char,
    handler: *mut c_void,
    _w: u64,
) -> u64 {
    // 對應 shim：`lean_string_size(asset_dir) > 1` 時才帶資源目錄（空字串 → null）
    let dir = if !asset_dir.is_null() && unsafe { *(asset_dir as *const u64).add(1) } > 1 {
        lean_str(asset_dir as u64)
    } else {
        std::ptr::null()
    };
    let rc = leangui_run(
        lean_str(title as u64),
        lean_str(html as u64),
        dir,
        lean_callback as *mut c_void,
        handler,
    );
    (vt().dec)(handler as u64, 1);
    if rc == 0 {
        (vt().io_ok)((vt().box0)())
    } else {
        (vt().io_error)(c"leangui: failed to run the window".as_ptr())
    }
}

/// 對應 `leangui_shim.c` 的 `leangui_eval_lean`。
#[no_mangle]
pub unsafe extern "C" fn leangui_eval_lean(js: *const c_char, _w: u64) -> u64 {
    let rc = leangui_eval(lean_str(js as u64));
    if rc == 0 {
        (vt().io_ok)((vt().box0)())
    } else {
        (vt().io_error)(c"leangui: eval failed (not on the main thread or no window)".as_ptr())
    }
}

/// Lean String 物件 → C 字串（資料在偏移 32，NUL 結尾）。
/// 對應原始 shim 的 `lean_string_cstr`。
unsafe fn lean_str(o: u64) -> *const c_char {
    (o + 32) as *const c_char
}

/// 派送到主執行緒的工作：執行 IO Unit 閉包；錯誤印到 stderr。
unsafe extern "C" fn lean_action(ctx: *mut c_void) {
    let act = ctx as u64;
    (vt().inc)(act, 1);
    let r = (vt().apply1)(act, (vt().box0)());
    if (vt().io_is_ok)(r) == 0 {
        eprintln!("leangui: dispatched action failed");
    }
    (vt().dec)(r, 1);
    (vt().dec)(act, 2); /* 派送時持有的參考 + 前面補的 */
}

/// 對應 `leangui_shim.c` 的 `leangui_dispatch_lean`。
#[no_mangle]
pub unsafe extern "C" fn leangui_dispatch_lean(act: *mut c_void, _w: u64) -> u64 {
    // 物件將跨執行緒使用（對應 shim 的 lean_mark_mt）
    (vt().mark_mt)(act as u64);
    let rc = leangui_dispatch(lean_action, act);
    if rc != 0 {
        (vt().dec)(act as u64, 1);
        return (vt().io_error)(c"leangui: dispatch failed (no window)".as_ptr());
    }
    (vt().io_ok)((vt().box0)())
}
