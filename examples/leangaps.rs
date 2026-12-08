use ruolean::lower::Program;

fn main() {
    let lib = std::env::args().nth(1).expect("lib");
    let mut prog = Program::new();
    prog.add_dir(std::path::Path::new(&format!("{lib}/Init"))).expect("Init");
    let std_path = format!("{lib}/Std");
    let std_dir = std::path::Path::new(&std_path);
    if std_dir.is_dir() {
        prog.add_dir(std_dir).expect("Std");
    }
    // 專案的 olean 檔（依依賴順序）；最後一個參數是函式名
    let mut args: Vec<String> = std::env::args().skip(2).collect();
    let func = args.pop().expect("func");
    for path in &args {
        prog.add_olean(std::path::Path::new(path)).expect("olean");
    }
    let miss = ruolean::lower::unimplemented_externs(&prog, &[ruolean::name::parse_name(&func)]);
    println!("缺口 {} 個:", miss.len());
    for m in miss {
        println!("  {m}");
    }
}
