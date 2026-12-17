//! ruolean：讀取 Lean 4 的 `.olean` 檔案、解碼 IR，並以 Cranelift JIT 執行程式碼。

// 執行期模擬 lean.h 的 C ABI，unsafe 函式安全性由呼叫端（降階器）保證
#![allow(clippy::missing_safety_doc)]

pub mod codecache;
pub mod expr;
pub mod ext;
pub mod ffi;
pub mod hash;
pub mod io;
pub mod ir;
pub mod jit;
pub mod jitmem;
pub mod leanmode;
pub mod leanrt;
pub mod leanrt_fns;
pub mod leanrt_std;
pub mod lower;
pub mod module;
pub mod name;
pub mod native;
pub mod olean;
pub mod prim;
pub mod prof;
pub mod progcache;
pub mod reachcache;
pub mod rt;
pub mod task;
pub mod uv;

/// 沒被接住的 C++ 例外（libleanshared 丟出的 `lean::exception`）印出訊息後以結束碼 1 結束，
/// 與原生 `lean` 相同（`src/terminate.cpp`），而不是 abort。
pub fn install_terminate_handler() {
    extern "C" {
        fn ruolean_install_terminate();
    }
    unsafe { ruolean_install_terminate() }
}

/// ruolean 支援的 Lean 版本（elan 的工具鏈名稱）。
pub const LEAN_VERSION: &str = "v4.37.0";

/// 工具鏈的 `lib/lean`：環境變數 `LEAN_LIB`，否則為 elan 安裝的 [`LEAN_VERSION`]。
pub fn default_lean_lib() -> std::path::PathBuf {
    std::env::var("LEAN_LIB").map(std::path::PathBuf::from).unwrap_or_else(|_| {
        std::path::PathBuf::from(std::env::var("HOME").unwrap_or_default())
            .join(format!(".elan/toolchains/leanprover--lean4---{LEAN_VERSION}/lib/lean"))
    })
}

/// 依要執行的 olean 選擇工具鏈：沒有設定 `LEAN_LIB`、而 elan 裝有該 olean 記錄的 Lean 版本時，
/// 把 `LEAN_LIB` 設成那個版本的 `lib/lean`（之後的搜尋路徑、libleanshared 都跟著用它）。
/// `path` 可以是 olean 檔或專案目錄（取其中第一個 olean）。回傳選到的版本。
pub fn select_toolchain_for(path: &std::path::Path) -> Option<String> {
    if std::env::var_os("LEAN_LIB").is_some() {
        return None;
    }
    let file = if path.is_dir() { first_olean(path, 6)? } else { path.to_path_buf() };
    let mut head = [0u8; 0x28];
    use std::io::Read;
    std::fs::File::open(&file).ok()?.read_exact(&mut head).ok()?;
    if &head[0..5] != b"olean" {
        return None;
    }
    let ver = String::from_utf8_lossy(&head[7..0x28]).trim_end_matches('\0').to_string();
    let lib = std::path::PathBuf::from(std::env::var("HOME").unwrap_or_default())
        .join(format!(".elan/toolchains/leanprover--lean4---v{ver}/lib/lean"));
    if !lib.join("Init").is_dir() {
        return None;
    }
    std::env::set_var("LEAN_LIB", &lib);
    Some(ver)
}

fn first_olean(dir: &std::path::Path, depth: u32) -> Option<std::path::PathBuf> {
    let mut dirs = Vec::new();
    for e in std::fs::read_dir(dir).ok()?.flatten() {
        let p = e.path();
        if p.extension().is_some_and(|x| x == "olean") {
            return Some(p);
        }
        if p.is_dir() && depth > 0 {
            dirs.push(p);
        }
    }
    dirs.sort();
    dirs.iter().find_map(|d| first_olean(d, depth - 1))
}
