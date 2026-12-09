//! Lean 執行期模式（v1.10）：載入 libleanshared，以 Lean 的配置器與物件執行，呼叫 C++ kernel
//!（`Kernel.whnf`/`isDefEq`/`check`、`addDeclCore`、`addDeclWithoutChecking`），結果與 Lean 的 golden 比對。
//! 獨立的測試程式：Lean 模式必須在配置任何物件前啟用。找不到 libleanshared 或 samples 時略過。

use ruolean::lower::{compile, Program};
use ruolean::name::parse_name;
use ruolean::rt::{alloc_string, box_nat, rd, string_of, tag_of};
use std::path::PathBuf;

mod common;
use common::lib_dir;

fn golden(id: &str) -> Option<String> {
    let text = std::fs::read_to_string(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/golden/samples.tsv")).ok()?;
    text.lines().find(|l| l.starts_with(&format!("{id}\t"))).map(|l| l.split('\t').nth(3).unwrap_or("").to_string())
}

#[test]
fn kernel_via_libleanshared_matches_lean() {
    let Some(lib) = lib_dir() else { return };
    let kb = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("samples/.lake/build/lib/lean/KernelBattery.olean");
    if ruolean::leanmode::library_path().is_none() || !kb.exists() {
        eprintln!("略過：缺 libleanshared 或 KernelBattery.olean");
        return;
    }
    let want = golden("kernelBattery").expect("golden 中的 kernelBattery");
    ruolean::leanmode::enable().expect("啟用 Lean 執行期模式");
    std::thread::Builder::new()
        .stack_size(256 << 20)
        .spawn(move || {
            let mut prog = Program::new();
            prog.add_dir(&lib.join("Init")).expect("Init");
            let search = ruolean::lower::default_search_path(&[kb.as_path()]);
            prog.add_olean_with_deps(&kb, &search).expect("KernelBattery");
            let c = compile(&prog, &[parse_name("kernelBattery")]).expect("編譯（kernel extern 由 libleanshared 提供）");
            let f: extern "C" fn(u64, u64) -> u64 = unsafe { std::mem::transmute(c.entry(&parse_name("kernelBattery")).unwrap()) };
            let r = f(unsafe { alloc_string("") }, box_nat(0));
            assert_eq!(unsafe { tag_of(r) }, 0, "IO 錯誤");
            assert_eq!(unsafe { string_of(rd(r, 8)) }, want);
        })
        .unwrap()
        .join()
        .unwrap();
}
