//! 用 Lean 工具鏈自身的 Init 檢查 IR 的結構與顯示格式。

use ruolean::ir::{decode_decl, DeclKind, FnBody};
use ruolean::module::ModuleData;
use ruolean::olean::Olean;
use std::path::PathBuf;

fn find_decl(path: &PathBuf, name: &str) -> Option<ruolean::ir::Decl> {
    let olean = Olean::open(path).ok()?;
    let m = ModuleData::parse(&olean).ok()?;
    let entries = m.ir_decl_entries()?;
    for addr in olean.array(entries).ok()? {
        let d = decode_decl(&olean, addr).ok()?;
        if d.name.to_string() == name {
            return Some(d);
        }
    }
    None
}

fn samples_path() -> Option<PathBuf> {
    let p = std::env::var("RUOLEAN_SAMPLES_OLEAN")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("samples/.lake/build/lib/lean/Samples.olean"));
    p.exists().then_some(p)
}

fn lib_path(rel: &str) -> Option<PathBuf> {
    let base = std::env::var("LEAN_LIB").map(PathBuf::from).unwrap_or_else(|_| {
        PathBuf::from(std::env::var("HOME").unwrap_or_default())
            .join(".elan/toolchains/leanprover--lean4---v4.22.0/lib/lean")
    });
    let p = base.join(rel);
    p.exists().then_some(p)
}

#[test]
fn nat_add_is_extern_with_borrowed_params() {
    let Some(p) = lib_path("Init/Prelude.olean") else { return };
    let d = find_decl(&p, "Nat.add").expect("Nat.add");
    assert!(matches!(d.kind, DeclKind::Extern));
    assert_eq!(d.params.len(), 2);
    assert!(d.params.iter().all(|p| p.borrow), "Nat.add 的參數應為借用");
}

#[test]
fn ctor_info_and_nullary_ctors_decode() {
    let Some(p) = lib_path("Init/Prelude.olean") else { return };
    // Init 中 Option.none 等無欄位構造子會以 box(cidx) 形式出現，解碼不應失敗
    let d = find_decl(&p, "Nat.add._boxed");
    assert!(d.is_some());
}

/// 這些函式來自 Rulean.Samples（本專案另一個 Lean 專案編譯的結果）。
/// 若該 olean 不存在則略過。
#[test]
fn samples_heador_matches_lean_structure() {
    let Some(p) = samples_path() else { return };
    let d = find_decl(&p, "headOr").expect("headOr");
    let DeclKind::Fn(body) = &d.kind else { panic!("headOr 應有本體") };
    // 第一個節點是 join point（block_5），之後是 case
    match body {
        FnBody::JDecl { j, params, .. } => {
            assert_eq!(*j, 5);
            assert_eq!(params.len(), 1);
        }
        other => panic!("預期 jdecl，得到 {other:?}"),
    }
    let text = d.to_string();
    assert!(text.contains("case[List] x_1 of"), "{text}");
    assert!(text.contains("jmp block_5"), "{text}");
}

#[test]
fn bumpy_uses_sproj_and_sset() {
    let Some(p) = samples_path() else { return };
    let d = find_decl(&p, "bumpY").expect("bumpY");
    let text = d.to_string();
    assert!(text.contains("isShared x_1"), "{text}");
    assert!(text.contains("sproj[1, 4] x_1"), "{text}");
    assert!(text.contains("sset x_1[1, 4] : u8 := x_5"), "{text}");
    assert!(text.contains("ctor_0.0.5[Pt.mk] x_8"), "{text}");
}
