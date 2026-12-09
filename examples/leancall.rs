use ruolean::lower::{compile, Program};
use ruolean::name::parse_name;
use ruolean::rt::{alloc_string, is_scalar, string_of};

fn main() {
    if std::env::var("RUOLEAN_LEAN_RUNTIME").as_deref() == Ok("1") {
        ruolean::leanmode::enable().expect("Lean 執行期模式");
    }
    let lib = std::env::args().nth(1).expect("lib");
    let func = std::env::args().nth(2).expect("func");
    let arg = std::env::args().nth(3).expect("arg");
    let mut prog = Program::new();
    prog.add_dir(std::path::Path::new(&format!("{lib}/Init"))).expect("Init");
    let extra = std::env::var("RUOLEAN_OLEANS").unwrap_or_default();
    for p in extra.split(':').filter(|s| !s.is_empty()) {
        let path = std::path::Path::new(p);
        let search = ruolean::lower::default_search_path(&[path]);
        prog.add_olean_with_deps(path, &search).expect("olean");
    }
    let c = compile(&prog, &[parse_name(&func)]).unwrap_or_else(|e| panic!("{func}: {e}"));
    let p = c.entry(&parse_name(&func)).expect("entry") as usize;
    let o = unsafe { alloc_string(&arg) };
    if std::env::var_os("IO").is_some() {
        // IO String：傳入世界參數，取出 EST.Out 的值
        let r = unsafe { std::mem::transmute::<usize, extern "C" fn(u64, u64) -> u64>(p)(o, ruolean::rt::box_nat(0)) };
        let tag = unsafe { ruolean::rt::tag_of(r) };
        let v = unsafe { ruolean::rt::rd(r, 8) };
        // 錯誤：IO.Error 的物件欄位中找字串（說明文字）
        let msg = if tag == 0 {
            unsafe { string_of(v) }.to_string()
        } else {
            let n = unsafe { ruolean::rt::other_of(v) } as u64;
            (0..n)
                .map(|i| unsafe { ruolean::rt::rd(v, 8 + 8 * i) })
                .filter(|f| !ruolean::rt::is_scalar(*f) && unsafe { ruolean::rt::tag_of(*f) } == ruolean::rt::TAG_STRING)
                .map(|f| unsafe { string_of(f) }.to_string())
                .collect::<Vec<_>>()
                .join(" / ")
        };
        println!("{func}({arg:?}) = tag {tag}: {msg}");
        return;
    }
    let r = unsafe { std::mem::transmute::<usize, extern "C" fn(u64) -> u64>(p)(o) };
    if is_scalar(r) {
        println!("{func}({arg:?}) = 純量 {}", r >> 1);
    } else {
        unsafe { println!("{func}({arg:?}) = {:?}", string_of(r)) };
    }
}
