use ruolean::jit::Jit;

fn compile() -> (extern "C" fn(i64, i64) -> i64, extern "C" fn(i64) -> i64) {
    let mut jit = Jit::new().expect("JIT");
    let add = jit.define_add().expect("add");
    let sum = jit.define_sum_to().expect("sum_to");
    jit.finalize().expect("finalize");
    unsafe {
        (
            std::mem::transmute::<usize, extern "C" fn(i64, i64) -> i64>(jit.address(add) as usize),
            std::mem::transmute::<usize, extern "C" fn(i64) -> i64>(jit.address(sum) as usize),
        )
    }
}

#[test]
fn add_matches_rust() {
    let (add, _) = compile();
    for &(a, b) in &[(0, 0), (2, 3), (-7, 7), (i64::MAX - 1, 1), (-100, -23)] {
        assert_eq!(add(a, b), a.wrapping_add(b));
    }
}

#[test]
fn sum_to_matches_formula() {
    let (_, sum) = compile();
    for n in [0i64, 1, 2, 10, 100, 1000] {
        assert_eq!(sum(n), n * (n + 1) / 2, "n = {n}");
    }
    assert_eq!(sum(-1), 0);
    assert_eq!(sum(-5), 0);
}
