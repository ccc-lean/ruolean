//! 名稱雜湊與 Lean 完全一致：olean 中每個 Name 物件已存的雜湊，都要能由我們重算得到。

use ruolean::module::ModuleData;
use ruolean::name::{computed_hash, read_name, stored_hash};
use ruolean::olean::Olean;
use std::path::PathBuf;

mod common;
use common::lib_dir;

/// 檢查一個 olean 中所有常數名稱（以及它們的前綴鏈）的雜湊。
fn check_module(path: &std::path::Path) -> (usize, usize) {
    let o = Olean::open(path).expect("open");
    let _ = ModuleData::parse(&o).expect("parse");
    let root = o.root_addr();
    let names = o.array(o.field(root, 1).expect("names")).expect("array");
    let (mut ok, mut bad) = (0usize, 0usize);
    for a in names {
        // 沿著前綴鏈逐一檢查，前綴的雜湊也必須正確
        let mut cur = a;
        loop {
            let n = read_name(&o, cur).expect("name");
            if n.is_anonymous() {
                break;
            }
            if stored_hash(&o, cur) == Some(computed_hash(&n)) {
                ok += 1;
            } else {
                bad += 1;
            }
            cur = match o.obj(cur).expect("obj") {
                ruolean::olean::Obj::Ctor { fields, .. } => fields[0],
                _ => break,
            };
        }
    }
    (ok, bad)
}

#[test]
fn stored_name_hashes_match_computed_on_prelude() {
    let Some(lib) = lib_dir() else { return };
    let (ok, bad) = check_module(&lib.join("Init/Prelude.olean"));
    assert!(ok > 1000, "樣本太少: {ok}");
    assert_eq!(bad, 0, "有 {bad} 個名稱雜湊不一致");
}

#[test]
fn stored_name_hashes_match_computed_on_all_init() {
    let Some(lib) = lib_dir() else { return };
    let mut files = Vec::new();
    fn collect(d: &std::path::Path, out: &mut Vec<PathBuf>) {
        for e in std::fs::read_dir(d).expect("dir") {
            let p = e.expect("entry").path();
            if p.is_dir() { collect(&p, out) } else if p.extension().is_some_and(|x| x == "olean") { out.push(p) }
        }
    }
    collect(&lib.join("Init"), &mut files);
    let (mut ok, mut bad) = (0, 0);
    for f in &files {
        let (o1, b1) = check_module(f);
        ok += o1;
        bad += b1;
    }
    assert!(ok > 10_000, "樣本太少: {ok}");
    assert_eq!(bad, 0, "全部 Init 中有 {bad} 個名稱雜湊不一致");
}

#[test]
fn runtime_created_names_hash_like_olean_names() {
    use ruolean::name::parse_name;
    let Some(lib) = lib_dir() else { return };
    let o = Olean::open(lib.join("Init/Prelude.olean")).expect("open");
    let root = o.root_addr();
    let names = o.array(o.field(root, 1).expect("names")).expect("array");
    // 在 olean 中找到 Nat.add 的名稱物件，取其已存的雜湊
    let target = parse_name("Nat.add");
    let addr = names
        .iter()
        .copied()
        .find(|a| read_name(&o, *a).map(|n| n == target).unwrap_or(false))
        .expect("olean 中應有 Nat.add");
    let stored = stored_hash(&o, addr).expect("stored");

    // 執行期的 Lean.Name.mkStr2 建立同一個名稱（2 個 String 參數）
    let f: extern "C" fn(u64, u64) -> u64 = unsafe {
        std::mem::transmute::<usize, extern "C" fn(u64, u64) -> u64>(
            ruolean::ext::lookup("Lean.Name.mkStr2").expect("mkStr2"),
        )
    };
    let made = unsafe {
        f(
            ruolean::rt::alloc_string("Nat"),
            ruolean::rt::alloc_string("add"),
        )
    };
    let runtime_hash = unsafe { ruolean::rt::rd(made, 24) };
    assert_eq!(runtime_hash, stored, "執行期建立的 Nat.add 雜湊應與 olean 相同");
}

#[test]
fn name_mangling_matches_lean_c_output() {
    use ruolean::name::{mangle, parse_name};
    // 取自 Lean 4.36 產生的 C（leangui 的 .lake/build/ir/GUI.c）與 libleanshared 的符號
    assert_eq!(mangle(&parse_name("GUI.run._lam_0._boxed"), "lp_leangui_"), "lp_leangui_GUI_run___lam__0___boxed");
    assert_eq!(mangle(&parse_name("Lean.mkEmptyEnvironment"), "l_"), "l_Lean_mkEmptyEnvironment");
    assert_eq!(mangle(&parse_name("Lean.Kernel.whnf._boxed"), "l_"), "l_Lean_Kernel_whnf___boxed");
    assert_eq!(
        mangle(&parse_name("String.Slice.replace._at_.GUI.jsString.spec_2._redArg"), "lp_leangui_"),
        "lp_leangui_String_Slice_replace___at___00GUI_jsString_spec__2___redArg"
    );
    assert_eq!(
        mangle(&parse_name("Lean.Json.getObjValAs?._at_.GUI.runJson.spec_0"), "lp_leangui_"),
        "lp_leangui_Lean_Json_getObjValAs_x3f___at___00GUI_runJson_spec__0"
    );
}
