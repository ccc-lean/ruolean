use ruolean::lower::{compile_lenient, Program};
use ruolean::name::parse_name;
use ruolean::rt::{alloc_closure, alloc_string, box_nat, is_scalar, rd, rt_inc, string_of, tag_of, wr};

fn main() {
    let lib = std::env::args().nth(1).unwrap();
    let mut prog = Program::new();
    prog.add_dir(std::path::Path::new(&format!("{lib}/Init"))).unwrap();
    let extra = std::env::var("RUOLEAN_OLEANS").unwrap_or_default();
    for p in extra.split(':').filter(|s| !s.is_empty()) {
        prog.add_olean(std::path::Path::new(p)).unwrap();
    }
    let roots = ["ST.Prim.mkRef", "GUI.run._lam_0._boxed", "main._lam_0._boxed"];
    let c = compile_lenient(&prog, &roots.iter().map(|n| parse_name(n)).collect::<Vec<_>>()).expect("編譯");
    let entry = |n: &str| c.entry(&parse_name(n)).unwrap() as usize;
    let (mkref, run_lam, user_fn) = (entry("ST.Prim.mkRef"), entry("GUI.run._lam_0._boxed"), entry("main._lam_0._boxed"));

    unsafe {
        // main：mkRef + pap(user, [box0, cell])
        let world = box_nat(0);
        let cell = std::mem::transmute::<usize, extern "C" fn(u64, u64, u64, u64) -> u64>(mkref)(1, 1, box_nat(0), world);
        let user = alloc_closure(user_fn as u64, 5, 2);
        wr(user, 24, box_nat(0));
        wr(user, 32, cell);
        // GUI.run：pap(run_lam, [user])
        let f = alloc_closure(run_lam as u64, 3, 1);
        wr(f, 24, user);

        // 模擬點擊（compat 的回呼協定）
        for cmd in ["inc", "inc", "greet", "bogus"] {
            let msg = alloc_string(&format!("{cmd}\t"));
            rt_inc(f, 1);
            let r = ruolean::ext::apply2(f, msg, box_nat(0));
            let tag = tag_of(r);
            if !is_scalar(r) && tag == 0 {
                let v = rd(r, 8);
                println!("{cmd} → ok {:?}", string_of(v));
            } else {
                println!("{cmd} → tag={tag} scalar={}", is_scalar(r));
            }
        }
    }
}
