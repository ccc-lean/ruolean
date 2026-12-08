use ruolean::lower::Program;
fn main() {
    let lib = std::env::args().nth(1).unwrap();
    let mut prog = Program::new();
    prog.add_dir(std::path::Path::new(&format!("{lib}/Init"))).unwrap();
    let extra = std::env::var("RUOLEAN_OLEANS").unwrap_or_default();
    for p in extra.split(':').filter(|s| !s.is_empty()) {
        let n = prog.add_olean(std::path::Path::new(p)).unwrap();
        println!("載入 {p}: {n} 條");
    }
    for name in ["main", "main._lam_0", "main._lam_0._boxed", "ST.Prim.mkRef"] {
        let has = prog.get(&ruolean::name::parse_name(name)).is_some();
        println!("{name}: {has}");
    }
}
