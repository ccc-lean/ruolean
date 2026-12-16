//! Lean 4.36 執行期原語：`.ir` 檔帶來完整本體後，Init/Std/Lean 的函式會直接用到的
//! 底層 `@[extern]`（Int、String 位元組位置、ByteArray、Array.pop、panic 等）。
//!
//! 所有權依 IR 宣告：`@&` 借用（不釋放），其餘擁有（用完釋放）。

use crate::ext::{nat_big, nat_obj};
use crate::rt::*;
use num_bigint::{BigInt, Sign};
use num_traits::{Signed, ToPrimitive};

// ───────────────────── Int ─────────────────────
//
// 表示法：可放進 i32 的值是裝箱純量（符號延伸後裝箱，讀取時取低 32 位元）；
// 其餘是 mpz 物件（同 Nat 的大數佈局），負數在標頭的 `other` 位元組設 1。

/// 讀取 Int 物件的值（借用）。
pub fn int_of(o: u64) -> BigInt {
    if is_scalar(o) {
        return BigInt::from((unbox(o) as u32) as i32);
    }
    if crate::leanmode::enabled() {
        let (neg, limbs) = crate::leanmode::int_parts(o);
        return BigInt::from_biguint(if neg { Sign::Minus } else { Sign::Plus }, num_bigint::BigUint::from_slice(&limbs));
    }
    unsafe {
        let neg = ((o + 6) as *const u8).read() == 1;
        let mag = nat_big(o);
        BigInt::from_biguint(if neg { Sign::Minus } else { Sign::Plus }, mag)
    }
}

/// 建立 Int 物件（所有權歸呼叫端）。
pub fn int_obj(v: BigInt) -> u64 {
    if let Some(i) = v.to_i32() {
        return box_nat(i as i64 as u64);
    }
    if crate::leanmode::enabled() {
        return crate::leanmode::int_from(v.is_negative(), &v.magnitude().to_string(), v.to_i64());
    }
    // 超出 i32：一律用 mpz 物件（即使大小可放進 Nat 的裝箱純量）
    let limbs = v.magnitude().to_u64_digits();
    unsafe {
        let o = alloc_ctor_raw(TAG_MPZ, 16 + 8 * limbs.len());
        wr(o, 8, limbs.len() as u64);
        for (i, l) in limbs.iter().enumerate() {
            wr(o, 16 + 8 * i as u64, *l);
        }
        ((o + 6) as *mut u8).write(v.is_negative() as u8);
        o
    }
}

// 兩邊都是裝箱純量（i32）時直接以 i64 計算，同 lean.h 的快速路徑；i32 的加減乘不會超出 i64。
// v1.40 之前一律經過 BigInt（每次配置），IRNN 的 im2col 索引（每個元素幾次 Int 運算）因此慢 10 倍。

/// 裝箱純量的 Int 值。
#[inline]
fn small_int(o: u64) -> Option<i64> {
    is_scalar(o).then(|| (unbox(o) as u32) as i32 as i64)
}

/// i64 結果轉成 Int 物件：在 i32 範圍內裝箱，否則建立大數。
#[inline]
fn int_of_i64(v: i64) -> u64 {
    if v >= i32::MIN as i64 && v <= i32::MAX as i64 {
        box_nat(v as u64)
    } else {
        int_obj(BigInt::from(v))
    }
}

extern "C" fn int_of_nat(n: u64) -> u64 {
    if is_scalar(n) {
        // 裝箱的 Nat 小於 2^63，轉成 i64 不會溢位
        return int_of_i64(unbox(n) as i64);
    }
    let v = nat_big(n);
    rt_dec(n);
    int_obj(BigInt::from(v))
}
extern "C" fn int_neg(a: u64) -> u64 {
    match small_int(a) {
        Some(x) => int_of_i64(-x),
        None => int_obj(-int_of(a)),
    }
}
extern "C" fn int_add(a: u64, b: u64) -> u64 {
    match (small_int(a), small_int(b)) {
        (Some(x), Some(y)) => int_of_i64(x + y),
        _ => int_obj(int_of(a) + int_of(b)),
    }
}
extern "C" fn int_sub(a: u64, b: u64) -> u64 {
    match (small_int(a), small_int(b)) {
        (Some(x), Some(y)) => int_of_i64(x - y),
        _ => int_obj(int_of(a) - int_of(b)),
    }
}
extern "C" fn int_mul(a: u64, b: u64) -> u64 {
    match (small_int(a), small_int(b)) {
        (Some(x), Some(y)) => int_of_i64(x * y),
        _ => int_obj(int_of(a) * int_of(b)),
    }
}
extern "C" fn int_nat_abs(a: u64) -> u64 {
    match small_int(a) {
        Some(x) => box_nat(x.unsigned_abs()),
        None => nat_obj(int_of(a).magnitude().clone()),
    }
}
extern "C" fn int_dec_eq(a: u64, b: u64) -> u8 {
    match (small_int(a), small_int(b)) {
        (Some(x), Some(y)) => (x == y) as u8,
        _ => (int_of(a) == int_of(b)) as u8,
    }
}
extern "C" fn int_dec_lt(a: u64, b: u64) -> u8 {
    match (small_int(a), small_int(b)) {
        (Some(x), Some(y)) => (x < y) as u8,
        _ => (int_of(a) < int_of(b)) as u8,
    }
}
extern "C" fn int_dec_le(a: u64, b: u64) -> u8 {
    match (small_int(a), small_int(b)) {
        (Some(x), Some(y)) => (x <= y) as u8,
        _ => (int_of(a) <= int_of(b)) as u8,
    }
}

// ───────────────────── String ─────────────────────

unsafe fn bytes_of<'a>(s: u64) -> &'a [u8] {
    string_of(s).as_bytes()
}

fn sat(o: u64) -> usize {
    if is_scalar(o) {
        unbox(o) as usize
    } else {
        usize::MAX
    }
}

/// `String.Pos.Raw.prev`：前一個字元的起點（0 的前一個是 0）。
extern "C" fn str_prev(s: u64, pos: u64) -> u64 {
    let b = unsafe { bytes_of(s) };
    let mut i = sat(pos);
    if i == 0 {
        return box_nat(0);
    }
    if i > b.len() {
        return box_nat(i as u64 - 1);
    }
    i -= 1;
    while i > 0 && (b[i] & 0xC0) == 0x80 {
        i -= 1;
    }
    box_nat(i as u64)
}

/// `String.compare`：Ordering（lt=0, eq=1, gt=2）；UTF-8 位元組序即字元序。
extern "C" fn str_compare(a: u64, b: u64) -> u8 {
    match unsafe { bytes_of(a).cmp(bytes_of(b)) } {
        std::cmp::Ordering::Less => 0,
        std::cmp::Ordering::Equal => 1,
        std::cmp::Ordering::Greater => 2,
    }
}

/// `memcmpStr lhs rhs lstart rstart len`：兩段位元組是否相同。
extern "C" fn memcmp_str(l: u64, r: u64, ls: u64, rs: u64, len: u64, _a: u64, _b: u64) -> u8 {
    let (l, r) = unsafe { (bytes_of(l), bytes_of(r)) };
    let (ls, rs, n) = (sat(ls), sat(rs), sat(len));
    match (l.get(ls..ls.saturating_add(n)), r.get(rs..rs.saturating_add(n))) {
        (Some(x), Some(y)) => (x == y) as u8,
        _ => 0,
    }
}

extern "C" fn str_is_empty(s: u64) -> u8 {
    let e = unsafe { bytes_of(s).is_empty() };
    rt_dec(s);
    e as u8
}

/// `String.Internal.pushn s c n`：在尾端加 n 個 c。
extern "C" fn str_pushn(s: u64, c: u32, n: u64) -> u64 {
    let mut t = unsafe { string_of(s).to_string() };
    let ch = char::from_u32(c).unwrap_or('A');
    let k = sat(n);
    rt_dec(n);
    rt_dec(s);
    for _ in 0..k {
        t.push(ch);
    }
    unsafe { alloc_string(&t) }
}

/// `String.Internal.posOf s c`：第一個 c 的位元組位置；找不到時為結尾。
extern "C" fn str_pos_of(s: u64, c: u32) -> u64 {
    let st = unsafe { string_of(s) };
    let p = char::from_u32(c).and_then(|ch| st.find(ch)).unwrap_or(st.len());
    rt_dec(s);
    box_nat(p as u64)
}

/// `String.Internal.offsetOfPos s pos`：位元組位置之前有幾個字元。
extern "C" fn str_offset_of_pos(s: u64, pos: u64) -> u64 {
    let st = unsafe { string_of(s) };
    let p = sat(pos);
    let n = st.char_indices().take_while(|(i, _)| *i < p).count();
    rt_dec(pos);
    rt_dec(s);
    box_nat(n as u64)
}

/// `String.Internal.foldl f init s`
extern "C" fn str_foldl(f: u64, init: u64, s: u64) -> u64 {
    let chars: Vec<char> = unsafe { string_of(s).chars().collect() };
    let mut acc = init;
    for c in chars {
        acc = crate::ext::apply2(f, acc, box_nat(c as u64));
    }
    rt_dec(f);
    rt_dec(s);
    acc
}

// ───────────────────── Array / ByteArray ─────────────────────

/// 純量陣列（ByteArray）：標頭 | size @8 | capacity @16 | 位元組 @24。
pub const TAG_SARRAY: u8 = 248;

pub unsafe fn alloc_byte_array(bytes: &[u8]) -> u64 {
    let o = alloc_ctor_raw(TAG_SARRAY, 24 + bytes.len());
    ((o + 6) as *mut u8).write(1); // m_other = 元素大小（lean_sarray_elem_size）
    wr(o, 8, bytes.len() as u64);
    wr(o, 16, bytes.len() as u64);
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), (o + 24) as *mut u8, bytes.len());
    o
}

/// `Array.ugetBorrowed`：借用回傳（IR 自己會對結果 inc）。
extern "C" fn arr_uget_borrowed(_t: u64, a: u64, i: u64, _p: u64) -> u64 {
    unsafe { rd(a, 24 + 8 * i) }
}

/// `Array.pop`：移除最後一個元素（獨占時原地修改）。
extern "C" fn arr_pop(_t: u64, a: u64) -> u64 {
    unsafe {
        let n = rd(a, 8);
        if n == 0 {
            return a;
        }
        if rc_of(a) == 1 {
            rt_dec(rd(a, 24 + 8 * (n - 1)));
            wr(a, 8, n - 1);
            return a;
        }
        let b = alloc_array((n - 1) as usize);
        for i in 0..n - 1 {
            let e = rd(a, 24 + 8 * i);
            rt_inc(e, 1);
            wr(b, 24 + 8 * i, e);
        }
        wr(b, 8, n - 1);
        rt_dec(a);
        b
    }
}

/// `ByteArray.mk (data : Array UInt8)`
extern "C" fn byte_array_mk(a: u64) -> u64 {
    unsafe {
        let n = rd(a, 8);
        let bytes: Vec<u8> = (0..n).map(|i| unbox(rd(a, 24 + 8 * i)) as u8).collect();
        rt_dec(a);
        alloc_byte_array(&bytes)
    }
}

/// `ByteArray.get (a : @& ByteArray) (i : @& Nat) (h)`
extern "C" fn byte_array_get(a: u64, i: u64, _h: u64) -> u8 {
    unsafe { ((a + 24 + sat(i) as u64) as *const u8).read() }
}

// ───────────────────── 其他 ─────────────────────

/// `panicCore [Inhabited α] (msg : String) : α`：印出訊息並回傳預設值。
extern "C" fn panic_core(_a: u64, dflt: u64, msg: u64) -> u64 {
    eprintln!("{}", unsafe { string_of(msg) });
    rt_dec(msg);
    rt_inc(dflt, 1);
    dflt
}

extern "C" fn platform_num_bits(_u: u64) -> u64 {
    box_nat(usize::BITS as u64)
}

/// `getObjTagNat`：建構子編號（純量值則為其值）。
extern "C" fn get_obj_tag_nat(_a: u64, o: u64) -> u64 {
    if is_scalar(o) {
        o
    } else {
        box_nat(unsafe { tag_of(o) } as u64)
    }
}

/// ext::lookup 的原語部分；String 的位元組位置函式與舊名稱共用實作。
pub(crate) fn lookup(name: &str) -> Option<usize> {
    let alias = match name {
        "String.Pos.Raw.get" => "String.get",
        "String.Pos.Raw.next" | "String.Internal.next" => "String.next",
        "String.Pos.Raw.extract" | "String.Internal.extract" => "String.extract",
        "String.Internal.append" => "String.append",
        "String.Internal.length" => "String.length",
        _ => "",
    };
    if !alias.is_empty() {
        return crate::ext::lookup(alias);
    }
    Some(match name {
        "Int.ofNat" => int_of_nat as *const () as usize,
        "Int.neg" => int_neg as *const () as usize,
        "Int.add" => int_add as *const () as usize,
        "Int.sub" => int_sub as *const () as usize,
        "Int.mul" => int_mul as *const () as usize,
        "Int.natAbs" => int_nat_abs as *const () as usize,
        "Int.decEq" => int_dec_eq as *const () as usize,
        "Int.decLt" => int_dec_lt as *const () as usize,
        "Int.decLe" => int_dec_le as *const () as usize,
        "String.Pos.Raw.prev" => str_prev as *const () as usize,
        "String.compare" => str_compare as *const () as usize,
        "String.Slice.Pattern.Internal.memcmpStr" => memcmp_str as *const () as usize,
        "String.Internal.isEmpty" => str_is_empty as *const () as usize,
        "String.Internal.pushn" => str_pushn as *const () as usize,
        "String.Internal.posOf" => str_pos_of as *const () as usize,
        "String.Internal.offsetOfPos" => str_offset_of_pos as *const () as usize,
        "String.Internal.foldl" => str_foldl as *const () as usize,
        "Array.ugetBorrowed" => arr_uget_borrowed as *const () as usize,
        "Array.pop" => arr_pop as *const () as usize,
        "ByteArray.mk" => byte_array_mk as *const () as usize,
        "ByteArray.get" => byte_array_get as *const () as usize,
        "panicCore" => panic_core as *const () as usize,
        "System.Platform.getNumBits" => platform_num_bits as *const () as usize,
        "getObjTagNat" => get_obj_tag_nat as *const () as usize,
        _ => return None,
    })
}
