//! `ruolean run` 的端對端測試（v1.14）：模組初始化的順序與 `IO.initializing`。
//! 需要 `samples` 已建置（`cd samples && lake build`）；找不到時略過。

use std::path::PathBuf;
use std::process::Command;

fn samples_olean(name: &str) -> Option<PathBuf> {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!("samples/.lake/build/lib/lean/{name}.olean"));
    p.exists().then_some(p)
}

/// 模組系統的專案（如 Mathlib）把 `initialize` 項目放在 `.ir`；`ruolean run` 要在 main 之前依序執行：
/// 具名的 `initialize x ← act`、沒有名稱的 `initialize act`，且期間 `IO.initializing` 為 true。
/// 期望值與 Lean 編譯的原生執行檔（`lake build initrun`）相同。
#[test]
fn module_initializers_run_before_main() {
    let Some(olean) = samples_olean("InitRun") else { return };
    let out = Command::new(env!("CARGO_BIN_EXE_ruolean")).arg("run").arg(&olean).arg("main").output().expect("執行 ruolean");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "ruolean run 失敗: {stderr}");
    assert_eq!(stdout.trim(), "counter=30 initializing=false", "stderr: {stderr}");
}

/// Lake 工作區的依賴套件（`.lake/packages/*/.lake/build/lib/lean`）自動加入搜尋路徑（v1.14，Mathlib 需要）。
#[test]
fn search_path_includes_workspace_packages() {
    let ws = std::env::temp_dir().join(format!("ruolean-ws-{}", std::process::id()));
    let lib = ws.join(".lake/build/lib/lean");
    let pkg = ws.join(".lake/packages/batteries/.lake/build/lib/lean");
    std::fs::create_dir_all(&lib).unwrap();
    std::fs::create_dir_all(&pkg).unwrap();
    std::fs::create_dir_all(ws.join(".lake/packages/unbuilt")).unwrap(); // 沒有建置的套件不列入
    let olean = lib.join("Main.olean");
    std::fs::write(&olean, b"").unwrap();
    let search = ruolean::lower::default_search_path(&[olean.as_path()]);
    let canon = |p: &std::path::Path| p.canonicalize().unwrap();
    let got: Vec<PathBuf> = search.iter().filter_map(|p| p.canonicalize().ok()).collect();
    assert!(got.contains(&canon(&lib)), "{search:?}");
    assert!(got.contains(&canon(&pkg)), "{search:?}");
    assert!(!search.iter().any(|p| p.to_string_lossy().contains("unbuilt")), "{search:?}");
    std::fs::remove_dir_all(&ws).unwrap();
}

/// 機器碼快取（v1.19）：第一次執行寫入快取；驗證模式在另一個行程重新編譯，機器碼要與快取逐位元組相同
///（不可以內嵌行程相關的位址）；第三次全部從快取載入、不再編譯，結果相同。一般與惰性編譯各一次。
#[test]
fn code_cache_round_trip() {
    let Some(olean) = samples_olean("InitRun") else { return };
    for lazy in ["0", "1"] {
        let dir = std::env::temp_dir().join(format!("ruolean-cc-{}-{lazy}", std::process::id()));
        let run = |verify: bool| {
            let out = Command::new(env!("CARGO_BIN_EXE_ruolean"))
                .arg("run")
                .arg(&olean)
                .arg("main")
                .env("RUOLEAN_CODE_CACHE", &dir)
                .env("RUOLEAN_CODE_CACHE_VERIFY", if verify { "1" } else { "0" })
                .env("RUOLEAN_LAZY", lazy)
                .env("RUOLEAN_TIMING", "1")
                .output()
                .expect("執行 ruolean");
            let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
            assert!(out.status.success(), "lazy={lazy}: {stderr}");
            assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "counter=30 initializing=false", "lazy={lazy}: {stderr}");
            stderr
        };
        let first = run(false);
        assert!(first.contains("從快取載入 0 個函式"), "lazy={lazy}: {first}");
        let verify = run(true);
        assert!(verify.contains("個與快取相同，0 個不同"), "lazy={lazy}: {verify}");
        assert!(!verify.contains("驗證：0 個"), "lazy={lazy}: 沒有比較到任何函式: {verify}");
        let cached = run(false);
        assert!(cached.contains("新編譯 0 個") && !cached.contains("從快取載入 0 個"), "lazy={lazy}: {cached}");
        // v1.24：全部命中快取時不建立 41 萬個名稱的宣告索引
        assert!(!cached.contains("建立宣告索引"), "lazy={lazy}: 暖啟動不該建立宣告索引: {cached}");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
