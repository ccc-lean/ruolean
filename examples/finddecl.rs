use ruolean::lower::Program;

fn main() {
    let lib = std::env::args().nth(1).expect("usage: finddecl <libdir> <name>...");
    let mut prog = Program::new();
    prog.add_dir(std::path::Path::new(&format!("{lib}/Init")))
        .expect("add Init");
    for name in std::env::args().skip(2) {
        let n = ruolean::name::parse_name(&name);
        match prog.get(&n) {
            Some(d) => {
                let kind = match &d.kind {
                    ruolean::ir::DeclKind::Extern => "extern",
                    ruolean::ir::DeclKind::Fn(_) => "fn",
                };
                let params: Vec<String> = d
                    .params
                    .iter()
                    .map(|p| format!("{}{}: {}", if p.borrow { "@& " } else { "" }, p.ty, p.ty))
                    .collect();
                println!("{name}: {kind} ({}) → {}  參數: {}", params.len(), d.result, params.join(", "));
            }
            None => println!("{name}: 找不到"),
        }
    }
}
