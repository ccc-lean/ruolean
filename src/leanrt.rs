//! leanrt：在 ruolean 內使用 lean.h 的 inline 函式（見 `build.rs`）。
//!
//! - [`lookup`]：C 符號名 → 包裝函式位址（`ruolean_inl_<名稱>`）。
//! - 本檔以 `#[no_mangle]` 提供 inline 函式會呼叫的 Lean 執行期函式（強符號，覆蓋 build.rs
//!   產生的弱 stub）；尚未提供的在被呼叫時回報「未實作的執行期函式」錯誤。
//!
//! 物件佈局與 lean.h 相同（標頭、裝箱、建構子/閉包/陣列/純量陣列/字串）；大數（mpz）的
//! 內部佈局不同，但 inline 函式只在大數時呼叫 `lean_nat_big_*` 等匯出函式，由這裡實作。

#![allow(clippy::missing_safety_doc)]

use crate::rt::*;
use std::collections::HashMap;
use std::ffi::{c_char, c_void, CStr};
use std::sync::OnceLock;

include!(concat!(env!("OUT_DIR"), "/leanrt_enabled.rs"));

#[repr(C)]
struct Entry {
    name: *const c_char,
    func: *const c_void,
}

#[cfg_attr(not(test), allow(dead_code))]
extern "C" {
    static ruolean_inl_table: [Entry; 0];
    static ruolean_inl_count: std::ffi::c_ulong;
}

/// lean.h inline 函式的包裝位址（依 C 符號名）。
/// `lean.h` 的 inline 函式（C 轉接層編譯的版本，與 Lean 的語意完全相同）。
pub fn inline_lookup(sym: &str) -> Option<usize> {
    inline_table().get(sym).copied()
}

fn inline_table() -> &'static HashMap<String, usize> {
    static TABLE: OnceLock<HashMap<String, usize>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut m = HashMap::new();
        if ENABLED {
            unsafe {
                let base = std::ptr::addr_of!(ruolean_inl_table) as *const Entry;
                for i in 0..ruolean_inl_count as usize {
                    let e = &*base.add(i);
                    m.insert(CStr::from_ptr(e.name).to_string_lossy().into_owned(), e.func as usize);
                }
            }
        }
        m
    })
}

pub fn lookup(sym: &str) -> Option<usize> {
    inline_lookup(sym)
        .or_else(|| crate::leanrt_fns::lookup(sym))
        .or_else(|| crate::io::lookup(sym))
        .or_else(|| crate::leanrt_std::lookup(sym))
        .or_else(|| crate::expr::lookup(sym))
        .or_else(|| crate::uv::lookup(sym))
}

/// 系統 C 函式庫的符號（libm 的 `cos`、`fma` …）；不找 `lean_` 開頭的（那些必須由 ruolean 提供）。
pub fn libc_lookup(sym: &str) -> Option<usize> {
    if sym.starts_with("lean_") || sym.is_empty() || !sym.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return None;
    }
    extern "C" {
        fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    }
    // RTLD_DEFAULT：macOS 為 -2，Linux 為 0
    let handle = if cfg!(target_os = "macos") { -2isize as *mut c_void } else { std::ptr::null_mut() };
    let c = std::ffi::CString::new(sym).ok()?;
    let p = unsafe { dlsym(handle, c.as_ptr()) };
    (!p.is_null()).then_some(p as usize)
}

/// 弱 stub 被呼叫：設定執行期錯誤（之後的呼叫檢查會把它變成 IO 錯誤或中止）。
#[no_mangle]
pub unsafe extern "C" fn ruolean_c_missing(name: *const c_char) {
    raise(format!("未實作的執行期函式: {}", CStr::from_ptr(name).to_string_lossy()));
}

type Obj = u64;

// ───────────── 配置與引用計數 ─────────────

#[no_mangle]
pub unsafe extern "C" fn lean_alloc_small_object_core(sz: u32) -> Obj {
    alloc_raw(sz as usize)
}
#[no_mangle]
pub unsafe extern "C" fn lean_alloc_object(sz: usize) -> Obj {
    alloc_raw(sz)
}
#[no_mangle]
pub unsafe extern "C" fn lean_free_object(o: Obj) {
    free_raw(o)
}
#[no_mangle]
pub extern "C" fn lean_dec_ref_cold(o: Obj) {
    rt_dec(o)
}
#[no_mangle]
pub extern "C" fn lean_inc_ref_huge_n(o: Obj, n: usize) {
    rt_inc(o, n as u64)
}
/// 同 lean.h（v1.36）：把可達的單執行緒物件改成跨執行緒物件。
#[no_mangle]
pub extern "C" fn lean_mark_mt(o: Obj) {
    mark_mt(o)
}
/// inline 的 `lean_inc_ref` 遇到跨執行緒物件（rc < 0）時呼叫。
#[no_mangle]
pub extern "C" fn lean_inc_ref_cold(o: Obj) {
    rt_inc(o, 1)
}
#[no_mangle]
pub extern "C" fn lean_inc_ref_n_cold(o: Obj, n: u32) {
    rt_inc(o, n as u64)
}
#[no_mangle]
pub extern "C" fn lean_mark_persistent(o: Obj) {
    rt_mark_persistent(o)
}
#[no_mangle]
pub extern "C" fn lean_inc_heartbeat() {
    if crate::leanmode::enabled() {
        unsafe { (crate::leanmode::rt().inc_heartbeat)() }
    }
}

// ───────────── 閉包（擁有 f 與參數） ─────────────

#[no_mangle]
pub extern "C" fn lean_apply_1(f: Obj, a: Obj) -> Obj {
    apply_vec(f, &[a])
}
#[no_mangle]
pub extern "C" fn lean_apply_2(f: Obj, a: Obj, b: Obj) -> Obj {
    apply_vec(f, &[a, b])
}
#[no_mangle]
pub extern "C" fn lean_apply_3(f: Obj, a: Obj, b: Obj, c: Obj) -> Obj {
    apply_vec(f, &[a, b, c])
}
#[no_mangle]
pub extern "C" fn lean_apply_4(f: Obj, a: Obj, b: Obj, c: Obj, d: Obj) -> Obj {
    apply_vec(f, &[a, b, c, d])
}
#[no_mangle]
pub unsafe extern "C" fn lean_apply_n(f: Obj, n: u32, args: *const Obj) -> Obj {
    apply_vec(f, std::slice::from_raw_parts(args, n as usize))
}

// ───────────── 字串 ─────────────

#[no_mangle]
pub unsafe extern "C" fn lean_mk_string(s: *const c_char) -> Obj {
    alloc_string(&CStr::from_ptr(s).to_string_lossy())
}
#[no_mangle]
pub unsafe extern "C" fn lean_mk_string_from_bytes(s: *const u8, n: usize) -> Obj {
    alloc_string(&String::from_utf8_lossy(std::slice::from_raw_parts(s, n)))
}
#[no_mangle]
pub unsafe extern "C" fn lean_mk_string_unchecked(s: *const u8, n: usize, _len: usize) -> Obj {
    lean_mk_string_from_bytes(s, n)
}

// ───────────── panic / assert ─────────────

#[no_mangle]
pub unsafe extern "C" fn lean_notify_assert(file: *const c_char, line: i32, cond: *const c_char) {
    eprintln!(
        "INTERNAL PANIC: assertion violation: {} ({}:{line})",
        CStr::from_ptr(cond).to_string_lossy(),
        CStr::from_ptr(file).to_string_lossy()
    );
    std::process::abort();
}
#[no_mangle]
pub unsafe extern "C" fn lean_internal_panic(msg: *const c_char) -> ! {
    eprintln!("INTERNAL PANIC: {}", CStr::from_ptr(msg).to_string_lossy());
    std::process::abort();
}
#[no_mangle]
pub extern "C" fn lean_internal_panic_out_of_memory() -> ! {
    eprintln!("INTERNAL PANIC: out of memory");
    std::process::abort();
}
#[no_mangle]
pub extern "C" fn lean_internal_panic_overflow() -> ! {
    eprintln!("INTERNAL PANIC: arithmetic overflow");
    std::process::abort();
}

// ───────────── mimalloc 介面（lean.h 的大物件配置與 lean_free_small_object） ─────────────
// 用 ruolean 的配置器（含大小前綴），讓這些物件之後也能由 ruolean 釋放。

#[no_mangle]
pub unsafe extern "C" fn mi_malloc(sz: usize) -> Obj {
    alloc_raw(sz)
}
#[no_mangle]
pub unsafe extern "C" fn mi_free(p: Obj) {
    if p != 0 {
        free_raw(p)
    }
}

// ───────────── 大數（Nat/Int 的慢速路徑；參數皆為借用） ─────────────

use crate::ext::{nat_big, nat_obj};
use crate::prim::{int_obj, int_of};
use num_bigint::{BigInt, BigUint, Sign};
use num_integer::Integer;
use num_traits::{Signed, ToPrimitive, Zero};

#[no_mangle]
pub extern "C" fn lean_nat_big_add(a: Obj, b: Obj) -> Obj {
    nat_obj(nat_big(a) + nat_big(b))
}
#[no_mangle]
pub extern "C" fn lean_nat_big_sub(a: Obj, b: Obj) -> Obj {
    let (x, y) = (nat_big(a), nat_big(b));
    nat_obj(if x > y { x - y } else { BigUint::zero() })
}
#[no_mangle]
pub extern "C" fn lean_nat_big_mul(a: Obj, b: Obj) -> Obj {
    nat_obj(nat_big(a) * nat_big(b))
}
#[no_mangle]
pub extern "C" fn lean_nat_overflow_mul(a: usize, b: usize) -> Obj {
    nat_obj(BigUint::from(a) * BigUint::from(b))
}
#[no_mangle]
pub extern "C" fn lean_nat_big_div(a: Obj, b: Obj) -> Obj {
    let y = nat_big(b);
    nat_obj(if y.is_zero() { y } else { nat_big(a) / y })
}
#[no_mangle]
pub extern "C" fn lean_nat_big_div_exact(a: Obj, b: Obj) -> Obj {
    lean_nat_big_div(a, b)
}
#[no_mangle]
pub extern "C" fn lean_nat_big_mod(a: Obj, b: Obj) -> Obj {
    let (x, y) = (nat_big(a), nat_big(b));
    nat_obj(if y.is_zero() { x } else { x % y })
}
#[no_mangle]
pub extern "C" fn lean_nat_big_eq(a: Obj, b: Obj) -> bool {
    nat_big(a) == nat_big(b)
}
#[no_mangle]
pub extern "C" fn lean_nat_big_le(a: Obj, b: Obj) -> bool {
    nat_big(a) <= nat_big(b)
}
#[no_mangle]
pub extern "C" fn lean_nat_big_lt(a: Obj, b: Obj) -> bool {
    nat_big(a) < nat_big(b)
}
#[no_mangle]
pub extern "C" fn lean_nat_big_land(a: Obj, b: Obj) -> Obj {
    nat_obj(nat_big(a) & nat_big(b))
}
#[no_mangle]
pub extern "C" fn lean_nat_big_lor(a: Obj, b: Obj) -> Obj {
    nat_obj(nat_big(a) | nat_big(b))
}
#[no_mangle]
pub extern "C" fn lean_nat_big_xor(a: Obj, b: Obj) -> Obj {
    nat_obj(nat_big(a) ^ nat_big(b))
}
#[no_mangle]
pub extern "C" fn lean_nat_big_shiftr(a: Obj, b: Obj) -> Obj {
    match nat_big(b).to_usize() {
        Some(k) => nat_obj(nat_big(a) >> k),
        None => box_nat(0),
    }
}
/// Lean 4.37：`lean_nat_shiftl` 變成 inline，慢速路徑是這個（a、b 借用）。
#[no_mangle]
pub extern "C" fn lean_nat_big_shiftl(a: Obj, b: Obj) -> Obj {
    let x = nat_big(a);
    if x.is_zero() {
        return crate::rt::box_nat(0);
    }
    let k = nat_big(b).to_u64().unwrap_or(u64::MAX);
    if k > 1 << 32 {
        crate::rt::raise("Nat.shiftLeft：位移量過大，無法計算");
        return crate::rt::box_nat(0);
    }
    nat_obj(x << (k as usize))
}
/// Lean 4.37：大 Nat 的「全位元」雜湊（`mpz::hash64`，以反組譯 libleanshared 確認）：
/// 從最低的 64 位元 limb 開始，依序以 `mixHash` 混入較高的 limb。
#[no_mangle]
pub extern "C" fn lean_nat_big_hash(a: Obj) -> u64 {
    let limbs = nat_big(a).to_u64_digits();
    let mut it = limbs.into_iter();
    let first = it.next().unwrap_or(0);
    it.fold(first, crate::hash::mix_hash)
}
/// Lean 4.37 新增的匯出（大物件的配置）：一般記憶體。
#[no_mangle]
pub extern "C" fn lean_alloc_memory(sz: usize) -> *mut u8 {
    unsafe { std::alloc::alloc(std::alloc::Layout::from_size_align_unchecked(sz.max(1), 16)) }
}
#[no_mangle]
/// # Safety
/// o 必須是 [`lean_alloc_memory`] 以同樣的 sz 配置的記憶體。
pub unsafe extern "C" fn lean_dealloc(o: *mut u8, sz: usize) {
    unsafe { std::alloc::dealloc(o, std::alloc::Layout::from_size_align_unchecked(sz.max(1), 16)) }
}

#[no_mangle]
pub extern "C" fn lean_nat_big_succ(a: Obj) -> Obj {
    nat_obj(nat_big(a) + 1u32)
}
#[no_mangle]
pub extern "C" fn lean_big_uint64_to_nat(n: u64) -> Obj {
    nat_obj(BigUint::from(n))
}
#[no_mangle]
pub extern "C" fn lean_big_usize_to_nat(n: usize) -> Obj {
    nat_obj(BigUint::from(n))
}
#[no_mangle]
pub extern "C" fn lean_big_int64_to_int(n: i64) -> Obj {
    int_obj(BigInt::from(n))
}
#[no_mangle]
pub extern "C" fn lean_big_size_t_to_int(n: usize) -> Obj {
    int_obj(BigInt::from(n))
}
/// `Int.toNat`（擁有 a）：負數為 0。
#[no_mangle]
pub extern "C" fn lean_big_int_to_nat(a: Obj) -> Obj {
    let v = int_of(a);
    rt_dec(a);
    nat_obj(if v.is_negative() { BigUint::zero() } else { v.magnitude().clone() })
}

fn low_u64(v: &BigUint) -> u64 {
    v.to_u64_digits().first().copied().unwrap_or(0)
}
fn int_low_u64(v: &BigInt) -> u64 {
    // 二補數的低 64 位元
    let m = low_u64(v.magnitude());
    if v.is_negative() { m.wrapping_neg() } else { m }
}
#[no_mangle]
pub extern "C" fn lean_uint8_of_big_nat(a: Obj) -> u8 {
    low_u64(&nat_big(a)) as u8
}
#[no_mangle]
pub extern "C" fn lean_uint16_of_big_nat(a: Obj) -> u16 {
    low_u64(&nat_big(a)) as u16
}
#[no_mangle]
pub extern "C" fn lean_uint32_of_big_nat(a: Obj) -> u32 {
    low_u64(&nat_big(a)) as u32
}
#[no_mangle]
pub extern "C" fn lean_uint64_of_big_nat(a: Obj) -> u64 {
    low_u64(&nat_big(a))
}
#[no_mangle]
pub extern "C" fn lean_usize_of_big_nat(a: Obj) -> usize {
    low_u64(&nat_big(a)) as usize
}
#[no_mangle]
pub extern "C" fn lean_int8_of_big_int(a: Obj) -> i8 {
    int_low_u64(&int_of(a)) as i8
}
#[no_mangle]
pub extern "C" fn lean_int16_of_big_int(a: Obj) -> i16 {
    int_low_u64(&int_of(a)) as i16
}
#[no_mangle]
pub extern "C" fn lean_int32_of_big_int(a: Obj) -> i32 {
    int_low_u64(&int_of(a)) as i32
}
#[no_mangle]
pub extern "C" fn lean_int64_of_big_int(a: Obj) -> i64 {
    int_low_u64(&int_of(a)) as i64
}
#[no_mangle]
pub extern "C" fn lean_isize_of_big_int(a: Obj) -> isize {
    int_low_u64(&int_of(a)) as isize
}

#[no_mangle]
pub extern "C" fn lean_int_big_neg(a: Obj) -> Obj {
    int_obj(-int_of(a))
}
#[no_mangle]
pub extern "C" fn lean_int_big_add(a: Obj, b: Obj) -> Obj {
    int_obj(int_of(a) + int_of(b))
}
#[no_mangle]
pub extern "C" fn lean_int_big_sub(a: Obj, b: Obj) -> Obj {
    int_obj(int_of(a) - int_of(b))
}
#[no_mangle]
pub extern "C" fn lean_int_big_mul(a: Obj, b: Obj) -> Obj {
    int_obj(int_of(a) * int_of(b))
}
/// T 除法（向零截斷）；除以 0 為 0。
#[no_mangle]
pub extern "C" fn lean_int_big_div(a: Obj, b: Obj) -> Obj {
    let y = int_of(b);
    int_obj(if y.is_zero() { y } else { int_of(a) / y })
}
#[no_mangle]
pub extern "C" fn lean_int_big_div_exact(a: Obj, b: Obj) -> Obj {
    lean_int_big_div(a, b)
}
/// T 餘數（與被除數同號）；除以 0 為被除數。
#[no_mangle]
pub extern "C" fn lean_int_big_mod(a: Obj, b: Obj) -> Obj {
    let (x, y) = (int_of(a), int_of(b));
    int_obj(if y.is_zero() { x } else { x % y })
}
/// 歐幾里得除法：餘數非負。
#[no_mangle]
pub extern "C" fn lean_int_big_ediv(a: Obj, b: Obj) -> Obj {
    let (x, y) = (int_of(a), int_of(b));
    if y.is_zero() {
        return box_nat(0);
    }
    let r = x.mod_floor(&y.abs());
    int_obj((x - r) / y)
}
#[no_mangle]
pub extern "C" fn lean_int_big_emod(a: Obj, b: Obj) -> Obj {
    let (x, y) = (int_of(a), int_of(b));
    int_obj(if y.is_zero() { x } else { x.mod_floor(&y.abs()) })
}
#[no_mangle]
pub extern "C" fn lean_int_big_eq(a: Obj, b: Obj) -> bool {
    int_of(a) == int_of(b)
}
#[no_mangle]
pub extern "C" fn lean_int_big_le(a: Obj, b: Obj) -> bool {
    int_of(a) <= int_of(b)
}
#[no_mangle]
pub extern "C" fn lean_int_big_lt(a: Obj, b: Obj) -> bool {
    int_of(a) < int_of(b)
}
#[no_mangle]
pub extern "C" fn lean_int_big_nonneg(a: Obj) -> bool {
    int_of(a).sign() != Sign::Minus
}

// ───────────── 字串、陣列的慢速路徑 ─────────────

unsafe fn sbytes<'a>(s: Obj) -> &'a [u8] {
    std::slice::from_raw_parts((s + 32) as *const u8, rd(s, 8) as usize - 1)
}
#[no_mangle]
pub unsafe extern "C" fn lean_string_eq_cold(a: Obj, b: Obj) -> bool {
    sbytes(a) == sbytes(b)
}
#[no_mangle]
pub unsafe extern "C" fn lean_string_lt(a: Obj, b: Obj) -> bool {
    sbytes(a) < sbytes(b)
}
/// 在尾端加一個字元（擁有 s）。
#[no_mangle]
pub unsafe extern "C" fn lean_string_push_cold(s: Obj, c: u32) -> Obj {
    let mut t = string_of(s).to_string();
    t.push(char::from_u32(c).unwrap_or('A'));
    rt_dec(s);
    alloc_string(&t)
}
/// 從 UTF-8 首位元組 `c`（非 ASCII）解碼位置 i 的字元。
#[no_mangle]
pub unsafe extern "C" fn lean_string_utf8_get_fast_cold(p: *const u8, i: usize, size: usize, c: u8) -> u32 {
    let b = std::slice::from_raw_parts(p, size);
    let n = utf8_len(c);
    let mut v = (c as u32) & (0x7F >> n);
    for k in 1..n {
        v = (v << 6) | (b.get(i + k).copied().unwrap_or(0) as u32 & 0x3F);
    }
    v
}
fn utf8_len(c: u8) -> usize {
    if c & 0x80 == 0 {
        1
    } else if c & 0xE0 == 0xC0 {
        2
    } else if c & 0xF0 == 0xE0 {
        3
    } else if c & 0xF8 == 0xF0 {
        4
    } else {
        1
    }
}
#[no_mangle]
pub extern "C" fn lean_string_utf8_next_fast_cold(i: usize, c: u8) -> Obj {
    box_nat((i + utf8_len(c)) as u64)
}
/// 複製字串並設定容量（擁有 s）。
#[no_mangle]
pub unsafe extern "C" fn lean_copy_string_nonlinear(s: Obj, cap: usize) -> Obj {
    let size = rd(s, 8) as usize;
    let cap = cap.max(size);
    let o = alloc_raw(32 + cap);
    (o as *mut i32).write(1);
    ((o + 6) as *mut u8).write(0);
    ((o + 7) as *mut u8).write(TAG_STRING);
    wr(o, 8, size as u64);
    wr(o, 16, cap as u64);
    wr(o, 24, rd(s, 24));
    std::ptr::copy_nonoverlapping((s + 32) as *const u8, (o + 32) as *mut u8, size);
    rt_dec(s);
    o
}
/// 複製純量陣列並設定容量（擁有 a）；元素大小在 m_other。
#[no_mangle]
pub unsafe extern "C" fn lean_copy_sarray_nonlinear(a: Obj, cap: usize) -> Obj {
    let esz = ((a + 6) as *const u8).read().max(1) as usize;
    let size = rd(a, 8) as usize;
    let cap = cap.max(size);
    let o = alloc_raw(24 + esz * cap);
    (o as *mut i32).write(1);
    ((o + 6) as *mut u8).write(esz as u8);
    ((o + 7) as *mut u8).write(crate::prim::TAG_SARRAY);
    wr(o, 8, size as u64);
    wr(o, 16, cap as u64);
    std::ptr::copy_nonoverlapping((a + 24) as *const u8, (o + 24) as *mut u8, esz * size);
    rt_dec(a);
    o
}
/// 複製物件陣列（擁有 a）；`expand` 時容量加倍。
#[no_mangle]
pub unsafe extern "C" fn lean_copy_expand_array_nonlinear(a: Obj, expand: bool) -> Obj {
    let size = rd(a, 8) as usize;
    let cap = rd(a, 16) as usize;
    let ncap = if expand { (cap * 2).max(size + 1) } else { cap.max(size) };
    let o = alloc_array(ncap);
    for i in 0..size as u64 {
        let e = rd(a, 24 + 8 * i);
        rt_inc(e, 1);
        wr(o, 24 + 8 * i, e);
    }
    wr(o, 8, size as u64);
    rt_dec(a);
    o
}
#[no_mangle]
pub unsafe extern "C" fn lean_sarray_eq_cold(a: Obj, b: Obj) -> bool {
    let esz = ((a + 6) as *const u8).read().max(1) as usize;
    let n = rd(a, 8) as usize * esz;
    n == rd(b, 8) as usize * esz
        && std::slice::from_raw_parts((a + 24) as *const u8, n) == std::slice::from_raw_parts((b + 24) as *const u8, n)
}
#[no_mangle]
pub unsafe extern "C" fn lean_byte_array_lt(a: Obj, b: Obj) -> bool {
    let sa = std::slice::from_raw_parts((a + 24) as *const u8, rd(a, 8) as usize);
    let sb = std::slice::from_raw_parts((b + 24) as *const u8, rd(b, 8) as usize);
    sa < sb
}
/// 陣列索引越界（擁有預設值）：印出 Lean 的 panic 訊息並回傳預設值。
#[no_mangle]
pub extern "C" fn lean_array_get_panic(def: Obj) -> Obj {
    eprintln!("PANIC: index out of bounds");
    def
}
#[no_mangle]
pub extern "C" fn lean_array_set_panic(a: Obj, v: Obj) -> Obj {
    eprintln!("PANIC: index out of bounds");
    rt_dec(v);
    a
}
#[no_mangle]
pub extern "C" fn lean_float_isnan(a: f64) -> u8 {
    a.is_nan() as u8
}
#[no_mangle]
pub extern "C" fn lean_float32_isnan(a: f32) -> u8 {
    a.is_nan() as u8
}

// ───────────── Thunk 與 Task ─────────────

/// Thunk（tag 251）：值 @8、閉包 @16。第一次取值時計算並快取（回傳借用的值）。
#[no_mangle]
pub unsafe extern "C" fn lean_thunk_get_core(t: Obj) -> Obj {
    // Lean 執行期模式：thunk 可能被多個執行緒同時取值，由 Lean 處理同步並標記結果為多執行緒物件
    if crate::leanmode::enabled() {
        return (crate::leanmode::rt().thunk_get_core)(t);
    }
    if rc_of(t) >= 0 {
        let c = rd(t, 16);
        wr(t, 16, 0);
        let v = apply_vec(c, &[box_nat(0)]);
        wr(t, 8, v);
        return v;
    }
    // 跨執行緒的 thunk（v1.36）：搶到閉包的執行緒負責計算，其他執行緒等值出現
    use std::sync::atomic::{AtomicU64, Ordering};
    let val = &*((t + 8) as *const AtomicU64);
    let clo = &*((t + 16) as *const AtomicU64);
    let c = clo.swap(0, Ordering::AcqRel);
    if c != 0 {
        let v = apply_vec(c, &[box_nat(0)]);
        mark_mt(v);
        val.store(v, Ordering::Release);
        return v;
    }
    loop {
        let v = val.load(Ordering::Acquire);
        if v != 0 {
            return v;
        }
        std::thread::yield_now();
    }
}
/// ruolean 的 Task（見 `task.rs`）：等待並回傳借用的結果。
#[no_mangle]
pub unsafe extern "C" fn lean_task_get(t: Obj) -> Obj {
    if crate::leanmode::enabled() {
        return (crate::leanmode::rt().task_get)(t);
    }
    task_wait(t)
}
#[no_mangle]
pub extern "C" fn lean_task_spawn_core(c: Obj, prio: u32, keep: bool) -> Obj {
    if crate::leanmode::enabled() {
        return unsafe { (crate::leanmode::rt().task_spawn_core)(c, prio, keep) };
    }
    crate::task::spawn_task(&[c], move || apply_vec(c, &[box_nat(0)]))
}
#[no_mangle]
pub extern "C" fn lean_task_map_core(f: Obj, t: Obj, prio: u32, sync: bool, keep: bool) -> Obj {
    if crate::leanmode::enabled() {
        return unsafe { (crate::leanmode::rt().task_map_core)(f, t, prio, sync, keep) };
    }
    crate::task::spawn_task(&[f, t], move || unsafe { apply_vec(f, &[crate::task::get_own(t)]) })
}
#[no_mangle]
pub extern "C" fn lean_task_bind_core(x: Obj, f: Obj, prio: u32, sync: bool, keep: bool) -> Obj {
    if crate::leanmode::enabled() {
        return unsafe { (crate::leanmode::rt().task_bind_core)(x, f, prio, sync, keep) };
    }
    crate::task::spawn_task(&[f, x], move || unsafe { crate::task::get_own(apply_vec(f, &[crate::task::get_own(x)])) })
}
