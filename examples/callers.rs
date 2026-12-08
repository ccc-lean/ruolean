use ruolean::lower::Program;
fn main() {
    let lib = std::env::args().nth(1).unwrap();
    let proj = std::env::args().nth(2).unwrap();
    for target in std::env::args().skip(3) {
        let mut prog = Program::new();
        prog.add_dir(std::path::Path::new(&format!("{lib}/Init"))).unwrap();
        prog.add_dir(std::path::Path::new(&proj)).unwrap();
        let t = ruolean::name::parse_name(&target);
        println!("== {target}");
        for n in prog.names() {
            if let Some(d) = prog.get(&n) {
                if let ruolean::ir::DeclKind::Fn(body) = &d.kind {
                    let mut c = Vec::new();
                    ruolean::lower::callees_pub(body, &mut c);
                    if c.contains(&t) { println!("  {}", d.name); }
                }
            }
        }
    }
}
