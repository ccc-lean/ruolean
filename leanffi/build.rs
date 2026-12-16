//! 編譯專案原本以 `lean.h` 寫成的 C shim，連結進這個 dylib。
//!
//! 環境變數：
//! - `RUOLEAN_FFI_C`：C 檔路徑（冒號分隔）；預設為 leangui 的 `native/c/leangui_shim.c`
//! - `RUOLEAN_FFI_LIBS`：額外的靜態函式庫 `目錄=名稱`（冒號分隔）；預設為 leangui 的 Tauri 原生層
//! - `LEAN_INCLUDE`：`lean.h` 所在目錄；預設為 elan 的 v4.37.0 工具鏈
//! - `RUOLEAN_FFI_GUI`：設為 0 時不連結 macOS GUI framework / Linux WebKitGTK（非 GUI 專案）
//! - `RUOLEAN_FFI_CFLAGS`：編譯 C shim 的額外參數（空白分隔），例如 `-I/opt/homebrew/include`
//! - `RUOLEAN_FFI_LINK_ARGS`：額外的連結參數（空白分隔），例如 `-L/opt/homebrew/lib -lavformat`
use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    let home = env::var("HOME").unwrap_or_default();
    let leangui = env::var("LEANGUI_DIR").unwrap_or_else(|_| "/Users/Shared/ccc/lean/leangui".into());
    let include = env::var("LEAN_INCLUDE")
        .unwrap_or_else(|_| format!("{home}/.elan/toolchains/leanprover--lean4---v4.37.0/include"));
    let sources = env::var("RUOLEAN_FFI_C").unwrap_or_else(|_| format!("{leangui}/native/c/leangui_shim.c"));
    let libs = env::var("RUOLEAN_FFI_LIBS")
        .unwrap_or_else(|_| format!("{leangui}/native/target/release=leangui_native"));
    // RUOLEAN_FFI_LIBS="" 表示不連結其他函式庫
    let cflags = env::var("RUOLEAN_FFI_CFLAGS").unwrap_or_default();
    for v in ["RUOLEAN_FFI_C", "RUOLEAN_FFI_LIBS", "LEAN_INCLUDE", "RUOLEAN_FFI_GUI", "LEANGUI_DIR", "RUOLEAN_FFI_CFLAGS"] {
        println!("cargo:rerun-if-env-changed={v}");
    }

    // 1. C shim → 靜態函式庫
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    let mut objs = Vec::new();
    for (i, src) in sources.split(':').filter(|s| !s.is_empty()).enumerate() {
        println!("cargo:rerun-if-changed={src}");
        let obj = out.join(format!("shim{i}.o"));
        let mut cmd = Command::new("cc");
        if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
            cmd.arg("-mmacosx-version-min=11.0");
        }
        let st = cmd
            .args(["-O2", "-fPIC", "-c", "-I", &include])
            .args(cflags.split_whitespace())
            .args([src, "-o"])
            .arg(&obj)
            .status()
            .expect("執行 cc");
        assert!(st.success(), "編譯 {src} 失敗");
        objs.push(obj);
    }
    if objs.is_empty() {
        // 沒有專案的 C shim（例如 `ruolean exe` 用的共用執行期）：放一個空的目的檔，後面的流程不變
        let src = out.join("empty.c");
        std::fs::write(&src, "int ruolean_leanffi_no_shim;\n").unwrap();
        let obj = out.join("empty.o");
        let st = Command::new("cc").args(["-O2", "-fPIC", "-c"]).arg(&src).arg("-o").arg(&obj).status().expect("執行 cc");
        assert!(st.success(), "編譯空的 shim 失敗");
        objs.push(obj);
    }
    let lib = out.join("libffishim.a");
    let _ = std::fs::remove_file(&lib);
    let st = Command::new("ar").arg("crs").arg(&lib).args(&objs).status().expect("執行 ar");
    assert!(st.success(), "ar 失敗");
    println!("cargo:rustc-link-search=native={}", out.display());
    // whole-archive：shim 的符號沒有被 Rust 參照，否則會被連結器丟掉
    println!("cargo:rustc-link-lib=static:+whole-archive=ffishim");
    // cdylib 只匯出 Rust 的符號；把 shim 定義的全域符號（Lean 的 @[extern] 實作）也匯出：
    // - macOS：加進匯出清單（-exported_symbol）
    // - Linux：rustc 的 version script 會把非 Rust 符號變成 local，無法從外部加入；改用 objcopy 把 shim 的
    //   符號改名為 __ruolean_shim_<名>，再產生同名的 Rust naked 跳板（#[no_mangle]，一個尾跳躍）匯出
    let macos = env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos");
    let nm = Command::new("nm").args(["-g", "-P"]).args(&objs).output().expect("執行 nm");
    let syms: Vec<String> = String::from_utf8_lossy(&nm.stdout)
        .lines()
        .filter_map(|l| {
            let mut it = l.split_whitespace();
            let (sym, kind) = (it.next()?, it.next()?);
            (kind == "T").then(|| sym.to_string())
        })
        .collect();
    let mut tramp = String::new();
    if macos {
        for sym in &syms {
            println!("cargo:rustc-cdylib-link-arg=-Wl,-exported_symbol,{sym}");
        }
    } else {
        let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
        let jump = if arch == "aarch64" { "b" } else { "jmp" };
        for obj in &objs {
            let mut cmd = Command::new("objcopy");
            for sym in &syms {
                cmd.arg(format!("--redefine-sym={sym}=__ruolean_shim_{sym}"));
            }
            let st = cmd.arg(obj).status().expect("執行 objcopy");
            assert!(st.success(), "objcopy 失敗");
        }
        for sym in &syms {
            tramp.push_str(&format!(
                "extern \"C\" {{ fn __ruolean_shim_{sym}(); }}\n\
                 #[unsafe(naked)]\n#[no_mangle]\npub extern \"C\" fn {sym}() {{ core::arch::naked_asm!(\"{jump} {{}}\", sym __ruolean_shim_{sym}) }}\n"
            ));
        }
        // objcopy 改過物件檔後重建靜態函式庫
        let _ = std::fs::remove_file(&lib);
        let st = Command::new("ar").arg("crs").arg(&lib).args(&objs).status().expect("執行 ar");
        assert!(st.success(), "ar 失敗");
    }
    std::fs::write(out.join("trampolines.rs"), tramp).unwrap();

    // 2. 專案的其他靜態函式庫
    for spec in libs.split(':').filter(|s| !s.is_empty()) {
        let (dir, name) = spec.split_once('=').expect("RUOLEAN_FFI_LIBS 格式：目錄=名稱");
        println!("cargo:rustc-link-search=native={dir}");
        println!("cargo:rustc-link-lib=static={name}");
    }

    // 額外的連結參數（空白分隔），例如 macOS framework：
    //   RUOLEAN_FFI_LINK_ARGS="-framework Metal -framework MetalPerformanceShaders -lc++"
    println!("cargo:rerun-if-env-changed=RUOLEAN_FFI_LINK_ARGS");
    if let Ok(extra) = env::var("RUOLEAN_FFI_LINK_ARGS") {
        for a in extra.split_whitespace() {
            println!("cargo:rustc-link-arg={a}");
        }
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
