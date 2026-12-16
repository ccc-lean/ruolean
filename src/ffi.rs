//! 專案的 FFI（v1.34）：把 Lake 連結執行檔用的輸入（`moreLinkArgs`、`moreLinkObjs`，也就是
//! `.lake/build/bin/<名稱>.rsp` 中 Lean 自己以外的部分）包成 dylib，給 `ruolean exe` 載入。
//!
//! - 共用的執行期 dylib：`leanffi/` 不加任何專案程式碼建一次（匯出 lean.h 的執行期函式），
//!   快取在 `~/.cache/ruolean/ffi/base-<版本>/`。
//! - 專案 dylib：以 `-undefined dynamic_lookup` 連結專案的靜態函式庫與目的檔（lean.h 的函式在載入時
//!   從共用的執行期 dylib 取得），另外產生一個 C 檔參照程式缺少的 extern 符號，讓連結器把定義它們的
//!   目的檔拉進來（靜態函式庫中沒被參照的目的檔不會進 dylib）。只參照輸入中確實有定義的符號
//!   （以 `nm` 查），否則 dlopen 時會有解析不到的符號。依輸入內容的雜湊快取。

use std::path::{Path, PathBuf};
use std::process::Command;

/// Lean 工具鏈自己加的函式庫（ruolean／libleanshared 已提供）。
const LEAN_LIBS: &[&str] =
    &["leancpp", "Init", "Std", "Lean", "leanrt", "cadical", "Lake", "LeanExport", "gmp", "uv", "ssl", "crypto", "leanshared", "leanshared_1", "Init_shared", "Lake_shared"];

/// 解析 clang 回應檔（以空白分隔，可以用雙引號與反斜線跳脫）。
pub fn parse_rsp(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_word = false;
    let mut quoted = false;
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                quoted = !quoted;
                in_word = true;
            }
            '\\' => {
                if let Some(n) = chars.next() {
                    cur.push(n);
                    in_word = true;
                }
            }
            c if c.is_whitespace() && !quoted => {
                if in_word {
                    out.push(std::mem::take(&mut cur));
                    in_word = false;
                }
            }
            c => {
                cur.push(c);
                in_word = true;
            }
        }
    }
    if in_word {
        out.push(cur);
    }
    out
}

/// 從 Lake 的連結參數去掉 Lean 自己的部分：Lean 模組的目的檔（`.c.o.export`、`.c.o`）、
/// 工具鏈目錄（`-L`、`--sysroot`）、Lean 的函式庫，以及只對執行檔有意義的連結器選項。
pub fn project_link_args(raw: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut i = 0;
    let is_toolchain = |p: &str| p.contains("/toolchains/") || p.contains("/.elan/");
    while i < raw.len() {
        let a = &raw[i];
        if a == "-L" || a == "--sysroot" || a == "-o" {
            let v = raw.get(i + 1).cloned().unwrap_or_default();
            if a == "-L" && !is_toolchain(&v) {
                out.push(format!("-L{v}"));
            }
            i += 2;
            continue;
        }
        i += 1;
        if a.ends_with(".c.o.export") || a.ends_with(".c.o") {
            continue;
        }
        if let Some(d) = a.strip_prefix("-L") {
            if is_toolchain(d) {
                continue;
            }
        }
        if let Some(l) = a.strip_prefix("-l") {
            if LEAN_LIBS.contains(&l) {
                continue;
            }
        }
        if a.starts_with("--sysroot=") || a == "-fuse-ld=lld" || a == "-Wl,-dead_strip" || a == "-rdynamic" || a == "-Wl,-export_dynamic" {
            continue;
        }
        out.push(a.clone());
    }
    out
}

/// `~/.cache/ruolean/ffi`（`XDG_CACHE_HOME` 優先；不受 `RUOLEAN_CODE_CACHE` 影響）。
fn cache_root() -> PathBuf {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".cache"));
    base.join("ruolean/ffi")
}

fn dylib_name() -> &'static str {
    if cfg!(target_os = "macos") {
        "libruolean_leanffi.dylib"
    } else {
        "libruolean_leanffi.so"
    }
}

/// 共用的執行期 dylib：`RUOLEAN_LEANFFI` 指定的檔案；否則用 ruolean 原始碼中的 `leanffi/`
/// 建一次（不含任何專案程式碼）並快取。
pub fn base_runtime() -> Result<PathBuf, String> {
    if let Some(p) = std::env::var_os("RUOLEAN_LEANFFI") {
        return Ok(PathBuf::from(p));
    }
    let dir = cache_root().join(format!("base-{}", env!("CARGO_PKG_VERSION")));
    let out = dir.join("release").join(dylib_name());
    if out.exists() {
        return Ok(out);
    }
    // 多個 ruolean 同時第一次使用（v1.39）：只有一個建置，其他的等它建好再取用
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let _lock = lock_file(&dir.join("build.lock"))?;
    if out.exists() {
        return Ok(out);
    }
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("leanffi");
    if !src.join("Cargo.toml").exists() {
        return Err(format!("找不到 leanffi 原始碼（{}）；以 RUOLEAN_LEANFFI 指定共用的執行期 dylib", src.display()));
    }
    let include = crate::default_lean_lib().join("../../include");
    eprintln!("[ruolean] 第一次使用：建置共用的 FFI 執行期（{}）", dir.display());
    let st = Command::new("cargo")
        .args(["build", "--release", "--quiet"])
        .current_dir(&src)
        .env("CARGO_TARGET_DIR", &dir)
        .env("RUOLEAN_FFI_C", "")
        .env("RUOLEAN_FFI_LIBS", "")
        .env("RUOLEAN_FFI_GUI", "0")
        .env_remove("RUOLEAN_FFI_LINK_ARGS")
        .env_remove("RUOLEAN_FFI_CFLAGS")
        .env("LEAN_INCLUDE", include)
        .status()
        .map_err(|e| format!("執行 cargo: {e}"))?;
    if !st.success() || !out.exists() {
        return Err("建置共用的 FFI 執行期失敗".into());
    }
    Ok(out)
}

/// 取得檔案的獨占鎖（`flock`）；回傳的檔案關閉時釋放。
pub fn lock_file(path: &Path) -> Result<std::fs::File, String> {
    let f = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    f.lock().map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(f)
}

/// 連結參數中實際的輸入檔：目的檔、靜態／動態函式庫（`-l` 在 `-L` 目錄中找）。
fn input_files(args: &[String]) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    for a in args {
        if let Some(d) = a.strip_prefix("-L") {
            dirs.push(PathBuf::from(d));
        }
    }
    let mut files = Vec::new();
    for a in args {
        if let Some(l) = a.strip_prefix("-l") {
            for d in &dirs {
                let found = ["a", "dylib", "so"].iter().map(|x| d.join(format!("lib{l}.{x}"))).find(|p| p.exists());
                if let Some(p) = found {
                    files.push(p);
                    break;
                }
            }
        } else if !a.starts_with('-') && Path::new(a).is_file() {
            files.push(PathBuf::from(a));
        }
    }
    files
}

/// 檔案中定義的全域符號（`nm`；macOS 的 C 符號前面有底線，這裡去掉）。
fn defined_symbols(files: &[PathBuf]) -> std::collections::HashSet<String> {
    let mut set = std::collections::HashSet::new();
    for f in files {
        let Ok(out) = Command::new("nm").arg("-gU").arg(f).output() else { continue };
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            let mut it = line.split_whitespace().rev();
            let (Some(sym), Some(kind)) = (it.next(), it.next()) else { continue };
            if !matches!(kind, "T" | "D" | "S" | "B" | "t" | "d") {
                continue;
            }
            let sym = if cfg!(target_os = "macos") { sym.strip_prefix('_').unwrap_or(sym) } else { sym };
            set.insert(sym.to_string());
        }
    }
    set
}

/// 建立（或取用快取的）專案 dylib。`symbols` 是程式缺少的 extern 的 C 符號。
/// 輸入中沒有定義任何一個時回傳 `None`（不需要專案 dylib）。
pub fn project_dylib(args: &[String], symbols: &[String]) -> Result<Option<PathBuf>, String> {
    use std::hash::{Hash, Hasher};
    let files = input_files(args);
    let defined = defined_symbols(&files);
    let mut keep: Vec<&String> = symbols.iter().filter(|s| defined.contains(*s)).collect();
    keep.sort();
    keep.dedup();
    if keep.is_empty() {
        return Ok(None);
    }
    let mut h = std::collections::hash_map::DefaultHasher::new();
    env!("CARGO_PKG_VERSION").hash(&mut h);
    std::env::current_dir().ok().hash(&mut h);
    args.hash(&mut h);
    keep.hash(&mut h);
    for f in &files {
        crate::codecache::hash_file(&mut h, f);
    }
    let dir = cache_root();
    let out = dir.join(format!("proj-{:016x}.{}", h.finish(), if cfg!(target_os = "macos") { "dylib" } else { "so" }));
    if out.exists() {
        return Ok(Some(out));
    }
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    // 同一個專案的多個 ruolean 同時啟動（v1.39）：只有一個連結，其他的等它完成
    let _lock = lock_file(&out.with_extension("lock"))?;
    if out.exists() {
        return Ok(Some(out));
    }
    let keep_c = dir.join(format!("keep-{}.c", std::process::id()));
    let mut src = String::from("/* ruolean：讓連結器把定義這些 extern 的目的檔拉進 dylib */\n");
    for s in &keep {
        src.push_str(&format!("extern char {s}[];\n"));
    }
    src.push_str("void *ruolean_ffi_keep[] = {\n");
    for s in &keep {
        src.push_str(&format!("  (void *){s},\n"));
    }
    src.push_str("};\n");
    std::fs::write(&keep_c, src).map_err(|e| format!("{}: {e}", keep_c.display()))?;
    let tmp = out.with_extension(format!("tmp{}", std::process::id()));
    let mut cmd = Command::new("cc");
    if cfg!(target_os = "macos") {
        cmd.args(["-dynamiclib", "-Wl,-undefined,dynamic_lookup"]);
    } else {
        cmd.args(["-shared", "-fPIC"]);
    }
    cmd.arg("-o").arg(&tmp).arg(&keep_c).args(args);
    if cfg!(target_os = "macos") {
        // Rust 靜態函式庫（rustls 等）常用到的系統框架；沒用到的不會有影響
        cmd.args(["-framework", "CoreFoundation", "-framework", "Security", "-framework", "SystemConfiguration", "-lc++", "-lobjc"]);
    }
    let st = cmd.output().map_err(|e| format!("執行 cc: {e}"))?;
    let _ = std::fs::remove_file(&keep_c);
    if !st.status.success() {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("連結專案的 FFI dylib 失敗：\n{}", String::from_utf8_lossy(&st.stderr)));
    }
    std::fs::rename(&tmp, &out).map_err(|e| format!("{}: {e}", out.display()))?;
    Ok(Some(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rsp_and_filter() {
        let rsp = r#""/w/.lake/build/ir/A.c.o.export" "/w/util/x/shim.o" "-L/opt/homebrew/lib" "-lavformat" "-Lutil/db" "-lleanai_db" "-L" "/u/.elan/toolchains/v4.37.0/lib/lean" "--sysroot" "/u/.elan/toolchains/v4.37.0" "-fuse-ld=lld" "-lleancpp" "-lInit" "-lc++" "-Wl,-dead_strip""#;
        let a = parse_rsp(rsp);
        assert_eq!(a.len(), 15);
        assert_eq!(
            project_link_args(&a),
            vec!["/w/util/x/shim.o", "-L/opt/homebrew/lib", "-lavformat", "-Lutil/db", "-lleanai_db", "-lc++"]
        );
    }
}
