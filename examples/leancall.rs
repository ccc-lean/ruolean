use ruolean::lower::{compile, Program};
use ruolean::name::parse_name;
use ruolean::rt::{alloc_string, is_scalar, string_of};

fn main() {
    let lib = std::env::args().nth(1).expect("lib");
    let func = std::env::args().nth(2).expect("func");
    let arg = std::env::args().nth(3).expect("arg");
    let mut prog = Program::new();
    prog.add_dir(std::path::Path::new(&format!("{lib}/Init"))).expect("Init");
    let extra = std::env::var("RUOLEAN_OLEANS").unwrap_or_default();
    for p in extra.split(':').filter(|s| !s.is_empty()) {
        prog.add_olean(std::path::Path::new(p)).expect("olean");
    }
    let c = compile(&prog, &[parse_name(&func)]).unwrap_or_else(|e| panic!("{func}: {e}"));
    let p = c.entry(&parse_name(&func)).expect("entry") as usize;
    let o = unsafe { alloc_string(&arg) };
    let r = unsafe { std::mem::transmute::<usize, extern "C" fn(u64) -> u64>(p)(o) };
    if is_scalar(r) {
        println!("{func}({arg:?}) = 純量 {}", r >> 1);
    } else {
        unsafe { println!("{func}({arg:?}) = {:?}", string_of(r)) };
    }
}
