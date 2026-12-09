//! `Lean.Expr`／`Lean.Level` 的執行期函式（原本是 Lean 的 C++：expr.cpp、instantiate.cpp、
//! abstract.cpp、expr_lt.cpp、find_fn、replace_fn、level.cpp），C 符號名、C ABI。
//!
//! 物件佈局（4.36）：
//! - Expr 的建構子：bvar 0 [Nat]、fvar 1 [FVarId]、mvar 2 [MVarId]、sort 3 [Level]、const 4 [Name, List Level]、
//!   app 5 [f, a]、lam 6 / forallE 7 [name, type, body] + bi:u8、letE 8 [name, type, value, body] + nondep:u8、
//!   lit 9 [Literal]、mdata 10 [MData, e]、proj 11 [Name, Nat, e]；物件欄位之後是計算欄位 `data : UInt64`。
//! - Expr.Data：hash 32 位元｜approxDepth 8｜hasFVar｜hasExprMVar｜hasLevelMVar｜hasLevelParam｜looseBVarRange 20。
//! - Level：zero 0、succ 1 [l]、max 2 [l, l]、imax 3 [l, l]、param 4 [Name]、mvar 5 [LMVarId]，之後是 `data`；
//!   Level.Data：hash 32｜hasMVar｜hasParam｜（第 40 位起）depth 24。
//! - FVarId/MVarId/LMVarId 是只包一個 Name 的結構（執行期即 Name）。
//!
//! 重建節點時依 Lean 原始碼的計算欄位公式（`Expr.data`）計算 data。

#![allow(clippy::missing_safety_doc)]

use crate::ext::nat_big;
use crate::hash::{mix_hash, mix_hash32};
use crate::rt::*;
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

type Obj = u64;

const BVAR: u8 = 0;
const FVAR: u8 = 1;
const MVAR: u8 = 2;
const SORT: u8 = 3;
const CONST: u8 = 4;
const APP: u8 = 5;
const LAM: u8 = 6;
const PI: u8 = 7;
const LET: u8 = 8;
const LIT: u8 = 9;
const MDATA: u8 = 10;
const PROJ: u8 = 11;

const MAX_RANGE: u64 = (1 << 20) - 1;

fn kind(e: Obj) -> u8 {
    unsafe { tag_of(e) }
}
unsafe fn f(e: Obj, i: u64) -> Obj {
    rd(e, 8 + 8 * i)
}
/// 計算欄位 data（在物件欄位之後）。
pub fn data(e: Obj) -> u64 {
    unsafe { rd(e, 8 + 8 * other_of(e) as u64) }
}
fn hash32(d: u64) -> u64 {
    d & 0xFFFF_FFFF
}
fn depth(d: u64) -> u64 {
    (d >> 32) & 255
}
fn range(d: u64) -> u64 {
    d >> 44
}
fn flags(d: u64) -> u64 {
    d & (15 << 40)
}
fn nat_u64(n: Obj) -> u64 {
    if is_scalar(n) {
        unbox(n)
    } else {
        nat_big(n).to_u64_digits().first().copied().unwrap_or(0)
    }
}

/// Name 的雜湊：anonymous 為 1723；其餘存在建構子的純量欄位。
pub fn name_hash(n: Obj) -> u64 {
    if is_scalar(n) {
        crate::hash::ANONYMOUS_HASH
    } else {
        unsafe { rd(n, 24) }
    }
}

// ───────────── Lean 版本 ─────────────

/// 載入的 Lean 的次版本號（4.x 的 x）；Expr 的雜湊公式在 4.37 改變。預設 37。
static LEAN_MINOR: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(37);

/// 記錄載入的 Lean 版本（`Init.Prelude` 的 olean 檔頭，例如 "4.36.0"、"4.37.0-rc2"）。
pub fn note_lean_version(v: &str) {
    if let Some(m) = v.split('.').nth(1).and_then(|s| s.parse().ok()) {
        LEAN_MINOR.store(m, std::sync::atomic::Ordering::Relaxed);
    }
}
/// Lean ≤ 4.36 的 Expr 雜湊：以 64 位元 `mixHash` 混合（app 混合完整的 data 字）、以深度為種子。
fn legacy_hash() -> bool {
    LEAN_MINOR.load(std::sync::atomic::Ordering::Relaxed) <= 36
}

// ───────────── data 的打包 ─────────────

fn pack(h: u64, range: u64, depth: u64, fv: bool, em: bool, lm: bool, lp: bool) -> u64 {
    if range > MAX_RANGE {
        raise("bound variable index is too big");
    }
    hash32(h)
        | (depth.min(255) << 32)
        | ((fv as u64) << 40)
        | ((em as u64) << 41)
        | ((lm as u64) << 42)
        | ((lp as u64) << 43)
        | (range.min(MAX_RANGE) << 44)
}

/// `Expr.mkData h looseBVarRange approxDepth hasFVar hasExprMVar hasLevelMVar hasLevelParam`（擁有 range）。
extern "C" fn mk_data(h: u64, r: Obj, d: u32, fv: u8, em: u8, lm: u8, lp: u8) -> u64 {
    let range = if is_scalar(r) { unbox(r) } else { u64::MAX };
    rt_dec(r);
    pack(h, range, d as u64, fv != 0, em != 0, lm != 0, lp != 0)
}
/// `Expr.mkAppData fData aData`。
pub extern "C" fn mk_app_data(fd: u64, ad: u64) -> u64 {
    let d = (depth(fd).max(depth(ad)) + 1).min(255);
    // Lean 4.37：mixHash32(f.hash, a.hash)；4.36：mixHash 完整的 data 字
    // （兩者都以 libleanshared 的 lean_expr_mk_app_data 確認）
    let h = if legacy_hash() { mix_hash(fd, ad) } else { mix32(fd, ad) };
    hash32(h) | (d << 32) | flags(fd | ad) | (range(fd).max(range(ad)) << 44)
}
/// `Level.mkData h depth hasMVar hasParam`（擁有 depth）。
extern "C" fn level_mk_data(h: u64, d: Obj, mv: u8, p: u8) -> u64 {
    let depth = if is_scalar(d) { unbox(d) } else { u64::MAX };
    rt_dec(d);
    if depth >= (1 << 24) {
        raise("universe level depth is too big");
    }
    hash32(h) | ((mv as u64 & 1) << 32) | ((p as u64 & 1) << 33) | (depth.min((1 << 24) - 1) << 40)
}

// ───────────── 建立／更新節點 ─────────────

unsafe fn alloc_expr(tag: u8, objs: &[Obj], data: u64, extra: Option<u8>) -> Obj {
    let ssz = 8 + if extra.is_some() { 1 } else { 0 };
    let o = alloc_ctor(tag, objs.len() as u32, ssz);
    for (i, v) in objs.iter().enumerate() {
        wr(o, 8 + 8 * i as u64, *v);
    }
    let off = 8 + 8 * objs.len() as u64;
    wr(o, off, data);
    if let Some(b) = extra {
        ((o + off + 8) as *mut u8).write(b);
    }
    o
}
pub fn mk_bvar(i: u64) -> Obj {
    unsafe { alloc_expr(BVAR, &[box_nat(i)], pack(mix_hash(7, i), i + 1, 0, false, false, false, false), None) }
}
/// 新的 app（擁有 fa、a）。
fn mk_app(fa: Obj, a: Obj) -> Obj {
    unsafe { alloc_expr(APP, &[fa, a], mk_app_data(data(fa), data(a)), None) }
}
/// 兩個 data（或雜湊）的 32 位元雜湊欄位以 mixHash32 混合。
fn mix32(a: u64, b: u64) -> u64 {
    mix_hash32(a as u32, b as u32) as u64
}
/// lam（種子 29）與 forallE（種子 31）的 data。
fn binder_data(kind: u8, t: u64, b: u64) -> u64 {
    let d = (depth(t).max(depth(b)) + 1).min(255);
    let h = if legacy_hash() {
        mix_hash(d, mix_hash(hash32(t), hash32(b)))
    } else {
        mix32(mix32(if kind == LAM { 29 } else { 31 }, t), b)
    };
    pack(h, range(t).max(range(b).saturating_sub(1)), d, false, false, false, false) | flags(t | b)
}
/// letE 的 data（nondep 種子 41，否則 37）。
fn let_data(nondep: bool, t: u64, v: u64, b: u64) -> u64 {
    let d = (depth(t).max(depth(v)).max(depth(b)) + 1).min(255);
    let h = if legacy_hash() {
        mix_hash(d, mix_hash(hash32(t), mix_hash(hash32(v), hash32(b))))
    } else {
        mix32(mix32(mix32(if nondep { 41 } else { 37 }, t), v), b)
    };
    pack(h, range(t).max(range(v)).max(range(b).saturating_sub(1)), d, false, false, false, false) | flags(t | v | b)
}

/// 以新的子節點重建 e（擁有新子節點；子節點都沒變時回傳 e 的新引用）。
unsafe fn update(e: Obj, kids: &[Obj]) -> Obj {
    let n = other_of(e) as u64;
    let same = match kind(e) {
        APP => kids[0] == f(e, 0) && kids[1] == f(e, 1),
        LAM | PI => kids[0] == f(e, 1) && kids[1] == f(e, 2),
        LET => kids[0] == f(e, 1) && kids[1] == f(e, 2) && kids[2] == f(e, 3),
        MDATA => kids[0] == f(e, 1),
        PROJ => kids[0] == f(e, 2),
        _ => true,
    };
    if same {
        for &k in kids {
            rt_dec(k);
        }
        rt_inc(e, 1);
        return e;
    }
    let inc = |x: Obj| {
        rt_inc(x, 1);
        x
    };
    match kind(e) {
        APP => mk_app(kids[0], kids[1]),
        LAM | PI => {
            let bi = ((e + 8 + 8 * n + 8) as *const u8).read();
            alloc_expr(kind(e), &[inc(f(e, 0)), kids[0], kids[1]], binder_data(kind(e), data(kids[0]), data(kids[1])), Some(bi))
        }
        LET => {
            let nd = ((e + 8 + 8 * n + 8) as *const u8).read();
            let d = let_data(nd != 0, data(kids[0]), data(kids[1]), data(kids[2]));
            alloc_expr(LET, &[inc(f(e, 0)), kids[0], kids[1], kids[2]], d, Some(nd))
        }
        MDATA => {
            let c = data(kids[0]);
            let d = (depth(c) + 1).min(255);
            let h = if legacy_hash() { mix_hash(d, hash32(c)) } else { mix32(19, c) };
            let dd = pack(h, range(c), d, false, false, false, false) | flags(c);
            alloc_expr(MDATA, &[inc(f(e, 0)), kids[0]], dd, None)
        }
        PROJ => {
            let c = data(kids[0]);
            let d = (depth(c) + 1).min(255);
            let h = if legacy_hash() {
                mix_hash(d, mix_hash(name_hash(f(e, 0)), mix_hash(nat_u64(f(e, 1)), hash32(c))))
            } else {
                mix32(mix_hash(23, mix_hash(name_hash(f(e, 0)), nat_u64(f(e, 1)))), c)
            };
            let dd = pack(h, range(c), d, false, false, false, false) | flags(c);
            alloc_expr(PROJ, &[inc(f(e, 0)), inc(f(e, 1)), kids[0]], dd, None)
        }
        _ => unreachable!(),
    }
}

/// 子節點與各自的 binder 位移（body 在 binder 之下 +1）。
unsafe fn children(e: Obj) -> Vec<(Obj, u64)> {
    match kind(e) {
        APP => vec![(f(e, 0), 0), (f(e, 1), 0)],
        LAM | PI => vec![(f(e, 1), 0), (f(e, 2), 1)],
        LET => vec![(f(e, 1), 0), (f(e, 2), 0), (f(e, 3), 1)],
        MDATA => vec![(f(e, 1), 0)],
        PROJ => vec![(f(e, 2), 0)],
        _ => vec![],
    }
}

/// 帶 binder 位移的取代（同 C++ 的 replace_rec_fn）：`g(e, offset)` 回傳 Some(新值，擁有) 即取代，
/// None 則遞迴子節點。結果擁有；以 (指標, 位移) 快取。
fn replace_off(e: Obj, off: u64, g: &mut dyn FnMut(Obj, u64) -> Option<Obj>, cache: &mut HashMap<(Obj, u64), Obj>) -> Obj {
    if let Some(&r) = cache.get(&(e, off)) {
        rt_inc(r, 1);
        return r;
    }
    let r = match g(e, off) {
        Some(r) => r,
        None => unsafe {
            let kids: Vec<Obj> = children(e).into_iter().map(|(c, d)| replace_off(c, off + d, g, cache)).collect();
            if kids.is_empty() {
                rt_inc(e, 1);
                e
            } else {
                update(e, &kids)
            }
        },
    };
    rt_inc(r, 1);
    cache.insert((e, off), r);
    r
}
fn release_cache(cache: HashMap<(Obj, u64), Obj>) {
    for (_, v) in cache {
        rt_dec(v);
    }
}
fn replace_with(e: Obj, mut g: impl FnMut(Obj, u64) -> Option<Obj>) -> Obj {
    let mut cache = HashMap::new();
    let r = replace_off(e, 0, &mut g, &mut cache);
    release_cache(cache);
    r
}

// ───────────── 鬆散 bvar ─────────────

/// 把 ≥ s 的鬆散 bvar 加 d（s、d 隨 binder 位移調整）。
pub fn lift(e: Obj, s: u64, d: u64) -> Obj {
    if d == 0 || s >= range(data(e)) {
        rt_inc(e, 1);
        return e;
    }
    replace_with(e, |m, off| {
        let s1 = s + off;
        if s1 >= range(data(m)) {
            rt_inc(m, 1);
            return Some(m);
        }
        if kind(m) == BVAR {
            let i = nat_u64(unsafe { f(m, 0) });
            return Some(if i >= s1 { mk_bvar(i + d) } else { inc_ret(m) });
        }
        None
    })
}
fn lower(e: Obj, s: u64, d: u64) -> Obj {
    if d == 0 || s >= range(data(e)) {
        rt_inc(e, 1);
        return e;
    }
    replace_with(e, |m, off| {
        let s1 = s + off;
        if s1 >= range(data(m)) {
            rt_inc(m, 1);
            return Some(m);
        }
        if kind(m) == BVAR {
            let i = nat_u64(unsafe { f(m, 0) });
            return Some(if i >= s1 { mk_bvar(i - d) } else { inc_ret(m) });
        }
        None
    })
}
fn inc_ret(m: Obj) -> Obj {
    rt_inc(m, 1);
    m
}
extern "C" fn lift_loose_bvars(e: Obj, s: Obj, d: Obj) -> Obj {
    lift(e, nat_u64(s), nat_u64(d))
}
extern "C" fn lower_loose_bvars(e: Obj, s: Obj, d: Obj) -> Obj {
    lower(e, nat_u64(s), nat_u64(d))
}
extern "C" fn has_loose_bvar(e: Obj, i: Obj) -> u8 {
    let i = nat_u64(i);
    fn go(e: Obj, i: u64, seen: &mut HashSet<(Obj, u64)>) -> bool {
        if i >= range(data(e)) || !seen.insert((e, i)) {
            return false;
        }
        if kind(e) == BVAR {
            return nat_u64(unsafe { f(e, 0) }) == i;
        }
        unsafe { children(e) }.into_iter().any(|(c, d)| go(c, i + d, seen))
    }
    go(e, i, &mut HashSet::new()) as u8
}

/// 以 subst 取代鬆散 bvar（同 C++ instantiate）：bvar (s1 + k)，k < n → `pick(k)` 提升 offset；其餘減 n。
fn instantiate_core(e: Obj, n: u64, pick: impl Fn(u64) -> Obj) -> Obj {
    if n == 0 || range(data(e)) == 0 {
        rt_inc(e, 1);
        return e;
    }
    replace_with(e, |m, off| {
        if off >= range(data(m)) {
            rt_inc(m, 1);
            return Some(m);
        }
        if kind(m) == BVAR {
            let i = nat_u64(unsafe { f(m, 0) });
            if i >= off {
                return Some(if i < off + n { lift(pick(i - off), 0, off) } else { mk_bvar(i - n) });
            }
            return Some(inc_ret(m));
        }
        None
    })
}
unsafe fn arr(a: Obj) -> Vec<Obj> {
    (0..rd(a, 8)).map(|i| rd(a, 24 + 8 * i)).collect()
}
unsafe extern "C" fn instantiate(e: Obj, subst: Obj) -> Obj {
    let xs = arr(subst);
    instantiate_core(e, xs.len() as u64, |k| xs[k as usize])
}
extern "C" fn instantiate1(e: Obj, v: Obj) -> Obj {
    instantiate_core(e, 1, |_| v)
}
unsafe extern "C" fn instantiate_rev(e: Obj, subst: Obj) -> Obj {
    let xs = arr(subst);
    let n = xs.len() as u64;
    instantiate_core(e, n, |k| xs[(n - 1 - k) as usize])
}
unsafe fn range_slice(xs: &[Obj], b: Obj, en: Obj) -> Option<Vec<Obj>> {
    let (b, en) = (nat_u64(b) as usize, nat_u64(en) as usize);
    if b > en || en > xs.len() {
        raise("invalid instantiateRange arguments");
        return None;
    }
    Some(xs[b..en].to_vec())
}
unsafe extern "C" fn instantiate_range(e: Obj, b: Obj, en: Obj, subst: Obj) -> Obj {
    let Some(xs) = range_slice(&arr(subst), b, en) else { return inc_ret(e) };
    instantiate_core(e, xs.len() as u64, |k| xs[k as usize])
}
unsafe extern "C" fn instantiate_rev_range(e: Obj, b: Obj, en: Obj, subst: Obj) -> Obj {
    let Some(xs) = range_slice(&arr(subst), b, en) else { return inc_ret(e) };
    let n = xs.len() as u64;
    instantiate_core(e, n, |k| xs[(n - 1 - k) as usize])
}

/// 把自由變數／metavariable xs[i] 換成 bvar（同 C++ abstract）：xs[i] → bvar (offset + n - 1 - i)。
fn abstract_core(e: Obj, xs: &[Obj]) -> Obj {
    let has = |d: u64| d & (3 << 40) != 0;
    if !has(data(e)) || xs.is_empty() {
        return inc_ret(e);
    }
    let n = xs.len() as u64;
    replace_with(e, |m, off| {
        if !has(data(m)) {
            return Some(inc_ret(m));
        }
        if matches!(kind(m), FVAR | MVAR) {
            for i in (0..xs.len()).rev() {
                let x = xs[i];
                if kind(x) == kind(m) && name_eq(unsafe { f(x, 0) }, unsafe { f(m, 0) }) {
                    return Some(mk_bvar(off + n - 1 - i as u64));
                }
            }
            return Some(inc_ret(m));
        }
        None
    })
}
unsafe extern "C" fn abstract_(e: Obj, xs: Obj) -> Obj {
    abstract_core(e, &arr(xs))
}
unsafe extern "C" fn abstract_range(e: Obj, n: Obj, xs: Obj) -> Obj {
    let v = arr(xs);
    let k = (nat_u64(n) as usize).min(v.len());
    abstract_core(e, &v[..k])
}

// ───────────── 相等 ─────────────

/// Name 結構相等。
pub fn name_eq(a: Obj, b: Obj) -> bool {
    unsafe { crate::leanrt_fns::name_eq_raw(a, b) }
}
/// 一般物件的結構相等（MData、Literal 等）。
pub fn obj_eq(a: Obj, b: Obj) -> bool {
    if a == b {
        return true;
    }
    if is_scalar(a) || is_scalar(b) {
        return false;
    }
    unsafe {
        let (ta, tb) = (tag_of(a), tag_of(b));
        if ta != tb {
            return false;
        }
        match ta {
            TAG_STRING => string_of(a) == string_of(b),
            TAG_MPZ => nat_big(a) == nat_big(b),
            TAG_ARRAY => {
                let (x, y) = (arr(a), arr(b));
                x.len() == y.len() && x.iter().zip(&y).all(|(p, q)| obj_eq(*p, *q))
            }
            t if t <= MAX_CTOR_TAG => {
                let n = other_of(a) as u64;
                if n != other_of(b) as u64 {
                    return false;
                }
                if !(0..n).all(|i| obj_eq(f(a, i), f(b, i))) {
                    return false;
                }
                let (sa, sb) = (((a + 4) as *const u16).read() as u64, ((b + 4) as *const u16).read() as u64);
                let start = 8 + 8 * n;
                if sa > start && sa == sb {
                    let x = std::slice::from_raw_parts((a + start) as *const u8, (sa - start) as usize);
                    let y = std::slice::from_raw_parts((b + start) as *const u8, (sa - start) as usize);
                    x == y
                } else {
                    true
                }
            }
            _ => false,
        }
    }
}
fn level_eq_raw(a: Obj, b: Obj) -> bool {
    if a == b {
        return true;
    }
    if is_scalar(a) || is_scalar(b) || data(a) != data(b) || kind(a) != kind(b) {
        return false;
    }
    unsafe {
        match kind(a) {
            0 => true,
            1 => level_eq_raw(f(a, 0), f(b, 0)),
            2 | 3 => level_eq_raw(f(a, 0), f(b, 0)) && level_eq_raw(f(a, 1), f(b, 1)),
            _ => name_eq(f(a, 0), f(b, 0)),
        }
    }
}
fn levels_eq(mut a: Obj, mut b: Obj) -> bool {
    loop {
        if is_scalar(a) || is_scalar(b) {
            return is_scalar(a) && is_scalar(b);
        }
        unsafe {
            if !level_eq_raw(f(a, 0), f(b, 0)) {
                return false;
            }
            a = f(a, 1);
            b = f(b, 1);
        }
    }
}
/// expr_eq_fn：`names` 為真時比較 binder 名稱與資訊（`Expr.equal`），否則忽略（`Expr.eqv`）。
fn expr_eq(a: Obj, b: Obj, names: bool, seen: &mut HashSet<(Obj, Obj)>) -> bool {
    if a == b {
        return true;
    }
    if hash32(data(a)) != hash32(data(b)) || kind(a) != kind(b) {
        return false;
    }
    if !seen.insert((a, b)) {
        return true;
    }
    unsafe {
        let n = other_of(a) as u64;
        match kind(a) {
            BVAR => nat_u64(f(a, 0)) == nat_u64(f(b, 0)),
            LIT => obj_eq(f(a, 0), f(b, 0)),
            FVAR | MVAR => name_eq(f(a, 0), f(b, 0)),
            SORT => level_eq_raw(f(a, 0), f(b, 0)),
            CONST => name_eq(f(a, 0), f(b, 0)) && levels_eq(f(a, 1), f(b, 1)),
            MDATA => expr_eq(f(a, 1), f(b, 1), names, seen) && obj_eq(f(a, 0), f(b, 0)),
            PROJ => expr_eq(f(a, 2), f(b, 2), names, seen) && name_eq(f(a, 0), f(b, 0)) && nat_u64(f(a, 1)) == nat_u64(f(b, 1)),
            APP => expr_eq(f(a, 0), f(b, 0), names, seen) && expr_eq(f(a, 1), f(b, 1), names, seen),
            LAM | PI => {
                expr_eq(f(a, 1), f(b, 1), names, seen)
                    && expr_eq(f(a, 2), f(b, 2), names, seen)
                    && (!names
                        || (name_eq(f(a, 0), f(b, 0))
                            && ((a + 8 + 8 * n + 8) as *const u8).read() == ((b + 8 + 8 * n + 8) as *const u8).read()))
            }
            LET => {
                // nonDep 一律比較（不在雜湊中），以 Lean 的輸出確認
                let_nondep(a) == let_nondep(b)
                    && expr_eq(f(a, 1), f(b, 1), names, seen)
                    && expr_eq(f(a, 2), f(b, 2), names, seen)
                    && expr_eq(f(a, 3), f(b, 3), names, seen)
                    && (!names || name_eq(f(a, 0), f(b, 0)))
            }
            _ => false,
        }
    }
}
extern "C" fn expr_equal(a: Obj, b: Obj) -> u8 {
    expr_eq(a, b, true, &mut HashSet::new()) as u8
}
extern "C" fn expr_eqv(a: Obj, b: Obj) -> u8 {
    expr_eq(a, b, false, &mut HashSet::new()) as u8
}
extern "C" fn level_eq(a: Obj, b: Obj) -> u8 {
    level_eq_raw(a, b) as u8
}

// ───────────── 全序（expr_lt.cpp、level.cpp、name.cpp） ─────────────

/// Name 的比較：從根開始逐段比；數字段 < 字串段；字串以位元組比較；前綴較小。
pub fn name_cmp(a: Obj, b: Obj) -> Ordering {
    fn limbs(mut n: Obj) -> Vec<Obj> {
        let mut v = Vec::new();
        while !is_scalar(n) {
            v.push(n);
            n = unsafe { f(n, 0) };
        }
        v.reverse();
        v
    }
    if a == b {
        return Ordering::Equal;
    }
    let (la, lb) = (limbs(a), limbs(b));
    for (x, y) in la.iter().zip(&lb) {
        let (kx, ky) = (kind(*x), kind(*y));
        let o = if kx != ky {
            if kx == 1 { Ordering::Greater } else { Ordering::Less }
        } else if kx == 1 {
            unsafe { string_of(f(*x, 1)).as_bytes().cmp(string_of(f(*y, 1)).as_bytes()) }
        } else {
            unsafe { nat_big(f(*x, 1)).cmp(&nat_big(f(*y, 1))) }
        };
        if o != Ordering::Equal {
            return o;
        }
    }
    la.len().cmp(&lb.len())
}
fn level_depth(l: Obj) -> u64 {
    data(l) >> 40
}
fn level_lt(a: Obj, b: Obj, use_hash: bool) -> bool {
    if a == b {
        return false;
    }
    let (da, db) = (level_depth(a), level_depth(b));
    if da != db {
        return da < db;
    }
    if kind(a) != kind(b) {
        return kind(a) < kind(b);
    }
    if use_hash {
        let (ha, hb) = (hash32(data(a)), hash32(data(b)));
        if ha != hb {
            return ha < hb;
        }
    }
    if level_eq_raw(a, b) {
        return false;
    }
    unsafe {
        match kind(a) {
            0 => false,
            1 => level_lt(f(a, 0), f(b, 0), use_hash),
            2 | 3 => {
                if !level_eq_raw(f(a, 0), f(b, 0)) {
                    level_lt(f(a, 0), f(b, 0), use_hash)
                } else {
                    level_lt(f(a, 1), f(b, 1), use_hash)
                }
            }
            _ => name_cmp(f(a, 0), f(b, 0)) == Ordering::Less,
        }
    }
}
fn levels_lt(mut a: Obj, mut b: Obj, use_hash: bool) -> bool {
    loop {
        if is_scalar(a) {
            return !is_scalar(b);
        }
        if is_scalar(b) {
            return false;
        }
        unsafe {
            if !level_eq_raw(f(a, 0), f(b, 0)) {
                return level_lt(f(a, 0), f(b, 0), use_hash);
            }
            a = f(a, 1);
            b = f(b, 1);
        }
    }
}
/// Literal：natVal 0 [Nat] < strVal 1 [String]。
fn lit_lt(a: Obj, b: Obj) -> bool {
    unsafe {
        if kind(a) != kind(b) {
            return kind(a) < kind(b);
        }
        if kind(a) == 0 {
            nat_big(f(a, 0)) < nat_big(f(b, 0))
        } else {
            string_of(f(a, 0)).as_bytes() < string_of(f(b, 0)).as_bytes()
        }
    }
}
/// letE 的 nonDep 旗標（4 個物件欄位與 data 之後的 u8）。
unsafe fn let_nondep(e: Obj) -> bool {
    ((e + 8 + 8 * 4 + 8) as *const u8).read() != 0
}
fn eqv(a: Obj, b: Obj) -> bool {
    expr_eq(a, b, false, &mut HashSet::new())
}
fn expr_lt(a: Obj, b: Obj, use_hash: bool) -> bool {
    if a == b {
        return false;
    }
    if kind(a) != kind(b) {
        return kind(a) < kind(b);
    }
    if use_hash {
        let (ha, hb) = (hash32(data(a)), hash32(data(b)));
        if ha != hb {
            return ha < hb;
        }
    }
    if eqv(a, b) {
        return false;
    }
    unsafe {
        match kind(a) {
            BVAR => nat_u64(f(a, 0)) < nat_u64(f(b, 0)),
            LIT => lit_lt(f(a, 0), f(b, 0)),
            MDATA => !eqv(f(a, 1), f(b, 1)) && expr_lt(f(a, 1), f(b, 1), use_hash),
            PROJ => {
                if !eqv(f(a, 2), f(b, 2)) {
                    expr_lt(f(a, 2), f(b, 2), use_hash)
                } else if !name_eq(f(a, 0), f(b, 0)) {
                    name_cmp(f(a, 0), f(b, 0)) == Ordering::Less
                } else {
                    nat_u64(f(a, 1)) < nat_u64(f(b, 1))
                }
            }
            CONST => {
                if !name_eq(f(a, 0), f(b, 0)) {
                    name_cmp(f(a, 0), f(b, 0)) == Ordering::Less
                } else {
                    levels_lt(f(a, 1), f(b, 1), use_hash)
                }
            }
            APP => {
                if !eqv(f(a, 0), f(b, 0)) {
                    expr_lt(f(a, 0), f(b, 0), use_hash)
                } else {
                    expr_lt(f(a, 1), f(b, 1), use_hash)
                }
            }
            LAM | PI => {
                if !eqv(f(a, 1), f(b, 1)) {
                    expr_lt(f(a, 1), f(b, 1), use_hash)
                } else {
                    expr_lt(f(a, 2), f(b, 2), use_hash)
                }
            }
            LET => {
                // nonDep（false < true）先於 type/value/body 比較
                if let_nondep(a) != let_nondep(b) {
                    !let_nondep(a)
                } else if !eqv(f(a, 1), f(b, 1)) {
                    expr_lt(f(a, 1), f(b, 1), use_hash)
                } else if !eqv(f(a, 2), f(b, 2)) {
                    expr_lt(f(a, 2), f(b, 2), use_hash)
                } else {
                    expr_lt(f(a, 3), f(b, 3), use_hash)
                }
            }
            SORT => level_lt(f(a, 0), f(b, 0), use_hash),
            FVAR | MVAR => name_cmp(f(a, 0), f(b, 0)) == Ordering::Less,
            _ => false,
        }
    }
}
extern "C" fn expr_lt_c(a: Obj, b: Obj) -> u8 {
    expr_lt(a, b, false) as u8
}
extern "C" fn expr_quick_lt(a: Obj, b: Obj) -> u8 {
    expr_lt(a, b, true) as u8
}

// ───────────── find? / findExt? / replace ─────────────

fn unbox_bool(v: Obj) -> bool {
    is_scalar(v) && unbox(v) != 0
}
fn some(v: Obj) -> Obj {
    unsafe {
        let o = alloc_ctor(1, 1, 0);
        wr(o, 8, v);
        o
    }
}
/// 前序走訪（節點、再子節點：app 的 f/a、binder 的 type/body、let 的 type/value/body），已走過的共享子項略過。
fn find_rec(e: Obj, p: &mut dyn FnMut(Obj) -> u8, seen: &mut HashSet<Obj>) -> Option<Obj> {
    if !seen.insert(e) {
        return None;
    }
    match p(e) {
        0 => return Some(e), // found
        2 => return None,    // done：不看子項
        _ => {}
    }
    for (c, _) in unsafe { children(e) } {
        if let Some(r) = find_rec(c, p, seen) {
            return Some(r);
        }
    }
    None
}
/// `findImpl? p e`（借用兩者）。
extern "C" fn find_expr(p: Obj, e: Obj) -> Obj {
    // 套用閉包會消耗參數：先 inc（x 是借用的子項）
    let mut pred = |x: Obj| if unbox_bool(crate::ext::apply1(p, inc_ret(x))) { 0 } else { 1 };
    match find_rec(e, &mut pred, &mut HashSet::new()) {
        Some(r) => some(inc_ret(r)),
        None => box_nat(0),
    }
}
/// `findExtImpl? p e`：p 回傳 FindStep（found 0 / visit 1 / done 2）。
extern "C" fn find_ext_expr(p: Obj, e: Obj) -> Obj {
    let mut pred = |x: Obj| unbox(crate::ext::apply1(p, inc_ret(x))) as u8;
    match find_rec(e, &mut pred, &mut HashSet::new()) {
        Some(r) => some(inc_ret(r)),
        None => box_nat(0),
    }
}
/// `replaceImpl f? e`：f? 回傳 Option Expr；some r 取代，none 遞迴。
extern "C" fn replace_expr(fun: Obj, e: Obj) -> Obj {
    replace_with(e, |m, _| {
        let r = crate::ext::apply1(fun, inc_ret(m));
        if is_scalar(r) {
            None
        } else {
            let v = unsafe { rd(r, 8) };
            rt_inc(v, 1);
            rt_dec(r);
            Some(v)
        }
    })
}

// ───────────── 除錯輸出 ─────────────

fn name_str(n: Obj) -> String {
    let mut parts = Vec::new();
    let mut c = n;
    while !is_scalar(c) {
        parts.push(unsafe {
            if kind(c) == 1 {
                string_of(f(c, 1)).to_string()
            } else {
                nat_big(f(c, 1)).to_string()
            }
        });
        c = unsafe { f(c, 0) };
    }
    if parts.is_empty() {
        return "[anonymous]".into();
    }
    parts.reverse();
    parts.join(".")
}
fn level_str(l: Obj) -> String {
    unsafe {
        match kind(l) {
            0 => "0".into(),
            1 => format!("succ ({})", level_str(f(l, 0))),
            2 => format!("max ({}) ({})", level_str(f(l, 0)), level_str(f(l, 1))),
            3 => format!("imax ({}) ({})", level_str(f(l, 0)), level_str(f(l, 1))),
            4 => name_str(f(l, 0)),
            _ => format!("?{}", name_str(f(l, 0))),
        }
    }
}
fn expr_str(e: Obj) -> String {
    unsafe {
        match kind(e) {
            BVAR => format!("#{}", nat_u64(f(e, 0))),
            FVAR => name_str(f(e, 0)),
            MVAR => format!("?{}", name_str(f(e, 0))),
            SORT => format!("Sort ({})", level_str(f(e, 0))),
            CONST => name_str(f(e, 0)),
            APP => format!("({} {})", expr_str(f(e, 0)), expr_str(f(e, 1))),
            LAM => format!("(fun {} : {} => {})", name_str(f(e, 0)), expr_str(f(e, 1)), expr_str(f(e, 2))),
            PI => format!("(({} : {}) -> {})", name_str(f(e, 0)), expr_str(f(e, 1)), expr_str(f(e, 2))),
            LET => format!(
                "(let {} : {} := {}; {})",
                name_str(f(e, 0)),
                expr_str(f(e, 1)),
                expr_str(f(e, 2)),
                expr_str(f(e, 3))
            ),
            LIT => {
                let l = f(e, 0);
                if kind(l) == 0 {
                    nat_big(f(l, 0)).to_string()
                } else {
                    format!("{:?}", string_of(f(l, 0)))
                }
            }
            MDATA => expr_str(f(e, 1)),
            PROJ => format!("{}.{}", expr_str(f(e, 2)), nat_u64(f(e, 1)) + 1),
            _ => "?".into(),
        }
    }
}
extern "C" fn dbg_to_string(e: Obj) -> Obj {
    unsafe { alloc_string(&expr_str(e)) }
}

/// C 符號名 → 位址。
pub fn lookup(sym: &str) -> Option<usize> {
    macro_rules! t {
        ($($n:literal => $f:expr),* $(,)?) => {
            match sym { $($n => Some($f as *const () as usize),)* _ => None }
        };
    }
    t! {
        "lean_expr_mk_data" => mk_data,
        "lean_expr_mk_app_data" => mk_app_data,
        "lean_level_mk_data" => level_mk_data,
        "lean_level_eq" => level_eq,
        "lean_expr_equal" => expr_equal,
        "lean_expr_eqv" => expr_eqv,
        "lean_expr_lt" => expr_lt_c,
        "lean_expr_quick_lt" => expr_quick_lt,
        "lean_expr_has_loose_bvar" => has_loose_bvar,
        "lean_expr_lift_loose_bvars" => lift_loose_bvars,
        "lean_expr_lower_loose_bvars" => lower_loose_bvars,
        "lean_expr_instantiate" => instantiate,
        "lean_expr_instantiate1" => instantiate1,
        "lean_expr_instantiate_rev" => instantiate_rev,
        "lean_expr_instantiate_range" => instantiate_range,
        "lean_expr_instantiate_rev_range" => instantiate_rev_range,
        "lean_expr_abstract" => abstract_,
        "lean_expr_abstract_range" => abstract_range,
        "lean_find_expr" => find_expr,
        "lean_find_ext_expr" => find_ext_expr,
        "lean_replace_expr" => replace_expr,
        "lean_expr_dbg_to_string" => dbg_to_string,
    }
}
