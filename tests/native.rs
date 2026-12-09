//! 原生層（nativert）回呼的迴歸測試：走與 Tauri 點擊相同的路徑
//!（`ruolean_compat_lean_callback` → CompatVtable → Lean handler），
//! 檢查回傳值、handler 閉包的引用計數不變、且沒有物件洩漏或重複釋放。
//!
//! 需要：nativert 的 dylib（`cd nativert && cargo build`）與 leangui 的 olean
//!（`LEANGUI_LIB`，預設 `/Users/Shared/ccc/lean/leangui/.lake/build/lib/lean`）；
//! 找不到時略過。v1.2 的閃退（重複釋放 IO 結果）會在這裡被抓到。

use ruolean::lower::{compile_native, Program};
use ruolean::name::parse_name;
use ruolean::native::NativeLibs;
use ruolean::rt::{alloc_closure, box_nat, live_objects, rc_of, wr};
use std::ffi::{c_char, c_void, CStr, CString};
use std::path::PathBuf;

mod common;
use common::lib_dir;

/// 存活物件數是行程全域的：這些測試必須依序執行。
static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

type Callback = unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_char;

fn nativert_dylib() -> Option<PathBuf> {
    let ext = if cfg!(target_os = "macos") { "dylib" } else { "so" };
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!("nativert/target/debug/libruolean_compat.{ext}"));
    p.exists().then_some(p)
}

fn leangui_lib() -> Option<PathBuf> {
    let p = std::env::var("LEANGUI_LIB")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/Users/Shared/ccc/lean/leangui/.lake/build/lib/lean"));
    p.join("examples/Hello.olean").exists().then_some(p)
}

/// 以 C 回呼協定送一則訊息，回傳 handler 的字串結果（並以宿主的方式釋放）。
unsafe fn call(cb: Callback, f: u64, msg: &str) -> String {
    let c = CString::new(msg).unwrap();
    let out = cb(f as *mut c_void, c.as_ptr());
    let s = CStr::from_ptr(out).to_string_lossy().into_owned();
    drop(CString::from_raw(out));
    s
}

#[test]
fn hello_callback_ownership() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (Some(lib), Some(dylib), Some(gui)) = (lib_dir(), nativert_dylib(), leangui_lib()) else {
        eprintln!("略過：缺 LEAN_LIB、nativert dylib 或 leangui olean");
        return;
    };
    let mut prog = Program::new();
    prog.add_dir(&lib.join("Init")).unwrap();
    for m in ["GUI/Native.olean", "GUI.olean", "examples/Hello.olean"] {
        prog.add_olean(&gui.join(m)).unwrap();
    }
    let mut libs = NativeLibs::new();
    libs.load(dylib.to_str().unwrap()).unwrap();
    let cb: Callback = unsafe { std::mem::transmute(libs.resolve("ruolean_compat_lean_callback").expect("callback 符號")) };

    let roots: Vec<_> = ["ST.Prim.mkRef", "GUI.run._lam_0._boxed", "main._lam_0._boxed"].iter().map(|n| parse_name(n)).collect();
    let still = libs.resolve_missing(&prog, &roots);
    assert!(still.is_empty(), "缺外部函式: {still:?}");
    let c = compile_native(&prog, &roots, libs.symbols()).expect("編譯");
    let entry = |n: &str| c.entry(&parse_name(n)).unwrap() as usize;

    unsafe {
        // 與 Hello 的 main 相同：counter ← IO.mkRef 0；run 的 handler = GUI.run._lam_0 [user]
        let mkref: extern "C" fn(u64, u64, u64, u64) -> u64 = std::mem::transmute(entry("ST.Prim.mkRef"));
        let cell = mkref(1, 1, box_nat(0), box_nat(0));
        let user = alloc_closure(entry("main._lam_0._boxed") as u64, 5, 2);
        wr(user, 24, box_nat(0));
        wr(user, 32, cell);
        let f = alloc_closure(entry("GUI.run._lam_0._boxed") as u64, 3, 1);
        wr(f, 24, user);

        // 暖身：每個命令先呼叫一次（第一次會延遲建立常數物件，之後不再增加）
        assert_eq!(call(cb, f, "inc\t"), "1");
        call(cb, f, "greet\tx");
        call(cb, f, "bogus\t");
        let rc0 = rc_of(f);
        let live0 = live_objects();
        for i in 2..=50 {
            assert_eq!(call(cb, f, "inc\t"), i.to_string());
            // 沒有視窗時 eval 失敗 → 走錯誤路徑（也要釋放結果）
            assert_eq!(call(cb, f, "greet\tx"), "error: Lean handler failed");
            assert_eq!(call(cb, f, "bogus\t"), "unknown command: bogus");
        }
        assert_eq!(rc_of(f), rc0, "handler 閉包的引用計數改變（回呼漏了/多放了引用）");
        if let (Some(a), Some(b)) = (live0, live_objects()) {
            assert_eq!(b, a, "存活物件數改變：{a} → {b}（洩漏或重複釋放）");
        }
    }
}

fn leanffi_dylib() -> Option<PathBuf> {
    let ext = if cfg!(target_os = "macos") { "dylib" } else { "so" };
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!("leanffi/target/debug/libruolean_leanffi.{ext}"));
    p.exists().then_some(p)
}

/// leanffi 的 lean.h 相容符號：所有權語意與 lean.h 一致（lean_apply_2 擁有 f），
/// C 端配置的物件可由 ruolean 釋放，且沒有洩漏。
#[test]
fn leanffi_lean_h_ownership() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (Some(lib), Some(dylib), Some(gui)) = (lib_dir(), leanffi_dylib(), leangui_lib()) else {
        eprintln!("略過：缺 LEAN_LIB、leanffi dylib 或 leangui olean");
        return;
    };
    let mut prog = Program::new();
    prog.add_dir(&lib.join("Init")).unwrap();
    for m in ["GUI/Native.olean", "GUI.olean", "examples/Hello.olean"] {
        prog.add_olean(&gui.join(m)).unwrap();
    }
    let mut libs = NativeLibs::new();
    libs.load(dylib.to_str().unwrap()).unwrap();
    let sym = |libs: &mut NativeLibs, n: &str| libs.resolve(n).unwrap_or_else(|| panic!("缺符號 {n}"));
    unsafe {
        let apply2: extern "C" fn(u64, u64, u64) -> u64 = std::mem::transmute(sym(&mut libs, "lean_apply_2"));
        let mk_string: extern "C" fn(*const c_char) -> u64 = std::mem::transmute(sym(&mut libs, "lean_mk_string"));
        let alloc: extern "C" fn(u32) -> u64 = std::mem::transmute(sym(&mut libs, "lean_alloc_small_object_core"));
        let dec_cold: extern "C" fn(u64) = std::mem::transmute(sym(&mut libs, "lean_dec_ref_cold"));
        let user_err: extern "C" fn(u64) -> u64 = std::mem::transmute(sym(&mut libs, "lean_mk_io_user_error"));

        let roots: Vec<_> = ["ST.Prim.mkRef", "GUI.run._lam_0._boxed", "main._lam_0._boxed"].iter().map(|n| parse_name(n)).collect();
        assert!(libs.resolve_missing(&prog, &roots).is_empty());
        let c = compile_native(&prog, &roots, libs.symbols()).expect("編譯");
        let entry = |n: &str| c.entry(&parse_name(n)).unwrap() as usize;
        let mkref: extern "C" fn(u64, u64, u64, u64) -> u64 = std::mem::transmute(entry("ST.Prim.mkRef"));
        let cell = mkref(1, 1, box_nat(0), box_nat(0));
        let user = alloc_closure(entry("main._lam_0._boxed") as u64, 5, 2);
        wr(user, 24, box_nat(0));
        wr(user, 32, cell);
        let f = alloc_closure(entry("GUI.run._lam_0._boxed") as u64, 3, 1);
        wr(f, 24, user);

        // 同 leangui_shim.c 的回呼：lean_inc(f); r = lean_apply_2(f, mk_string(msg), box(0)); …; lean_dec(r)
        let call = |msg: &str| -> String {
            ruolean::rt::rt_inc(f, 1);
            let m = CString::new(msg).unwrap();
            let r = apply2(f, mk_string(m.as_ptr()), box_nat(0));
            let out = if ruolean::rt::tag_of(r) == 0 { ruolean::rt::string_of(ruolean::rt::rd(r, 8)).to_string() } else { "error".into() };
            ruolean::rt::rt_dec(r);
            out
        };
        call("inc\t");
        call("greet\tx");
        let rc0 = rc_of(f);
        let live0 = live_objects();
        for i in 2..=40 {
            assert_eq!(call("inc\t"), i.to_string());
            assert_eq!(call("greet\tx"), "error");
        }
        assert_eq!(rc_of(f), rc0, "lean_apply_2 應擁有 f（呼叫端先 inc）");

        // C 端配置建構子（lean_alloc_ctor 的展開）→ 由 lean_dec_ref_cold 釋放（含欄位）
        for _ in 0..20 {
            let o = alloc(16);
            (o as *mut i32).write(1); // lean_set_st_header：rc = 1
            ((o + 6) as *mut u8).write(1); // other = 欄位數
            ((o + 7) as *mut u8).write(0); // tag
            wr(o, 8, user_err(mk_string(c"boom".as_ptr())));
            dec_cold(o);
        }
        if let (Some(a), Some(b)) = (live0, live_objects()) {
            assert_eq!(b, a, "存活物件數改變：{a} → {b}");
        }
    }
}

/// 不需要 GUI 的 leanffi 測試：以 tests/ffi/test_shim.c 建置（CI 可跑）：
///   cd leanffi && RUOLEAN_FFI_C=../tests/ffi/test_shim.c RUOLEAN_FFI_LIBS= RUOLEAN_FFI_GUI=0 \
///     CARGO_TARGET_DIR=../target/leanffi-test cargo build
#[test]
fn leanffi_lean_h_api_without_gui() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let ext = if cfg!(target_os = "macos") { "dylib" } else { "so" };
    let p = std::env::var("RUOLEAN_TEST_LEANFFI").map(PathBuf::from).unwrap_or_else(|_| {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!("target/leanffi-test/debug/libruolean_leanffi.{ext}"))
    });
    if !p.exists() {
        eprintln!("略過：沒有以 test_shim 建置的 leanffi（{}）", p.display());
        return;
    }
    let mut libs = NativeLibs::new();
    libs.load(p.to_str().unwrap()).unwrap();
    let mut sym = |n: &str| libs.resolve(n).unwrap_or_else(|| panic!("缺符號 {n}"));
    unsafe {
        let concat: extern "C" fn(u64, u64) -> u64 = std::mem::transmute(sym("ruolean_test_concat"));
        let range: extern "C" fn(usize) -> u64 = std::mem::transmute(sym("ruolean_test_range"));
        let twice: extern "C" fn(u64, u64) -> u64 = std::mem::transmute(sym("ruolean_test_twice"));
        let io: extern "C" fn(usize) -> u64 = std::mem::transmute(sym("ruolean_test_io"));
        let counter: extern "C" fn(usize) -> u64 = std::mem::transmute(sym("ruolean_test_counter"));
        let counter_get: extern "C" fn(u64) -> usize = std::mem::transmute(sym("ruolean_test_counter_get"));
        let finalized: extern "C" fn() -> i32 = std::mem::transmute(sym("ruolean_test_finalized"));
        extern "C" fn add3(x: u64) -> u64 {
            box_nat(ruolean::rt::unbox(x) + 3)
        }
        let live0 = live_objects();
        for _ in 0..20 {
            let (a, b) = (ruolean::rt::alloc_string("ab"), ruolean::rt::alloc_string("cd"));
            let c = concat(a, b);
            assert_eq!(ruolean::rt::string_of(c), "ab-cd");
            for o in [a, b, c] {
                ruolean::rt::rt_dec(o);
            }
            let arr = range(5);
            let xs: Vec<u64> = (0..ruolean::rt::rd(arr, 8)).map(|i| ruolean::rt::unbox(ruolean::rt::rd(arr, 24 + 8 * i))).collect();
            assert_eq!(xs, vec![0, 1, 2, 3, 4]);
            ruolean::rt::rt_dec(arr);
            let f = alloc_closure(add3 as *const () as u64, 1, 0);
            assert_eq!(ruolean::rt::unbox(twice(f, box_nat(10))), 16);
            let ok = io(4);
            assert_eq!(ruolean::rt::tag_of(ok), 0);
            assert_eq!(ruolean::rt::unbox(ruolean::rt::rd(ok, 8)), 8);
            ruolean::rt::rt_dec(ok);
            let er = io(0);
            assert_eq!(ruolean::rt::tag_of(er), 1);
            assert_eq!(ruolean::rt::io_error_message(er), "zero");
            ruolean::rt::rt_dec(er);
        }
        let before = finalized();
        let c = counter(41);
        assert_eq!(counter_get(c), 41);
        ruolean::rt::rt_dec(c);
        assert_eq!(finalized(), before + 1, "外部物件釋放時應呼叫 finalize");
        if let (Some(a), Some(b)) = (live0, live_objects()) {
            assert_eq!(b, a, "存活物件數改變：{a} → {b}");
        }
    }
}
