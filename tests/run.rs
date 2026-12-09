//! 差分測試：以 JIT 執行 olean 中的 IR，結果與 Rust 的參考實作比較。
//! 需要 Lean 工具鏈（LEAN_LIB）與 samples/ 的 Samples.olean（RUOLEAN_SAMPLES_OLEAN 可覆蓋）；
//! 找不到時該測試略過。

use ruolean::ext::{build_list, list_elems};
use ruolean::lower::{compile, Compiled, Program};
use ruolean::name::parse_name;
use ruolean::rt::{alloc_array, alloc_string, box_nat, is_scalar, rc_of, rd, string_of, unbox, rt_inc};
use std::path::PathBuf;

mod common;
use common::lib_dir;

fn samples_olean() -> Option<PathBuf> {
    let p = std::env::var("RUOLEAN_SAMPLES_OLEAN").map(PathBuf::from).unwrap_or_else(|_| {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("samples/.lake/build/lib/lean/Samples.olean")
    });
    p.exists().then_some(p)
}

/// 載入 Init 與 Samples 的所有 IR。
fn program() -> Option<Program> {
    let lib = lib_dir()?;
    let samples = samples_olean()?;
    let mut prog = Program::new();
    prog.add_dir(&lib.join("Init")).expect("載入 Init");
    prog.add_olean(&samples).expect("載入 Samples");
    Some(prog)
}

/// 在大棧的執行緒中執行測試本體（非尾遞迴的 Lean 函式會有較深的呼叫）。
fn big<F: FnOnce() + Send + 'static>(f: F) {
    std::thread::Builder::new()
        .stack_size(256 * 1024 * 1024)
        .spawn(f)
        .expect("spawn")
        .join()
        .expect("測試執行緒失敗");
}

fn nat_list(xs: &[u64]) -> u64 {
    let boxed: Vec<u64> = xs.iter().map(|&x| box_nat(x)).collect();
    unsafe { build_list(&boxed, box_nat(0)) }
}

fn read_nat_list(o: u64) -> Vec<u64> {
    list_elems(o).into_iter().map(unbox).collect()
}

fn read_nat_arr(a: u64) -> Vec<u64> {
    unsafe { (0..rd(a, 8)).map(|i| unbox(rd(a, 24 + 8 * i))).collect() }
}

fn compile_one(prog: &Program, name: &str) -> Compiled {
    compile(prog, &[parse_name(name)]).unwrap_or_else(|e| panic!("編譯 {name} 失敗: {e}"))
}

fn fnptr<F: Copy>(c: &Compiled, name: &str) -> F {
    let p = c.entry(&parse_name(name)).unwrap_or_else(|| panic!("找不到 {name}"));
    assert_eq!(std::mem::size_of::<F>(), std::mem::size_of::<usize>());
    unsafe { std::mem::transmute_copy::<*const u8, F>(&p) }
}

// ───────────────────── 測試 ─────────────────────

#[test]
fn sum_list_matches_rust() {
    let Some(prog) = program() else { return };
    big(move || {
        let c = compile_one(&prog, "sumList");
        let f: extern "C" fn(u64) -> u64 = fnptr(&c, "sumList");
        let xs: Vec<u64> = (1..=10).collect();
        let r = f(nat_list(&xs));
        assert_eq!(unbox(r), xs.iter().sum::<u64>());
    });
}

#[test]
fn sum_list_acc_is_tail_recursive() {
    let Some(prog) = program() else { return };
    big(move || {
        let c = compile_one(&prog, "sumListAcc");
        // sumListAcc(acc: owned, xs: @&)：尾呼叫應改成迴圈，100 萬個元素不會耗盡棧
        let f: extern "C" fn(u64, u64) -> u64 = fnptr(&c, "sumListAcc");
        let n = 1_000_000u64;
        let xs: Vec<u64> = (1..=n).collect();
        let r = f(box_nat(0), nat_list(&xs));
        assert_eq!(unbox(r), n * (n + 1) / 2);
    });
}

#[test]
fn head_or_join_points() {
    let Some(prog) = program() else { return };
    big(move || {
        let c = compile_one(&prog, "headOr");
        let f: extern "C" fn(u64) -> u64 = fnptr(&c, "headOr");
        assert_eq!(unbox(f(box_nat(0))), 100); // []
        assert_eq!(unbox(f(nat_list(&[5, 6]))), 105); // [5, 6]
    });
}

#[test]
fn add_one_reuses_exclusive_cells() {
    let Some(prog) = program() else { return };
    big(move || {
        let c = compile_one(&prog, "addOne");
        let f: extern "C" fn(u64) -> u64 = fnptr(&c, "addOne");
        let l = nat_list(&[1, 2, 3]);
        let first = l;
        let r = f(l);
        assert_eq!(read_nat_list(r), vec![2, 3, 4]);
        // 獨占時走快路徑：頭節點原地重用，位址不變
        assert_eq!(r, first, "獨占列表應原地重用");
    });
}

#[test]
fn add_one_copies_shared_lists() {
    let Some(prog) = program() else { return };
    big(move || {
        let c = compile_one(&prog, "addOne");
        let f: extern "C" fn(u64) -> u64 = fnptr(&c, "addOne");
        let l = nat_list(&[1, 2, 3]);
        rt_inc(l, 1); // 另一個持有者
        let r = f(l);
        assert_eq!(read_nat_list(r), vec![2, 3, 4]);
        assert_eq!(read_nat_list(l), vec![1, 2, 3], "共享的原列表不能被改動");
        assert_ne!(r, l);
    });
}

#[test]
fn closures_apply_correctly() {
    let Some(prog) = program() else { return };
    big(move || {
        let c = compile_one(&prog, "useClosure");
        let f: extern "C" fn(u64) -> u64 = fnptr(&c, "useClosure");
        // applyTwice (addN 10) 1 = (1 + 10) + 10
        assert_eq!(unbox(f(box_nat(10))), 21);
    });
}

#[test]
fn array_push_builds_in_order() {
    let Some(prog) = program() else { return };
    big(move || {
        let c = compile_one(&prog, "buildArr");
        let f: extern "C" fn(u64, u64) -> u64 = fnptr(&c, "buildArr");
        let arr = unsafe { alloc_array(0) };
        let r = f(box_nat(3), arr);
        assert_eq!(read_nat_arr(r), vec![2, 1, 0]);
    });
}

#[test]
fn scalar_fields_and_persistence() {
    let Some(prog) = program() else { return };
    big(move || {
        let c = compile(&prog, &[parse_name("mkPt"), parse_name("ptSum"), parse_name("bumpY")])
            .expect("編譯");
        let mk: extern "C" fn(u64) -> u64 = fnptr(&c, "mkPt");
        let sum: extern "C" fn(u64) -> u64 = fnptr(&c, "ptSum");
        let bump: extern "C" fn(u64) -> u64 = fnptr(&c, "bumpY");
        // mkPt 5：x = 5, y = 7, tag = 5
        let p = mk(box_nat(5));
        assert_eq!(unbox(sum(p)), 17);
        // 共享：bumpY 必須複製，原值不變
        let q = mk(box_nat(1));
        rt_inc(q, 1);
        let b = bump(q);
        assert_eq!(unbox(sum(q)), 9, "原物件 y 不應改變");
        assert_eq!(unbox(sum(b)), 10);
    });
}

#[test]
fn uint8_wraps_around() {
    let Some(prog) = program() else { return };
    big(move || {
        let c = compile_one(&prog, "wrap8");
        let f: extern "C" fn(u8) -> u8 = fnptr(&c, "wrap8");
        assert_eq!(f(10), 4); // (10 + 250) mod 256
        assert_eq!(f(250), 244);
    });
}

#[test]
fn uint64_bit_operations() {
    let Some(prog) = program() else { return };
    big(move || {
        let c = compile_one(&prog, "mixU64");
        let f: extern "C" fn(u64, u64) -> u64 = fnptr(&c, "mixU64");
        // (12 * 5) ^ (12 >>> 3) = 60 ^ 1 = 61
        assert_eq!(f(12, 5), 61);
        // 溢位截斷：2^63 * 2 = 0，(2^63 >>> 3) = 2^60
        assert_eq!(f(1u64 << 63, 2), 1u64 << 60);
    });
}

#[test]
fn string_append_and_length() {
    let Some(prog) = program() else { return };
    big(move || {
        let c = compile_one(&prog, "greet");
        let f: extern "C" fn(u64) -> u64 = fnptr(&c, "greet");
        let r = f(unsafe { alloc_string("world") });
        assert_eq!(unsafe { string_of(r) }, "hello, world");

        let c2 = compile_one(&prog, "strLen");
        let g: extern "C" fn(u64) -> u64 = fnptr(&c2, "strLen");
        let n = g(unsafe { alloc_string("héllo") });
        assert_eq!(unbox(n), 5);
    });
}

#[test]
fn nat_arithmetic_and_literals() {
    let Some(prog) = program() else { return };
    big(move || {
        let c = compile_one(&prog, "sumTo");
        let f: extern "C" fn(u64) -> u64 = fnptr(&c, "sumTo");
        assert_eq!(unbox(f(box_nat(10))), 55);

        let c2 = compile_one(&prog, "subSat");
        let g: extern "C" fn(u64, u64) -> u64 = fnptr(&c2, "subSat");
        assert_eq!(unbox(g(box_nat(3), box_nat(10))), 0);
        assert_eq!(unbox(g(box_nat(10), box_nat(3))), 7);

        let c3 = compile_one(&prog, "mulTwo");
        let h: extern "C" fn(u64) -> u64 = fnptr(&c3, "mulTwo");
        assert_eq!(unbox(h(box_nat(21))), 42);
    });
}

#[test]
fn float_arithmetic() {
    let Some(prog) = program() else { return };
    big(move || {
        let c = compile_one(&prog, "fmath");
        let f: extern "C" fn(f64, f64) -> f64 = fnptr(&c, "fmath");
        // Lean 的 fmath：(x + y) * 2.0 - sqrt x
        let (x, y) = (3.0f64, 4.0f64);
        assert_eq!(f(x, y), (x + y) * 2.0 - x.sqrt());
    });
}

#[test]
fn constants_are_cached_and_persistent() {
    let Some(prog) = program() else { return };
    big(move || {
        // helloIO._closed_0 是 "hello" 字串常數，取值函式應回傳同一個物件
        let c = compile_one(&prog, "helloIO._closed_0");
        let get: extern "C" fn() -> u64 = fnptr(&c, "helloIO._closed_0");
        let a = get();
        let b = get();
        assert_eq!(unsafe { string_of(a) }, "hello");
        assert_eq!(a, b, "常數應只計算一次");
        assert_eq!(unsafe { rc_of(a) }, 0, "常數應標記為持久");
    });
}

#[test]
fn nat_repr_from_init() {
    let Some(prog) = program() else { return };
    big(move || {
        // Nat.repr 在 IR 中已被內聯，這裡直接測它呼叫的外部函式 Nat.reprFast
        let c = compile_one(&prog, "Nat.reprFast");
        let f: extern "C" fn(u64) -> u64 = fnptr(&c, "Nat.reprFast");
        for n in [0u64, 7, 1234567, 1 << 40] {
            let s = f(box_nat(n));
            assert_eq!(unsafe { string_of(s) }, n.to_string());
        }
    });
}

#[test]
fn io_main_runs_and_returns_ok() {
    let Some(prog) = program() else { return };
    big(move || {
        let c = compile_one(&prog, "mainIO");
        let f: extern "C" fn(u64) -> u64 = fnptr(&c, "mainIO");
        let r = f(box_nat(0)); // 世界狀態
        assert!(!is_scalar(r));
        assert_eq!(unsafe { ruolean::rt::tag_of(r) }, 0, "EStateM.Result.ok");
    });
}

/// v1.7：Init 的每個 extern 都有實作（原生、lean.h inline、leanrt 或 libm），
/// 每個有本體的宣告都能降階並產生機器碼。
/// debug 組建約 95 秒，預設只在 release 執行（`cargo test --release`）；debug 用 `-- --ignored`。
#[test]
#[cfg_attr(debug_assertions, ignore)]
fn init_is_fully_supported() {
    let Some(lib) = lib_dir() else { return };
    big(move || {
        let mut prog = Program::new();
        prog.add_dir(&lib.join("Init")).expect("Init");
        let missing = ruolean::lower::missing_externs(&prog);
        assert!(missing.is_empty(), "沒有實作的 extern: {missing:?}");
        let names = prog.names();
        let mut errors = Vec::new();
        for chunk in names.chunks(4000) {
            errors.extend(ruolean::lower::check_lowering(&prog, chunk));
        }
        assert!(errors.is_empty(), "降階失敗: {:?}", &errors[..errors.len().min(5)]);
    });
}

// ───────────────────── 大數 ─────────────────────

#[test]
fn bignat_arithmetic_matches_num_bigint() {
    use num_bigint::BigUint;
    use ruolean::ext::{nat_big, nat_obj};
    let Some(prog) = program() else { return };
    big(move || {
        let two64 = BigUint::from(1u8) << 64usize;
        let c = compile(&prog, &[parse_name("bigAdd"), parse_name("bigMul"), parse_name("factBig"),
            parse_name("bigSub"), parse_name("bigDiv"), parse_name("bigMod"), parse_name("bigShl")])
            .expect("編譯");
        let add: extern "C" fn(u64) -> u64 = fnptr(&c, "bigAdd");
        let mul: extern "C" fn(u64, u64) -> u64 = fnptr(&c, "bigMul");
        let fact: extern "C" fn(u64) -> u64 = fnptr(&c, "factBig");
        let sub: extern "C" fn(u64, u64) -> u64 = fnptr(&c, "bigSub");
        let div: extern "C" fn(u64, u64) -> u64 = fnptr(&c, "bigDiv");
        let md: extern "C" fn(u64, u64) -> u64 = fnptr(&c, "bigMod");
        let shl: extern "C" fn(u64) -> u64 = fnptr(&c, "bigShl");

        // 2^64 + 5
        assert_eq!(nat_big(add(box_nat(5))), &two64 + 5u32);
        // (2^64)^2 與 2^64 * 2^64 的跨界乘法
        assert_eq!(nat_big(mul(nat_obj(two64.clone()), nat_obj(two64.clone()))), &two64 * &two64);
        // 階乘跨過 2^64：30!
        let mut f30 = BigUint::from(1u32);
        for k in 1..=30u32 {
            f30 *= k;
        }
        assert_eq!(nat_big(fact(box_nat(30))), f30);
        // 大數減法回到小數與反向的截斷減法
        assert_eq!(nat_big(sub(nat_obj(two64.clone()), box_nat(1))), &two64 - 1u32);
        assert_eq!(nat_big(sub(box_nat(1), nat_obj(two64.clone()))), BigUint::from(0u32));
        // 大數除法、取模
        assert_eq!(nat_big(div(nat_obj(two64.clone()), box_nat(3))), &two64 / 3u32);
        assert_eq!(nat_big(md(nat_obj(&two64 + 1u32), box_nat(10))), BigUint::from(7u32));
        // 左移 70 位
        assert_eq!(nat_big(shl(box_nat(1))), BigUint::from(1u32) << 70usize);
    });
}

#[test]
fn bignat_results_are_normalized_to_scalars() {
    use ruolean::ext::nat_obj;
    use num_bigint::BigUint;
    // 小於 2^63 的值應該回傳裝箱純量，而不是大數物件
    assert!(is_scalar(nat_obj(BigUint::from(42u32))));
    assert!(is_scalar(nat_obj(BigUint::from((1u64 << 63) - 1))));
    assert!(!is_scalar(nat_obj(BigUint::from(1u64 << 63))));
}

// ───────────────────── 執行期錯誤 → IO 錯誤 ─────────────────────

#[test]
fn runtime_error_becomes_io_error_result() {
    use ruolean::rt::{finish_io, take_error};
    let Some(prog) = program() else { return };
    big(move || {
        // powIO 2^40：Nat.pow 的指數過大，應設定錯誤，並在 IO 入口轉成 EStateM.Result.error
        let c = compile_one(&prog, "powIO");
        let f: extern "C" fn(u64, u64) -> u64 = fnptr(&c, "powIO");
        let r = f(box_nat(1u64 << 40), box_nat(0));
        let r = finish_io(r, box_nat(0));
        assert_eq!(unsafe { ruolean::rt::tag_of(r) }, 1, "應為 EStateM.Result.error");
        let err = unsafe { ruolean::rt::rd(r, 8) };
        let msg = unsafe { ruolean::rt::string_of(ruolean::rt::rd(err, 8)) };
        assert!(msg.contains("Nat.pow"), "{msg}");
        assert!(take_error().is_none(), "錯誤應已被取出");
    });
}

#[test]
fn error_does_not_leak_into_next_call() {
    use ruolean::rt::take_error;
    let Some(prog) = program() else { return };
    big(move || {
        let c = compile(&prog, &[parse_name("powHuge"), parse_name("mulTwo")]).expect("編譯");
        let pow: extern "C" fn(u64) -> u64 = fnptr(&c, "powHuge");
        let mul: extern "C" fn(u64) -> u64 = fnptr(&c, "mulTwo");
        let _ = pow(box_nat(1u64 << 40));
        assert!(take_error().is_some(), "powHuge 應設定錯誤");
        // 錯誤被取出後，後續的正常呼叫不受影響
        assert_eq!(unbox(mul(box_nat(21))), 42);
        assert!(take_error().is_none());
    });
}

// ───────────────────── Init 的核心函式與新實作的外部函式 ─────────────────────

#[test]
fn init_core_functions_compile_leniently() {
    // 寬鬆模式下，核心前綴的函式都應能編譯（未實作的外部函式變成執行期錯誤的 stub）
    let Some(prog) = program() else { return };
    big(move || {
        let names: Vec<ruolean::name::Name> = prog
            .names()
            .into_iter()
            .filter(|n| {
                let s = n.to_string();
                ["List.", "String.", "Array.", "Nat.", "Char."].iter().any(|p| s.starts_with(p))
                    && !s.contains("_closed")
            })
            .collect();
        // 依名稱排序後取樣，結果才可重現（HashMap 的順序每次執行都不同）
        let mut names = names;
        names.sort_by_key(|n| n.to_string());
        let names: Vec<_> = names.into_iter().take(300).collect();
        assert!(names.len() > 100, "樣本數不足: {}", names.len());
        let mut failures = Vec::new();
        for n in &names {
            // 單一函式的編譯若 panic（例如 Cranelift 的驗證器），記錄名稱而不中止整個測試
            let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                ruolean::lower::compile_lenient(&prog, std::slice::from_ref(n))
            }));
            match res {
                Ok(Ok(_)) => {}
                Ok(Err(e)) => failures.push(format!("{n}: {e}")),
                Err(_) => failures.push(format!("{n}: 編譯時 panic")),
            }
        }
        assert!(failures.is_empty(), "{} 個函式無法編譯:\n{}", failures.len(), failures.join("\n"));
    });
}

#[test]
fn new_natives_have_correct_structure() {
    use ruolean::ext::nat_obj;
    let Some(prog) = program() else { return };
    big(move || {
        // Array.mkArray1._redArg / mkArray2._redArg / append
        let c = compile(&prog, &[parse_name("Array.append._redArg")]).expect("編譯");
        let app: extern "C" fn(u64, u64) -> u64 = fnptr(&c, "Array.append._redArg");
        let a = unsafe { alloc_array(0) };
        let r = app(a, unsafe { alloc_array(0) });
        assert_eq!(read_nat_arr(r), Vec::<u64>::new());

        // Lean.Name.mkStr2 "Lean" "Expr"：Name.str (Name.str anonymous "Lean") "Expr"
        let c2 = compile(&prog, &[parse_name("Lean.Name.mkStr2")]).expect("編譯");
        let mk: extern "C" fn(u64, u64) -> u64 = fnptr(&c2, "Lean.Name.mkStr2");
        let n = mk(unsafe { alloc_string("Lean") }, unsafe { alloc_string("Expr") });
        assert_eq!(unsafe { ruolean::rt::tag_of(n) }, 1, "Name.str");
        let last = unsafe { string_of(ruolean::rt::rd(n, 16)) };
        assert_eq!(last, "Expr");
        let prefix = unsafe { ruolean::rt::rd(n, 8) };
        assert_eq!(unsafe { string_of(ruolean::rt::rd(prefix, 16)) }, "Lean");
        let _ = nat_obj(num_bigint::BigUint::from(0u32));
    });
}

// ───────────────────── v0.3：try/catch 攔截執行期錯誤 ─────────────────────

#[test]
fn try_catch_intercepts_pure_runtime_error() {
    use ruolean::rt::{begin_stdout_capture, end_stdout_capture, take_error};
    let Some(prog) = program() else { return };
    big(move || {
        // tryThenContinue 2^40：Nat.pow 出錯，被 try/catch 攔截，之後的 IO 繼續執行
        let c = compile_one(&prog, "tryThenContinue");
        let f: extern "C" fn(u64, u64) -> u64 = fnptr(&c, "tryThenContinue");
        begin_stdout_capture();
        let r = f(box_nat(1u64 << 40), box_nat(0));
        let out = end_stdout_capture();
        assert_eq!(unsafe { ruolean::rt::tag_of(r) }, 0, "應回到正常路徑（EStateM.Result.ok）");
        assert_eq!(out, "caught: Nat.pow：指數過大，無法計算\nafter\n");
        assert!(take_error().is_none(), "錯誤已被攔截，不應殘留");
    });
}

#[test]
fn try_catch_normal_path_is_unchanged() {
    use ruolean::rt::{begin_stdout_capture, end_stdout_capture};
    let Some(prog) = program() else { return };
    big(move || {
        let c = compile_one(&prog, "tryPow");
        let f: extern "C" fn(u64, u64) -> u64 = fnptr(&c, "tryPow");
        begin_stdout_capture();
        let r = f(box_nat(10), box_nat(0));
        let out = end_stdout_capture();
        assert_eq!(unsafe { ruolean::rt::tag_of(r) }, 0);
        assert_eq!(out, "1024\n");
    });
}

#[test]
fn uncaught_runtime_error_is_still_an_io_error() {
    use ruolean::rt::{finish_io, take_error};
    let Some(prog) = program() else { return };
    big(move || {
        // powIO 沒有 try：錯誤在 IO 入口轉成 EStateM.Result.error
        let c = compile_one(&prog, "powIO");
        let f: extern "C" fn(u64, u64) -> u64 = fnptr(&c, "powIO");
        let r = finish_io(f(box_nat(1u64 << 40), box_nat(0)), box_nat(0));
        assert_eq!(unsafe { ruolean::rt::tag_of(r) }, 1);
        assert!(take_error().is_none());
    });
}

// ───────────────────── v0.3：攔截的 fallback 路徑 ─────────────────────

#[test]
fn try_catch_falls_back_when_handler_uses_skipped_values() {
    use ruolean::rt::{begin_stdout_capture, end_stdout_capture, finish_io, take_error};
    let Some(prog) = program() else { return };
    big(move || {
        // tryFallback 2^40：handler 使用了被跳過的 s，攔截必須放棄（不得進入 handler，也不得讀到未定義的值）
        let c = compile_one(&prog, "tryFallback");
        let f: extern "C" fn(u64, u64) -> u64 = fnptr(&c, "tryFallback");
        begin_stdout_capture();
        let r = f(box_nat(1u64 << 40), box_nat(0));
        let out = end_stdout_capture();
        assert_eq!(out, "", "fallback 不應執行被跳過的 IO 呼叫，也不應進入 handler");
        // 錯誤應仍待處理（未被攔截）；在 IO 入口轉成 IO 錯誤（finish_io 會取出錯誤）
        assert!(ruolean::rt::has_error(), "錯誤應向上傳播（未被攔截）");
        let io = finish_io(r, box_nat(0));
        assert_eq!(unsafe { ruolean::rt::tag_of(io) }, 1, "應為 EStateM.Result.error");
        let msg = ruolean::rt::io_error_message(io);
        assert!(msg.contains("Nat.pow"), "{msg}");
        assert!(take_error().is_none());
    });
}

#[test]
fn fallback_shape_normal_path_still_works() {
    use ruolean::rt::{begin_stdout_capture, end_stdout_capture, take_error};
    let Some(prog) = program() else { return };
    big(move || {
        // 同一個函式、正常的輸入：走正常路徑，印出結果，沒有殘留錯誤
        let c = compile_one(&prog, "tryFallback");
        let f: extern "C" fn(u64, u64) -> u64 = fnptr(&c, "tryFallback");
        begin_stdout_capture();
        let r = f(box_nat(10), box_nat(0));
        let out = end_stdout_capture();
        assert_eq!(out, "1024\n");
        assert_eq!(unsafe { ruolean::rt::tag_of(r) }, 0);
        assert!(take_error().is_none());
    });
}

// ───────────── v1.4：Task API、IO.sleep、IO.FS.readFile ─────────────

/// 呼叫 `IO α` 函式（1 個參數 + 世界），回傳 ok 的值；error 時 panic。
fn io_value(c: &Compiled, name: &str, arg: u64) -> u64 {
    let f: extern "C" fn(u64, u64) -> u64 = fnptr(c, name);
    let r = f(arg, box_nat(0));
    assert!(!is_scalar(r));
    assert_eq!(unsafe { ruolean::rt::tag_of(r) }, 0, "{name} 回傳 IO 錯誤");
    unsafe { rd(r, 8) }
}

#[test]
fn tasks_run_in_parallel_and_collect_results() {
    let Some(prog) = program() else { return };
    big(move || {
        let c = compile_one(&prog, "taskSum");
        let t0 = std::time::Instant::now();
        assert_eq!(unbox(io_value(&c, "taskSum", box_nat(100))), 150500);
        assert!(t0.elapsed() < std::time::Duration::from_secs(5));

        let c = compile_one(&prog, "taskPure");
        let f: extern "C" fn(u64) -> u64 = fnptr(&c, "taskPure");
        assert_eq!(unbox(f(box_nat(10))), 112);

        let c = compile_one(&prog, "taskError");
        let f: extern "C" fn(u64) -> u64 = fnptr(&c, "taskError");
        let r = f(box_nat(0));
        assert_eq!(unsafe { ruolean::rt::tag_of(r) }, 0);
        assert_eq!(unsafe { string_of(rd(r, 8)) }, "caught boom");
    });
}

#[test]
fn read_file_and_missing_file_error() {
    let Some(prog) = program() else { return };
    big(move || {
        let c = compile_one(&prog, "readLen");
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml");
        let want = std::fs::read_to_string(path).unwrap().chars().count() as u64;
        assert_eq!(unbox(io_value(&c, "readLen", unsafe { alloc_string(path) })), want);

        let f: extern "C" fn(u64, u64) -> u64 = fnptr(&c, "readLen");
        let r = f(unsafe { alloc_string("/nonexistent/x") }, box_nat(0));
        assert_eq!(unsafe { ruolean::rt::tag_of(r) }, 1, "不存在的檔案應回傳 IO 錯誤");
    });
}

#[test]
fn string_slice_functions() {
    let Some(prog) = program() else { return };
    big(move || {
        let s = |name: &str, arg: &str| -> String {
            let c = compile_one(&prog, name);
            let f: extern "C" fn(u64) -> u64 = fnptr(&c, name);
            unsafe { string_of(f(alloc_string(arg))).to_string() }
        };
        assert_eq!(s("sliceDrop", "hello"), "llo");
        assert_eq!(s("sliceWords", "a bb ccc"), "a, bb, ccc");
        assert_eq!(s("sliceTakeWhile", "123abc"), "123");
        assert_eq!(s("sliceReplace", "banana"), "bxynxynxy");
        let c = compile_one(&prog, "sliceStarts");
        let f: extern "C" fn(u64) -> u8 = fnptr(&c, "sliceStarts");
        assert_eq!(f(unsafe { alloc_string("abc") }), 1);
        assert_eq!(f(unsafe { alloc_string("xbc") }), 0);
    });
}

/// v1.9：Std.Internal.UV 的訊號（Lean 自己的 `lean` 行程無法執行，故不在 golden 中）：對自己送 SIGUSR1。
#[test]
fn uv_signal_is_delivered() {
    let (Some(lib), Some(samples)) = (lib_dir(), samples_olean()) else { return };
    let bat = samples.with_file_name("Batteries.olean");
    if !bat.exists() {
        return;
    }
    big(move || {
        let mut prog = Program::new();
        prog.add_dir(&lib.join("Init")).expect("Init");
        let search = ruolean::lower::default_search_path(&[bat.as_path()]);
        prog.add_olean_with_deps(&bat, &search).expect("Batteries");
        let c = compile_one(&prog, "sigBattery");
        let v = io_value(&c, "sigBattery", unsafe { alloc_string("") });
        assert_eq!(unsafe { string_of(v) }, "signal=true");
    });
}
