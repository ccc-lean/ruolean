//! 編譯專案原本以 `lean.h` 寫成的 C shim，連結進這個 dylib。
//!
//! 環境變數：
//! - `RUOLEAN_FFI_C`：C 檔路徑（冒號分隔）；預設為 leangui 的 `native/c/leangui_shim.c`
//! - `RUOLEAN_FFI_LIBS`：額外的靜態函式庫 `目錄=名稱`（冒號分隔）；預設為 leangui 的 Tauri 原生層
//! - `LEAN_INCLUDE`：`lean.h` 所在目錄；預設為 elan 的 v4.36.0 工具鏈
//! - `RUOLEAN_FFI_GUI`：設為 0 時不連結 macOS GUI framework / Linux WebKitGTK（非 GUI 專案）
use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    let home = env::var("HOME").unwrap_or_default();
    let leangui = env::var("LEANGUI_DIR").unwrap_or_else(|_| "/Users/Shared/ccc/lean/leangui".into());
    let include = env::var("LEAN_INCLUDE")
        .unwrap_or_else(|_| format!("{home}/.elan/toolchains/leanprover--lean4---v4.36.0/include"));
    let sources = env::var("RUOLEAN_FFI_C").unwrap_or_else(|_| format!("{leangui}/native/c/leangui_shim.c"));
    let libs = env::var("RUOLEAN_FFI_LIBS")
        .unwrap_or_else(|_| format!("{leangui}/native/target/release=leangui_native"));
    for v in ["RUOLEAN_FFI_C", "RUOLEAN_FFI_LIBS", "LEAN_INCLUDE", "RUOLEAN_FFI_GUI", "LEANGUI_DIR"] {
        println!("cargo:rerun-if-env-changed={v}");
    }

    // 1. C shim → 靜態函式庫
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    let mut objs = Vec::new();
    for (i, src) in sources.split(':').filter(|s| !s.is_empty()).enumerate() {
        println!("cargo:rerun-if-changed={src}");
        let obj = out.join(format!("shim{i}.o"));
        let st = Command::new("cc")
            .args(["-O2", "-fPIC", "-c", "-I", &include, src, "-o"])
            .arg(&obj)
            .status()
            .expect("執行 cc");
        assert!(st.success(), "編譯 {src} 失敗");
        objs.push(obj);
    }
    let lib = out.join("libffishim.a");
    let _ = std::fs::remove_file(&lib);
    let st = Command::new("ar").arg("crs").arg(&lib).args(&objs).status().expect("執行 ar");
    assert!(st.success(), "ar 失敗");
    println!("cargo:rustc-link-search=native={}", out.display());
    // whole-archive：shim 的符號沒有被 Rust 參照，否則會被連結器丟掉
    println!("cargo:rustc-link-lib=static:+whole-archive=ffishim");
    // cdylib 只匯出 Rust 的符號；把 shim 定義的全域符號（Lean 的 @[extern] 實作）加進匯出清單
    let macos = env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos");
    let nm = Command::new("nm").args(["-g", "-P"]).args(&objs).output().expect("執行 nm");
    for line in String::from_utf8_lossy(&nm.stdout).lines() {
        let mut it = line.split_whitespace();
        let (Some(sym), Some(kind)) = (it.next(), it.next()) else { continue };
        if kind == "T" {
            if macos {
                println!("cargo:rustc-cdylib-link-arg=-Wl,-exported_symbol,{sym}");
            } else {
                println!("cargo:rustc-cdylib-link-arg=-Wl,--export-dynamic-symbol={sym}");
            }
        }
    }

    // 2. 專案的其他靜態函式庫
    for spec in libs.split(':').filter(|s| !s.is_empty()) {
        let (dir, name) = spec.split_once('=').expect("RUOLEAN_FFI_LIBS 格式：目錄=名稱");
        println!("cargo:rustc-link-search=native={dir}");
        println!("cargo:rustc-link-lib=static={name}");
    }

    // 3. GUI 的系統函式庫（同 nativert）
    if env::var("RUOLEAN_FFI_GUI").as_deref() == Ok("0") {
        return;
    }
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        for f in ["WebKit", "AppKit", "Foundation", "CoreFoundation", "Security", "Carbon"] {
            println!("cargo:rustc-link-arg=-framework");
            println!("cargo:rustc-link-arg={f}");
        }
        for l in ["-liconv", "-lobjc", "-lc++"] {
            println!("cargo:rustc-link-arg={l}");
        }
    } else {
        for l in [
            "webkit2gtk-4.1", "gtk-3", "gdk-3", "z", "pangocairo-1.0", "pango-1.0", "harfbuzz", "atk-1.0",
            "cairo-gobject", "cairo", "gdk_pixbuf-2.0", "soup-3.0", "gmodule-2.0", "glib-2.0", "gio-2.0",
            "javascriptcoregtk-4.1", "gobject-2.0", "dl", "m",
        ] {
            println!("cargo:rustc-link-lib=dylib={l}");
        }
    }
}
