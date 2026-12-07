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

/// 依參數型別呼叫函式。支援：全部為 u64 參數（最多 4 個），以及 (Float, Float) → Float。
unsafe fn call(p: *const u8, args: &[Av], ret_float: bool) -> Result<u64, f64> {
    let addr = p as usize;
    if ret_float {
        assert!(matches!(args, [Av::F(_), Av::F(_)]), "只支援 (Float, Float) → Float");
        let (a, b) = match (args[0], args[1]) {
            (Av::F(a), Av::F(b)) => (a, b),
            _ => unreachable!(),
        };
        let f = std::mem::transmute::<usize, extern "C" fn(f64, f64) -> f64>(addr);
        return Err(f(a, b));
    }
    let u: Vec<u64> = args
        .iter()
        .map(|a| match a {
            Av::U(x) => *x,
            Av::F(_) => panic!("此簽名不支援 Float 參數"),
        })
        .collect();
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
        ("str", Ok(o)) => string_of(o).to_string(),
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

fn lib_dir() -> Option<PathBuf> {
    let dir = std::env::var("LEAN_LIB").map(PathBuf::from).unwrap_or_else(|_| {
        PathBuf::from(std::env::var("HOME").unwrap_or_default())
            .join(".elan/toolchains/leanprover--lean4---v4.22.0/lib/lean")
    });
    dir.join("Init").is_dir().then_some(dir)
}

fn samples_olean() -> Option<PathBuf> {
    let p = std::env::var("RUOLEAN_SAMPLES_OLEAN")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("samples/.lake/build/lib/lean/Samples.olean"));
    p.exists().then_some(p)
}

#[test]
fn samples_match_lean_golden() {
    let Some(lib) = lib_dir() else { return };
    let Some(samples) = samples_olean() else { return };
    let golden = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/golden/samples.tsv");
    let cases = load_cases(&golden);
    assert!(cases.len() > 50, "案例數太少: {}", cases.len());

    let child = std::thread::Builder::new()
        .stack_size(256 * 1024 * 1024)
        .spawn(move || {
            let mut prog = Program::new();
            prog.add_dir(&lib.join("Init")).expect("Init");
            prog.add_olean(&samples).expect("Samples");

            let mut funcs: Vec<String> = cases.iter().map(|c| c.func.clone()).collect();
            funcs.sort();
            funcs.dedup();
            let roots: Vec<_> = funcs.iter().map(|f| parse_name(f)).collect();
            let compiled = compile(&prog, &roots).expect("編譯 golden 中的函式");

            let mut failures = Vec::new();
            let mut passed = 0usize;
            for c in &cases {
                if std::env::var("RUOLEAN_TRACE").is_ok() {
                    eprintln!("CASE {}", c.id);
                }
                let p = compiled.entry(&parse_name(&c.func)).expect("入口");
                let args: Vec<Av> = c.args.iter().map(|s| make_arg(s)).collect();
                let ret_float = c.kind == "float";
                let got = unsafe { render(&c.kind, call(p, &args, ret_float)) };
                if got == c.expected {
                    passed += 1;
                } else {
                    failures.push(format!("{} ({}): 得到 {got:?}，Lean 期望 {:?}", c.id, c.func, c.expected));
                }
            }
            println!("差分測試：{passed}/{} 通過", cases.len());
            failures
        })
        .expect("spawn");
    let failures = child.join().expect("測試執行緒");
    assert!(failures.is_empty(), "{} 個案例與 Lean 不一致:\n{}", failures.len(), failures.join("\n"));
}
