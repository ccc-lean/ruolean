//! v1.15／v1.17：以 JIT 執行 Lean 編譯器前端（`ruolean lean`，內建 `samples/LeanDriver.lean`）。
//! 訊息要與原生的 `leandriver` 完全相同（`tests/frontend/*.expected` 以原生版本產生）；若原生的
//! `leandriver` 已建置（`cd samples && lake build leandriver`），另外編譯 `samples/Samples.lean`，
//! 寫出的 olean 要與原生的逐位元組相同。
//! 每次要 JIT 編譯約 19 萬個函式（約半分鐘），所以只在 `RUOLEAN_FRONTEND_TEST=1` 時執行；需要 Lean 4.37 工具鏈。

use std::path::PathBuf;
use std::process::Command;

/// `tests/frontend/<名稱>.lean` 與 `<名稱>.expected`（原生 leandriver 的輸出，檔名寫成 `<FILE>`）。
const CASES: &[&str] = &["Basic"];

#[test]
fn frontend_matches_native_lean() {
    if std::env::var_os("RUOLEAN_FRONTEND_TEST").is_none() {
        return;
    }
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let lib = ruolean::default_lean_lib();
    let sysroot = lib.parent().and_then(|p| p.parent()).expect("工具鏈根目錄");
    // 機器碼快取放在暫存目錄；每個案例跑兩次，第二次從快取載入（v1.19）
    let cache = std::env::temp_dir().join(format!("ruolean-frontend-cache-{}", std::process::id()));
    for name in CASES.iter().flat_map(|n| [n, n]) {
        let src = root.join(format!("tests/frontend/{name}.lean"));
        let expected = std::fs::read_to_string(root.join(format!("tests/frontend/{name}.expected"))).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_ruolean"))
            .args(["lean".as_ref(), src.as_os_str()])
            .env("LEAN_SYSROOT", sysroot)
            .env("RUOLEAN_CODE_CACHE", &cache)
            .output()
            .expect("執行 ruolean");
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.code().is_some(), "{name}: 被訊號終止（{:?}）: {stderr}", out.status);
        // 期望值中的檔名寫成 <FILE>
        let expected = expected.replace("<FILE>", &src.to_string_lossy());
        assert_eq!(stdout, expected, "{name}: stderr: {stderr}");
    }

    let native = root.join("samples/.lake/build/bin/leandriver");
    if !native.exists() {
        let _ = std::fs::remove_dir_all(&cache);
        return;
    }
    let src = root.join("samples/Samples.lean");
    let dir = std::env::temp_dir().join(format!("ruolean-frontend-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (a, b) = (dir.join("native.olean"), dir.join("jit.olean"));
    let st = Command::new(&native).arg(&src).arg("-o").arg(&a).env("LEAN_SYSROOT", sysroot).status().expect("原生 leandriver");
    assert!(st.success());
    let out = Command::new(env!("CARGO_BIN_EXE_ruolean"))
        .args(["lean".as_ref(), src.as_os_str(), "-o".as_ref(), b.as_os_str()])
        .env("LEAN_SYSROOT", sysroot)
        .env("RUOLEAN_CODE_CACHE", &cache)
        .output()
        .expect("執行 ruolean");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let (x, y) = (std::fs::read(&a).unwrap(), std::fs::read(&b).unwrap());
    assert!(x == y, "olean 不同：原生 {} 位元組、JIT {} 位元組", x.len(), y.len());
    std::fs::remove_dir_all(&dir).unwrap();
    let _ = std::fs::remove_dir_all(&cache);
}
