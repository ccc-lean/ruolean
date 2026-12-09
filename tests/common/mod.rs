//! 測試共用的輔助函式。

use std::path::PathBuf;

/// 找出 Lean 工具鏈的 lib 目錄（含 `Init/` 的 olean）。
/// 優先順序：環境變數 `LEAN_LIB` → elan 的 `v4.37.0-rc2` 工具鏈。
pub fn lib_dir() -> Option<PathBuf> {
    if let Ok(dir) = std::env::var("LEAN_LIB") {
        let dir = PathBuf::from(dir);
        return dir.join("Init").is_dir().then_some(dir);
    }
    let dir = PathBuf::from(std::env::var("HOME").unwrap_or_default())
        .join(".elan/toolchains/leanprover--lean4---v4.37.0-rc2/lib/lean");
    dir.join("Init").is_dir().then_some(dir)
}
