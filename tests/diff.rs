//! 差分測試（v0.2.1）：期望值來自 Lean 官方執行環境，存在 tests/golden/*.tsv。
//! 每行：id \t 函式名 \t 結果種類 \t 期望字串 \t 參數...
//! 參數：n:自然數 s:字串 l:自然數,... a:自然數,... u:UInt f:Float b:0|1
//! 產生方式見 samples/DiffGen.lean（README 有說明）。

use num_bigint::BigUint;
use ruolean::ext::{build_list, list_elems, nat_big, nat_obj};
use ruolean::lower::{compile, Program};
use ruolean::name::parse_name;
use ruolean::rt::{alloc_array, alloc_string, is_scalar, rd, string_of, unbox, wr};
use std::path::PathBuf;

#[derive(Clone, Copy, Debug)]
enum Av {
    U(u64),
    F(f64),
}

struct Case {
    id: String,
    func: String,
    kind: String,
    expected: String,
    args: Vec<String>,
}

fn unescape(s: &str) -> String {
    let mut out = String::new();
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c == '\\' {
            match it.next() {
                Some('t') => out.push('\t'),
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some(d) => out.push(d),
                None => {}
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn parse_csv_nats(s: &str) -> Vec<u64> {
    if s.is_empty() {
        return Vec::new();
    }
    s.split(',').map(|x| x.parse::<u64>().expect("自然數")).collect()
}

/// 把一個參數規格轉成執行期的值。
fn make_arg(spec: &str) -> Av {
    let (tag, body) = spec.split_once(':').expect("參數格式 tag:value");
    match tag {
        "n" => Av::U(unsafe { obj_nat(BigUint::parse_bytes(body.as_bytes(), 10).expect("自然數")) }),
        "s" => Av::U(unsafe { alloc_string(&unescape(body)) }),
        "l" => {
            let elems: Vec<u64> = parse_csv_nats(body).into_iter().map(|x| unsafe { obj_nat(BigUint::from(x)) }).collect();
            Av::U(unsafe { build_list(&elems, ruolean::rt::box_nat(0)) })
        }
        "a" => {
            let elems = parse_csv_nats(body);
            unsafe {
                let a = alloc_array(elems.len());
                for (i, x) in elems.iter().enumerate() {
                    wr(a, 24 + 8 * i as u64, obj_nat(BigUint::from(*x)));
                }
                wr(a, 8, elems.len() as u64);
                Av::U(a)
            }
        }
        "u" => Av::U(body.parse::<u64>().expect("UInt")),
        "b" => Av::U(body.parse::<u64>().expect("Bool")),
        "i" => {
            // Int：小整數是 box 的 32 位元二補數
            let v: i64 = body.parse::<i64>().expect("Int");
            assert!((i32::MIN as i64..=i32::MAX as i64).contains(&v), "Int 大數不支援");
            Av::U(ruolean::rt::box_nat((v as i32) as u32 as u64))
        }
        "ls" => {
            let items: Vec<u64> = if body.is_empty() {
                Vec::new()
            } else {
                body.split(',').map(|x| unsafe { alloc_string(x) }).collect()
            };
            Av::U(unsafe { build_list(&items, ruolean::rt::box_nat(0)) })
        }
        "f" => Av::F(body.parse::<f64>().expect("Float")),
        other => panic!("未知的參數種類 {other}"),
    }
}

unsafe fn obj_nat(b: BigUint) -> u64 {
    nat_obj(b)
}

/// 依參數型別呼叫函式。支援：全部為 u64 參數（最多 4 個）、(Float, Float) → Float（f64）、
/// 以及含 Float32 參數的簽名（回傳寬度依結果種類決定）。
unsafe fn call(p: *const u8, args: &[Av], kind: &str) -> Result<u64, f64> {
    let addr = p as usize;
    if kind == "float" {
        assert!(matches!(args, [Av::F(_), Av::F(_)]), "只支援 (Float, Float) → Float");
        let (a, b) = match (args[0], args[1]) {
            (Av::F(a), Av::F(b)) => (a, b),
            _ => unreachable!(),
        };
        let f = std::mem::transmute::<usize, extern "C" fn(f64, f64) -> f64>(addr);
        return Err(f(a, b));
    }
    let has_f32 = args.iter().any(|a| matches!(a, Av::F(_)));
    let f32_ret = kind == "f32bits";
    if has_f32 || f32_ret {
        macro_rules! abi {
            ($addr:expr, $($t:ty),* => $r:ty) => {
                std::mem::transmute::<usize, extern "C" fn($($t),*) -> $r>($addr)
            };
        }
        // 回傳寬度：f32bits → f32（取位元）；uint → u32；bool → u8；其他 → u64
        if f32_ret {
            let bits: u32 = match args {
                [] => abi!(addr, => f32)().to_bits(),
                [Av::F(a)] => abi!(addr, f32 => f32)(*a as f32).to_bits(),
                [Av::F(a), Av::F(b)] => abi!(addr, f32, f32 => f32)(*a as f32, *b as f32).to_bits(),
                [Av::F(a), Av::F(b), Av::F(c)] => abi!(addr, f32, f32, f32 => f32)(*a as f32, *b as f32, *c as f32).to_bits(),
                [Av::U(a)] => abi!(addr, u64 => f32)(*a).to_bits(),
                [Av::U(a), Av::U(b)] => abi!(addr, u64, u64 => f32)(*a, *b).to_bits(),
                [Av::F(a), Av::U(b)] => abi!(addr, f32, u64 => f32)(*a as f32, *b).to_bits(),
                [Av::U(a), Av::F(b)] => abi!(addr, u64, f32 => f32)(*a, *b as f32).to_bits(),
                [Av::F(a), Av::F(b), Av::U(c)] => abi!(addr, f32, f32, u64 => f32)(*a as f32, *b as f32, *c).to_bits(),
                other => panic!("不支援的 f32bits 參數組合: {other:?}"),
            };
            return Ok(bits as u64);
        }
        let u64_ret: u64 = match kind {
            "uint" => match args {
                [Av::F(a)] => abi!(addr, f32 => u32)(*a as f32) as u64,
                _ => panic!("不支援的 uint+Float32 參數組合: {args:?}"),
            },
            "bool" => match args {
                [Av::F(a), Av::F(b)] => abi!(addr, f32, f32 => u8)(*a as f32, *b as f32) as u64,
                _ => panic!("不支援的 bool+Float32 參數組合: {args:?}"),
            },
            _ => match args {
                [Av::F(a)] => abi!(addr, f32 => u64)(*a as f32),
                other => panic!("不支援的 Float32 參數組合: {other:?}"),
            },
        };
        return Ok(u64_ret);
    }
    let mut u: Vec<u64> = args
        .iter()
        .map(|a| match a {
            Av::U(x) => *x,
            Av::F(_) => panic!("此簽名不支援 Float 參數"),
        })
        .collect();
    if kind == "iostr" {
        u.push(ruolean::rt::box_nat(0)); // IO 的世界參數
    }
    Ok(match u.len() {
        0 => std::mem::transmute::<usize, extern "C" fn() -> u64>(addr)(),
        1 => std::mem::transmute::<usize, extern "C" fn(u64) -> u64>(addr)(u[0]),
        2 => std::mem::transmute::<usize, extern "C" fn(u64, u64) -> u64>(addr)(u[0], u[1]),
        3 => std::mem::transmute::<usize, extern "C" fn(u64, u64, u64) -> u64>(addr)(u[0], u[1], u[2]),
        4 => std::mem::transmute::<usize, extern "C" fn(u64, u64, u64, u64) -> u64>(addr)(u[0], u[1], u[2], u[3]),
        n => panic!("參數過多: {n}"),
    })
}

/// 依 golden 的結果種類把結果轉成字串（與 Lean 的 toString 格式對齊）。
unsafe fn render(kind: &str, r: Result<u64, f64>) -> String {
    match (kind, r) {
        ("float", Err(f)) => format!("{f:.6}"),
        ("nat", Ok(o)) => {
            if is_scalar(o) {
                unbox(o).to_string()
            } else {
                nat_big(o).to_string()
            }
        }
        ("uint", Ok(v)) => v.to_string(),
        ("bool", Ok(v)) => if v & 0xff != 0 { "true" } else { "false" }.to_string(),
        // Float32 位元（UInt32 的十進位表示）
        ("f32bits", Ok(v)) => v.to_string(),
        ("str", Ok(o)) => string_of(o).to_string(),
        // IO String：EST.Out ok 的值；error 時標示
        ("iostr", Ok(o)) => {
            if ruolean::rt::tag_of(o) == 0 {
                string_of(ruolean::rt::rd(o, 8)).to_string()
            } else {
                format!("<IO 錯誤: {}>", ruolean::rt::io_error_message(o))
            }
        }
        ("liststr", Ok(o)) => {
            let xs: Vec<String> = list_elems(o).into_iter().map(|e| string_of(e).to_string()).collect();
            format!("[{}]", xs.join(", "))
        }
        ("charlist", Ok(o)) => {
            let xs: Vec<String> = list_elems(o)
                .into_iter()
                .map(|e| char::from_u32(unbox(e) as u32).unwrap_or('?').to_string())
                .collect();
            format!("[{}]", xs.join(", "))
        }
        ("listnat", Ok(o)) => {
            let xs: Vec<String> = list_elems(o).into_iter().map(|e| nat_text(e)).collect();
            format!("[{}]", xs.join(", "))
        }
        ("arrnat", Ok(o)) => {
            let n = rd(o, 8);
            let xs: Vec<String> = (0..n).map(|i| nat_text(rd(o, 24 + 8 * i))).collect();
            format!("#[{}]", xs.join(", "))
        }
        (k, _) => format!("<未知的結果種類 {k}>"),
    }
}

unsafe fn nat_text(o: u64) -> String {
    if is_scalar(o) {
        unbox(o).to_string()
    } else {
        nat_big(o).to_string()
    }
}

fn load_cases(path: &PathBuf) -> Vec<Case> {
    let text = std::fs::read_to_string(path).expect("golden 檔");
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| {
            let f: Vec<&str> = l.split('\t').collect();
            assert!(f.len() >= 4, "golden 格式錯誤: {l}");
            Case {
                id: f[0].to_string(),
                func: f[1].to_string(),
                kind: f[2].to_string(),
                expected: unescape(f[3]),
                args: f[4..].iter().map(|s| s.to_string()).collect(),
            }
        })
        .collect()
}

mod common;
use common::lib_dir;

/// 只能在 Lean 執行期模式下執行的 golden 案例（呼叫 libleanshared 的 C++ kernel 等）。
const LEAN_MODE_CASES: &[&str] = &["kernelBattery"];

fn samples_olean() -> Option<PathBuf> {
    let p = std::env::var("RUOLEAN_SAMPLES_OLEAN")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("samples/.lake/build/lib/lean/Samples.olean"));
    p.exists().then_some(p)
}

#[test]
fn samples_match_lean_golden() {
    // RUOLEAN_LEAN_RUNTIME=1：整組在 Lean 執行期模式（libleanshared）下跑（必須在配置任何物件前啟用）
    if std::env::var("RUOLEAN_LEAN_RUNTIME").as_deref() == Ok("1") {
        ruolean::leanmode::enable().expect("啟用 Lean 執行期模式");
    }
    let Some(lib) = lib_dir() else { return };
    let Some(samples) = samples_olean() else { return };
    // RUOLEAN_GOLDEN：改用其他 golden 檔（例如以舊版 Lean 產生的，搭配 RUOLEAN_SAMPLES_OLEAN）
    let golden = std::env::var("RUOLEAN_GOLDEN")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/golden/samples.tsv"));
    let mut cases = load_cases(&golden);
    // 平台相依的期望值（例如 libm 超越函式的最後一位）：samples.<os>.tsv 依 id 覆蓋
    let os_golden = golden.with_file_name(format!("samples.{}.tsv", std::env::consts::OS));
    if os_golden.exists() {
        for o in load_cases(&os_golden) {
            if let Some(c) = cases.iter_mut().find(|c| c.id == o.id) {
                *c = o;
            }
        }
    }
    assert!(cases.len() > 50, "案例數太少: {}", cases.len());

    let child = std::thread::Builder::new()
        .stack_size(256 * 1024 * 1024)
        .spawn(move || {
            let mut prog = Program::new();
            prog.add_dir(&lib.join("Init")).expect("Init");
            prog.add_olean(&samples).expect("Samples");
            // 電池函式（v1.7）：與 Samples.olean 同目錄
            let bat = samples.with_file_name("Batteries.olean");
            if bat.exists() {
                // Batteries 匯入 Std（Mutex、Time）：依 import 自動載入
                let search = ruolean::lower::default_search_path(&[bat.as_path()]);
                prog.add_olean_with_deps(&bat, &search).expect("Batteries");
            }

            // 需要 Lean 執行期模式（libleanshared）的案例在 tests/leanmode.rs 執行
            let cases: Vec<Case> = cases.into_iter().filter(|c| !LEAN_MODE_CASES.contains(&c.func.as_str())).collect();
            let mut funcs: Vec<String> = cases.iter().map(|c| c.func.clone()).collect();
            funcs.sort();
            funcs.dedup();
            let roots: Vec<_> = funcs.iter().map(|f| parse_name(f)).collect();
            // 先一般編譯，再惰性編譯（v1.18：函式第一次被呼叫時才編譯），各跑一次全部案例
            let prog: &'static Program = Box::leak(Box::new(prog));
            let mut failures = Vec::new();
            for lazy in [false, true] {
                let compiled = if lazy {
                    ruolean::lower::compile_native_lazy(prog, &roots, &Default::default(), false).expect("惰性編譯 golden 中的函式")
                } else {
                    compile(prog, &roots).expect("編譯 golden 中的函式")
                };
                let mode = if lazy { "惰性" } else { "一般" };

                let mut passed = 0usize;
                for c in &cases {
                    if std::env::var("RUOLEAN_TRACE").is_ok() {
                        eprintln!("CASE {}", c.id);
                    }
                    let p = compiled.entry(&parse_name(&c.func)).expect("入口");
                    let args: Vec<Av> = c.args.iter().map(|s| make_arg(s)).collect();
                    let got = unsafe { render(&c.kind, call(p, &args, &c.kind)) };
                    if got == c.expected {
                        passed += 1;
                    } else {
                        failures.push(format!("[{mode}] {} ({}): 得到 {got:?}，Lean 期望 {:?}", c.id, c.func, c.expected));
                    }
                }
                println!("差分測試（{mode}編譯）：{passed}/{} 通過", cases.len());
            }
            failures
        })
        .expect("spawn");
    let failures = child.join().expect("測試執行緒");
    assert!(failures.is_empty(), "{} 個案例與 Lean 不一致:\n{}", failures.len(), failures.join("\n"));
}
