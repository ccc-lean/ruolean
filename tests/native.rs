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
