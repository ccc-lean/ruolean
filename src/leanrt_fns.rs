//! Lean 執行期的匯出函式（`LEAN_EXPORT`，非 inline），以 C 符號名與 **C ABI** 實作：
//! 參數清單已去掉 `◾` 與 `void`（世界），與 Lean 的 C 介面相同（JIT 經轉接函式呼叫）。
//! [`lookup`] 依 C 符號名回傳位址；`leanrt::lookup` 會先查 lean.h 的 inline，再查這裡。
//!
//! 所有權：`b_` 參數借用，其餘擁有（依 lean.h 的宣告與 IR 的 `@&`）。

#![allow(clippy::missing_safety_doc)]

use crate::ext::{list_elems, nat_big, nat_obj};
use crate::prim::{alloc_byte_array, int_obj, int_of, TAG_SARRAY};
use crate::rt::*;
use num_bigint::BigInt;
use num_integer::Integer;
use num_traits::{ToPrimitive, Zero};

type Obj = u64;

fn sat(o: Obj) -> usize {
    if is_scalar(o) {
        unbox(o) as usize
    } else {
        usize::MAX
    }
}
unsafe fn sbytes<'a>(s: Obj) -> &'a [u8] {
    std::slice::from_raw_parts((s + 32) as *const u8, rd(s, 8) as usize - 1)
}
unsafe fn sstr<'a>(s: Obj) -> &'a str {
    std::str::from_utf8_unchecked(sbytes(s))
}
unsafe fn bytes_of_sarray<'a>(a: Obj) -> &'a [u8] {
    let esz = ((a + 6) as *const u8).read().max(1) as usize;
    std::slice::from_raw_parts((a + 24) as *const u8, rd(a, 8) as usize * esz)
}
fn mk_str(s: &str) -> Obj {
    unsafe { alloc_string(s) }
}
fn some(v: Obj) -> Obj {
    unsafe {
        let o = alloc_ctor(1, 1, 0);
        wr(o, 8, v);
        o
    }
}
fn pair(a: Obj, b: Obj) -> Obj {
    unsafe {
        let o = alloc_ctor(0, 2, 0);
        wr(o, 8, a);
        wr(o, 16, b);
        o
    }
}
/// 位元組位置 i 的字元（不在範圍內或不在字元起點時為 None）。
fn char_at(s: &str, i: usize) -> Option<char> {
    s.get(i..).and_then(|t| t.chars().next())
}
const DEFAULT_CHAR: u32 = 'A' as u32;

// ───────────── Float ─────────────

/// 4.36：所有 NaN 在 Float 的邏輯模型中相等，所以 toBits 回傳標準 NaN（與 Lean 相同）。
extern "C" fn float_to_bits(a: f64) -> u64 {
    if a.is_nan() {
        0x7FF8_0000_0000_0000
    } else {
        a.to_bits()
    }
}
extern "C" fn float_of_bits(a: u64) -> f64 {
    f64::from_bits(a)
}
extern "C" fn float_isnan(a: f64) -> u8 {
    a.is_nan() as u8
}
extern "C" fn float_isinf(a: f64) -> u8 {
    a.is_infinite() as u8
}
extern "C" fn float_isfinite(a: f64) -> u8 {
    a.is_finite() as u8
}
/// `scaleB`：指數夾在 i32 範圍（同 Lean：大整數視為 ±INT_MAX）。
extern "C" fn float_scaleb(a: f64, b: Obj) -> f64 {
    let k = int_of(b).clamp(BigInt::from(i32::MIN), BigInt::from(i32::MAX)).to_i32().unwrap_or(0);
    libm_scalbn(a, k)
}
fn libm_scalbn(a: f64, k: i32) -> f64 {
    extern "C" {
        fn scalbn(x: f64, n: i32) -> f64;
    }
    unsafe { scalbn(a, k) }
}
/// `frExp`：(尾數, 指數)；非有限值的指數為 0。
extern "C" fn float_frexp(a: f64) -> Obj {
    extern "C" {
        fn frexp(x: f64, e: *mut i32) -> f64;
    }
    let mut e = 0i32;
    let m = unsafe { frexp(a, &mut e) };
    let e = if a.is_finite() { e } else { 0 };
    pair(rt_box_f64(m), int_obj(BigInt::from(e)))
}
extern "C" fn float32_frexp(a: f32) -> Obj {
    extern "C" {
        fn frexpf(x: f32, e: *mut i32) -> f32;
    }
    let mut e = 0i32;
    let m = unsafe { frexpf(a, &mut e) };
    let e = if a.is_finite() { e } else { 0 };
    pair(rt_box_f32(m), int_obj(BigInt::from(e)))
}

// ───────────── ByteArray / FloatArray ─────────────

/// 確保純量陣列可原地寫入且容量 ≥ need（擁有 a）。
unsafe fn sarray_reserve(a: Obj, need: usize) -> Obj {
    let cap = rd(a, 16) as usize;
    if rc_of(a) == 1 && cap >= need {
        return a;
    }
    // 共用時只是複製：容量夠就沿用原容量，不夠才加倍。過去共用時每次都加倍，
    // 對共用的陣列反覆 push 會讓容量呈指數成長（幾十次就要數十 GB）
    crate::leanrt::lean_copy_sarray_nonlinear(a, if cap >= need { cap } else { need.max(2 * cap) })
}
unsafe extern "C" fn byte_array_push(a: Obj, b: u8) -> Obj {
    let n = rd(a, 8) as usize;
    let a = sarray_reserve(a, n + 1);
    ((a + 24 + n as u64) as *mut u8).write(b);
    wr(a, 8, n as u64 + 1);
    a
}
/// `copySlice src srcOff dest destOff len exact`（同 Lean 的 C 實作：越界的偏移與長度被夾住）。
unsafe extern "C" fn byte_array_copy_slice(src: Obj, so: Obj, dest: Obj, dof: Obj, len: Obj, exact: u8) -> Obj {
    let ssz = rd(src, 8) as usize;
    let dsz = rd(dest, 8) as usize;
    let s_off = sat(so);
    if s_off > ssz {
        return dest;
    }
    let len = sat(len).min(ssz - s_off);
    let d_off = sat(dof).min(dsz);
    let nsz = dsz.max(d_off + len);
    let cap = rd(dest, 16) as usize;
    let d = if rc_of(dest) == 1 && cap >= nsz {
        dest
    } else {
        crate::leanrt::lean_copy_sarray_nonlinear(dest, if cap >= nsz { cap } else if exact != 0 { nsz } else { nsz.max(2 * cap) })
    };
    std::ptr::copy((src + 24 + s_off as u64) as *const u8, (d + 24 + d_off as u64) as *mut u8, len);
    wr(d, 8, nsz as u64);
    d
}
unsafe extern "C" fn byte_array_data(a: Obj) -> Obj {
    let b = bytes_of_sarray(a).to_vec();
    rt_dec(a);
    let arr = alloc_array(b.len());
    for (i, x) in b.iter().enumerate() {
        wr(arr, 24 + 8 * i as u64, box_nat(*x as u64));
    }
    wr(arr, 8, b.len() as u64);
    arr
}
unsafe extern "C" fn byte_array_hash(a: Obj) -> u64 {
    crate::hash::murmur_hash64a(bytes_of_sarray(a), 11)
}
unsafe extern "C" fn byte_array_compare(a: Obj, b: Obj) -> u8 {
    ordering(bytes_of_sarray(a).cmp(bytes_of_sarray(b)))
}
fn ordering(o: std::cmp::Ordering) -> u8 {
    match o {
        std::cmp::Ordering::Less => 0,
        std::cmp::Ordering::Equal => 1,
        std::cmp::Ordering::Greater => 2,
    }
}
unsafe extern "C" fn string_validate_utf8(a: Obj) -> u8 {
    std::str::from_utf8(bytes_of_sarray(a)).is_ok() as u8
}
unsafe extern "C" fn string_from_utf8_unchecked(a: Obj) -> Obj {
    let s = String::from_utf8_lossy(bytes_of_sarray(a)).into_owned();
    rt_dec(a);
    mk_str(&s)
}
unsafe extern "C" fn string_to_utf8(s: Obj) -> Obj {
    let o = alloc_byte_array(sbytes(s));
    rt_dec(s);
    o
}
unsafe fn alloc_float_array(xs: &[f64]) -> Obj {
    let o = alloc_ctor_raw(TAG_SARRAY, 24 + 8 * xs.len());
    ((o + 6) as *mut u8).write(8);
    wr(o, 8, xs.len() as u64);
    wr(o, 16, xs.len() as u64);
    for (i, x) in xs.iter().enumerate() {
        wr(o, 24 + 8 * i as u64, x.to_bits());
    }
    o
}
unsafe extern "C" fn float_array_mk(a: Obj) -> Obj {
    let xs: Vec<f64> = (0..rd(a, 8)).map(|i| rt_unbox_f64(rd(a, 24 + 8 * i))).collect();
    rt_dec(a);
    alloc_float_array(&xs)
}
unsafe extern "C" fn float_array_data(a: Obj) -> Obj {
    let n = rd(a, 8);
    let arr = alloc_array(n as usize);
    for i in 0..n {
        wr(arr, 24 + 8 * i, rt_box_f64(f64::from_bits(rd(a, 24 + 8 * i))));
    }
    wr(arr, 8, n);
    rt_dec(a);
    arr
}
unsafe extern "C" fn float_array_push(a: Obj, f: f64) -> Obj {
    let n = rd(a, 8) as usize;
    let a = sarray_reserve(a, n + 1);
    wr(a, 24 + 8 * n as u64, f.to_bits());
    wr(a, 8, n as u64 + 1);
    a
}

// ───────────── Nat ─────────────

extern "C" fn nat_gcd(a: Obj, b: Obj) -> Obj {
    nat_obj(nat_big(a).gcd(&nat_big(b)))
}
/// `Nat.extendedGcd a b`（借用）：與 Lean 的參考實作（及原生版本）相同的擴展歐幾里得演算法，
/// 回傳 `ExtendedGcdResult`（gcd : Nat, coeffA coeffB : Int）。
extern "C" fn nat_extended_gcd(a: Obj, b: Obj) -> Obj {
    use num_bigint::BigInt;
    let (mut r, mut r2) = (BigInt::from(nat_big(a)), BigInt::from(nat_big(b)));
    let (mut s, mut t, mut s2, mut t2) = (BigInt::from(1), BigInt::from(0), BigInt::from(0), BigInt::from(1));
    while !r.is_zero() {
        let q = &r2 / &r;
        let nr = &r2 % &r;
        let ns = &s2 - &q * &s;
        let nt = &t2 - &q * &t;
        r2 = std::mem::replace(&mut r, nr);
        s2 = std::mem::replace(&mut s, ns);
        t2 = std::mem::replace(&mut t, nt);
    }
    unsafe {
        let o = alloc_ctor(0, 3, 0);
        wr(o, 8, nat_obj(r2.to_biguint().unwrap_or_default()));
        wr(o, 16, crate::prim::int_obj(s2));
        wr(o, 24, crate::prim::int_obj(t2));
        o
    }
}
/// `Nat.trailingZeros`（借用）：最低的 1 位元之下的 0 個數；0 的結果為 0。
extern "C" fn nat_trailing_zeros(a: Obj) -> Obj {
    box_nat(nat_big(a).trailing_zeros().unwrap_or(0))
}
/// `Int.trailingZeros`（借用）：`natAbs` 的 trailingZeros。
extern "C" fn int_trailing_zeros(a: Obj) -> Obj {
    box_nat(crate::prim::int_of(a).magnitude().trailing_zeros().unwrap_or(0))
}
/// `memcmpStrCompare lhs rhs lstart rstart len`（借用）→ Ordering（lt 0、eq 1、gt 2）。
fn memcmp_ord(l: Obj, r: Obj, ls: Obj, rs: Obj, len: Obj) -> std::cmp::Ordering {
    let n = |o: Obj| if is_scalar(o) { unbox(o) as usize } else { usize::MAX };
    let (l, r) = unsafe { (sbytes(l), sbytes(r)) };
    let (ls, rs, len) = (n(ls), n(rs), n(len));
    match (l.get(ls..ls.saturating_add(len)), r.get(rs..rs.saturating_add(len))) {
        (Some(x), Some(y)) => x.cmp(y),
        _ => std::cmp::Ordering::Equal, // 前提（邊界）不成立：不會發生
    }
}
extern "C" fn string_memcmp_compare(l: Obj, r: Obj, ls: Obj, rs: Obj, len: Obj) -> u8 {
    match memcmp_ord(l, r, ls, rs, len) {
        std::cmp::Ordering::Less => 0,
        std::cmp::Ordering::Equal => 1,
        std::cmp::Ordering::Greater => 2,
    }
}
extern "C" fn string_memcmp_lt(l: Obj, r: Obj, ls: Obj, rs: Obj, len: Obj) -> u8 {
    (memcmp_ord(l, r, ls, rs, len) == std::cmp::Ordering::Less) as u8
}
extern "C" fn nat_log2(a: Obj) -> Obj {
    let v = nat_big(a);
    box_nat(if v.is_zero() { 0 } else { v.bits() - 1 })
}
/// `Nat.powMod a b m` = a^b % m（m = 0 時為 a^b）。
extern "C" fn nat_powmod(a: Obj, b: Obj, m: Obj) -> Obj {
    let (x, y, z) = (nat_big(a), nat_big(b), nat_big(m));
    if z.is_zero() {
        return nat_obj(num_traits::pow::pow(x, y.to_usize().unwrap_or(usize::MAX)));
    }
    nat_obj(x.modpow(&y, &z))
}

// ───────────── String（Internal 與位置） ─────────────

unsafe extern "C" fn string_utf8_get(s: Obj, p: Obj) -> u32 {
    char_at(sstr(s), sat(p)).map(|c| c as u32).unwrap_or(DEFAULT_CHAR)
}
unsafe extern "C" fn string_utf8_get_bang(s: Obj, p: Obj) -> u32 {
    match char_at(sstr(s), sat(p)) {
        Some(c) => c as u32,
        None => {
            eprintln!("PANIC: String.get!: index out of bounds");
            DEFAULT_CHAR
        }
    }
}
unsafe extern "C" fn string_utf8_get_opt(s: Obj, p: Obj) -> Obj {
    match char_at(sstr(s), sat(p)) {
        Some(c) => some(box_nat(c as u64)),
        None => box_nat(0),
    }
}
unsafe extern "C" fn string_is_valid_pos(s: Obj, p: Obj) -> u8 {
    let st = sstr(s);
    let i = sat(p);
    (i <= st.len() && st.is_char_boundary(i)) as u8
}
/// `String.Pos.Raw.set s p c`（擁有 s）：取代位置 p 的字元；p 不是有效字元位置時不變。
unsafe extern "C" fn string_utf8_set(s: Obj, p: Obj, c: u32) -> Obj {
    let st = sstr(s);
    let i = sat(p);
    let Some(old) = char_at(st, i) else { return s };
    let mut t = String::with_capacity(st.len() + 4);
    t.push_str(&st[..i]);
    t.push(char::from_u32(c).unwrap_or('A'));
    t.push_str(&st[i + old.len_utf8()..]);
    rt_dec(s);
    mk_str(&t)
}
unsafe extern "C" fn string_utf8_prev(s: Obj, p: Obj) -> Obj {
    let b = sbytes(s);
    let mut i = sat(p);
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
extern "C" fn string_pos_min(a: Obj, b: Obj) -> Obj {
    let r = if sat(a) <= sat(b) { a } else { b };
    rt_dec(if r == a { b } else { a });
    r
}
extern "C" fn string_pos_sub(a: Obj, b: Obj) -> Obj {
    let r = sat(a).saturating_sub(sat(b));
    rt_dec(a);
    rt_dec(b);
    box_nat(r as u64)
}
/// 閉包回傳的 Bool（裝箱的 0/1）。
fn unbox_bool(v: Obj) -> bool {
    is_scalar(v) && unbox(v) != 0
}
unsafe extern "C" fn string_any(s: Obj, f: Obj) -> u8 {
    let r = sstr(s).chars().any(|c| unbox_bool(crate::ext::apply1(f, box_nat(c as u64))));
    rt_dec(f);
    rt_dec(s);
    r as u8
}
unsafe extern "C" fn string_capitalize(s: Obj) -> Obj {
    let st = sstr(s);
    let mut cs = st.chars();
    let t = match cs.next() {
        Some(c) => {
            let up = if c.is_ascii_lowercase() { c.to_ascii_uppercase() } else { c };
            format!("{up}{}", cs.as_str())
        }
        None => String::new(),
    };
    rt_dec(s);
    mk_str(&t)
}
unsafe extern "C" fn string_contains(s: Obj, c: u32) -> u8 {
    let r = char::from_u32(c).is_some_and(|ch| sstr(s).contains(ch));
    rt_dec(s);
    r as u8
}
unsafe extern "C" fn string_drop(s: Obj, n: Obj) -> Obj {
    let t: String = sstr(s).chars().skip(sat(n)).collect();
    rt_dec(s);
    rt_dec(n);
    mk_str(&t)
}
unsafe extern "C" fn string_dropright(s: Obj, n: Obj) -> Obj {
    let cs: Vec<char> = sstr(s).chars().collect();
    let keep = cs.len().saturating_sub(sat(n));
    let t: String = cs[..keep].iter().collect();
    rt_dec(s);
    rt_dec(n);
    mk_str(&t)
}
unsafe extern "C" fn string_front(s: Obj) -> u32 {
    let r = sstr(s).chars().next().map(|c| c as u32).unwrap_or(DEFAULT_CHAR);
    rt_dec(s);
    r
}
unsafe extern "C" fn string_intercalate(sep: Obj, xs: Obj) -> Obj {
    let parts: Vec<&str> = list_elems(xs).into_iter().map(|e| sstr(e)).collect();
    let t = parts.join(sstr(sep));
    rt_dec(xs);
    rt_dec(sep);
    mk_str(&t)
}
unsafe extern "C" fn string_isprefixof(p: Obj, s: Obj) -> u8 {
    let r = sbytes(s).starts_with(sbytes(p));
    rt_dec(p);
    rt_dec(s);
    r as u8
}
/// `nextWhile s p i`：從位置 i 往後，跳過滿足 p 的字元。
unsafe extern "C" fn string_nextwhile(s: Obj, f: Obj, i: Obj) -> Obj {
    let st = sstr(s);
    let mut k = sat(i);
    while let Some(c) = char_at(st, k) {
        if !unbox_bool(crate::ext::apply1(f, box_nat(c as u64))) {
            break;
        }
        k += c.len_utf8();
    }
    rt_dec(f);
    rt_dec(s);
    rt_dec(i);
    box_nat(k as u64)
}
fn lean_ws(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\r' | '\n')
}
unsafe extern "C" fn string_trim(s: Obj) -> Obj {
    let t = sstr(s).trim_matches(lean_ws).to_string();
    rt_dec(s);
    mk_str(&t)
}
/// String.Slice：建構子 [str, startInclusive, endExclusive]（位置是包著 Nat 的結構，執行期即 Nat）。
unsafe fn slice_bytes<'a>(sl: Obj) -> &'a [u8] {
    let b = sbytes(rd(sl, 8));
    let (s, e) = (sat(rd(sl, 16)).min(b.len()), sat(rd(sl, 24)).min(b.len()));
    &b[s..e.max(s)]
}
unsafe extern "C" fn slice_hash(sl: Obj) -> u64 {
    crate::hash::murmur_hash64a(slice_bytes(sl), 11)
}
unsafe extern "C" fn slice_dec_lt(a: Obj, b: Obj) -> u8 {
    (slice_bytes(a) < slice_bytes(b)) as u8
}

// ───────────── Substring.Raw：建構子 [str, startPos, stopPos] ─────────────

unsafe fn ss_parts<'a>(ss: Obj) -> (&'a str, usize, usize) {
    let st = sstr(rd(ss, 8));
    let b = sat(rd(ss, 16)).min(st.len());
    let e = sat(rd(ss, 24)).min(st.len()).max(b);
    (st, b, e)
}
unsafe fn ss_text<'a>(ss: Obj) -> &'a str {
    let (st, b, e) = ss_parts(ss);
    st.get(b..e).unwrap_or("")
}
unsafe fn mk_ss(ss: Obj, b: usize, e: usize) -> Obj {
    let s = rd(ss, 8);
    rt_inc(s, 1);
    let o = alloc_ctor(0, 3, 0);
    wr(o, 8, s);
    wr(o, 16, box_nat(b as u64));
    wr(o, 24, box_nat(e as u64));
    o
}
unsafe extern "C" fn substring_all(ss: Obj, f: Obj) -> u8 {
    let r = ss_text(ss).chars().all(|c| unbox_bool(crate::ext::apply1(f, box_nat(c as u64))));
    rt_dec(f);
    rt_dec(ss);
    r as u8
}
unsafe extern "C" fn substring_beq(a: Obj, b: Obj) -> u8 {
    let r = ss_text(a) == ss_text(b);
    rt_dec(a);
    rt_dec(b);
    r as u8
}
/// `drop n`：去掉前 n 個字元。
unsafe extern "C" fn substring_drop(ss: Obj, n: Obj) -> Obj {
    let (st, b, e) = ss_parts(ss);
    let mut p = b;
    for _ in 0..sat(n) {
        match char_at(st, p) {
            Some(c) if p < e => p += c.len_utf8(),
            _ => break,
        }
    }
    let o = mk_ss(ss, p.min(e), e);
    rt_dec(ss);
    rt_dec(n);
    o
}
/// `extract b e`：相對位置（位元組）的子範圍；b ≥ e 時為空。
unsafe extern "C" fn substring_extract(ss: Obj, rb: Obj, re: Obj) -> Obj {
    let (_, b, e) = ss_parts(ss);
    let (x, y) = (sat(rb), sat(re));
    let o = if x >= y { mk_ss(ss, b, b) } else { mk_ss(ss, (b + x).min(e), (b + y).min(e)) };
    rt_dec(ss);
    rt_dec(rb);
    rt_dec(re);
    o
}
unsafe extern "C" fn substring_front(ss: Obj) -> u32 {
    let r = substring_get_at(ss, 0);
    rt_dec(ss);
    r
}
unsafe fn substring_get_at(ss: Obj, rel: usize) -> u32 {
    let (st, b, e) = ss_parts(ss);
    let p = b + rel;
    if p >= e {
        return DEFAULT_CHAR;
    }
    char_at(st, p).map(|c| c as u32).unwrap_or(DEFAULT_CHAR)
}
unsafe extern "C" fn substring_get(ss: Obj, p: Obj) -> u32 {
    let r = substring_get_at(ss, sat(p));
    rt_dec(ss);
    rt_dec(p);
    r
}
unsafe extern "C" fn substring_isempty(ss: Obj) -> u8 {
    let (_, b, e) = ss_parts(ss);
    rt_dec(ss);
    (b >= e) as u8
}
/// `prev p`：相對位置 p 的前一個字元起點（相對）。
unsafe extern "C" fn substring_prev(ss: Obj, p: Obj) -> Obj {
    let (st, b, _) = ss_parts(ss);
    let rel = sat(p);
    let r = if rel == 0 {
        0
    } else {
        let mut i = (b + rel).min(st.len());
        let bs = st.as_bytes();
        if i > b {
            i -= 1;
            while i > b && (bs[i] & 0xC0) == 0x80 {
                i -= 1;
            }
        }
        i - b
    };
    rt_dec(ss);
    rt_dec(p);
    box_nat(r as u64)
}
unsafe extern "C" fn substring_takewhile(ss: Obj, f: Obj) -> Obj {
    let (st, b, e) = ss_parts(ss);
    let mut p = b;
    while p < e {
        let Some(c) = char_at(st, p) else { break };
        if !unbox_bool(crate::ext::apply1(f, box_nat(c as u64))) {
            break;
        }
        p += c.len_utf8();
    }
    let o = mk_ss(ss, b, p);
    rt_dec(f);
    rt_dec(ss);
    o
}
unsafe extern "C" fn substring_tostring(ss: Obj) -> Obj {
    let o = mk_str(ss_text(ss));
    rt_dec(ss);
    o
}

// ───────────── Name、執行期、除錯、平台 ─────────────

/// `Name.beq`：結構相等（anonymous = box(0)；str = ctor 1 [prefix, String]；num = ctor 2 [prefix, Nat]）。
pub unsafe fn name_eq_raw(mut a: Obj, mut b: Obj) -> bool {
    loop {
        if a == b {
            return true;
        }
        if is_scalar(a) || is_scalar(b) || tag_of(a) != tag_of(b) || rd(a, 24) != rd(b, 24) {
            return false;
        }
        let (x, y) = (rd(a, 16), rd(b, 16));
        let same = if tag_of(a) == 1 { sbytes(x) == sbytes(y) } else { nat_big(x) == nat_big(y) };
        if !same {
            return false;
        }
        a = rd(a, 8);
        b = rd(b, 8);
    }
}
unsafe extern "C" fn name_eq(a: Obj, b: Obj) -> u8 {
    name_eq_raw(a, b) as u8
}
extern "C" fn runtime_forget(a: Obj) -> Obj {
    rt_dec(a);
    box_nat(0)
}
extern "C" fn runtime_mark_mt(a: Obj) -> Obj {
    mark_mt(a);
    a
}
extern "C" fn runtime_mark_persistent(a: Obj) -> Obj {
    rt_mark_persistent(a);
    a
}
extern "C" fn sharecommon_eq(a: Obj, b: Obj) -> u8 {
    (a == b) as u8
}
extern "C" fn sharecommon_hash(a: Obj) -> u64 {
    a >> 3
}
/// `ShareCommon.State.shareCommon`：不做共享化（語意上是恆等），回傳 (a, 狀態)。
extern "C" fn state_sharecommon(_tc: Obj, s: Obj, a: Obj) -> Obj {
    pair(a, s)
}
extern "C" fn sharecommon_quick(a: Obj) -> Obj {
    rt_inc(a, 1);
    a
}
extern "C" fn dbg_trace(s: Obj, f: Obj) -> Obj {
    eprintln!("{}", unsafe { sstr(s) });
    rt_dec(s);
    apply_vec(f, &[box_nat(0)])
}
extern "C" fn dbg_trace_if_shared(s: Obj, a: Obj) -> Obj {
    if !is_scalar(a) && unsafe { rc_of(a) } > 1 {
        eprintln!("shared RC {}", unsafe { sstr(s) });
    }
    a
}
extern "C" fn dbg_sleep(ms: u32, f: Obj) -> Obj {
    std::thread::sleep(std::time::Duration::from_millis(ms as u64));
    apply_vec(f, &[box_nat(0)])
}
extern "C" fn dbg_stack_trace(f: Obj) -> Obj {
    eprintln!("{}", std::backtrace::Backtrace::force_capture());
    apply_vec(f, &[box_nat(0)])
}
extern "C" fn sorry(_b: u8) -> Obj {
    raise("執行到 sorry（sorryAx）");
    box_nat(0)
}
extern "C" fn has_llvm_backend(_u: Obj) -> u8 {
    0
}
extern "C" fn get_githash(_u: Obj) -> Obj {
    mk_str("611c117bfaf7b7ae1cfcf246ce6fba31e8f509e9")
}
extern "C" fn hardware_concurrency(_u: Obj) -> u32 {
    std::thread::available_parallelism().map(|n| n.get() as u32).unwrap_or(1)
}
extern "C" fn platform_false(_u: Obj) -> u8 {
    0
}
extern "C" fn platform_linux(_u: Obj) -> u8 {
    cfg!(target_os = "linux") as u8
}
extern "C" fn platform_osx(_u: Obj) -> u8 {
    cfg!(target_os = "macos") as u8
}
extern "C" fn string_of_usize(n: usize) -> Obj {
    mk_str(&n.to_string())
}

/// C 符號名 → 位址。
pub fn lookup(sym: &str) -> Option<usize> {
    macro_rules! t {
        ($($n:literal => $f:expr),* $(,)?) => {
            match sym { $($n => Some($f as *const () as usize),)* _ => None }
        };
    }
    t! {
        "lean_float_to_bits" => float_to_bits,
        "lean_float_of_bits" => float_of_bits,
        "lean_float_isnan" => float_isnan,
        "lean_float_isinf" => float_isinf,
        "lean_float_isfinite" => float_isfinite,
        "lean_float_scaleb" => float_scaleb,
        "lean_float_frexp" => float_frexp,
        "lean_float32_frexp" => float32_frexp,
        "lean_byte_array_push" => byte_array_push,
        "lean_byte_array_copy_slice" => byte_array_copy_slice,
        "lean_byte_array_data" => byte_array_data,
        "lean_byte_array_hash" => byte_array_hash,
        "lean_byte_array_compare" => byte_array_compare,
        "lean_string_validate_utf8" => string_validate_utf8,
        "lean_string_from_utf8_unchecked" => string_from_utf8_unchecked,
        "lean_string_to_utf8" => string_to_utf8,
        "lean_float_array_mk" => float_array_mk,
        "lean_float_array_data" => float_array_data,
        "lean_float_array_push" => float_array_push,
        "lean_nat_gcd" => nat_gcd,
        "lean_nat_log2" => nat_log2,
        "lean_nat_extended_gcd" => nat_extended_gcd,
        "lean_nat_trailing_zeros" => nat_trailing_zeros,
        "lean_int_trailing_zeros" => int_trailing_zeros,
        "lean_string_memcmp_compare" => string_memcmp_compare,
        "lean_string_memcmp_lt" => string_memcmp_lt,
        "lean_nat_powmod" => nat_powmod,
        "lean_string_utf8_get" => string_utf8_get,
        "lean_string_utf8_get_bang" => string_utf8_get_bang,
        "lean_string_utf8_get_opt" => string_utf8_get_opt,
        "lean_string_is_valid_pos" => string_is_valid_pos,
        "lean_string_utf8_set" => string_utf8_set,
        "lean_string_utf8_prev" => string_utf8_prev,
        "lean_string_pos_min" => string_pos_min,
        "lean_string_pos_sub" => string_pos_sub,
        "lean_string_any" => string_any,
        "lean_string_capitalize" => string_capitalize,
        "lean_string_contains" => string_contains,
        "lean_string_drop" => string_drop,
        "lean_string_dropright" => string_dropright,
        "lean_string_front" => string_front,
        "lean_string_intercalate" => string_intercalate,
        "lean_string_isprefixof" => string_isprefixof,
        "lean_string_nextwhile" => string_nextwhile,
        "lean_string_trim" => string_trim,
        "lean_slice_hash" => slice_hash,
        "lean_slice_dec_lt" => slice_dec_lt,
        "lean_substring_all" => substring_all,
        "lean_substring_beq" => substring_beq,
        "lean_substring_drop" => substring_drop,
        "lean_substring_extract" => substring_extract,
        "lean_substring_front" => substring_front,
        "lean_substring_get" => substring_get,
        "lean_substring_isempty" => substring_isempty,
        "lean_substring_prev" => substring_prev,
        "lean_substring_takewhile" => substring_takewhile,
        "lean_substring_tostring" => substring_tostring,
        "lean_name_eq" => name_eq,
        "lean_runtime_forget" => runtime_forget,
        "lean_runtime_mark_multi_threaded" => runtime_mark_mt,
        "lean_runtime_mark_persistent" => runtime_mark_persistent,
        "lean_sharecommon_eq" => sharecommon_eq,
        "lean_sharecommon_hash" => sharecommon_hash,
        "lean_state_sharecommon" => state_sharecommon,
        "lean_sharecommon_quick" => sharecommon_quick,
        "lean_dbg_trace" => dbg_trace,
        "lean_dbg_trace_if_shared" => dbg_trace_if_shared,
        "lean_dbg_sleep" => dbg_sleep,
        "lean_dbg_stack_trace" => dbg_stack_trace,
        "lean_sorry" => sorry,
        "lean_internal_has_llvm_backend" => has_llvm_backend,
        "lean_get_githash" => get_githash,
        "lean_internal_get_hardware_concurrency" => hardware_concurrency,
        "lean_system_platform_emscripten" => platform_false,
        "lean_system_platform_windows" => platform_false,
        "lean_system_platform_linux" => platform_linux,
        "lean_system_platform_osx" => platform_osx,
        "lean_string_of_usize" => string_of_usize,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 共用的 ByteArray 每次 push 都要複製；複製時容量夠就沿用，不能每次加倍
    /// （以前反覆 push 一個共用的陣列，容量呈指數成長，幾十次就要數十 GB）。
    #[test]
    fn push_to_shared_byte_array_keeps_capacity_bounded() {
        unsafe {
            let mut a = alloc_byte_array(&[]);
            for i in 0..200u32 {
                // 另一個參照讓 a 不再獨占
                rt_inc(a, 1);
                let keep = a;
                a = byte_array_push(a, i as u8);
                rt_dec(keep);
                let size = rd(a, 8) as usize;
                let cap = rd(a, 16) as usize;
                assert_eq!(size, i as usize + 1);
                assert!(cap <= 4 * size + 8, "第 {i} 次 push 後容量 {cap} 遠大於大小 {size}");
            }
            assert_eq!(bytes_of_sarray(a)[199], 199);
            rt_dec(a);
        }
    }
}
