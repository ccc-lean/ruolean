//! 穩定性測試（v1.0）：
//! - `full_lib_decodes`：整個工具鏈（Init/Std/Lean/Lake）全部解碼，無 panic、失敗數為 0。
//!   執行時間較長，預設以 `cargo test -- --ignored` 執行。
//! - `fuzz_random_inputs`：以決定性的隨機數產生大量輸入，對已實作的純函式做
//!   JIT 執行並與 Rust 參考實作比對；任何當機或結果不一致都會失敗。

use ruolean::lower::{compile, Program};
use ruolean::name::parse_name;
use ruolean::rt::{alloc_string, box_nat, is_scalar, string_of, unbox};
use std::path::PathBuf;

mod common;
use common::lib_dir;

fn program() -> Option<Program> {
    let lib = lib_dir()?;
    let samples = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("samples/.lake/build/lib/lean/Samples.olean");
    if !samples.exists() {
        return None;
    }
    let mut prog = Program::new();
    prog.add_dir(&lib.join("Init")).expect("載入 Init");
    prog.add_olean(&samples).expect("載入 Samples");
    Some(prog)
}

/// 對整個工具鏈的每個 olean 解碼所有 IR 宣告。
#[test]
#[ignore = "執行時間長（全函式庫）；用 cargo test -- --ignored 執行"]
fn full_lib_decodes() {
    use ruolean::ir::{decode_decl, DeclKind};
    use ruolean::module::ModuleData;
    use ruolean::olean::Olean;

    let Some(lib) = lib_dir() else { return };
    for part in ["Init", "Std", "Lean", "Lake"] {
        let dir = lib.join(part);
        if !dir.is_dir() {
            continue;
        }
        let mut files = Vec::new();
        collect_oleans(&dir, &mut files);
        let (mut total, mut failed) = (0usize, 0usize);
        for f in &files {
            let Ok(olean) = Olean::open(f) else {
                failed += 1;
                continue;
            };
            let Ok(m) = ModuleData::parse(&olean) else {
                failed += 1;
                eprintln!("ModuleData 解析失敗: {}", f.display());
                continue;
            };
            if let Some(entries) = m.ir_decl_entries() {
                let Ok(addrs) = olean.array(entries) else {
                    failed += 1;
                    continue;
                };
                for a in addrs {
                    total += 1;
                    if decode_decl(&olean, a).is_err() {
                        failed += 1;
                        eprintln!("IR 解碼失敗: {} @ {a}", f.display());
                    }
                }
            }
            let _ = DeclKind::Extern;
        }
        println!("{part}: {} 模組、{} 條 IR、失敗 {}", files.len(), total, failed);
        assert_eq!(failed, 0, "{part} 有解碼失敗");
        assert!(files.len() > 100, "{part} 模組數異常");
    }
}

fn collect_oleans(dir: &std::path::Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).expect("read_dir") {
        let p = e.expect("entry").path();
        if p.is_dir() {
            collect_oleans(&p, out);
        } else if p.extension().is_some_and(|x| x == "olean") {
            out.push(p);
        }
    }
}

// ───────────────────────── fuzz ─────────────────────────

/// xorshift64*：決定性、跨平台一致。
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545F4914F6CDD1D)
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n.max(1)
    }
}

#[test]
fn fuzz_random_inputs() {
    let Some(prog) = program() else { return };
    let child = std::thread::Builder::new()
        .stack_size(256 * 1024 * 1024)
        .spawn(move || {
            let names = ["subSat", "mulTwo", "greet", "strLen", "sumTo"];
            let fns: Vec<(String, usize)> = names.iter().map(|n| (n.to_string(), 1)).collect();
            let compiled = compile(&prog, &fns.iter().map(|(n, _)| parse_name(n)).collect::<Vec<_>>())
                .expect("編譯 fuzz 目標");
            let addr = |n: &str| {
                compiled
                    .entry(&parse_name(n))
                    .unwrap_or_else(|| panic!("找不到 {n}")) as usize
            };
            let (sub_sat, mul_two, greet, str_len, sum_to) =
                (addr("subSat"), addr("mulTwo"), addr("greet"), addr("strLen"), addr("sumTo"));
            let call1 = |p: usize, a: u64| -> u64 {
                unsafe { std::mem::transmute::<usize, extern "C" fn(u64) -> u64>(p)(a) }
            };
            let call2 = |p: usize, a: u64, b: u64| -> u64 {
                unsafe { std::mem::transmute::<usize, extern "C" fn(u64, u64) -> u64>(p)(a, b) }
            };

            let mut rng = Rng(0x1234_5678_9ABC_DEF0);
            for i in 0..500 {
                let a = rng.below(1 << 32);
                let b = rng.below(1 << 32);
                // subSat：a - b（飽和）
                let r = call2(sub_sat, box_nat(a), box_nat(b));
                assert!(is_scalar(r), "i={i} subSat 應回傳純量");
                assert_eq!(unbox(r), a.saturating_sub(b), "i={i} subSat({a},{b})");
                // mulTwo
                let r = call1(mul_two, box_nat(a & 0xFFFF));
                assert_eq!(unbox(r), (a & 0xFFFF) * 2, "i={i} mulTwo");
                // sumTo：n ≤ 2000（避免非尾遞迴過深）
                let n = rng.below(2000);
                let r = call1(sum_to, box_nat(n));
                assert_eq!(unbox(r), n * (n + 1) / 2, "i={i} sumTo({n})");
                // greet / strLen：隨機 ASCII 字串
                let len = rng.below(32) as usize;
                let s: String = (0..len)
                    .map(|_| char::from_u32((0x20 + rng.below(0x5F)) as u32).unwrap())
                    .collect();
                let o = unsafe { alloc_string(&s) };
                let r = call1(greet, o);
                assert_eq!(unsafe { string_of(r) }, format!("hello, {s}"), "i={i} greet");
                let o = unsafe { alloc_string(&s) };
                let r = call1(str_len, o);
                assert_eq!(unbox(r), s.chars().count() as u64, "i={i} strLen");
            }
        })
        .expect("spawn");
    child.join().expect("fuzz 執行緒");
}
