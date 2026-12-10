//! 列出 `@[extern "sym"]` 宣告與定義同名 `@[export sym]` 的 Lean 函式（JIT 工具鏈時呼叫後者），
//! 並檢查兩者的參數個數、型別與借用標記是否一致：cargo run --example aliases -- <lib/lean>
use ruolean::ir::DeclKind;
use ruolean::lower::Program;

fn main() {
    let lib = std::env::args().nth(1).expect("lib/lean");
    let mut prog = Program::new();
    for d in ["Init", "Std", "Lean"] {
        prog.add_dir(std::path::Path::new(&format!("{lib}/{d}"))).expect(d);
    }
    let (mut n_alias, mut n_bad) = (0, 0);
    for n in prog.names() {
        let Some(d) = prog.get(&n) else { continue };
        if !matches!(d.kind, DeclKind::Extern) {
            continue;
        }
        let Some(t) = prog.export_target(&prog.extern_symbol(&n)).cloned() else { continue };
        let Some(td) = prog.get(&t) else { continue };
        n_alias += 1;
        let sig = |ps: &[ruolean::ir::Param]| {
            ps.iter().map(|p| format!("{}{:?}", if p.borrow { "@&" } else { "" }, p.ty)).collect::<Vec<_>>().join(" ")
        };
        let (a, b) = (sig(&d.params), sig(&td.params));
        if a != b || format!("{:?}", d.result) != format!("{:?}", td.result) {
            n_bad += 1;
            println!("{n} -> {t}\n  extern: {a} : {:?}\n  export: {b} : {:?}", d.result, td.result);
        }
    }
    println!("別名 {n_alias} 個，不一致 {n_bad} 個");
}
