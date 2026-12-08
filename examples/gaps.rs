use ruolean::lower::{unimplemented_externs, Program};

fn main() {
    let lib = std::env::args().nth(1).expect("lib");
    let mut prog = Program::new();
    prog.add_dir(std::path::Path::new(&format!("{lib}/Init"))).expect("Init");
    for n in prog.names() {
        let Some(d) = prog.get(&n) else { continue };
        if !matches!(d.kind, ruolean::ir::DeclKind::Fn(_)) {
            continue;
        }
        let s = n.to_string();
        let core = ["List.", "String.", "Nat.", "Array.", "Char.", "Option.", "Substring", "Int.", "UInt", "Float."];
        if !core.iter().any(|p| s.starts_with(p)) {
            continue;
        }
        if s.contains("_closed") || s.contains("_boxed") || s.contains("_spec") || s.contains("_at_") || s.contains("_lambda") || s.contains("_rarg") || s.contains("_redArg") {
            continue;
        }
        let miss = unimplemented_externs(&prog, std::slice::from_ref(&n));
        if !miss.is_empty() {
            println!("{s}: {}", miss.join(", "));
        }
    }
}
