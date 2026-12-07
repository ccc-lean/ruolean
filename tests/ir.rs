//! IR 解碼的測試。需要 Lean 工具鏈的 olean；找不到時略過。
//! 路徑可用環境變數 LEAN_LIB 指定（預設為 elan 安裝的 v4.22.0）。

use ruolean::ir::{decode_decl, DeclKind};
use ruolean::module::ModuleData;
use ruolean::olean::Olean;
use std::path::{Path, PathBuf};

fn lib_dir() -> Option<PathBuf> {
    let dir = std::env::var("LEAN_LIB").map(PathBuf::from).unwrap_or_else(|_| {
        PathBuf::from(std::env::var("HOME").unwrap_or_default())
            .join(".elan/toolchains/leanprover--lean4---v4.22.0/lib/lean")
    });
    dir.join("Init").is_dir().then_some(dir)
}

/// 解碼一個模組中所有 IR 宣告，回傳 (宣告數, 有本體的數量)。
fn decode_module(path: &Path) -> (usize, usize) {
    let olean = Olean::open(path).expect("open");
    let m = ModuleData::parse(&olean).expect("parse");
    let Some(entries) = m.ir_decl_entries() else {
        return (0, 0);
    };
    let mut total = 0;
    let mut bodies = 0;
    for addr in olean.array(entries).expect("array") {
        let d = decode_decl(&olean, addr).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        total += 1;
        if matches!(d.kind, DeclKind::Fn(_)) {
            bodies += 1;
        }
    }
    (total, bodies)
}

#[test]
fn prelude_has_932_ir_decls() {
    let Some(lib) = lib_dir() else { return };
    let (total, _) = decode_module(&lib.join("Init/Prelude.olean"));
    assert_eq!(total, 932);
}

#[test]
fn every_init_ir_decl_decodes() {
    let Some(lib) = lib_dir() else { return };
    let mut files = Vec::new();
    collect(&lib.join("Init"), &mut files);
    let (mut total, mut bodies) = (0, 0);
    for f in &files {
        let (t, b) = decode_module(f);
        total += t;
        bodies += b;
    }
    assert!(files.len() > 300, "檔案數量不足: {}", files.len());
    assert_eq!(total, 26681, "Init 的 IR 宣告總數與 Lean 工具鏈 v4.22.0 不符");
    assert_eq!(bodies, 12311);
}

fn collect(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).expect("read_dir") {
        let p = e.expect("entry").path();
        if p.is_dir() {
            collect(&p, out);
        } else if p.extension().is_some_and(|x| x == "olean") {
            out.push(p);
        }
    }
}
