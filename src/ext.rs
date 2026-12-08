//! 外部函式（`@[extern]`）的 Rust 實作。
//!
//! 參數與回傳值的 ABI 必須與 IR 宣告的型別一致（物件 = u64，`u8` 等純量以 u64 接收後遮罩，
//! 因為呼叫端只保證低位元有效）。借用參數（`@&`）不釋放；擁有的參數依語意釋放。
//! 未實作的外部函式會在編譯時被列出，不會等到執行時才失敗。

use crate::rt::*;
use num_traits::ToPrimitive;
use std::io::BufRead;

use num_bigint::BigUint;

/// 取得自然數的值（小數或大數）。
pub fn nat_big(o: u64) -> BigUint {
    if is_scalar(o) {
        return BigUint::from(unbox(o));
    }
    unsafe {
        let n = rd(o, 8) as usize;
        let bytes: Vec<u8> = (0..n).flat_map(|i| rd(o, 16 + 8 * i as u64).to_le_bytes()).collect();
        BigUint::from_bytes_le(&bytes)
    }
}

/// 把任意精度整數放進物件中（夠小就用裝箱純量）；所有權轉交給回傳值。
pub fn nat_obj(b: BigUint) -> u64 {
    if let Some(v) = b.to_u64() {
        if v <= MAX_SMALL_NAT {
            return box_nat(v);
        }
    }
    let limbs = b.to_u64_digits();
    unsafe {
        // 佈局：標頭(8) | limb 數(8) | limbs
        let o = alloc_ctor_raw(TAG_MPZ, 16 + 8 * limbs.len());
        wr(o, 8, limbs.len() as u64);
        for (i, l) in limbs.iter().enumerate() {
            wr(o, 16 + 8 * i as u64, *l);
        }
        o
    }
}

/// 飽和取值：小數回傳其值，大數回傳 u64::MAX（用於索引與字元，超出範圍即可）。
fn nat_sat(o: u64) -> u64 {
    if is_scalar(o) {
        unbox(o)
    } else {
        u64::MAX
    }
}

/// 低 64 位元（用於取模 2^k 的固定寬度運算）。
fn nat_low(o: u64) -> u64 {
    if is_scalar(o) {
        unbox(o)
    } else {
        nat_big(o).to_u64_digits().first().copied().unwrap_or(0)
    }
}

/// 兩個自然數的運算：兩者皆小且結果不溢位時走快速路徑，否則用大數。
fn nat_bin(a: u64, b: u64, small: fn(u64, u64) -> Option<u64>, big: fn(&BigUint, &BigUint) -> BigUint) -> u64 {
    if is_scalar(a) && is_scalar(b) {
        if let Some(v) = small(unbox(a), unbox(b)) {
            if v <= MAX_SMALL_NAT {
                return box_nat(v);
            }
        }
    }
    nat_obj(big(&nat_big(a), &nat_big(b)))
}

fn nat_cmp(a: u64, b: u64) -> std::cmp::Ordering {
    if is_scalar(a) && is_scalar(b) {
        return unbox(a).cmp(&unbox(b));
    }
    nat_big(a).cmp(&nat_big(b))
}

extern "C" fn nat_add(a: u64, b: u64) -> u64 {
    nat_bin(a, b, |x, y| x.checked_add(y), |x, y| x + y)
}
extern "C" fn nat_sub(a: u64, b: u64) -> u64 {
    nat_bin(a, b, |x, y| Some(x.saturating_sub(y)), |x, y| if x > y { x - y } else { BigUint::from(0u32) })
}
extern "C" fn nat_mul(a: u64, b: u64) -> u64 {
    nat_bin(a, b, |x, y| x.checked_mul(y), |x, y| x * y)
}
extern "C" fn nat_div(a: u64, b: u64) -> u64 {
    nat_bin(a, b, |x, y| x.checked_div(y), |x, y| if y.bits() == 0 { BigUint::from(0u32) } else { x / y })
}
extern "C" fn nat_mod(a: u64, b: u64) -> u64 {
    nat_bin(a, b, |x, y| if y == 0 { Some(x) } else { x.checked_rem(y) }, |x, y| if y.bits() == 0 { x.clone() } else { x % y })
}
extern "C" fn nat_pow(a: u64, b: u64) -> u64 {
    let (x, y) = (nat_big(a), nat_sat(b));
    if x.bits() <= 1 {
        // 0^0 = 1，1^k = 1，0^k = 0
        return nat_obj(if y == 0 { BigUint::from(1u32) } else { x });
    }
    if y > u32::MAX as u64 {
        raise("Nat.pow：指數過大，無法計算");
        return box_nat(0);
    }
    nat_obj(x.pow(y as u32))
}
extern "C" fn nat_land(a: u64, b: u64) -> u64 {
    nat_bin(a, b, |x, y| Some(x & y), |x, y| x & y)
}
extern "C" fn nat_lor(a: u64, b: u64) -> u64 {
    nat_bin(a, b, |x, y| Some(x | y), |x, y| x | y)
}
extern "C" fn nat_xor(a: u64, b: u64) -> u64 {
    nat_bin(a, b, |x, y| Some(x ^ y), |x, y| x ^ y)
}
extern "C" fn nat_shl(a: u64, b: u64) -> u64 {
    let k = nat_sat(b);
    if k > 1 << 24 {
        raise("Nat.shiftLeft：位移量過大，無法計算");
        return box_nat(0);
    }
    nat_obj(nat_big(a) << (k as usize))
}
extern "C" fn nat_shr(a: u64, b: u64) -> u64 {
    let k = nat_sat(b);
    if k > u32::MAX as u64 {
        return box_nat(0);
    }
    nat_obj(nat_big(a) >> (k as usize))
}
extern "C" fn nat_dec_eq(a: u64, b: u64) -> u8 {
    (nat_cmp(a, b) == std::cmp::Ordering::Equal) as u8
}
extern "C" fn nat_dec_lt(a: u64, b: u64) -> u8 {
    (nat_cmp(a, b) == std::cmp::Ordering::Less) as u8
}
extern "C" fn nat_dec_le(a: u64, b: u64) -> u8 {
    (nat_cmp(a, b) != std::cmp::Ordering::Greater) as u8
}
extern "C" fn nat_repr(a: u64) -> u64 {
    if is_scalar(a) {
        // 小數：直接轉十進位（不經 BigUint）
        let mut buf = [0u8; 20];
        let mut n = unbox(a);
        let mut i = buf.len();
        loop {
            i -= 1;
            buf[i] = b'0' + (n % 10) as u8;
            n /= 10;
            if n == 0 {
                break;
            }
        }
        return unsafe { alloc_string(std::str::from_utf8_unchecked(&buf[i..])) };
    }
    unsafe { alloc_string(&nat_big(a).to_string()) }
}

/// 字面值的建立（limb 陣列，小端序）：IR 中超過 2^63 的自然數常數。
pub extern "C" fn rt_mk_big(ptr: u64, len: u64) -> u64 {
    let limbs = unsafe { std::slice::from_raw_parts(ptr as *const u64, len as usize) };
    let bytes: Vec<u8> = limbs.iter().flat_map(|l| l.to_le_bytes()).collect();
    nat_obj(BigUint::from_bytes_le(&bytes))
}

// ───────────────────── 固定寬度無號整數（UInt8/16/32/64、USize） ─────────────────────

fn mask(bits: u32) -> u64 {
    if bits >= 64 {
        u64::MAX
    } else {
        (1u64 << bits) - 1
    }
}

extern "C" fn uadd<const B: u32>(a: u64, b: u64) -> u64 {
    let m = mask(B);
    (a & m).wrapping_add(b & m) & m
}
extern "C" fn usub<const B: u32>(a: u64, b: u64) -> u64 {
    let m = mask(B);
    (a & m).wrapping_sub(b & m) & m
}
extern "C" fn umul<const B: u32>(a: u64, b: u64) -> u64 {
    let m = mask(B);
    (a & m).wrapping_mul(b & m) & m
}
extern "C" fn udiv<const B: u32>(a: u64, b: u64) -> u64 {
    let m = mask(B);
    let (x, y) = (a & m, b & m);
    x.checked_div(y).unwrap_or(0)
}
extern "C" fn umod<const B: u32>(a: u64, b: u64) -> u64 {
    let m = mask(B);
    let (x, y) = (a & m, b & m);
    if y == 0 {
        x
    } else {
        x % y
    }
}
extern "C" fn uand<const B: u32>(a: u64, b: u64) -> u64 {
    (a & b) & mask(B)
}
extern "C" fn uor<const B: u32>(a: u64, b: u64) -> u64 {
    (a | b) & mask(B)
}
extern "C" fn uxor<const B: u32>(a: u64, b: u64) -> u64 {
    (a ^ b) & mask(B)
}
extern "C" fn ushl<const B: u32>(a: u64, b: u64) -> u64 {
    ((a & mask(B)) << ((b & mask(B)) % B as u64)) & mask(B)
}
extern "C" fn ushr<const B: u32>(a: u64, b: u64) -> u64 {
    (a & mask(B)) >> ((b & mask(B)) % B as u64)
}
extern "C" fn udec_eq<const B: u32>(a: u64, b: u64) -> u8 {
    ((a & mask(B)) == (b & mask(B))) as u8
}
extern "C" fn udec_lt<const B: u32>(a: u64, b: u64) -> u8 {
    ((a & mask(B)) < (b & mask(B))) as u8
}
extern "C" fn udec_le<const B: u32>(a: u64, b: u64) -> u8 {
    ((a & mask(B)) <= (b & mask(B))) as u8
}
extern "C" fn uof_nat<const B: u32>(a: u64) -> u64 {
    nat_low(a) & mask(B)
}
extern "C" fn uto_nat<const B: u32>(a: u64) -> u64 {
    nat_obj(BigUint::from(a & mask(B)))
}
extern "C" fn uconv<const B: u32>(a: u64) -> u64 {
    a & mask(B)
}

fn uint_op<const B: u32>(op: &str) -> Option<usize> {
    Some(match op {
        "add" => uadd::<B> as *const () as usize,
        "sub" => usub::<B> as *const () as usize,
        "mul" => umul::<B> as *const () as usize,
        "div" => udiv::<B> as *const () as usize,
        "mod" => umod::<B> as *const () as usize,
        "land" => uand::<B> as *const () as usize,
        "lor" => uor::<B> as *const () as usize,
        "xor" => uxor::<B> as *const () as usize,
        "shiftLeft" => ushl::<B> as *const () as usize,
        "shiftRight" => ushr::<B> as *const () as usize,
        "decEq" => udec_eq::<B> as *const () as usize,
        "decLt" => udec_lt::<B> as *const () as usize,
        "decLe" => udec_le::<B> as *const () as usize,
        "ofNat" => uof_nat::<B> as *const () as usize,
        "toNat" => uto_nat::<B> as *const () as usize,
        "toUInt8" => uconv::<8> as *const () as usize,
        "toUInt16" => uconv::<16> as *const () as usize,
        "toUInt32" => uconv::<32> as *const () as usize,
        "toUInt64" => uconv::<64> as *const () as usize,
        "toUSize" => uconv::<64> as *const () as usize,
        _ => return None,
    })
}

fn uint_lookup(name: &str) -> Option<usize> {
    for (prefix, bits) in [("UInt8.", 8u32), ("UInt16.", 16), ("UInt32.", 32), ("UInt64.", 64), ("USize.", 64)] {
        if let Some(op) = name.strip_prefix(prefix) {
            return match bits {
                8 => uint_op::<8>(op),
                16 => uint_op::<16>(op),
                32 => uint_op::<32>(op),
                _ => uint_op::<64>(op),
            };
        }
    }
    None
}

// ───────────────────── Float ─────────────────────

extern "C" fn f_add(a: f64, b: f64) -> f64 {
    a + b
}
extern "C" fn f_sub(a: f64, b: f64) -> f64 {
    a - b
}
extern "C" fn f_mul(a: f64, b: f64) -> f64 {
    a * b
}
extern "C" fn f_div(a: f64, b: f64) -> f64 {
    a / b
}
extern "C" fn f_neg(a: f64) -> f64 {
    -a
}
extern "C" fn f_sqrt(a: f64) -> f64 {
    a.sqrt()
}
extern "C" fn f_floor(a: f64) -> f64 {
    a.floor()
}
extern "C" fn f_ceil(a: f64) -> f64 {
    a.ceil()
}
extern "C" fn f_lt(a: f64, b: f64) -> u8 {
    (a < b) as u8
}
extern "C" fn f_le(a: f64, b: f64) -> u8 {
    (a <= b) as u8
}
extern "C" fn f_beq(a: f64, b: f64) -> u8 {
    (a == b) as u8
}
extern "C" fn f_of_nat(a: u64) -> f64 {
    nat_big(a).to_string().parse::<f64>().unwrap_or(f64::NAN)
}
extern "C" fn f_to_string(a: f64) -> u64 {
    // Lean 的 Float.toString 與 C 的 std::to_string 相同：固定 6 位小數
    unsafe { alloc_string(&format!("{a:.6}")) }
}
extern "C" fn f_to_u64(a: f64) -> u64 {
    a as u64
}
extern "C" fn f_of_scientific(m: u64, s: u64, e: u64) -> f64 {
    let txt = format!("{}e{}{}", nat_big(m), if s & 0xff != 0 { "-" } else { "" }, nat_sat(e));
    txt.parse::<f64>().unwrap_or(f64::NAN)
}

// ───────────────────── Float32 ─────────────────────

extern "C" fn f32_add(a: f32, b: f32) -> f32 {
    a + b
}
extern "C" fn f32_sub(a: f32, b: f32) -> f32 {
    a - b
}
extern "C" fn f32_mul(a: f32, b: f32) -> f32 {
    a * b
}
extern "C" fn f32_div(a: f32, b: f32) -> f32 {
    a / b
}
extern "C" fn f32_neg(a: f32) -> f32 {
    -a
}
extern "C" fn f32_sqrt(a: f32) -> f32 {
    a.sqrt()
}
extern "C" fn f32_abs(a: f32) -> f32 {
    a.abs()
}
extern "C" fn f32_floor(a: f32) -> f32 {
    a.floor()
}
extern "C" fn f32_ceil(a: f32) -> f32 {
    a.ceil()
}
extern "C" fn f32_round(a: f32) -> f32 {
    a.round()
}
extern "C" fn f32_lt(a: f32, b: f32) -> u8 {
    (a < b) as u8
}
extern "C" fn f32_le(a: f32, b: f32) -> u8 {
    (a <= b) as u8
}
extern "C" fn f32_beq(a: f32, b: f32) -> u8 {
    (a == b) as u8
}
extern "C" fn f32_is_nan(a: f32) -> u8 {
    a.is_nan() as u8
}
extern "C" fn f32_is_inf(a: f32) -> u8 {
    a.is_infinite() as u8
}
extern "C" fn f32_is_finite(a: f32) -> u8 {
    a.is_finite() as u8
}
extern "C" fn f32_of_nat(a: u64) -> f32 {
    nat_big(a).to_string().parse::<f32>().unwrap_or(f32::NAN)
}
extern "C" fn f32_of_scientific(m: u64, s: u64, e: u64) -> f32 {
    let txt = format!("{}e{}{}", nat_big(m), if s & 0xff != 0 { "-" } else { "" }, nat_sat(e));
    txt.parse::<f32>().unwrap_or(f32::NAN)
}
extern "C" fn f32_to_string(a: f32) -> u64 {
    unsafe { alloc_string(&format!("{a:.6}")) }
}
extern "C" fn f32_to_f64(a: f32) -> f64 {
    a as f64
}
extern "C" fn f64_to_f32(a: f64) -> f32 {
    a as f32
}
/// 讀取 Int 的值（飽和到 i64；表示法見 `prim::int_of`）。
fn int_big(o: u64) -> i64 {
    let v = crate::prim::int_of(o);
    v.to_i64().unwrap_or(if v.sign() == num_bigint::Sign::Minus { i64::MIN } else { i64::MAX })
}

extern "C" fn f32_scale_b(a: f32, n: u64) -> f32 {
    let k = int_big(n);
    libm_scale_b(a, k)
}
/// IEEE 的 scaleB：以 2 的冪縮放，不用 pow（避免精度誤差）
fn libm_scale_b(a: f32, k: i64) -> f32 {
    if k.abs() > 1000 {
        return if a == 0.0 { a } else if k > 0 { f32::INFINITY } else { 0.0 };
    }
    a * (2f32).powi(k as i32)
}
extern "C" fn f32_maximum(a: f32, b: f32) -> f32 {
    if a.is_nan() || b.is_nan() {
        f32::NAN
    } else if a > b || b.is_nan() {
        a
    } else {
        b
    }
}
extern "C" fn f32_minimum(a: f32, b: f32) -> f32 {
    if a.is_nan() || b.is_nan() {
        f32::NAN
    } else if a < b || b.is_nan() {
        a
    } else {
        b
    }
}
extern "C" fn f32_maximum_number(a: f32, b: f32) -> f32 {
    if a.is_nan() {
        b
    } else if b.is_nan() {
        a
    } else {
        a.max(b)
    }
}
extern "C" fn f32_minimum_number(a: f32, b: f32) -> f32 {
    if a.is_nan() {
        b
    } else if b.is_nan() {
        a
    } else {
        a.min(b)
    }
}
extern "C" fn f32_to_u8(a: f32) -> u8 {
    a as u8
}
extern "C" fn f32_to_u16(a: f32) -> u16 {
    a as u16
}
extern "C" fn f32_to_u32(a: f32) -> u32 {
    a as u32
}
extern "C" fn f32_to_u64(a: f32) -> u64 {
    a as u64
}
extern "C" fn f32_to_i8(a: f32) -> u8 {
    a as i8 as u8
}
extern "C" fn f32_to_i16(a: f32) -> u16 {
    a as i16 as u16
}
extern "C" fn f32_to_i32(a: f32) -> u32 {
    a as i32 as u32
}
extern "C" fn f32_to_i64(a: f32) -> u64 {
    a as i64 as u64
}
extern "C" fn f32_to_bits(a: f32) -> u32 {
    a.to_bits()
}
extern "C" fn f32_of_bits(a: u32) -> f32 {
    f32::from_bits(a)
}
extern "C" fn f32_to_model(a: f32) -> u32 {
    a.to_bits()
}
extern "C" fn f32_of_model(a: u32) -> f32 {
    f32::from_bits(a)
}
extern "C" fn f32_fma(a: f32, b: f32, c: f32) -> f32 {
    a.mul_add(b, c)
}
extern "C" fn f32_nan() -> f32 {
    f32::NAN
}
extern "C" fn f32_inf() -> f32 {
    f32::INFINITY
}
extern "C" fn f32_of_nat_boxed(a: u64) -> u64 {
    let v = f32_of_nat(a);
    rt_box_f32(v)
}
extern "C" fn f32_of_scientific_boxed(m: u64, s: u64, e: u64) -> u64 {
    let v = f32_of_scientific(m, s, e);
    rt_box_f32(v)
}
extern "C" fn f32_pow(a: f32, b: f32) -> f32 {
    a.powf(b)
}
extern "C" fn f32_atan2(a: f32, b: f32) -> f32 {
    a.atan2(b)
}

macro_rules! f32_fn1 {
    ($($name:ident => $method:ident),* $(,)?) => {
        $(extern "C" fn $name(a: f32) -> f32 { a.$method() })*
    };
}
f32_fn1! {
    f32_sin => sin, f32_cos => cos, f32_tan => tan,
    f32_asin => asin, f32_acos => acos, f32_atan => atan,
    f32_sinh => sinh, f32_cosh => cosh, f32_tanh => tanh,
    f32_asinh => asinh, f32_acosh => acosh, f32_atanh => atanh,
    f32_exp => exp, f32_log => ln, f32_exp2 => exp2, f32_log2 => log2, f32_log10 => log10,
    f32_cbrt => cbrt,
}

// ───────────────────── String ─────────────────────

extern "C" fn str_append(a: u64, b: u64) -> u64 {
    let s = unsafe { format!("{}{}", string_of(a), string_of(b)) };
    rt_dec(a);
    unsafe { alloc_string(&s) }
}
extern "C" fn str_length(a: u64) -> u64 {
    box_nat(unsafe { rd(a, 24) })
}
extern "C" fn str_push(a: u64, c: u64) -> u64 {
    let mut s = unsafe { string_of(a).to_string() };
    s.push(char::from_u32(c as u32).unwrap_or('?'));
    rt_dec(a);
    unsafe { alloc_string(&s) }
}
extern "C" fn str_mk(l: u64) -> u64 {
    let chars: Vec<char> = list_elems(l)
        .into_iter()
        .map(|c| char::from_u32(unbox(c) as u32).unwrap_or('?'))
        .collect();
    rt_dec(l);
    let s: String = chars.into_iter().collect();
    unsafe { alloc_string(&s) }
}
extern "C" fn str_data(s: u64) -> u64 {
    let elems: Vec<u64> = unsafe { string_of(s) }
        .chars()
        .map(|c| box_nat(c as u64))
        .collect();
    rt_dec(s);
    unsafe { build_list(&elems, box_nat(0)) }
}
extern "C" fn str_utf8_byte_size(a: u64) -> u64 {
    box_nat(unsafe { rd(a, 8) } - 1)
}
extern "C" fn str_get(s: u64, pos: u64) -> u32 {
    let p = nat_sat(pos) as usize;
    let st = unsafe { string_of(s) };
    st.get(p..).and_then(|t| t.chars().next()).map(|c| c as u32).unwrap_or('A' as u32)
}
extern "C" fn str_next(s: u64, pos: u64) -> u64 {
    let p = nat_sat(pos) as usize;
    let st = unsafe { string_of(s) };
    match st.get(p..).and_then(|t| t.chars().next()) {
        Some(c) => box_nat((p + c.len_utf8()) as u64),
        None => box_nat(p as u64 + 1),
    }
}
extern "C" fn str_at_end(s: u64, pos: u64) -> u8 {
    let p = nat_sat(pos) as usize;
    (p >= unsafe { string_of(s) }.len()) as u8
}
extern "C" fn str_set(s: u64, pos: u64, c: u64) -> u64 {
    let p = nat_sat(pos) as usize;
    let mut st = unsafe { string_of(s).to_string() };
    if let Some(old) = st.get(p..).and_then(|t| t.chars().next()) {
        let new = char::from_u32(c as u32).unwrap_or('?');
        st.replace_range(p..p + old.len_utf8(), &new.to_string());
    }
    rt_dec(s);
    unsafe { alloc_string(&st) }
}

/// 4.36 的 `String.decodeChar (s) (byteIdx) (h)`：從位元組偏移解碼一個字元。
extern "C" fn str_decode_char(s: u64, byte_idx: u64, _h: u64) -> u32 {
    let p = nat_sat(byte_idx) as usize;
    let st = unsafe { string_of(s) };
    st.get(p..)
        .and_then(|t| t.chars().next())
        .map(|c| c as u32)
        .unwrap_or(0)
}

/// 4.36 的 `String.Pos.set (s) (p) (c) (h)`：編譯後 `p` 直接是位元組偏移的 `Nat`
///（`Pos`/`Pos.Raw` 的單欄位包裝被 Lean 的最佳化消去）。擁有的參數，需減少引用計數。
extern "C" fn str_pos_set(s: u64, pos: u64, c: u64, _h: u64) -> u64 {
    let r = str_set(s, pos, c);
    rt_dec(pos);
    r
}
extern "C" fn str_dec_eq(a: u64, b: u64) -> u8 {
    unsafe { (string_of(a) == string_of(b)) as u8 }
}
extern "C" fn str_hash(a: u64) -> u64 {
    crate::hash::string_hash(unsafe { string_of(a) })
}
extern "C" fn char_of_nat(n: u64) -> u32 {
    let v = nat_sat(n);
    if v < 0xd800 || (0xe000..=0x10ffff).contains(&v) {
        v as u32
    } else {
        0
    }
}

// ───────────────────── String.Slice（4.36） ─────────────────────

/// Slice 的欄位：str @8、startInclusive（相對位元組偏移）@16、endExclusive @24。
/// `Slice.Pos` 的單欄位包裝被 Lean 消去，執行期就是位元組偏移的 `Nat`。
#[inline]
unsafe fn slice_str(s: u64) -> u64 {
    rd(s, 8)
}
#[inline]
unsafe fn slice_start(s: u64) -> usize {
    nat_sat(rd(s, 16)) as usize
}
#[inline]
unsafe fn slice_end(s: u64) -> usize {
    nat_sat(rd(s, 24)) as usize
}

/// 4.36 的 `String.Slice.pos! (s) (off)`：off 必須是切片內的字元邊界，否則執行期錯誤。
extern "C" fn slice_pos_bang(s: u64, off: u64) -> u64 {
    let (st, start, end) = unsafe { (string_of(slice_str(s)), slice_start(s), slice_end(s)) };
    let o = nat_sat(off) as usize;
    if o > end - start || !st.is_char_boundary(start + o) {
        raise("Slice.pos!：位置不是切片內的有效字元邊界");
        return box_nat(0);
    }
    box_nat(o as u64)
}

/// 4.36 的 `String.Slice.slice! (s) (newStart) (newEnd)`：同一底層字串、新邊界的切片（s 是 owned）。
extern "C" fn slice_slice_bang(s: u64, ns: u64, ne: u64) -> u64 {
    let len = unsafe { slice_end(s) } - unsafe { slice_start(s) };
    let (a, b) = (nat_sat(ns), nat_sat(ne));
    unsafe {
        let strv = rd(s, 8);
        if a > b || b as usize > len {
            raise("Slice.slice!：起點必須 ≤ 終點，且終點不得超出切片");
            rt_dec(s);
            let r = alloc_ctor(0, 3, 0);
            wr(r, 8, strv);
            wr(r, 16, box_nat(0));
            wr(r, 24, box_nat(0));
            return r;
        }
        rt_inc(strv, 1);
        rt_dec(s);
        let r = alloc_ctor(0, 3, 0);
        wr(r, 8, strv);
        wr(r, 16, box_nat(a));
        wr(r, 24, box_nat(b));
        r
    }
}

/// 4.36 的 `String.Slice.posGE._redArg (s) (off)`：≥ off 的最小字元邊界（相對偏移）。
extern "C" fn slice_pos_ge(s: u64, off: u64) -> u64 {
    let (st, start, end) = unsafe { (string_of(slice_str(s)), slice_start(s), slice_end(s)) };
    let len = end - start;
    let mut o = nat_sat(off) as usize;
    while o < len && !st.is_char_boundary(start + o) {
        o += 1;
    }
    box_nat(o as u64)
}

/// 4.36 的 `ForwardSliceSearcher.buildTable (needle)`：KMP 失敗表（`Vector Nat`，
/// 執行期消去為 Array 物件；演算法照 `String.Slice.Pattern.ForwardSliceSearcher.buildTable`）。
extern "C" fn slice_build_table(needle: u64) -> u64 {
    let (st, start, end) = unsafe { (string_of(slice_str(needle)), slice_start(needle), slice_end(needle)) };
    let pat = &st.as_bytes()[start..end];
    let n = pat.len();
    let mut table: Vec<u64> = Vec::with_capacity(n);
    if n > 0 {
        table.push(0);
        while table.len() < n {
            let pat_byte = pat[table.len()];
            let mut guess = table[table.len() - 1] as usize;
            let dist;
            loop {
                if pat[guess] == pat_byte {
                    dist = guess as u64 + 1;
                    break;
                }
                if guess == 0 {
                    dist = 0;
                    break;
                }
                guess = table[guess - 1] as usize;
            }
            table.push(dist);
        }
    }
    unsafe {
        let arr = alloc_array(n);
        for (i, v) in table.iter().enumerate() {
            wr(arr, (24 + 8 * i) as u64, box_nat(*v));
        }
        wr(arr, 8, n as u64);
        arr
    }
}

/// 4.36 的 `Nat.ble (a) (b)`：a ≤ b。
extern "C" fn nat_ble(a: u64, b: u64) -> u8 {
    (nat_cmp(a, b) != std::cmp::Ordering::Greater) as u8
}

/// 4.36 的 `String.Pos.next (s) (pos) (h)`：下一個字元邊界（Pos 執行期是位元組偏移）。
extern "C" fn str_pos_next(s: u64, pos: u64, _h: u64) -> u64 {
    let p = nat_sat(pos) as usize;
    let st = unsafe { string_of(s) };
    match st.get(p..).and_then(|t| t.chars().next()) {
        Some(c) => box_nat((p + c.len_utf8()) as u64),
        None => box_nat(p as u64 + 1),
    }
}

/// 4.36 的 `String.getUTF8Byte (s) (i) (h)`：位元組偏移 i 的位元組。
extern "C" fn str_get_utf8_byte(s: u64, i: u64, _h: u64) -> u8 {
    let p = nat_sat(i) as usize;
    let st = unsafe { string_of(s) };
    st.as_bytes().get(p).copied().unwrap_or(0)
}

/// 4.36 的 `Array.getInternalBorrowed (t) (arr) (i) (p)`：借用版元素讀取（參數都是借用）。
/// 借用回傳：IR 在使用結果前會自己 `inc`（同 lean_array_get_borrowed），這裡不能再加。
extern "C" fn arr_get_internal_borrowed(_t: u64, a: u64, i: u64, _p: u64) -> u64 {
    unsafe { rd(a, 24 + 8 * nat_sat(i)) }
}

// ───────────────────── IO.Ref（ST.Prim.Ref，4.36） ─────────────────────

/// Ref 的欄位：只有值 @8（單欄位建構子）。所有存取都在主執行緒上（GUI 模型）。
extern "C" fn st_prim_mk_ref(_a: u64, _b: u64, v: u64, _w: u64) -> u64 {
    unsafe {
        let c = alloc_ctor(0, 1, 0);
        wr(c, 8, v);
        c
    }
}
extern "C" fn st_ref_get(_a: u64, _b: u64, r: u64, _w: u64) -> u64 {
    let v = unsafe { rd(r, 8) };
    rt_inc(v, 1);
    v
}
extern "C" fn st_ref_take(_a: u64, _b: u64, r: u64, _w: u64) -> u64 {
    // 取出值；cell 保留原值（put 會立即覆寫，期間無人讀取）
    st_ref_get(_a, _b, r, _w)
}
extern "C" fn st_ref_put(_a: u64, _b: u64, r: u64, v: u64, _w: u64) -> u64 {
    unsafe {
        let old = rd(r, 8);
        wr(r, 8, v);
        rt_dec(old);
        box_nat(0)
    }
}
extern "C" fn st_ref_swap(_a: u64, _b: u64, r: u64, v: u64, _w: u64) -> u64 {
    unsafe {
        let old = rd(r, 8);
        wr(r, 8, v);
        old
    }
}
extern "C" fn st_ref_ptr_eq(_a: u64, _b: u64, r1: u64, r2: u64, _w: u64) -> u8 {
    (r1 == r2) as u8
}

/// 4.36 的 `String.Slice.trimAscii (s)`：去除頭尾空白（Char.isWhitespace：空格、\t、\n、\r）。
extern "C" fn slice_trim_ascii(s: u64) -> u64 {
    let (st, start, end) = unsafe { (string_of(slice_str(s)), slice_start(s), slice_end(s)) };
    let is_ws = |c: u8| c == b' ' || c == b'\t' || c == b'\n' || c == b'\r';
    let bytes = st.as_bytes();
    let mut a = start;
    let mut b = end;
    while a < b && is_ws(bytes[a]) {
        a += 1;
    }
    while b > a && is_ws(bytes[b - 1]) {
        b -= 1;
    }
    unsafe {
        let strv = rd(s, 8);
        rt_inc(strv, 1);
        rt_dec(s);
        let r = alloc_ctor(0, 3, 0);
        wr(r, 8, strv);
        wr(r, 16, box_nat((a - start) as u64));
        wr(r, 24, box_nat((b - start) as u64));
        r
    }
}

/// 4.36 的 `String.Slice.toString (s)`：切片內容複製成新字串（s 是借用）。
extern "C" fn slice_to_string(s: u64) -> u64 {
    let (st, start, end) = unsafe { (string_of(slice_str(s)), slice_start(s), slice_end(s)) };
    let text = &st[start..end.min(st.len())];
    unsafe { alloc_string(text) }
}

// ───────────────────── List 與 Array ─────────────────────

/// 走訪堆積上的 List，回傳元素（不改變引用計數）。
pub fn list_elems(mut l: u64) -> Vec<u64> {
    let mut out = Vec::new();
    while !is_scalar(l) {
        unsafe {
            out.push(rd(l, 8));
            l = rd(l, 16);
        }
    }
    out
}

/// 建立 `elems ++ tail` 的 List；所有權轉交給新的 cons 格子。
pub unsafe fn build_list(elems: &[u64], tail: u64) -> u64 {
    let mut cur = tail;
    for &e in elems.iter().rev() {
        let c = alloc_ctor(1, 2, 0);
        wr(c, 8, e);
        wr(c, 16, cur);
        cur = c;
    }
    cur
}

unsafe fn arr_elems(a: u64) -> Vec<u64> {
    (0..rd(a, 8)).map(|i| rd(a, 24 + 8 * i)).collect()
}

/// 由元素建立陣列；所有權轉交給陣列。
unsafe fn arr_from(elems: &[u64]) -> u64 {
    let a = alloc_array(elems.len());
    for (i, &e) in elems.iter().enumerate() {
        wr(a, 24 + 8 * i as u64, e);
    }
    wr(a, 8, elems.len() as u64);
    a
}

/// 陣列 push（會消耗陣列與元素）：獨占且有容量時原地寫入；否則配置新陣列。
fn arr_push_owned(a: u64, v: u64) -> u64 {
    unsafe {
        let size = rd(a, 8) as usize;
        let cap = rd(a, 16) as usize;
        if rc_of(a) == 1 {
            if size < cap {
                wr(a, 24 + 8 * size as u64, v);
                wr(a, 8, size as u64 + 1);
                return a;
            }
            let n = alloc_array((cap * 2).max(4));
            for i in 0..size as u64 {
                wr(n, 24 + 8 * i, rd(a, 24 + 8 * i));
            }
            wr(n, 24 + 8 * size as u64, v);
            wr(n, 8, size as u64 + 1);
            rt_del(a, c"ext".as_ptr() as u64);
            n
        } else {
            let elems = arr_elems(a);
            for &e in &elems {
                rt_inc(e, 1);
            }
            rt_dec(a);
            let n = alloc_array((elems.len() * 2).max(4));
            for (i, &e) in elems.iter().enumerate() {
                wr(n, 24 + 8 * i as u64, e);
            }
            wr(n, 24 + 8 * elems.len() as u64, v);
            wr(n, 8, elems.len() as u64 + 1);
            n
        }
    }
}

/// 陣列第 i 個元素覆寫（會消耗陣列與元素）。i 必須在範圍內。
fn arr_set_owned(a: u64, i: u64, v: u64) -> u64 {
    unsafe {
        if rc_of(a) == 1 {
            let old = rd(a, 24 + 8 * i);
            wr(a, 24 + 8 * i, v);
            rt_dec(old);
            a
        } else {
            let elems = arr_elems(a);
            for &e in &elems {
                rt_inc(e, 1);
            }
            rt_dec(a);
            let n = arr_from(&elems);
            let old = rd(n, 24 + 8 * i);
            wr(n, 24 + 8 * i, v);
            rt_dec(old);
            n
        }
    }
}

extern "C" fn arr_mk_empty(_t: u64, cap: u64) -> u64 {
    // 容量只是提示；推入時會自動擴充，所以這裡不預留過大的空間
    let _ = cap;
    unsafe { alloc_array(0) }
}
extern "C" fn arr_size(_t: u64, a: u64) -> u64 {
    box_nat(unsafe { rd(a, 8) })
}
extern "C" fn arr_usize(_t: u64, a: u64) -> u64 {
    unsafe { rd(a, 8) }
}
extern "C" fn arr_push(_t: u64, a: u64, v: u64) -> u64 {
    arr_push_owned(a, v)
}
extern "C" fn arr_uget(_t: u64, a: u64, i: u64, _p: u64) -> u64 {
    let e = unsafe { rd(a, 24 + 8 * i) };
    rt_inc(e, 1);
    e
}
extern "C" fn arr_get_internal(_t: u64, a: u64, i: u64, _p: u64) -> u64 {
    arr_uget(0, a, nat_sat(i), 0)
}
extern "C" fn arr_get_bang(_t: u64, d: u64, a: u64, i: u64) -> u64 {
    let idx = nat_sat(i);
    if idx < unsafe { rd(a, 8) } {
        rt_dec(d);
        arr_uget(0, a, idx, 0)
    } else {
        eprintln!("PANIC: index out of bounds");
        d
    }
}
extern "C" fn arr_uset(_t: u64, a: u64, i: u64, v: u64, _p: u64) -> u64 {
    arr_set_owned(a, i, v)
}
extern "C" fn arr_set(_t: u64, a: u64, i: u64, v: u64, _p: u64) -> u64 {
    arr_set_owned(a, nat_sat(i), v)
}
extern "C" fn arr_set_bang(_t: u64, a: u64, i: u64, v: u64) -> u64 {
    let idx = nat_sat(i);
    if idx < unsafe { rd(a, 8) } {
        arr_set_owned(a, idx, v)
    } else {
        rt_dec(v);
        a
    }
}
extern "C" fn arr_mk_array(_t: u64, n: u64, v: u64) -> u64 {
    let k = nat_sat(n);
    if k == 0 {
        rt_dec(v);
        return unsafe { alloc_array(0) };
    }
    rt_inc(v, k - 1);
    let elems = vec![v; k as usize];
    unsafe { arr_from(&elems) }
}
extern "C" fn arr_mk(_t: u64, l: u64) -> u64 {
    let elems = list_elems(l);
    for &e in &elems {
        rt_inc(e, 1);
    }
    rt_dec(l);
    unsafe { arr_from(&elems) }
}
extern "C" fn arr_to_list(_t: u64, a: u64) -> u64 {
    let elems = unsafe { arr_elems(a) };
    for &e in &elems {
        rt_inc(e, 1);
    }
    rt_dec(a);
    unsafe { build_list(&elems, box_nat(0)) }
}
extern "C" fn arr_reverse(a: u64) -> u64 {
    let mut elems = unsafe { arr_elems(a) };
    for &e in &elems {
        rt_inc(e, 1);
    }
    rt_dec(a);
    elems.reverse();
    unsafe { arr_from(&elems) }
}
extern "C" fn list_reverse(xs: u64) -> u64 {
    let mut elems = list_elems(xs);
    for &e in &elems {
        rt_inc(e, 1);
    }
    rt_dec(xs);
    elems.reverse();
    unsafe { build_list(&elems, box_nat(0)) }
}
extern "C" fn list_reverse_aux(xs: u64, acc: u64) -> u64 {
    let mut elems = list_elems(xs);
    for &e in &elems {
        rt_inc(e, 1);
    }
    rt_dec(xs);
    elems.reverse();
    unsafe { build_list(&elems, acc) }
}
extern "C" fn list_length(xs: u64) -> u64 {
    box_nat(list_elems(xs).len() as u64)
}
extern "C" fn list_length_aux(xs: u64, n: u64) -> u64 {
    box_nat(nat_sat(n) + list_elems(xs).len() as u64)
}
extern "C" fn list_to_array(_t: u64, xs: u64) -> u64 {
    let elems = list_elems(xs);
    for &e in &elems {
        rt_inc(e, 1);
    }
    rt_dec(xs);
    unsafe { arr_from(&elems) }
}
extern "C" fn list_to_array_aux(_t: u64, xs: u64, arr: u64) -> u64 {
    let elems = list_elems(xs);
    let mut a = arr;
    for &e in &elems {
        rt_inc(e, 1);
        a = arr_push_owned(a, e);
    }
    rt_dec(xs);
    a
}

// ───────────────────── IO ─────────────────────

/// `EStateM.Result.ok v w`
/// `EST.Out.ok`（4.22 為 `EStateM.Result.ok`）：world 是 Void，執行期被消去，只剩值欄位。
pub unsafe fn io_ok(v: u64, _w: u64) -> u64 {
    let r = alloc_ctor(0, 1, 0);
    wr(r, 8, v);
    r
}

unsafe fn mk_stream(put: u64, get_line: u64) -> u64 {
    // IO.FS.Stream 欄位：flush, read, write, getLine, putStr, isTty
    let s = alloc_ctor(0, 6, 0);
    wr(s, 8, box_nat(0));
    wr(s, 16, box_nat(0));
    wr(s, 24, box_nat(0));
    wr(s, 32, get_line);
    wr(s, 40, put);
    wr(s, 48, box_nat(0));
    s
}

extern "C" fn rust_stdout_put(s: u64, w: u64) -> u64 {
    write_stdout(unsafe { string_of(s) });
    rt_dec(s);
    unsafe { io_ok(box_nat(0), w) }
}
extern "C" fn rust_stderr_put(s: u64, w: u64) -> u64 {
    eprint!("{}", unsafe { string_of(s) });
    rt_dec(s);
    unsafe { io_ok(box_nat(0), w) }
}
extern "C" fn rust_stdin_get_line(w: u64) -> u64 {
    let mut line = String::new();
    let _ = std::io::stdin().lock().read_line(&mut line);
    unsafe { io_ok(alloc_string(&line), w) }
}

extern "C" fn io_get_stdout(_w: u64) -> u64 {
    unsafe {
        // 4.36：getStdout 直接回傳 Stream（BaseIO 的包裝在編譯後被消去）
        let put = alloc_closure(rust_stdout_put as *const () as usize as u64, 2, 0);
        mk_stream(put, box_nat(0))
    }
}
extern "C" fn io_get_stderr(_w: u64) -> u64 {
    unsafe {
        let put = alloc_closure(rust_stderr_put as *const () as usize as u64, 2, 0);
        mk_stream(put, box_nat(0))
    }
}
extern "C" fn io_get_stdin(_w: u64) -> u64 {
    unsafe {
        let get = alloc_closure(rust_stdin_get_line as *const () as usize as u64, 1, 0);
        mk_stream(box_nat(0), get)
    }
}
/// `IO.FS.Stream.putStrLn strm s w`
extern "C" fn io_put_str_ln(strm: u64, s: u64, w: u64) -> u64 {
    let put = unsafe { rd(strm, 40) };
    rt_inc(put, 1);
    rt_dec(strm);
    let line = unsafe { format!("{}\n", string_of(s)) };
    rt_dec(s);
    apply_vec(put, &[unsafe { alloc_string(&line) }, w])
}

extern "C" fn char_of_nat_bridge(n: u64) -> u32 {
    char_of_nat(n)
}


// ───────────────────── 陣列構造與附加、名稱、子字串 ─────────────────────

extern "C" fn arr_empty_t(_t: u64) -> u64 {
    unsafe { alloc_array(0) }
}
extern "C" fn arr_empty_closed() -> u64 {
    unsafe { alloc_array(0) }
}
extern "C" fn arr_empty_with_cap(_t: u64, cap: u64) -> u64 {
    let _ = cap;
    unsafe { alloc_array(0) }
}
extern "C" fn arr_mk_array1(x: u64) -> u64 {
    unsafe { arr_from(&[x]) }
}
extern "C" fn arr_mk_array2(x: u64, y: u64) -> u64 {
    unsafe { arr_from(&[x, y]) }
}
/// `Array.append as bs`：bs 是借用的，元素被複製進 as（會增加計數）。
extern "C" fn arr_append(as_: u64, bs: u64) -> u64 {
    let mut a = as_;
    for e in unsafe { arr_elems(bs) } {
        rt_inc(e, 1);
        a = arr_push_owned(a, e);
    }
    a
}

/// `Name.str p s`：tag 1，兩個物件欄位，8 位元組純量區存放雜湊（與 Lean 相同的公式）。
unsafe fn name_str(prefix: u64, s: &str) -> u64 {
    let ph = if is_scalar(prefix) { crate::hash::ANONYMOUS_HASH } else { rd(prefix, 24) };
    let n = alloc_ctor(1, 2, 8);
    wr(n, 8, prefix);
    wr(n, 16, alloc_string(s));
    wr(n, 24, crate::hash::mix_hash(ph, crate::hash::string_hash(s)));
    n
}
fn name_chain(parts: &[&str]) -> u64 {
    let mut n = box_nat(0);
    for p in parts {
        n = unsafe { name_str(n, p) };
    }
    n
}
extern "C" fn name_mk_str1(a: u64) -> u64 {
    name_chain(&[unsafe { string_of(a) }])
}
extern "C" fn name_mk_str2(a: u64, b: u64) -> u64 {
    name_chain(&[unsafe { string_of(a) }, unsafe { string_of(b) }])
}
extern "C" fn name_mk_str3(a: u64, b: u64, c: u64) -> u64 {
    name_chain(&[unsafe { string_of(a) }, unsafe { string_of(b) }, unsafe { string_of(c) }])
}
extern "C" fn name_mk_str4(a: u64, b: u64, c: u64, d: u64) -> u64 {
    name_chain(&[unsafe { string_of(a) }, unsafe { string_of(b) }, unsafe { string_of(c) }, unsafe { string_of(d) }])
}
extern "C" fn name_mk_str5(a: u64, b: u64, c: u64, d: u64, e: u64) -> u64 {
    name_chain(&[
        unsafe { string_of(a) },
        unsafe { string_of(b) },
        unsafe { string_of(c) },
        unsafe { string_of(d) },
        unsafe { string_of(e) },
    ])
}
/// `String.toSubstring' s`：Substring.mk s 0 s.utf8ByteSize
extern "C" fn str_to_substring(s: u64) -> u64 {
    unsafe {
        let stop = box_nat(rd(s, 8) - 1);
        let sub = alloc_ctor(0, 3, 0);
        wr(sub, 8, s);
        wr(sub, 16, box_nat(0));
        wr(sub, 24, stop);
        sub
    }
}


// ───────────────────── 核心 List / String 函式（v0.2.2，對應 Lean runtime 的原生實作） ─────────────────────

/// 以 owned 方式呼叫閉包一次：閉包本身保留（先增加計數），參數交給被呼叫者。
pub fn apply1(f: u64, x: u64) -> u64 {
    rt_inc(f, 1);
    apply_vec(f, &[x])
}

pub fn apply2(f: u64, a: u64, b: u64) -> u64 {
    rt_inc(f, 1);
    apply_vec(f, &[a, b])
}

/// 增加一批值的計數後回傳（用於把借用的元素放進新結構）。
fn inc_all(es: &[u64]) {
    for &e in es {
        rt_inc(e, 1);
    }
}

extern "C" fn list_append(_t: u64, xs: u64, ys: u64) -> u64 {
    let mut elems = list_elems(xs);
    let rest = list_elems(ys);
    inc_all(&elems);
    inc_all(&rest);
    rt_dec(xs);
    elems.extend(rest);
    unsafe { build_list(&elems, box_nat(0)) }
}

extern "C" fn list_length_fn(_t: u64, xs: u64) -> u64 {
    box_nat(list_elems(xs).len() as u64)
}

extern "C" fn list_map(_a: u64, _b: u64, f: u64, xs: u64) -> u64 {
    let elems = list_elems(xs);
    let out: Vec<u64> = elems
        .iter()
        .map(|&e| {
            rt_inc(e, 1);
            apply1(f, e)
        })
        .collect();
    rt_dec(xs);
    rt_dec(f);
    unsafe { build_list(&out, box_nat(0)) }
}

extern "C" fn list_foldl(_a: u64, _b: u64, f: u64, init: u64, xs: u64) -> u64 {
    let elems = list_elems(xs);
    let mut acc = init;
    for &e in &elems {
        rt_inc(e, 1);
        acc = apply2(f, acc, e);
    }
    rt_dec(xs);
    rt_dec(f);
    acc
}

extern "C" fn list_filter(_a: u64, f: u64, xs: u64) -> u64 {
    let mut keep = Vec::new();
    for e in list_elems(xs) {
        rt_inc(e, 1);
        let r = apply1(f, e);
        if unbox(r) != 0 {
            rt_inc(e, 1);
            keep.push(e);
        }
        rt_dec(r);
    }
    rt_dec(xs);
    rt_dec(f);
    unsafe { build_list(&keep, box_nat(0)) }
}

extern "C" fn list_zip(_a: u64, _b: u64, xs: u64, ys: u64) -> u64 {
    let (ex, ey) = (list_elems(xs), list_elems(ys));
    let mut out = Vec::new();
    for (&a, &b) in ex.iter().zip(ey.iter()) {
        rt_inc(a, 1);
        rt_inc(b, 1);
        let p = unsafe { alloc_ctor(0, 2, 0) };
        unsafe {
            wr(p, 8, a);
            wr(p, 16, b);
        }
        out.push(p);
    }
    rt_dec(xs);
    rt_dec(ys);
    unsafe { build_list(&out, box_nat(0)) }
}

extern "C" fn list_range(n: u64) -> u64 {
    let k = nat_sat(n);
    let elems: Vec<u64> = (0..k).map(box_nat).collect();
    unsafe { build_list(&elems, box_nat(0)) }
}

extern "C" fn str_split_on(s: u64, sep: u64) -> u64 {
    let (text, pat) = unsafe { (string_of(s), string_of(sep)) };
    let parts: Vec<String> = if pat.is_empty() {
        vec![text.to_string()]
    } else {
        text.split(pat).map(|x| x.to_string()).collect()
    };
    rt_dec(s);
    let objs: Vec<u64> = parts.iter().map(|p| unsafe { alloc_string(p) }).collect();
    unsafe { build_list(&objs, box_nat(0)) }
}

extern "C" fn str_map(f: u64, s: u64) -> u64 {
    let text = unsafe { string_of(s).to_string() };
    let mut out = String::new();
    for c in text.chars() {
        let r = apply1(f, box_nat(c as u64));
        out.push(char::from_u32(unbox(r) as u32).unwrap_or('?'));
    }
    rt_dec(f);
    rt_dec(s);
    unsafe { alloc_string(&out) }
}

extern "C" fn str_intercalate(sep: u64, xs: u64) -> u64 {
    let out = {
        let parts: Vec<&str> = list_elems(xs).into_iter().map(|e| unsafe { string_of(e) }).collect();
        parts.join(unsafe { string_of(sep) })
    };
    rt_dec(xs);
    unsafe { alloc_string(&out) }
}

extern "C" fn str_join(xs: u64) -> u64 {
    let s: String = list_elems(xs).into_iter().map(|e| unsafe { string_of(e) }).collect();
    rt_dec(xs);
    unsafe { alloc_string(&s) }
}

/// `Char.isWhitespace`：空白、Tab、CR、LF（Lean 的定義，不是 Unicode 的空白）。
fn lean_is_ws(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\r' | '\n')
}

extern "C" fn str_trim(s: u64) -> u64 {
    let t = unsafe { string_of(s) }.trim_matches(lean_is_ws).to_string();
    unsafe { alloc_string(&t) }
}

/// `Nat.toDigits base n`：字元列表（digitChar：0-9、a-f，之後為 '*'）。
extern "C" fn nat_to_digits(base: u64, n: u64) -> u64 {
    let b = nat_sat(base).max(2);
    let mut v = nat_big(n);
    let bb = num_bigint::BigUint::from(b);
    let mut digits: Vec<u64> = Vec::new();
    loop {
        let d = (&v % &bb).to_u64_digits().first().copied().unwrap_or(0);
        let c = match d {
            0..=9 => (b'0' + d as u8) as char,
            10..=15 => (b'a' + (d as u8 - 10)) as char,
            _ => '*',
        };
        digits.push(box_nat(c as u64));
        v /= &bb;
        if v.bits() == 0 {
            break;
        }
    }
    digits.reverse();
    rt_dec(n);
    unsafe { build_list(&digits, box_nat(0)) }
}

/// `List.toString inst xs`：`[` ++ 以 ", " 連接每個元素的字串 ++ `]`。
extern "C" fn list_to_string(_a: u64, inst: u64, xs: u64) -> u64 {
    let mut parts = Vec::new();
    for e in list_elems(xs) {
        rt_inc(e, 1);
        let r = apply1(inst, e);
        parts.push(unsafe { string_of(r).to_string() });
    }
    rt_dec(xs);
    rt_dec(inst);
    unsafe { alloc_string(&format!("[{}]", parts.join(", "))) }
}



/// `List.appendTR._redArg xs ys`（兩個參數都是 owned）。
extern "C" fn list_append_tr(xs: u64, ys: u64) -> u64 {
    let mut elems = list_elems(xs);
    let rest = list_elems(ys);
    inc_all(&elems);
    inc_all(&rest);
    rt_dec(xs);
    rt_dec(ys);
    elems.extend(rest);
    unsafe { build_list(&elems, box_nat(0)) }
}

/// `String.extract s b e`：位元組位置 [b, e) 的子字串；b ≥ e 時為空字串。
extern "C" fn str_extract(s: u64, b: u64, e: u64) -> u64 {
    let (st, bi, ei) = (unsafe { string_of(s) }, nat_sat(b) as usize, nat_sat(e) as usize);
    let out = if bi >= ei { "" } else { st.get(bi..ei.min(st.len())).unwrap_or("") };
    unsafe { alloc_string(out) }
}

/// `String.splitOnAux s sep b i j r`：Lean 4.22 的定義（位置以位元組計）：
///   若 i 到達結尾：r 加入 extract b i，反轉後回傳；
///   若 s[i] == sep[j]：前進 i、j；sep 到達結尾時切出 extract b (i-j)，從新的 b = i 重新開始；
///   否則：i 移到 (i-j) 之後的字元，j 歸零。
extern "C" fn str_split_on_aux(s: u64, sep: u64, b: u64, i: u64, j: u64, r: u64) -> u64 {
    let (text, pat) = unsafe { (string_of(s), string_of(sep)) };
    let mut bb = nat_sat(b) as usize;
    let mut ii = nat_sat(i) as usize;
    let mut jj = nat_sat(j) as usize;
    // 以 Vec 模擬列表：最後一個元素是列表的頭（最新加入的）。
    // list_elems 是頭在前，所以要反轉成 Vec 的約定。
    let mut acc: Vec<u64> = list_elems(r);
    acc.reverse();
    inc_all(&acc);
    rt_dec(r);
    let next = |st: &str, pos: usize| -> usize {
        match st.get(pos..).and_then(|t| t.chars().next()) {
            Some(c) => pos + c.len_utf8(),
            None => pos + 1,
        }
    };
    let char_at = |st: &str, pos: usize| st.get(pos..).and_then(|t| t.chars().next());
    loop {
        if ii >= text.len() {
            let piece = text.get(bb..ii).unwrap_or("");
            acc.push(unsafe { alloc_string(piece) });
            break;
        }
        if char_at(text, ii) == char_at(pat, jj) {
            ii = next(text, ii);
            jj = next(pat, jj);
            if jj >= pat.len() {
                let piece = text.get(bb..ii - jj).unwrap_or("");
                acc.push(unsafe { alloc_string(piece) });
                bb = ii;
                jj = 0;
            }
        } else {
            ii = next(text, ii - jj);
            jj = 0;
        }
    }
    // Lean 的最後一步是 r.reverse：Vec（頭在最後）的順序就是答案的順序。
    // s 與 sep 是借用參數（@&），不可釋放；r 已在上面釋放。
    unsafe { build_list(&acc, box_nat(0)) }
}


/// `List.zipWith._at_.List.zip.spec_0._redArg xs ys`：`List.zip` 內聯後的特化，語意即 zip（兩者 owned）。
extern "C" fn list_zip_redarg(xs: u64, ys: u64) -> u64 {
    list_zip(0, 0, xs, ys)
}

/// `Char.toUpper`：只轉換 a-z（Lean 的定義）。
extern "C" fn char_to_upper(c: u32) -> u32 {
    if (b'a' as u32..=b'z' as u32).contains(&c) {
        c - 32
    } else {
        c
    }
}

/// `Char.toUpper._boxed`：閉包用的版本，參數與回傳值都是裝箱的 Char。
extern "C" fn char_to_upper_boxed(c: u64) -> u64 {
    box_nat(char_to_upper(unbox(c) as u32) as u64)
}


/// `Substring.takeWhileAux` 的特化（`String.trim` 內聯後的左側掃描）：從位置 i 往右跳過空白，
/// 到達 stop 或遇到非空白時回傳位置。參數：s@&, stop@&, i（owned）。
extern "C" fn sub_take_while_ws(s: u64, stop: u64, i: u64) -> u64 {
    let (text, end) = (unsafe { string_of(s) }, nat_sat(stop) as usize);
    let mut pos = nat_sat(i) as usize;
    while pos < end {
        match text.get(pos..).and_then(|t| t.chars().next()) {
            Some(c) if lean_is_ws(c) => pos += c.len_utf8(),
            _ => break,
        }
    }
    box_nat(pos as u64)
}

/// `Substring.takeRightWhileAux` 的特化：從位置 i 往左跳過空白，到達 begin 時停止。
extern "C" fn sub_take_right_while_ws(s: u64, begin: u64, i: u64) -> u64 {
    let (text, b) = (unsafe { string_of(s) }, nat_sat(begin) as usize);
    let mut pos = nat_sat(i) as usize;
    while pos > b {
        let prev = text.get(..pos).and_then(|t| t.chars().next_back());
        match prev {
            Some(c) if lean_is_ws(c) => pos -= c.len_utf8(),
            _ => break,
        }
    }
    box_nat(pos as u64)
}


/// `IO.Error.toString e`（e 為 owned）：userError 回傳訊息；其他錯誤顯示建構子與欄位。
extern "C" fn io_error_to_string(e: u64) -> u64 {
    let text = unsafe {
        if tag_of(e) == 18 && other_of(e) == 1 {
            string_of(rd(e, 8)).to_string()
        } else {
            let fields: Vec<String> = (0..other_of(e) as u64)
                .map(|i| {
                    let f = rd(e, 8 + 8 * i);
                    if is_scalar(f) {
                        unbox(f).to_string()
                    } else if tag_of(f) == TAG_STRING {
                        string_of(f).to_string()
                    } else {
                        "_".to_string()
                    }
                })
                .collect();
            format!("<IO 錯誤 tag={}>({})", tag_of(e), fields.join(", "))
        }
    };
    rt_dec(e);
    unsafe { alloc_string(&text) }
}

// ───────────────────── 查表 ─────────────────────

/// 依 Lean 宣告名稱查找實作；找不到回傳 None。
pub fn lookup(name: &str) -> Option<usize> {
    if let Some(p) = uint_lookup(name) {
        return Some(p);
    }
    if let Some(p) = crate::task::lookup(name) {
        return Some(p);
    }
    if let Some(p) = crate::prim::lookup(name) {
        return Some(p);
    }
    Some(match name {
        "Nat.add" => nat_add as *const () as usize,
        "Nat.sub" => nat_sub as *const () as usize,
        "Nat.mul" => nat_mul as *const () as usize,
        "Nat.div" => nat_div as *const () as usize,
        "Nat.mod" => nat_mod as *const () as usize,
        "Nat.pow" => nat_pow as *const () as usize,
        "Nat.land" => nat_land as *const () as usize,
        "Nat.lor" => nat_lor as *const () as usize,
        "Nat.xor" => nat_xor as *const () as usize,
        "Nat.shiftLeft" => nat_shl as *const () as usize,
        "Nat.shiftRight" => nat_shr as *const () as usize,
        "Nat.decEq" => nat_dec_eq as *const () as usize,
        "Nat.decLt" => nat_dec_lt as *const () as usize,
        "Nat.decLe" => nat_dec_le as *const () as usize,
        "Nat.reprFast" => nat_repr as *const () as usize,
        "Float.add" => f_add as *const () as usize,
        "Float.sub" => f_sub as *const () as usize,
        "Float.mul" => f_mul as *const () as usize,
        "Float.div" => f_div as *const () as usize,
        "Float.neg" => f_neg as *const () as usize,
        "Float.sqrt" => f_sqrt as *const () as usize,
        "Float.floor" => f_floor as *const () as usize,
        "Float.ceil" => f_ceil as *const () as usize,
        "Float.decLt" => f_lt as *const () as usize,
        "Float.decLe" => f_le as *const () as usize,
        "Float.beq" => f_beq as *const () as usize,
        "Float.ofNat" => f_of_nat as *const () as usize,
        "Float.toString" => f_to_string as *const () as usize,
        "Float.toUInt64" => f_to_u64 as *const () as usize,
        "Float.ofScientific" => f_of_scientific as *const () as usize,
        "Float32.add" => f32_add as *const () as usize,
        "Float32.sub" => f32_sub as *const () as usize,
        "Float32.mul" => f32_mul as *const () as usize,
        "Float32.div" => f32_div as *const () as usize,
        "Float32.neg" => f32_neg as *const () as usize,
        "Float32.sqrt" => f32_sqrt as *const () as usize,
        "Float32.abs" => f32_abs as *const () as usize,
        "Float32.floor" => f32_floor as *const () as usize,
        "Float32.ceil" => f32_ceil as *const () as usize,
        "Float32.round" => f32_round as *const () as usize,
        "Float32.lt" => f32_lt as *const () as usize,
        "Float32.le" => f32_le as *const () as usize,
        "Float32.beq" => f32_beq as *const () as usize,
        "Float32.decLt" => f32_lt as *const () as usize,
        "Float32.decLe" => f32_le as *const () as usize,
        "Float32.isNaN" => f32_is_nan as *const () as usize,
        "Float32.isInf" => f32_is_inf as *const () as usize,
        "Float32.isFinite" => f32_is_finite as *const () as usize,
        "Float32.ofNat" => f32_of_nat as *const () as usize,
        "Float32.ofNat._boxed" => f32_of_nat_boxed as *const () as usize,
        "Float32.ofScientific" => f32_of_scientific as *const () as usize,
        "Float32.ofScientific._boxed" => f32_of_scientific_boxed as *const () as usize,
        "Float32.toString" => f32_to_string as *const () as usize,
        "Float32.toFloat" => f32_to_f64 as *const () as usize,
        "Float.toFloat32" => f64_to_f32 as *const () as usize,
        "Float32.scaleB" => f32_scale_b as *const () as usize,
        "Float32.maximum" => f32_maximum as *const () as usize,
        "Float32.minimum" => f32_minimum as *const () as usize,
        "Float32.maximumNumber" => f32_maximum_number as *const () as usize,
        "Float32.minimumNumber" => f32_minimum_number as *const () as usize,
        "Float32.toUInt8" => f32_to_u8 as *const () as usize,
        "Float32.toUInt16" => f32_to_u16 as *const () as usize,
        "Float32.toUInt32" => f32_to_u32 as *const () as usize,
        "Float32.toUInt64" => f32_to_u64 as *const () as usize,
        "Float32.toUSize" => f32_to_u64 as *const () as usize,
        "Float32.toInt8" => f32_to_i8 as *const () as usize,
        "Float32.toInt16" => f32_to_i16 as *const () as usize,
        "Float32.toInt32" => f32_to_i32 as *const () as usize,
        "Float32.toInt64" => f32_to_i64 as *const () as usize,
        "Float32.toISize" => f32_to_i64 as *const () as usize,
        "Float32.toBits" => f32_to_bits as *const () as usize,
        "Float32.ofBits" => f32_of_bits as *const () as usize,
        "Float32.toModel" => f32_to_model as *const () as usize,
        "Float32.ofModel" => f32_of_model as *const () as usize,
        "Float32.fma" => f32_fma as *const () as usize,
        "Float32.nan" => f32_nan as *const () as usize,
        "Float32.inf" => f32_inf as *const () as usize,
        "Float32.pow" => f32_pow as *const () as usize,
        "Float32.atan2" => f32_atan2 as *const () as usize,
        "Float32.sin" => f32_sin as *const () as usize,
        "Float32.cos" => f32_cos as *const () as usize,
        "Float32.tan" => f32_tan as *const () as usize,
        "Float32.asin" => f32_asin as *const () as usize,
        "Float32.acos" => f32_acos as *const () as usize,
        "Float32.atan" => f32_atan as *const () as usize,
        "Float32.sinh" => f32_sinh as *const () as usize,
        "Float32.cosh" => f32_cosh as *const () as usize,
        "Float32.tanh" => f32_tanh as *const () as usize,
        "Float32.asinh" => f32_asinh as *const () as usize,
        "Float32.acosh" => f32_acosh as *const () as usize,
        "Float32.atanh" => f32_atanh as *const () as usize,
        "Float32.exp" => f32_exp as *const () as usize,
        "Float32.log" => f32_log as *const () as usize,
        "Float32.exp2" => f32_exp2 as *const () as usize,
        "Float32.log2" => f32_log2 as *const () as usize,
        "Float32.log10" => f32_log10 as *const () as usize,
        "Float32.cbrt" => f32_cbrt as *const () as usize,
        "String.Slice.pos!" => slice_pos_bang as *const () as usize,
        "String.Slice.slice!" => slice_slice_bang as *const () as usize,
        "String.Slice.posGE._redArg" => slice_pos_ge as *const () as usize,
        "String.Slice.Pattern.ForwardSliceSearcher.buildTable" => slice_build_table as *const () as usize,
        "Nat.ble" => nat_ble as *const () as usize,
        "String.Pos.next" => str_pos_next as *const () as usize,
        "String.getUTF8Byte" => str_get_utf8_byte as *const () as usize,
        "Array.getInternalBorrowed" => arr_get_internal_borrowed as *const () as usize,
        "ST.Prim.mkRef" => st_prim_mk_ref as *const () as usize,
        "ST.Prim.Ref.get" => st_ref_get as *const () as usize,
        "ST.Prim.Ref.take" => st_ref_take as *const () as usize,
        "ST.Prim.Ref.put" => st_ref_put as *const () as usize,
        "ST.Prim.Ref.swap" => st_ref_swap as *const () as usize,
        "ST.Prim.Ref.ptrEq" => st_ref_ptr_eq as *const () as usize,
        "String.Slice.trimAscii" => slice_trim_ascii as *const () as usize,
        "String.Slice.toString" => slice_to_string as *const () as usize,
        "String.append" => str_append as *const () as usize,
        "String.length" => str_length as *const () as usize,
        "String.push" => str_push as *const () as usize,
        "String.mk" => str_mk as *const () as usize,
        "String.data" => str_data as *const () as usize,
        "String.utf8ByteSize" => str_utf8_byte_size as *const () as usize,
        "String.get" => str_get as *const () as usize,
        "String.next" => str_next as *const () as usize,
        "String.atEnd" => str_at_end as *const () as usize,
        "String.set" => str_set as *const () as usize,
        "String.decEq" => str_dec_eq as *const () as usize,
        "String.hash" => str_hash as *const () as usize,
        "Char.ofNat" => char_of_nat_bridge as *const () as usize,
        "Array.mkEmpty" => arr_mk_empty as *const () as usize,
        "Array.size" => arr_size as *const () as usize,
        "Array.usize" => arr_usize as *const () as usize,
        "Array.push" => arr_push as *const () as usize,
        "Array.uget" => arr_uget as *const () as usize,
        "Array.getInternal" => arr_get_internal as *const () as usize,
        "Array.get!Internal" => arr_get_bang as *const () as usize,
        "Array.uset" => arr_uset as *const () as usize,
        "Array.set" => arr_set as *const () as usize,
        "Array.set!" => arr_set_bang as *const () as usize,
        "Array.mkArray" | "Array.replicate" => arr_mk_array as *const () as usize,
        "Array.mk" => arr_mk as *const () as usize,
        "Array.toList" => arr_to_list as *const () as usize,
        "Array.reverse._redArg" => arr_reverse as *const () as usize,
        "List.reverse._redArg" => list_reverse as *const () as usize,
        "List.reverseAux._redArg" => list_reverse_aux as *const () as usize,
        "List.lengthTR._redArg" => list_length as *const () as usize,
        "List.lengthTRAux._redArg" => list_length_aux as *const () as usize,
        "List.toArrayImpl" => list_to_array as *const () as usize,
        "List.toArrayAux" => list_to_array_aux as *const () as usize,
        "IO.getStdout" => io_get_stdout as *const () as usize,
        "IO.getStderr" => io_get_stderr as *const () as usize,
        "IO.getStdin" => io_get_stdin as *const () as usize,
        "IO.FS.Stream.putStrLn" => io_put_str_ln as *const () as usize,
        "Array.empty" | "Array.mkArray0" => arr_empty_t as *const () as usize,
        "Array.empty._closed_0" => arr_empty_closed as *const () as usize,
        "Array.emptyWithCapacity" => arr_empty_with_cap as *const () as usize,
        "Array.mkArray1._redArg" => arr_mk_array1 as *const () as usize,
        "Array.mkArray2._redArg" => arr_mk_array2 as *const () as usize,
        "Array.append._redArg" | "Array.appendCore._redArg" => arr_append as *const () as usize,
        "Lean.Name.mkStr1" => name_mk_str1 as *const () as usize,
        "Lean.Name.mkStr2" => name_mk_str2 as *const () as usize,
        "Lean.Name.mkStr3" => name_mk_str3 as *const () as usize,
        "Lean.Name.mkStr4" => name_mk_str4 as *const () as usize,
        "Lean.Name.mkStr5" => name_mk_str5 as *const () as usize,
        "String.toSubstring'" => str_to_substring as *const () as usize,
        "IO.Error.toString" => io_error_to_string as *const () as usize,
        "List.append" => list_append as *const () as usize,
        "List.length" => list_length_fn as *const () as usize,
        "List.map" => list_map as *const () as usize,
        "List.foldl" => list_foldl as *const () as usize,
        "List.filter" => list_filter as *const () as usize,
        "List.zip" => list_zip as *const () as usize,
        "List.range" => list_range as *const () as usize,
        "List.toString" => list_to_string as *const () as usize,
        "String.splitOn" => str_split_on as *const () as usize,
        "String.map" => str_map as *const () as usize,
        "String.toList" | "String.toListImpl" => str_data as *const () as usize,
        "String.ofList" => str_mk as *const () as usize,
        "String.decodeChar" => str_decode_char as *const () as usize,
        "String.Pos.set" => str_pos_set as *const () as usize,
        "String.intercalate" => str_intercalate as *const () as usize,
        "String.join" => str_join as *const () as usize,
        "String.trim" => str_trim as *const () as usize,
        "Nat.toDigits" => nat_to_digits as *const () as usize,
        "List.appendTR._redArg" => list_append_tr as *const () as usize,
        "String.extract" => str_extract as *const () as usize,
        "String.splitOnAux" => str_split_on_aux as *const () as usize,
        "List.zipWith._at_.List.zip.spec_0._redArg" => list_zip_redarg as *const () as usize,
        "Char.toUpper" => char_to_upper as *const () as usize,
        "Char.toUpper._boxed" => char_to_upper_boxed as *const () as usize,
        "Substring.takeWhileAux._at_.Lean.Syntax.decodeStringGap.spec_0" => sub_take_while_ws as *const () as usize,
        "Substring.takeRightWhileAux._at_.Lean.Syntax.isToken.spec_0" => sub_take_right_while_ws as *const () as usize,
        _ => return None,
    })
}
