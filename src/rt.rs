//! 執行期的物件模型，佈局與 `lean.h` 相同：
//!
//! ```text
//! 物件標頭（8 位元組）：rc:i32 | cs_sz:u16 | other:u8 | tag:u8
//! 建構子：欄位 m_objs[i] 在 +8+8i；純量區接在物件欄位之後
//! 閉包（tag 245）：fun @8, arity:u16 @16, num_fixed:u16 @18, 固定參數 @24+8i
//! 陣列（tag 246）：size @8, capacity @16, 元素 @24+8i
//! 字串（tag 249）：size(含 NUL) @8, capacity @16, 字元數 @24, 位元組 @32
//! 裝箱純量：值 = (n << 1) | 1
//! ```
//!
//! 每個物件前面有 8 位元組的前綴記錄整塊大小，釋放時用得到。
//! `rc == 0` 表示持久物件（常數、永不釋放），inc/dec 對它無作用。

use std::alloc::{alloc, dealloc, Layout};
use std::sync::atomic::{AtomicI32, Ordering};
use std::cell::RefCell;

thread_local! {
    /// 目前待處理的執行期錯誤（同一執行緒內，第一個錯誤優先）。
    static PENDING: RefCell<Option<String>> = const { RefCell::new(None) };
    /// 標準輸出的擷取緩衝區（測試用；None 表示直接輸出）。
    static STDOUT_CAPTURE: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// 開始擷取標準輸出（測試用）。
pub fn begin_stdout_capture() {
    STDOUT_CAPTURE.with(|c| *c.borrow_mut() = Some(String::new()));
}

/// 結束擷取，回傳擷取到的內容。
pub fn end_stdout_capture() -> String {
    STDOUT_CAPTURE.with(|c| c.borrow_mut().take().unwrap_or_default())
}

/// 寫入標準輸出（若有擷取則寫入緩衝區）。
pub fn write_stdout(text: &str) {
    let captured = STDOUT_CAPTURE.with(|c| {
        if let Some(buf) = c.borrow_mut().as_mut() {
            buf.push_str(text);
            true
        } else {
            false
        }
    });
    if !captured {
        print!("{text}");
    }
}

/// 把待處理的錯誤具體化成 Lean 的 IO 錯誤結果，並清除旗標（供 try/catch 攔截）。
/// `error_cidx` 是結果型別 error 分支的建構子編號（`EStateM.Result.error` 或 `EST.Out.error`）。
pub extern "C" fn rt_take_io_error(error_cidx: u64) -> u64 {
    let msg = take_error().unwrap_or_else(|| "未知的執行期錯誤".to_string());
    io_error_result(&msg, error_cidx)
}

/// 所有執行緒中「有待處理錯誤」的執行緒數。生成的程式碼在每次呼叫後先讀這個值
///（一次記憶體讀取），只有非零時才呼叫 `rt_pending` 查詢本執行緒的旗標。
pub static PENDING_ANY: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// 設定執行期錯誤。之後生成的程式碼會在每次呼叫後檢查旗標並逐層回傳。
pub fn raise(msg: impl Into<String>) {
    PENDING.with(|p| {
        let mut p = p.borrow_mut();
        if p.is_none() {
            *p = Some(msg.into());
            PENDING_ANY.fetch_add(1, Ordering::SeqCst);
        }
    });
}

/// 取出並清除待處理的錯誤。
pub fn take_error() -> Option<String> {
    let e = PENDING.with(|p| p.borrow_mut().take());
    if e.is_some() {
        PENDING_ANY.fetch_sub(1, Ordering::SeqCst);
    }
    e
}

/// 是否有待處理的錯誤（不取出）。
pub fn has_error() -> bool {
    PENDING.with(|p| p.borrow().is_some())
}

/// 旗標是否已設定（生成的程式碼呼叫）。
pub extern "C" fn rt_pending() -> u64 {
    PENDING.with(|p| p.borrow().is_some() as u64)
}

/// 由生成的程式碼觸發錯誤（例如不可達的分支）。
pub extern "C" fn rt_fail(ptr: u64, len: u64) {
    let bytes = unsafe { std::slice::from_raw_parts(ptr as *const u8, len as usize) };
    raise(String::from_utf8_lossy(bytes).into_owned());
}

/// 把錯誤轉成 Lean 的 IO 錯誤結果：`EStateM.Result.error (IO.Error.userError msg)`
/// 或 4.36 的 `EST.Out.error (IO.Error.userError msg)`（world 是 Void，執行期被消去）。
pub fn io_error_result(msg: &str, error_cidx: u64) -> u64 {
    unsafe {
        let err = alloc_ctor(18, 1, 0); // IO.Error.userError 的建構子編號為 18
        wr(err, 8, alloc_string(msg));
        let r = alloc_ctor(error_cidx as u8, 1, 0);
        wr(r, 8, err);
        r
    }
}

/// 若有待處理的錯誤，把它轉成 IO 錯誤結果；否則原樣回傳 `result`。
pub fn finish_io(result: u64, world: u64) -> u64 {
    match take_error() {
        Some(msg) => io_error_result(&msg, world),
        None => result,
    }
}

pub const MAX_CTOR_TAG: u8 = 244;
pub const TAG_CLOSURE: u8 = 245;
pub const TAG_ARRAY: u8 = 246;
pub const TAG_STRING: u8 = 249;
pub const TAG_MPZ: u8 = 250;
/// Task 物件（與 lean.h 的 LeanTask 相同編號）；欄位 @8 是 `Box<TaskState>` 的指標。
pub const TAG_TASK: u8 = 252;
/// Thunk 物件（lean.h 的 LeanThunk）。
pub const TAG_THUNK: u8 = 251;
const PREFIX: usize = 8;
pub const MAX_SMALL_NAT: u64 = (1u64 << 63) - 1;

pub fn fatal(msg: &str) -> ! {
    eprintln!("ruolean 執行期錯誤: {msg}");
    std::process::exit(101)
}

#[inline]
pub fn is_scalar(o: u64) -> bool {
    o & 1 == 1
}
#[inline]
pub fn box_nat(n: u64) -> u64 {
    (n << 1) | 1
}
#[inline]
pub fn unbox(o: u64) -> u64 {
    o >> 1
}

#[inline]
pub unsafe fn rd(o: u64, off: u64) -> u64 {
    ((o + off) as *const u64).read()
}
#[inline]
pub unsafe fn wr(o: u64, off: u64, v: u64) {
    ((o + off) as *mut u64).write(v)
}
#[inline]
pub unsafe fn rc_of(o: u64) -> i32 {
    (o as *const i32).read()
}
#[inline]
unsafe fn set_rc(o: u64, rc: i32) {
    // Relaxed 即可：同步由上層（mutex、channel）保證，這裡只求計數本身的原子性
    let a = &mut *(o as *mut std::sync::atomic::AtomicI32);
    a.store(rc, std::sync::atomic::Ordering::Relaxed)
}
#[inline]
pub unsafe fn tag_of(o: u64) -> u8 {
    ((o + 7) as *const u8).read()
}
#[inline]
pub unsafe fn other_of(o: u64) -> u8 {
    ((o + 6) as *const u8).read()
}
#[inline]
unsafe fn set_hdr(o: u64, rc: i32, cs: u16, other: u8, tag: u8) {
    (o as *mut i32).write(rc);
    ((o + 4) as *mut u16).write(cs);
    ((o + 6) as *mut u8).write(other);
    ((o + 7) as *mut u8).write(tag);
}

/// 配置一塊 `size` 位元組的物件（不含前綴），回傳物件位址（標頭已設為 tag）。
pub unsafe fn alloc_ctor_raw(tag: u8, size: usize) -> u64 {
    let size = round8(size);
    let o = alloc_obj(size);
    set_hdr(o, 1, 0, 0, tag);
    o
}

/// 配置一塊 `size` 位元組的物件（不含前綴），回傳物件位址。
/// 小物件（含前綴 ≤ 256 位元組）先從本執行緒的空閒串列取用，避免每次都進系統配置器。
unsafe fn alloc_obj(size: usize) -> u64 {
    if crate::leanmode::enabled() {
        // Lean 執行期模式：用 Lean 的配置器（沒有大小前綴）
        #[cfg(any(debug_assertions, feature = "rc-debug"))]
        LIVE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        return crate::leanmode::alloc(size);
    }
    let total = size + PREFIX;
    let base = if total <= SMALL_MAX {
        let cls = total / 8;
        let head = FREE.with(|f| {
            let h = f[cls].get();
            if h != 0 {
                // 空閒區塊的下一個指標存在前綴之後
                f[cls].set(((h + PREFIX) as *const usize).read());
            }
            h
        });
        if head != 0 {
            head as *mut u8
        } else {
            alloc(Layout::from_size_align(total, 8).expect("layout"))
        }
    } else {
        alloc(Layout::from_size_align(total, 8).expect("layout"))
    };
    if base.is_null() {
        fatal("記憶體不足");
    }
    (base as *mut usize).write(total);
    #[cfg(any(debug_assertions, feature = "rc-debug"))]
    LIVE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    base as u64 + PREFIX as u64
}

/// 小物件的上限（含前綴）與各大小類別的空閒串列（每 8 位元組一類）。
const SMALL_MAX: usize = 256;
thread_local! {
    static FREE: [std::cell::Cell<usize>; SMALL_MAX / 8 + 1] =
        const { [const { std::cell::Cell::new(0) }; SMALL_MAX / 8 + 1] };
}

/// 存活物件數（RC 除錯模式：debug 組建或 `rc-debug` feature）。
#[cfg(any(debug_assertions, feature = "rc-debug"))]
static LIVE: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);

/// 給 lean.h 編譯的 C 程式用的原始配置（`lean_alloc_small_object_core` / `lean_alloc_object`）：
/// 只配置記憶體並設 `m_cs_sz`，標頭其餘部分由呼叫端（`lean_set_st_header`）設定。
pub unsafe fn alloc_raw(size: usize) -> u64 {
    if crate::leanmode::enabled() {
        return crate::leanmode::alloc(size); // m_cs_sz 由 Lean 設定
    }
    let o = alloc_obj(round8(size));
    set_hdr(o, 0, if size <= u16::MAX as usize { size as u16 } else { 0 }, 0, 0);
    o
}

/// 只釋放物件本身的記憶體（`lean_free_object`）。
pub unsafe fn free_raw(o: u64) {
    free_obj(o)
}

/// 目前存活的堆積物件數；未開啟 RC 除錯模式時回傳 `None`。
/// 用於偵測洩漏（數字持續上升）與重複釋放（數字低於預期）。
pub fn live_objects() -> Option<i64> {
    #[cfg(any(debug_assertions, feature = "rc-debug"))]
    return Some(LIVE.load(std::sync::atomic::Ordering::Relaxed));
    #[cfg(not(any(debug_assertions, feature = "rc-debug")))]
    None
}

unsafe fn free_obj(o: u64) {
    if crate::leanmode::enabled() {
        #[cfg(any(debug_assertions, feature = "rc-debug"))]
        LIVE.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
        (crate::leanmode::rt().free_object)(o);
        return;
    }
    let base = (o - PREFIX as u64) as *mut u8;
    let total = (base as *const usize).read();
    #[cfg(any(debug_assertions, feature = "rc-debug"))]
    LIVE.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
    if total <= SMALL_MAX {
        // 放回本執行緒的空閒串列（在其他執行緒釋放也沒關係：區塊大小由前綴決定）
        let cls = total / 8;
        FREE.with(|f| {
            ((base as usize + PREFIX) as *mut usize).write(f[cls].get());
            f[cls].set(base as usize);
        });
        return;
    }
    dealloc(base, Layout::from_size_align(total, 8).expect("layout"));
}

fn round8(n: usize) -> usize {
    (n + 7) & !7
}

/// 建立建構子物件：`num_objs` 個物件欄位（尚未設值）與 `ssz` 位元組的純量區。
pub unsafe fn alloc_ctor(tag: u8, num_objs: u32, ssz: u32) -> u64 {
    let size = round8(8 + 8 * num_objs as usize + ssz as usize);
    let o = alloc_obj(size);
    set_hdr(o, 1, size as u16, num_objs as u8, tag);
    o
}

pub unsafe fn alloc_closure(fun: u64, arity: u16, nfixed: u16) -> u64 {
    let size = 24 + 8 * nfixed as usize;
    let o = alloc_obj(size);
    set_hdr(o, 1, 0, 0, TAG_CLOSURE);
    wr(o, 8, fun);
    ((o + 16) as *mut u16).write(arity);
    ((o + 18) as *mut u16).write(nfixed);
    o
}

pub unsafe fn closure_fixed(o: u64) -> usize {
    ((o + 18) as *const u16).read() as usize
}

pub unsafe fn alloc_array(cap: usize) -> u64 {
    let o = alloc_obj(24 + 8 * cap);
    set_hdr(o, 1, 0, 0, TAG_ARRAY);
    wr(o, 8, 0);
    wr(o, 16, cap as u64);
    o
}

pub unsafe fn alloc_string(s: &str) -> u64 {
    let bytes = s.as_bytes();
    let payload = round8(32 + bytes.len() + 1);
    let o = alloc_obj(payload);
    set_hdr(o, 1, 0, 0, TAG_STRING);
    wr(o, 8, bytes.len() as u64 + 1);
    wr(o, 16, bytes.len() as u64 + 1);
    wr(o, 24, s.chars().count() as u64);
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), (o + 32) as *mut u8, bytes.len());
    ((o + 32 + bytes.len() as u64) as *mut u8).write(0);
    o
}

/// 讀取字串物件的內容（呼叫端須保證物件存活）。
pub unsafe fn string_of<'a>(o: u64) -> &'a str {
    let size = rd(o, 8) as usize;
    let bytes = std::slice::from_raw_parts((o + 32) as *const u8, size - 1);
    std::str::from_utf8_unchecked(bytes)
}

// ───────────────────── 引用計數 ─────────────────────

/// 把一個物件交給釋放流程：先收集子值，再釋放自身；子值 rc 降到 0 時加入堆疊。
unsafe fn release(root: u64) {
    let mut stack = vec![root];
    let mut kids: Vec<u64> = Vec::new();
    while let Some(o) = stack.pop() {
        kids.clear();
        let tag = tag_of(o);
        if tag <= MAX_CTOR_TAG {
            for i in 0..other_of(o) as u64 {
                kids.push(rd(o, 8 + 8 * i));
            }
        } else if tag == TAG_CLOSURE {
            for i in 0..closure_fixed(o) as u64 {
                kids.push(rd(o, 24 + 8 * i));
            }
        } else if tag == TAG_ARRAY {
            for i in 0..rd(o, 8) {
                kids.push(rd(o, 24 + 8 * i));
            }
        } else if tag == crate::io::TAG_EXTERNAL {
            // 外部物件：執行類別的 finalize（例如關閉檔案）
            crate::io::finalize_external(o);
        } else if tag == TAG_THUNK {
            // lean.h 的 Thunk：值 @8、閉包 @16（未計算/已計算時其中一個為 0）
            for off in [8, 16] {
                let k = rd(o, off);
                if k != 0 {
                    kids.push(k);
                }
            }
        } else if tag == TAG_TASK {
            // 最後一個引用：工作執行緒已結束（它持有一個引用），取出結果值
            let st = Box::from_raw(rd(o, 8) as *mut TaskState);
            if let Some(v) = st.value.into_inner().unwrap_or_else(|e| e.into_inner()) {
                kids.push(v);
            }
        }
        free_obj(o);
        for &c in &kids {
            if c != 0 && !is_scalar(c) && drop_ref(c) {
                stack.push(c);
            }
        }
    }
}

/// RC 除錯模式下檢查空指標（正常組建不在熱路徑上做這個檢查）。
#[inline(always)]
fn check_null(o: u64, what: &str) {
    #[cfg(any(debug_assertions, feature = "rc-debug"))]
    if o == 0 {
        eprintln!("{what}(null)!\n{}", std::backtrace::Backtrace::force_capture());
        std::process::abort();
    }
    let _ = (o, what);
}

pub extern "C" fn rt_inc(o: u64, n: u64) {
    check_null(o, "rt_inc");
    if is_scalar(o) {
        return;
    }
    unsafe {
        // 原子 RC：物件可能跨執行緒共享（GUI 派送、背景工作）；rc 0 = 永久物件
        let a = &*(o as *const AtomicI32);
        let rc = a.load(Ordering::Relaxed);
        if rc > 0 {
            a.fetch_add(n as i32, Ordering::Relaxed);
        } else if rc < 0 {
            // Lean 的多執行緒物件：計數是負的，增加引用 = 減
            a.fetch_sub(n as i32, Ordering::Relaxed);
        }
    }
}

/// 放掉一個引用；回傳 true 表示這是最後一個引用、呼叫端應釋放物件。
/// 以 fetch_sub 判斷，兩個執行緒同時放掉時恰好一方負責釋放。
#[inline]
unsafe fn drop_ref(o: u64) -> bool {
    let a = &*(o as *const AtomicI32);
    match a.load(Ordering::Relaxed) {
        rc if rc <= 0 => false, // 永久物件
        1 => true,              // 唯一擁有者：其他執行緒不可能同時持有
        _ => {
            if a.fetch_sub(1, Ordering::Release) == 1 {
                std::sync::atomic::fence(Ordering::Acquire);
                true
            } else {
                false
            }
        }
    }
}

/// 引用計數已由呼叫端（JIT 的原子減法）降到 0：直接釋放。
/// Lean 執行期模式：交給 Lean 釋放（`lean_dec_ref_cold`，認得所有 Lean 物件種類與多執行緒計數）。
#[inline]
fn lean_mode_dec(o: u64) -> bool {
    if !crate::leanmode::enabled() {
        return false;
    }
    unsafe {
        let a = &*(o as *const AtomicI32);
        let rc = a.load(Ordering::Relaxed);
        if rc == 0 {
            return true;
        }
        if rc < 0 || rc == 1 {
            (crate::leanmode::rt().dec_ref_cold)(o);
        } else if a.fetch_sub(1, Ordering::Release) == 1 {
            std::sync::atomic::fence(Ordering::Acquire);
            a.store(1, Ordering::Relaxed);
            (crate::leanmode::rt().dec_ref_cold)(o);
        }
    }
    true
}

pub extern "C" fn rt_release(o: u64) {
    if crate::leanmode::enabled() {
        // JIT 的原子減法已把計數減到 0：恢復成 1 再交給 Lean
        unsafe { (*(o as *const AtomicI32)).store(1, Ordering::Relaxed) };
        unsafe { (crate::leanmode::rt().dec_ref_cold)(o) };
        return;
    }
    std::sync::atomic::fence(Ordering::Acquire);
    unsafe { release(o) }
}

pub extern "C" fn rt_dec(o: u64) {
    check_null(o, "rt_dec");
    if is_scalar(o) || lean_mode_dec(o) {
        return;
    }
    unsafe {
        if drop_ref(o) {
            release(o);
        }
    }
}

/// 只釋放物件本身，不處理子值（對應 `lean_free_object`）。
/// IR 的 `del x`：直接釋放物件本身（欄位已由 reset 處理）。`at` 是所在函式名（C 字串）。
/// 4.36 的 reset/reuse 在物件共享時會把 `◾`（裝箱的 0）傳進 join point 後照樣 `del`，
/// 所以純量必須是無作用。
pub extern "C" fn rt_del(o: u64, at: u64) {
    #[cfg(any(debug_assertions, feature = "rc-debug"))]
    if o == 0 {
        let f = unsafe { std::ffi::CStr::from_ptr(at as *const std::ffi::c_char) };
        eprintln!("rt_del(0x{o:x})：不是堆積物件（在 {f:?}）");
        std::process::abort();
    }
    let _ = at;
    if is_scalar(o) {
        return;
    }
    unsafe { free_obj(o) }
}

/// 把所有可達物件標記為持久（rc = 0）。
pub extern "C" fn rt_mark_persistent(o: u64) {
    let mut stack = vec![o];
    while let Some(x) = stack.pop() {
        if x == 0 || is_scalar(x) {
            continue;
        }
        unsafe {
            if rc_of(x) == 0 {
                continue;
            }
            set_rc(x, 0);
            let tag = tag_of(x);
            if tag <= MAX_CTOR_TAG {
                for i in 0..other_of(x) as u64 {
                    stack.push(rd(x, 8 + 8 * i));
                }
            } else if tag == TAG_CLOSURE {
                for i in 0..closure_fixed(x) as u64 {
                    stack.push(rd(x, 24 + 8 * i));
                }
            } else if tag == TAG_ARRAY {
                for i in 0..rd(x, 8) {
                    stack.push(rd(x, 24 + 8 * i));
                }
            } else if tag == TAG_THUNK {
                for off in [8, 16] {
                    let k = rd(x, off);
                    if k != 0 {
                        stack.push(k);
                    }
                }
            }
        }
    }
}

// ───────────────────── IR 直接呼叫的輔助函式 ─────────────────────

pub extern "C" fn rt_alloc_ctor(tag: u64, num_objs: u64, ssz: u64) -> u64 {
    unsafe { alloc_ctor(tag as u8, num_objs as u32, ssz as u32) }
}

/// `reset n x`：獨占時釋放前 n 個欄位並保留 x 供 reuse；否則減少計數並回傳 box(0)。
pub extern "C" fn rt_reset(o: u64, n: u64) -> u64 {
    if is_scalar(o) {
        return box_nat(0);
    }
    unsafe {
        if rc_of(o) == 1 {
            for i in 0..n {
                rt_dec(rd(o, 8 + 8 * i));
            }
            o
        } else {
            rt_dec(o);
            box_nat(0)
        }
    }
}

/// `reuse x in ctor`：x 是 box(0) 就配置新物件，否則原地重用（必要時更新標籤）。
pub extern "C" fn rt_reuse(o: u64, tag: u64, num_objs: u64, ssz: u64, update: u64) -> u64 {
    if is_scalar(o) {
        return rt_alloc_ctor(tag, num_objs, ssz);
    }
    if update != 0 {
        unsafe { ((o + 7) as *mut u8).write(tag as u8) }
    }
    o
}

pub extern "C" fn rt_closure(fun: u64, arity: u64, nfixed: u64) -> u64 {
    unsafe { alloc_closure(fun, arity as u16, nfixed as u16) }
}

/// `ap f args`：`args` 指向連續的 `n` 個 u64。
pub extern "C" fn rt_apply(f: u64, n: u64, args: u64) -> u64 {
    let argv: Vec<u64> = (0..n)
        .map(|i| unsafe { ((args + 8 * i) as *const u64).read() })
        .collect();
    apply_vec(f, &argv)
}

pub fn apply_vec(f: u64, args: &[u64]) -> u64 {
    unsafe {
        let fun = rd(f, 8);
        let arity = ((f + 16) as *const u16).read() as usize;
        let nfixed = closure_fixed(f);
        let total = nfixed + args.len();
        // 常見情況（參數 ≤ 16）用堆疊緩衝區，不在每次套用時配置 Vec
        let mut buf = [0u64; 16];
        let mut heap: Vec<u64> = Vec::new();
        let all: &mut [u64] = if total <= buf.len() {
            &mut buf[..total]
        } else {
            heap.resize(total, 0);
            &mut heap
        };
        for (i, slot) in all.iter_mut().enumerate().take(nfixed) {
            let a = rd(f, 24 + 8 * i as u64);
            rt_inc(a, 1);
            *slot = a;
        }
        all[nfixed..].copy_from_slice(args);
        rt_dec(f);
        if total == arity {
            call_fn(fun, all)
        } else if total < arity {
            let c = alloc_closure(fun, arity as u16, total as u16);
            for (i, &a) in all.iter().enumerate() {
                wr(c, 24 + 8 * i as u64, a);
            }
            c
        } else {
            let r = call_fn(fun, &all[..arity]);
            apply_vec(r, &all[arity..])
        }
    }
}

/// 以 n 個物件參數呼叫函式指標。閉包的目標函式一律接受並回傳物件。
unsafe fn call_fn(fun: u64, a: &[u64]) -> u64 {
    let p = fun as usize;
    // 閉包的目標函式：一律逐一傳遞參數（ruolean 編譯的函式即使超過 16 個參數也是逐一接收；
    // 參數超過 16 個的宣告不會連到 libleanshared 的原生版本，所以不會遇到 Lean 的「參數陣列」慣例）
    match a.len() {
        1 => std::mem::transmute::<usize, extern "C" fn(u64) -> u64>(p)(a[0]),
        2 => std::mem::transmute::<usize, extern "C" fn(u64, u64) -> u64>(p)(a[0], a[1]),
        3 => std::mem::transmute::<usize, extern "C" fn(u64, u64, u64) -> u64>(p)(a[0], a[1], a[2]),
        4 => std::mem::transmute::<usize, extern "C" fn(u64, u64, u64, u64) -> u64>(p)(a[0], a[1], a[2], a[3]),
        5 => std::mem::transmute::<usize, extern "C" fn(u64, u64, u64, u64, u64) -> u64>(p)(a[0], a[1], a[2], a[3], a[4]),
        6 => std::mem::transmute::<usize, extern "C" fn(u64, u64, u64, u64, u64, u64) -> u64>(p)(a[0], a[1], a[2], a[3], a[4], a[5]),
        7 => std::mem::transmute::<usize, extern "C" fn(u64, u64, u64, u64, u64, u64, u64) -> u64>(p)(a[0], a[1], a[2], a[3], a[4], a[5], a[6]),
        8 => std::mem::transmute::<usize, extern "C" fn(u64, u64, u64, u64, u64, u64, u64, u64) -> u64>(p)(a[0], a[1], a[2], a[3], a[4], a[5], a[6], a[7]),
        9 => std::mem::transmute::<usize, extern "C" fn(u64, u64, u64, u64, u64, u64, u64, u64, u64) -> u64>(p)(a[0], a[1], a[2], a[3], a[4], a[5], a[6], a[7], a[8]),
        10 => std::mem::transmute::<usize, extern "C" fn(u64, u64, u64, u64, u64, u64, u64, u64, u64, u64) -> u64>(p)(a[0], a[1], a[2], a[3], a[4], a[5], a[6], a[7], a[8], a[9]),
        11 => std::mem::transmute::<usize, extern "C" fn(u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64) -> u64>(p)(a[0], a[1], a[2], a[3], a[4], a[5], a[6], a[7], a[8], a[9], a[10]),
        12 => std::mem::transmute::<usize, extern "C" fn(u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64) -> u64>(p)(a[0], a[1], a[2], a[3], a[4], a[5], a[6], a[7], a[8], a[9], a[10], a[11]),
        13 => std::mem::transmute::<usize, extern "C" fn(u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64) -> u64>(p)(a[0], a[1], a[2], a[3], a[4], a[5], a[6], a[7], a[8], a[9], a[10], a[11], a[12]),
        14 => std::mem::transmute::<usize, extern "C" fn(u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64) -> u64>(p)(a[0], a[1], a[2], a[3], a[4], a[5], a[6], a[7], a[8], a[9], a[10], a[11], a[12], a[13]),
        15 => std::mem::transmute::<usize, extern "C" fn(u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64) -> u64>(p)(a[0], a[1], a[2], a[3], a[4], a[5], a[6], a[7], a[8], a[9], a[10], a[11], a[12], a[13], a[14]),
        16 => std::mem::transmute::<usize, extern "C" fn(u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64) -> u64>(p)(a[0], a[1], a[2], a[3], a[4], a[5], a[6], a[7], a[8], a[9], a[10], a[11], a[12], a[13], a[14], a[15]),
        17 => std::mem::transmute::<usize, extern "C" fn(u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64) -> u64>(p)(a[0], a[1], a[2], a[3], a[4], a[5], a[6], a[7], a[8], a[9], a[10], a[11], a[12], a[13], a[14], a[15], a[16]),
        18 => std::mem::transmute::<usize, extern "C" fn(u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64) -> u64>(p)(a[0], a[1], a[2], a[3], a[4], a[5], a[6], a[7], a[8], a[9], a[10], a[11], a[12], a[13], a[14], a[15], a[16], a[17]),
        19 => std::mem::transmute::<usize, extern "C" fn(u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64) -> u64>(p)(a[0], a[1], a[2], a[3], a[4], a[5], a[6], a[7], a[8], a[9], a[10], a[11], a[12], a[13], a[14], a[15], a[16], a[17], a[18]),
        20 => std::mem::transmute::<usize, extern "C" fn(u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64) -> u64>(p)(a[0], a[1], a[2], a[3], a[4], a[5], a[6], a[7], a[8], a[9], a[10], a[11], a[12], a[13], a[14], a[15], a[16], a[17], a[18], a[19]),
        21 => std::mem::transmute::<usize, extern "C" fn(u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64) -> u64>(p)(a[0], a[1], a[2], a[3], a[4], a[5], a[6], a[7], a[8], a[9], a[10], a[11], a[12], a[13], a[14], a[15], a[16], a[17], a[18], a[19], a[20]),
        22 => std::mem::transmute::<usize, extern "C" fn(u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64) -> u64>(p)(a[0], a[1], a[2], a[3], a[4], a[5], a[6], a[7], a[8], a[9], a[10], a[11], a[12], a[13], a[14], a[15], a[16], a[17], a[18], a[19], a[20], a[21]),
        23 => std::mem::transmute::<usize, extern "C" fn(u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64) -> u64>(p)(a[0], a[1], a[2], a[3], a[4], a[5], a[6], a[7], a[8], a[9], a[10], a[11], a[12], a[13], a[14], a[15], a[16], a[17], a[18], a[19], a[20], a[21], a[22]),
        24 => std::mem::transmute::<usize, extern "C" fn(u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64) -> u64>(p)(a[0], a[1], a[2], a[3], a[4], a[5], a[6], a[7], a[8], a[9], a[10], a[11], a[12], a[13], a[14], a[15], a[16], a[17], a[18], a[19], a[20], a[21], a[22], a[23]),
        25 => std::mem::transmute::<usize, extern "C" fn(u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64) -> u64>(p)(a[0], a[1], a[2], a[3], a[4], a[5], a[6], a[7], a[8], a[9], a[10], a[11], a[12], a[13], a[14], a[15], a[16], a[17], a[18], a[19], a[20], a[21], a[22], a[23], a[24]),
        26 => std::mem::transmute::<usize, extern "C" fn(u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64) -> u64>(p)(a[0], a[1], a[2], a[3], a[4], a[5], a[6], a[7], a[8], a[9], a[10], a[11], a[12], a[13], a[14], a[15], a[16], a[17], a[18], a[19], a[20], a[21], a[22], a[23], a[24], a[25]),
        27 => std::mem::transmute::<usize, extern "C" fn(u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64) -> u64>(p)(a[0], a[1], a[2], a[3], a[4], a[5], a[6], a[7], a[8], a[9], a[10], a[11], a[12], a[13], a[14], a[15], a[16], a[17], a[18], a[19], a[20], a[21], a[22], a[23], a[24], a[25], a[26]),
        28 => std::mem::transmute::<usize, extern "C" fn(u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64) -> u64>(p)(a[0], a[1], a[2], a[3], a[4], a[5], a[6], a[7], a[8], a[9], a[10], a[11], a[12], a[13], a[14], a[15], a[16], a[17], a[18], a[19], a[20], a[21], a[22], a[23], a[24], a[25], a[26], a[27]),
        29 => std::mem::transmute::<usize, extern "C" fn(u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64) -> u64>(p)(a[0], a[1], a[2], a[3], a[4], a[5], a[6], a[7], a[8], a[9], a[10], a[11], a[12], a[13], a[14], a[15], a[16], a[17], a[18], a[19], a[20], a[21], a[22], a[23], a[24], a[25], a[26], a[27], a[28]),
        30 => std::mem::transmute::<usize, extern "C" fn(u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64) -> u64>(p)(a[0], a[1], a[2], a[3], a[4], a[5], a[6], a[7], a[8], a[9], a[10], a[11], a[12], a[13], a[14], a[15], a[16], a[17], a[18], a[19], a[20], a[21], a[22], a[23], a[24], a[25], a[26], a[27], a[28], a[29]),
        31 => std::mem::transmute::<usize, extern "C" fn(u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64) -> u64>(p)(a[0], a[1], a[2], a[3], a[4], a[5], a[6], a[7], a[8], a[9], a[10], a[11], a[12], a[13], a[14], a[15], a[16], a[17], a[18], a[19], a[20], a[21], a[22], a[23], a[24], a[25], a[26], a[27], a[28], a[29], a[30]),
        32 => std::mem::transmute::<usize, extern "C" fn(u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64) -> u64>(p)(a[0], a[1], a[2], a[3], a[4], a[5], a[6], a[7], a[8], a[9], a[10], a[11], a[12], a[13], a[14], a[15], a[16], a[17], a[18], a[19], a[20], a[21], a[22], a[23], a[24], a[25], a[26], a[27], a[28], a[29], a[30], a[31]),
        n => fatal(&format!("閉包參數 {n} 個，超過支援的 32 個")),
    }
}

pub extern "C" fn rt_mk_string(ptr: u64, len: u64) -> u64 {
    let bytes = unsafe { std::slice::from_raw_parts(ptr as *const u8, len as usize) };
    let s = String::from_utf8_lossy(bytes);
    unsafe { alloc_string(&s) }
}

pub extern "C" fn rt_is_shared(o: u64) -> u64 {
    if is_scalar(o) {
        return 1;
    }
    unsafe { (rc_of(o) != 1) as u64 }
}

pub extern "C" fn rt_box_u64(v: u64) -> u64 {
    unsafe {
        let o = alloc_ctor(0, 0, 8);
        wr(o, 8, v);
        o
    }
}

pub extern "C" fn rt_unbox_u64(o: u64) -> u64 {
    unsafe { rd(o, 8) }
}

pub extern "C" fn rt_box_f64(v: f64) -> u64 {
    unsafe {
        let o = alloc_ctor(0, 0, 8);
        ((o + 8) as *mut f64).write(v);
        o
    }
}

pub extern "C" fn rt_unbox_f64(o: u64) -> f64 {
    unsafe { ((o + 8) as *const f64).read() }
}

pub extern "C" fn rt_box_f32(v: f32) -> u64 {
    unsafe {
        let o = alloc_ctor(0, 0, 4);
        ((o + 8) as *mut f32).write(v);
        o
    }
}

pub extern "C" fn rt_unbox_f32(o: u64) -> f32 {
    unsafe { ((o + 8) as *const f32).read() }
}

/// 讀取 IO 錯誤結果中的訊息（`EStateM.Result.error (IO.Error.userError msg) _`）。
pub fn io_error_message(r: u64) -> String {
    unsafe {
        let err = rd(r, 8);
        if is_scalar(err) {
            return format!("<IO 錯誤 {}>", unbox(err));
        }
        if tag_of(err) == 18 && other_of(err) == 1 {
            string_of(rd(err, 8)).to_string()
        } else {
            // 其他 IO.Error 建構子：列出其中的字串（檔名、說明），例如 "open: No such file or directory"
            let mut parts = Vec::new();
            for i in 0..other_of(err) as u64 {
                let mut f = rd(err, 8 + 8 * i);
                if !is_scalar(f) && tag_of(f) == 1 && other_of(f) == 1 {
                    f = rd(f, 8); // Option.some
                }
                if !is_scalar(f) && tag_of(f) == TAG_STRING {
                    parts.push(string_of(f).to_string());
                }
            }
            format!("IO.Error（建構子 {}）: {}", tag_of(err), parts.join(": "))
        }
    }
}

// ───────────────────── Task ─────────────────────

/// Task 的共享狀態：結果值（擁有一個引用）與等待用的條件變數。
pub struct TaskState {
    value: std::sync::Mutex<Option<u64>>,
    cv: std::sync::Condvar,
    /// `IO.cancel` 設定；Task 內的 `IO.checkCanceled` 讀取
    pub canceled: std::sync::atomic::AtomicBool,
}

/// 建立 Task 物件；`value` 為 Some 時是已完成的 Task（`Task.pure`）。引用計數為 1。
pub unsafe fn alloc_task(value: Option<u64>) -> u64 {
    let o = alloc_obj(16);
    set_hdr(o, 1, 0, 0, TAG_TASK);
    let st = Box::new(TaskState {
        value: std::sync::Mutex::new(value),
        cv: std::sync::Condvar::new(),
        canceled: std::sync::atomic::AtomicBool::new(false),
    });
    wr(o, 8, Box::into_raw(st) as u64);
    o
}

pub unsafe fn task_state<'a>(t: u64) -> &'a TaskState {
    &*(rd(t, 8) as *const TaskState)
}

/// 設定 Task 的結果（擁有 v）並喚醒等待者。
pub unsafe fn task_complete(t: u64, v: u64) {
    let st = task_state(t);
    *st.value.lock().unwrap_or_else(|e| e.into_inner()) = Some(v);
    st.cv.notify_all();
}

/// 等待 Task 完成，回傳結果（借用：回傳值未增加引用計數）。
pub unsafe fn task_wait(t: u64) -> u64 {
    let st = task_state(t);
    let mut g = st.value.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        if let Some(v) = *g {
            return v;
        }
        g = st.cv.wait(g).unwrap_or_else(|e| e.into_inner());
    }
}

/// Task 是否已完成（不阻塞）。
pub unsafe fn task_done(t: u64) -> bool {
    task_state(t).value.lock().unwrap_or_else(|e| e.into_inner()).is_some()
}

/// `initialize` 的初始化函式回傳的 IO 結果 → 值（擁有 r）。錯誤時設定執行期錯誤（呼叫端逐層回傳）。
pub extern "C" fn rt_init_value(r: u64) -> u64 {
    unsafe {
        if !is_scalar(r) && tag_of(r) == 0 {
            let v = rd(r, 8);
            rt_inc(v, 1);
            rt_dec(r);
            v
        } else {
            let msg = if is_scalar(r) { "?".to_string() } else { io_error_message(r) };
            raise(format!("初始化時發生未攔截的例外: {msg}"));
            box_nat(0)
        }
    }
}
