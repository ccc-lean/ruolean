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
/// 物件前面的大小前綴（位元組）。
pub const PREFIX: usize = 8;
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
        with_free(|f| {
            let h = f.free[cls].get();
            if h != 0 {
                // 空閒區塊的下一個指標存在前綴之後
                f.free[cls].set(((h + PREFIX) as *const usize).read());
                h as *mut u8
            } else {
                refill(f, cls, total)
            }
        })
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

/// 小物件的上限（含前綴）與大小類別數（每 8 位元組一類）。
const SMALL_MAX: usize = 256;
const NCLS: usize = SMALL_MAX / 8 + 1;
thread_local! {
    /// 本執行緒的堆積（第一次使用時配置，永不釋放：頁的標頭記著擁有者，執行緒結束後指標仍要有效）。
    static HEAP: std::cell::Cell<*const FreeLists> = const { std::cell::Cell::new(std::ptr::null()) };
}

/// 主執行緒堆積（v1.35）：執行 Lean 程式的執行緒（`main.rs` 開的 512 MB 堆疊）的空閒串列放在全域，
/// JIT 程式碼以「堆疊指標是否落在這個執行緒的堆疊範圍內」判斷能否直接取用，不必經過 thread-local
/// （macOS 每次存取 thread-local 都是一次 `_tlv_get_addr` 呼叫）。其他執行緒的堆疊與這個範圍不重疊，
/// 判斷失敗就走一般的配置函式。`size == 0` 表示停用（尚未登記、Lean 執行期模式、RC 除錯模式）。
///
/// 佈局（JIT 依此讀寫）：`lo` @0、`size` @8、空閒串列 @16（每個大小類別 8 位元組）。
#[repr(C)]
pub struct MainHeap {
    lo: std::sync::atomic::AtomicU64,
    size: std::sync::atomic::AtomicU64,
    free: FreeLists,
}
// 空閒串列只有堆疊在範圍內的那個執行緒會碰
unsafe impl Sync for MainHeap {}
pub static MAIN_HEAP: MainHeap = MainHeap {
    lo: std::sync::atomic::AtomicU64::new(0),
    size: std::sync::atomic::AtomicU64::new(0),
    free: FreeLists::new(),
};
pub const MAIN_HEAP_FREE: i32 = 16;
/// 可內嵌配置的最大物件（含前綴）。
pub const INLINE_ALLOC_MAX: usize = SMALL_MAX;

/// 在執行 Lean 程式的執行緒一開始呼叫：`stack_size` 是這個執行緒的堆疊大小。
#[inline(never)]
pub fn register_main_heap(stack_size: usize) {
    if cfg!(any(debug_assertions, feature = "rc-debug")) || std::env::var_os("RUOLEAN_INLINE_ALLOC").is_some_and(|v| v == "0") {
        return; // 除錯模式要計數每個物件
    }
    let probe = 0u8;
    let here = std::hint::black_box(&probe) as *const u8 as u64;
    // 呼叫鏈更深的框架都在 here 之下；底部留 1 MB 不算（保護頁與誤差）
    let lo = here - stack_size as u64 + (1 << 20);
    MAIN_HEAP.lo.store(lo, Ordering::Relaxed);
    MAIN_HEAP.size.store(here + 4096 - lo, Ordering::Relaxed);
}

/// 停用主執行緒堆積的內嵌配置（Lean 執行期模式：物件改由 Lean 的配置器配置）。
pub fn disable_main_heap() {
    MAIN_HEAP.size.store(0, Ordering::SeqCst);
}

/// 本執行緒的空閒串列：主執行緒堆積的執行緒用全域的那一份，其他用 thread-local。
#[inline(always)]
fn with_free<R>(g: impl FnOnce(&FreeLists) -> R) -> R {
    let probe = 0u8;
    let sp = &probe as *const u8 as u64;
    if sp.wrapping_sub(MAIN_HEAP.lo.load(Ordering::Relaxed)) < MAIN_HEAP.size.load(Ordering::Relaxed) {
        g(&MAIN_HEAP.free)
    } else {
        // SAFETY: thread-local 在本執行緒存活期間有效，g 不會把參照帶出
        g(unsafe { &*tls_free() })
    }
}

/// 另成一個不內嵌的函式：否則 LLVM 會把 thread-local 的位址計算（`_tlv_get_addr`）提到呼叫端的開頭，
/// 主執行緒堆積的路徑也照樣付這個成本。
#[inline(never)]
#[cold]
fn tls_free() -> *const FreeLists {
    HEAP.with(|h| {
        let mut p = h.get();
        if p.is_null() {
            p = Box::leak(Box::new(FreeLists::new())) as *const FreeLists;
            h.set(p);
        }
        p
    })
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
        with_free(|f| push_free(f, base, total));
        return;
    }
    dealloc(base, Layout::from_size_align(total, 8).expect("layout"));
}

/// 頁（v1.41）：小物件放在 `PAGE` 位元組、對齊 `PAGE` 的頁中，每頁只放一個大小類別，開頭是 [`Page`] 標頭。
/// 物件釋放時放回它所屬的頁；配置時先用完目前的頁，再換到其他有空位的頁（同 mimalloc 的做法）。
/// v1.40 之前每個大小類別只有一條全域的 LIFO 空閒串列：程式執行久了，連續配置的物件散落在整個堆積，
/// 讀一個陣列的元素碰到大量不同的 cache line（irnnconnect4 的訓練指令數約原生 2 倍，cycles 卻約 5 倍）。
const PAGE: usize = 64 * 1024;
/// 頁內第一個區塊的位移（標頭之後）。
const PAGE_HDR: usize = 64;

#[repr(C)]
struct Page {
    /// 擁有這頁的堆積（`*const FreeLists`）。
    owner: usize,
    /// 這頁空出來、但還不在擁有者目前的串列中的區塊（只有擁有者碰）。
    local: std::cell::Cell<usize>,
    /// 是否在擁有者的「有空位的頁」串列中。
    in_avail: std::cell::Cell<bool>,
    next_avail: std::cell::Cell<usize>,
    /// 擁有者這個大小類別的所有頁。
    next_all: std::cell::Cell<usize>,
    /// 其他執行緒釋放的區塊（CAS 推入，擁有者整串取走）。
    thread_free: std::sync::atomic::AtomicUsize,
}
const _: () = assert!(std::mem::size_of::<Page>() <= PAGE_HDR);

/// 一個執行緒的堆積。`free` 必須是第一個欄位：JIT 以 `MAIN_HEAP_FREE + 8 * 類別` 讀寫主執行緒堆積的空閒串列。
#[repr(C)]
pub struct FreeLists {
    /// 各大小類別目前那一頁的空閒區塊（下一個指標存在前綴之後）。
    free: [std::cell::Cell<usize>; NCLS],
    /// 各大小類別目前的頁。
    cur: [std::cell::Cell<usize>; NCLS],
    /// 有空位（`local` 不空）的頁。
    avail: [std::cell::Cell<usize>; NCLS],
    /// 所有的頁（找其他執行緒釋放的區塊時走訪）。
    pages: [std::cell::Cell<usize>; NCLS],
    /// 有其他執行緒釋放到這個堆積的頁（各類別一個旗標，走訪 `pages` 前先看）。
    remote: [std::sync::atomic::AtomicBool; NCLS],
}

impl FreeLists {
    const fn new() -> Self {
        FreeLists {
            free: [const { std::cell::Cell::new(0) }; NCLS],
            cur: [const { std::cell::Cell::new(0) }; NCLS],
            avail: [const { std::cell::Cell::new(0) }; NCLS],
            pages: [const { std::cell::Cell::new(0) }; NCLS],
            remote: [const { std::sync::atomic::AtomicBool::new(false) }; NCLS],
        }
    }
}

#[inline(always)]
unsafe fn page_of(base: *mut u8) -> &'static Page {
    &*((base as usize & !(PAGE - 1)) as *const Page)
}

/// 目前那一頁的空閒串列用完了：依序改用 (1) 其他執行緒釋放到目前這頁的區塊、(2) 有空位的頁、
/// (3) 有其他執行緒釋放的頁、(4) 新的頁。回傳一個區塊，其餘成為目前的空閒串列。
#[cold]
#[inline(never)]
unsafe fn refill(f: &FreeLists, cls: usize, total: usize) -> *mut u8 {
    let take = |page: usize, list: usize| -> *mut u8 {
        f.cur[cls].set(page);
        f.free[cls].set(((list + PREFIX) as *const usize).read());
        list as *mut u8
    };
    let cur = f.cur[cls].get();
    if cur != 0 {
        let l = (*(cur as *const Page)).thread_free.swap(0, Ordering::Acquire);
        if l != 0 {
            return take(cur, l);
        }
    }
    let p = f.avail[cls].get();
    if p != 0 {
        let pg = &*(p as *const Page);
        f.avail[cls].set(pg.next_avail.get());
        pg.in_avail.set(false);
        let l = pg.local.replace(0);
        // 擁有者的頁才會在 avail 裡，local 一定不空
        return take(p, l);
    }
    if f.remote[cls].swap(false, Ordering::Acquire) {
        let mut q = f.pages[cls].get();
        let mut found = 0;
        while q != 0 {
            let pg = &*(q as *const Page);
            if pg.thread_free.load(Ordering::Relaxed) != 0 {
                if found != 0 {
                    // 還有其他頁有遠端釋放的區塊：下次再來
                    f.remote[cls].store(true, Ordering::Relaxed);
                    break;
                }
                found = q;
            }
            q = pg.next_all.get();
        }
        if found != 0 {
            let l = (*(found as *const Page)).thread_free.swap(0, Ordering::Acquire);
            if l != 0 {
                return take(found, l);
            }
        }
    }
    // 新的頁：切成這個大小類別的區塊，依位址遞增串起來
    let page = alloc(Layout::from_size_align(PAGE, PAGE).expect("layout"));
    if page.is_null() {
        return page;
    }
    let pg = page as *mut Page;
    pg.write(Page {
        owner: f as *const FreeLists as usize,
        local: std::cell::Cell::new(0),
        in_avail: std::cell::Cell::new(false),
        next_avail: std::cell::Cell::new(0),
        next_all: std::cell::Cell::new(f.pages[cls].get()),
        thread_free: std::sync::atomic::AtomicUsize::new(0),
    });
    f.pages[cls].set(page as usize);
    let n = (PAGE - PAGE_HDR) / total;
    let first = page.add(PAGE_HDR);
    let mut next = 0usize;
    for k in (1..n).rev() {
        let b = first.add(k * total);
        ((b as usize + PREFIX) as *mut usize).write(next);
        next = b as usize;
    }
    f.cur[cls].set(page as usize);
    f.free[cls].set(next);
    first
}

/// 把區塊放回它所屬的頁。
#[inline(always)]
unsafe fn push_free(f: &FreeLists, base: *mut u8, total: usize) {
    let cls = total / 8;
    let pg = page_of(base);
    let page = pg as *const Page as usize;
    let link = (base as usize + PREFIX) as *mut usize;
    if pg.owner == f as *const FreeLists as usize {
        if f.cur[cls].get() == page {
            link.write(f.free[cls].get());
            f.free[cls].set(base as usize);
        } else {
            link.write(pg.local.get());
            pg.local.set(base as usize);
            if !pg.in_avail.get() {
                pg.in_avail.set(true);
                pg.next_avail.set(f.avail[cls].get());
                f.avail[cls].set(page);
            }
        }
    } else {
        // 其他執行緒的頁（跨執行緒物件）：推入它的 thread_free，並通知擁有者
        let mut head = pg.thread_free.load(Ordering::Relaxed);
        loop {
            link.write(head);
            match pg.thread_free.compare_exchange_weak(head, base as usize, Ordering::Release, Ordering::Relaxed) {
                Ok(_) => break,
                Err(h) => head = h,
            }
        }
        (*(pg.owner as *const FreeLists)).remote[cls].store(true, Ordering::Release);
    }
}

/// `free_obj`，但空閒串列由呼叫端先取得（macOS 每次存取 thread-local 都是一次函式呼叫，
/// release 一次釋放大量物件時只取一次）。
#[inline(always)]
unsafe fn free_obj_in(f: &FreeLists, o: u64) {
    if crate::leanmode::enabled() {
        return free_obj(o);
    }
    let base = (o - PREFIX as u64) as *mut u8;
    let total = (base as *const usize).read();
    #[cfg(any(debug_assertions, feature = "rc-debug"))]
    LIVE.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
    if total <= SMALL_MAX {
        push_free(f, base, total);
    } else {
        dealloc(base, Layout::from_size_align(total, 8).expect("layout"));
    }
}

fn round8(n: usize) -> usize {
    (n + 7) & !7
}

/// 建立建構子物件：`num_objs` 個物件欄位（尚未設值）與 `ssz` 位元組的純量區。
pub unsafe fn alloc_ctor(tag: u8, num_objs: u32, ssz: u32) -> u64 {
    let raw = 8 + 8 * num_objs as usize + ssz as usize;
    let size = round8(raw);
    let o = alloc_obj(size);
    set_hdr(o, 1, size as u16, num_objs as u8, tag);
    // 純量區不足一個字組時，最後一個字組的填充位元組歸零（同 lean.h 的 `lean_alloc_ctor_memory`）：
    // Lean 的共享最大化（maxsharing、寫 olean 時的 compactor）逐位元組比較物件，
    // 未初始化的填充會讓相同的物件被當成不同（olean 變大、內容不確定）
    if size > raw {
        wr(o, size as u64 - 8, 0);
    }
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

/// 釋放流程的工作堆疊：先用函式堆疊上的固定陣列，滿了才配置 Vec（v1.26：原本每次釋放都
/// `vec![root]` 再加一個子值 Vec，系統配置器佔了數值程式約 40% 的執行時間）。
struct ReleaseStack {
    buf: [std::mem::MaybeUninit<u64>; 64],
    n: usize,
    spill: Vec<u64>,
}

impl ReleaseStack {
    #[inline(always)]
    fn push(&mut self, o: u64) {
        if self.n < self.buf.len() {
            self.buf[self.n].write(o);
            self.n += 1;
        } else {
            self.spill.push(o);
        }
    }
    #[inline(always)]
    fn pop(&mut self) -> Option<u64> {
        if let Some(o) = self.spill.pop() {
            Some(o)
        } else if self.n > 0 {
            self.n -= 1;
            // 低於 n 的格子都已寫入
            Some(unsafe { self.buf[self.n].assume_init() })
        } else {
            None
        }
    }
}

/// 放掉子值的一個引用；降到 0 時：葉節點（沒有物件欄位的建構子，例如裝箱的 Float）直接釋放，
/// 其他加入堆疊。
#[inline(always)]
unsafe fn release_kid(stack: &mut ReleaseStack, f: &FreeLists, c: u64) {
    if c != 0 && !is_scalar(c) && drop_ref(c) {
        if tag_of(c) <= MAX_CTOR_TAG && other_of(c) == 0 {
            free_obj_in(f, c);
        } else {
            stack.push(c);
        }
    }
}

/// 把一個物件交給釋放流程：放掉子值的引用（降到 0 的加入堆疊），再釋放自身。
unsafe fn release(root: u64) {
    // 葉節點（沒有物件欄位的建構子，例如裝箱的 Float、UInt64）：直接釋放
    if tag_of(root) <= MAX_CTOR_TAG && other_of(root) == 0 {
        free_obj(root);
        return;
    }
    with_free(|f| release_shallow(f, root));
}

/// 釋放一個建構子、閉包或陣列（v1.45）：子值直接處理，只有需要遞迴釋放的子值才交給 [`release_from`] 的工作堆疊。
/// gpt 每 100 步釋放 4500 萬次，大多是元素為純量的小陣列與欄位共用的建構子；原本每次都要建立 64 格的工作堆疊
/// （592 位元組的框架、保存 12 個暫存器）。
#[inline(always)]
unsafe fn release_shallow(f: &FreeLists, o: u64) {
    let tag = tag_of(o);
    let (first, n) = if tag <= MAX_CTOR_TAG {
        (o + 8, other_of(o) as u64)
    } else if tag == TAG_ARRAY {
        (o + 24, rd(o, 8))
    } else if tag == TAG_CLOSURE {
        (o + 24, closure_fixed(o) as u64)
    } else {
        return release_from(f, o);
    };
    for i in 0..n {
        let c = ((first + 8 * i) as *const u64).read();
        if c != 0 && !is_scalar(c) && drop_ref(c) {
            if tag_of(c) <= MAX_CTOR_TAG && other_of(c) == 0 {
                free_obj_in(f, c);
            } else {
                release_from(f, c);
            }
        }
    }
    free_obj_in(f, o);
}

#[inline(never)]
unsafe fn release_from(f: &FreeLists, root: u64) {
    let mut stack = ReleaseStack { buf: [std::mem::MaybeUninit::uninit(); 64], n: 0, spill: Vec::new() };
    stack.push(root);
    while let Some(o) = stack.pop() {
        let tag = tag_of(o);
        if tag <= MAX_CTOR_TAG {
            for i in 0..other_of(o) as u64 {
                release_kid(&mut stack, f, rd(o, 8 + 8 * i));
            }
        } else if tag == TAG_CLOSURE {
            for i in 0..closure_fixed(o) as u64 {
                release_kid(&mut stack, f, rd(o, 24 + 8 * i));
            }
        } else if tag == TAG_ARRAY {
            for i in 0..rd(o, 8) {
                release_kid(&mut stack, f, rd(o, 24 + 8 * i));
            }
        } else if tag == crate::io::TAG_EXTERNAL {
            // 外部物件：執行類別的 finalize（例如關閉檔案）
            crate::io::finalize_external(o);
        } else if tag == TAG_THUNK {
            // lean.h 的 Thunk：值 @8、閉包 @16（未計算/已計算時其中一個為 0）
            for off in [8, 16] {
                release_kid(&mut stack, f, rd(o, off));
            }
        } else if tag == TAG_TASK {
            // 最後一個引用：工作執行緒已結束（它持有一個引用），取出結果值
            let st = Box::from_raw(rd(o, 8) as *mut TaskState);
            if let Some(v) = st.value.into_inner().unwrap_or_else(|e| e.into_inner()) {
                release_kid(&mut stack, f, v);
            }
        }
        free_obj_in(f, o);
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
        // 同 lean.h（v1.36）：rc > 0 只有本執行緒碰得到，一般的加法；rc < 0 是跨執行緒物件（計數是負的，
        // 增加引用 = 原子地減）；rc 0 = 永久物件
        let rc = rc_of(o);
        if rc > 0 {
            (o as *mut i32).write(rc + n as i32);
        } else if rc < 0 {
            (*(o as *const AtomicI32)).fetch_sub(n as i32, Ordering::Relaxed);
        }
    }
}

/// 放掉一個引用；回傳 true 表示這是最後一個引用、呼叫端應釋放物件。
/// 跨執行緒物件（rc < 0）以原子加法判斷，兩個執行緒同時放掉時恰好一方負責釋放。
#[inline]
unsafe fn drop_ref(o: u64) -> bool {
    match rc_of(o) {
        1 => true,
        rc if rc > 1 => {
            (o as *mut i32).write(rc - 1);
            false
        }
        0 => false, // 永久物件
        _ => {
            if (*(o as *const AtomicI32)).fetch_add(1, Ordering::Release) == -1 {
                std::sync::atomic::fence(Ordering::Acquire);
                true
            } else {
                false
            }
        }
    }
}

/// 把 `o` 可達的單執行緒物件（rc > 0）都改成跨執行緒物件（rc 取負值），之後的 inc／dec 用原子操作
///（同 lean.h 的 `lean_mark_mt`）。物件交給其他執行緒之前呼叫：此時只有本執行緒碰得到這些物件。
/// 已是跨執行緒或永久的物件（rc ≤ 0）不再往下走：它們的子物件也已是跨執行緒或永久的。
pub fn mark_mt(o: u64) {
    if crate::leanmode::enabled() {
        return unsafe { (crate::leanmode::rt().mark_mt)(o) };
    }
    if o == 0 || is_scalar(o) || unsafe { rc_of(o) } <= 0 {
        return;
    }
    let mut stack = vec![o];
    while let Some(x) = stack.pop() {
        unsafe {
            let rc = rc_of(x);
            if rc <= 0 {
                continue;
            }
            (x as *mut i32).write(-rc);
            let mut kid = |k: u64| {
                if k != 0 && !is_scalar(k) && rc_of(k) > 0 {
                    stack.push(k);
                }
            };
            let tag = tag_of(x);
            if tag <= MAX_CTOR_TAG {
                for i in 0..other_of(x) as u64 {
                    kid(rd(x, 8 + 8 * i));
                }
            } else if tag == TAG_CLOSURE {
                for i in 0..closure_fixed(x) as u64 {
                    kid(rd(x, 24 + 8 * i));
                }
            } else if tag == TAG_ARRAY {
                for i in 0..rd(x, 8) {
                    kid(rd(x, 24 + 8 * i));
                }
            } else if tag == TAG_THUNK {
                kid(rd(x, 8));
                kid(rd(x, 16));
            }
        }
    }
}

pub extern "C" fn rt_mark_mt(o: u64) {
    mark_mt(o)
}

/// 引用計數已由呼叫端（JIT 的原子減法）降到 0：直接釋放。
/// Lean 執行期模式：交給 Lean 釋放（`lean_dec_ref_cold`，認得所有 Lean 物件種類與多執行緒計數）。
#[inline]
fn lean_mode_dec(o: u64) -> bool {
    if !crate::leanmode::enabled() {
        return false;
    }
    unsafe {
        match rc_of(o) {
            0 => {}
            rc if rc > 1 => (o as *mut i32).write(rc - 1),
            _ => (crate::leanmode::rt().dec_ref_cold)(o),
        }
    }
    true
}

/// JIT 的 dec 遇到 rc == 1（最後一個引用，單執行緒物件）時呼叫：釋放物件。
pub extern "C" fn rt_release(o: u64) {
    if crate::leanmode::enabled() {
        unsafe { (crate::leanmode::rt().dec_ref_cold)(o) };
        return;
    }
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

/// 只釋放物件本身，不處理子值（JIT 的 `ap` 快速路徑：唯一引用的閉包，固定參數已移交給被呼叫的函式）。
pub extern "C" fn rt_free_obj(o: u64) {
    unsafe { free_obj(o) }
}

/// 把所有可達物件標記為持久（rc = 0）。
pub extern "C" fn rt_mark_persistent(o: u64) {
    // Lean 執行期模式：用 Lean 的版本。它只標記單執行緒物件（rc > 0），跳過多執行緒物件（rc < 0）
    // 及其子物件：其他執行緒可能正以原子操作增減它們的計數，改成 0 會讓計數錯亂、提早釋放
    if crate::leanmode::enabled() {
        return unsafe { (crate::leanmode::rt().mark_persistent)(o) };
    }
    let mut stack = vec![o];
    while let Some(x) = stack.pop() {
        if x == 0 || is_scalar(x) {
            continue;
        }
        unsafe {
            // 跨執行緒物件（rc < 0）不改：其他執行緒可能正以原子操作增減它的計數（同 Lean 的 lean_mark_persistent）
            if rc_of(x) <= 0 {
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
    // 參數在呼叫端（JIT 程式碼）的堆疊上：直接當 slice 用（v1.26：原本每次套用都配置一個 Vec）
    let argv = unsafe { std::slice::from_raw_parts(args as *const u64, n as usize) };
    apply_vec(f, argv)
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
        if (f as *const i32).read() == 1 {
            // 閉包是唯一引用（v1.35，同 lean.h 的 lean_apply）：固定參數的引用直接移交，只釋放閉包本身
            //（原本對每個固定參數 inc 一次、釋放閉包時再 dec 一次，都是原子操作）
            for (i, slot) in all.iter_mut().enumerate().take(nfixed) {
                *slot = rd(f, 24 + 8 * i as u64);
            }
            free_obj(f);
        } else {
            for (i, slot) in all.iter_mut().enumerate().take(nfixed) {
                let a = rd(f, 24 + 8 * i as u64);
                rt_inc(a, 1);
                *slot = a;
            }
            rt_dec(f);
        }
        all[nfixed..].copy_from_slice(args);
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
    // Lean 的閉包慣例：參數超過 16 個的目標函式接收參數陣列 `f(args*)`
    //（ruolean 為這種函式產生的閉包存的是「參數陣列」轉接函式，原生的閉包本來就是）
    if a.len() > crate::lower::MAX_CLOSURE_ARGS {
        return std::mem::transmute::<usize, extern "C" fn(*const u64) -> u64>(p)(a.as_ptr());
    }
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
        n => fatal(&format!("閉包參數 {n} 個")),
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

/// 建立 Task 物件；`value` 為 Some 時是已完成的 Task（`Task.pure`）。引用計數為 -1（跨執行緒物件的一個引用）。
pub unsafe fn alloc_task(value: Option<u64>) -> u64 {
    // Task 一律是跨執行緒物件（執行緒與呼叫端都持有它）；值也先標成跨執行緒（v1.36）
    if let Some(v) = value {
        mark_mt(v);
    }
    let o = alloc_obj(16);
    set_hdr(o, -1, 0, 0, TAG_TASK);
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
    // 結果會被其他執行緒讀取（`Task.get` 回傳借用的值）
    mark_mt(v);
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
