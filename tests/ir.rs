//! IR 解碼的測試。需要 Lean 4.36 工具鏈的 olean；找不到時略過。
//! 路徑可用環境變數 LEAN_LIB 指定（預設為 elan 安裝的 v4.37.0-rc2）。

use ruolean::ir::{decode_decl, DeclKind};
use ruolean::module::ModuleData;
use ruolean::olean::Olean;
use std::path::{Path, PathBuf};

mod common;
use common::lib_dir;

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
fn prelude_ir_decl_count() {
    let Some(lib) = lib_dir() else { return };
    let (total, _) = decode_module(&lib.join("Init/Prelude.olean"));
    assert_eq!(total, 872, "Prelude 的 IR 宣告數與 Lean 4.37.0-rc2 不符");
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
    assert!(total > 20000, "Init 的 IR 宣告數異常: {total}");
    assert!(bodies > 10000, "有本體的宣告數異常: {bodies}");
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
