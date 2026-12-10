//! v1.15：建構子物件的填充位元組要歸零（同 lean.h 的 `lean_alloc_ctor_memory`）。
//! Lean 的共享最大化與寫 olean 的 compactor 逐位元組比較物件；未初始化的填充會讓
//! 以 JIT 執行的前端寫出與原生 lean 不同（較大）的 olean。

use ruolean::rt::{alloc_ctor, box_nat, rt_dec};

#[test]
fn ctor_padding_is_zeroed() {
    unsafe {
        // 先配置再釋放一個同樣大小（48 位元組）的物件，最後一個字組留下非零的值
        for _ in 0..64 {
            let o = alloc_ctor(0, 5, 0);
            for i in 0..5u64 {
                ((o + 8 + 8 * i) as *mut u64).write(box_nat(0x7f7f));
            }
            rt_dec(o);
        }
        // Expr.forallE 的形狀：3 個物件欄位＋9 位元組純量（Data 8 位元組＋BinderInfo 1 位元組）→ 41 → 48
        let o = alloc_ctor(7, 3, 9);
        let last = ((o + 40) as *const u64).read();
        assert_eq!(last, 0, "填充位元組沒有歸零: {last:#x}");
    }
}

/// v1.15：`Array.get!Internal`（`lean_array_get`）的預設值是借用的（IR 的 `@&`、lean.h 的
/// `b_lean_obj_arg`）。ruolean 的實作原本在索引有效時釋放它，預設值是執行期建立的物件時會被
/// 提早釋放（以 JIT 執行 Lean 前端時造成堆積損壞）。
#[test]
fn array_get_bang_borrows_default() {
    use ruolean::rt::{alloc_array, alloc_string, rc_of};
    let f = ruolean::ext::lookup("Array.get!Internal").expect("Array.get!Internal");
    let f: extern "C" fn(u64, u64, u64, u64) -> u64 = unsafe { std::mem::transmute(f) };
    unsafe {
        let a = alloc_array(2);
        ((a + 24) as *mut u64).write(alloc_string("x"));
        ((a + 32) as *mut u64).write(alloc_string("y"));
        ((a + 8) as *mut u64).write(2);
        let d = alloc_string("default");
        let v = f(box_nat(0), d, a, box_nat(1));
        assert_eq!(rc_of(d), 1, "索引有效：預設值的計數不變");
        rt_dec(v);
        let v = f(box_nat(0), d, a, box_nat(5));
        assert_eq!(v, d, "越界：回傳預設值");
        assert_eq!(rc_of(d), 2, "越界：回傳預設值的新引用");
        rt_dec(v);
        rt_dec(d);
        rt_dec(a);
    }
}
