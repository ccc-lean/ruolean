//! Std 與 Lean 函式庫裡較小、自成一體的執行期函式（C 符號名、C ABI）：
//! 互斥鎖／遞迴鎖／讀寫鎖／條件變數、`Timestamp.now`、`ByteSlice.beq`、
//! Lean shell 與 FFI 的設定查詢、建置資訊常數等。

#![allow(clippy::missing_safety_doc)]

use crate::io::{lean_register_external_class, ExternalClass, TAG_EXTERNAL};
use crate::rt::*;
use std::ffi::c_void;
use std::sync::{Condvar, Mutex};

type Obj = u64;

fn unit() -> Obj {
    box_nat(0)
}
fn ok(v: Obj) -> Obj {
    unsafe {
        let r = alloc_ctor(0, 1, 0);
        wr(r, 8, v);
        r
    }
}

// ───────────── 外部物件的共用 ─────────────

unsafe extern "C" fn no_foreach(_p: *mut c_void, _f: Obj) {}

macro_rules! external_kind {
    ($ty:ty, $finalize:ident, $class:ident) => {
        unsafe extern "C" fn $finalize(p: *mut c_void) {
            drop(Box::from_raw(p as *mut $ty));
        }
        fn $class() -> *const ExternalClass {
            struct Cls(*mut ExternalClass);
            unsafe impl Send for Cls {}
            unsafe impl Sync for Cls {}
            static C: std::sync::OnceLock<Cls> = std::sync::OnceLock::new();
            C.get_or_init(|| Cls(lean_register_external_class($finalize, no_foreach))).0
        }
    };
}

unsafe fn new_external<T>(cls: *const ExternalClass, v: T) -> Obj {
    let o = alloc_raw(24);
    (o as *mut i32).write(1);
    ((o + 6) as *mut u8).write(0);
    ((o + 7) as *mut u8).write(TAG_EXTERNAL);
    wr(o, 8, cls as u64);
    wr(o, 16, Box::into_raw(Box::new(v)) as u64);
    o
}
unsafe fn data<'a, T>(o: Obj) -> &'a T {
    &*(rd(o, 16) as *const T)
}

// ───────────── BaseMutex：鎖與解鎖可以在不同呼叫中（不用 RAII guard） ─────────────

#[derive(Default)]
pub struct BaseMutex {
    locked: Mutex<bool>,
    cv: Condvar,
}
impl BaseMutex {
    fn lock(&self) {
        let mut l = self.locked.lock().unwrap_or_else(|e| e.into_inner());
        while *l {
            l = self.cv.wait(l).unwrap_or_else(|e| e.into_inner());
        }
        *l = true;
    }
    fn try_lock(&self) -> bool {
        let mut l = self.locked.lock().unwrap_or_else(|e| e.into_inner());
        if *l {
            false
        } else {
            *l = true;
            true
        }
    }
    fn unlock(&self) {
        *self.locked.lock().unwrap_or_else(|e| e.into_inner()) = false;
        self.cv.notify_one();
    }
}
external_kind!(BaseMutex, mutex_finalize, mutex_class);

extern "C" fn basemutex_new() -> Obj {
    unsafe { new_external(mutex_class(), BaseMutex::default()) }
}
unsafe extern "C" fn basemutex_lock(m: Obj) -> Obj {
    data::<BaseMutex>(m).lock();
    unit()
}
unsafe extern "C" fn basemutex_try_lock(m: Obj) -> u8 {
    data::<BaseMutex>(m).try_lock() as u8
}
unsafe extern "C" fn basemutex_unlock(m: Obj) -> Obj {
    data::<BaseMutex>(m).unlock();
    unit()
}

// ───────────── 遞迴鎖：記錄擁有者執行緒與重入次數 ─────────────

#[derive(Default)]
pub struct RecMutex {
    state: Mutex<(Option<std::thread::ThreadId>, usize)>,
    cv: Condvar,
}
external_kind!(RecMutex, recmutex_finalize, recmutex_class);

extern "C" fn baserecmutex_new() -> Obj {
    unsafe { new_external(recmutex_class(), RecMutex::default()) }
}
unsafe extern "C" fn baserecmutex_lock(m: Obj) -> Obj {
    let r = data::<RecMutex>(m);
    let me = std::thread::current().id();
    let mut s = r.state.lock().unwrap_or_else(|e| e.into_inner());
    while s.0.is_some_and(|o| o != me) {
        s = r.cv.wait(s).unwrap_or_else(|e| e.into_inner());
    }
    s.0 = Some(me);
    s.1 += 1;
    unit()
}
unsafe extern "C" fn baserecmutex_try_lock(m: Obj) -> u8 {
    let r = data::<RecMutex>(m);
    let me = std::thread::current().id();
    let mut s = r.state.lock().unwrap_or_else(|e| e.into_inner());
    if s.0.is_some_and(|o| o != me) {
        return 0;
    }
    s.0 = Some(me);
    s.1 += 1;
    1
}
unsafe extern "C" fn baserecmutex_unlock(m: Obj) -> Obj {
    let r = data::<RecMutex>(m);
    let mut s = r.state.lock().unwrap_or_else(|e| e.into_inner());
    if s.1 > 0 {
        s.1 -= 1;
        if s.1 == 0 {
            s.0 = None;
            r.cv.notify_one();
        }
    }
    unit()
}

// ───────────── 讀寫鎖：讀者計數＋寫者旗標 ─────────────

#[derive(Default)]
pub struct SharedMutex {
    state: Mutex<(usize, bool)>,
    cv: Condvar,
}
external_kind!(SharedMutex, shared_finalize, shared_class);

extern "C" fn basesharedmutex_new() -> Obj {
    unsafe { new_external(shared_class(), SharedMutex::default()) }
}
unsafe extern "C" fn basesharedmutex_read(m: Obj) -> Obj {
    let r = data::<SharedMutex>(m);
    let mut s = r.state.lock().unwrap_or_else(|e| e.into_inner());
    while s.1 {
        s = r.cv.wait(s).unwrap_or_else(|e| e.into_inner());
    }
    s.0 += 1;
    unit()
}
unsafe extern "C" fn basesharedmutex_try_read(m: Obj) -> u8 {
    let r = data::<SharedMutex>(m);
    let mut s = r.state.lock().unwrap_or_else(|e| e.into_inner());
    if s.1 {
        return 0;
    }
    s.0 += 1;
    1
}
unsafe extern "C" fn basesharedmutex_write(m: Obj) -> Obj {
    let r = data::<SharedMutex>(m);
    let mut s = r.state.lock().unwrap_or_else(|e| e.into_inner());
    while s.1 || s.0 > 0 {
        s = r.cv.wait(s).unwrap_or_else(|e| e.into_inner());
    }
    s.1 = true;
    unit()
}
unsafe extern "C" fn basesharedmutex_try_write(m: Obj) -> u8 {
    let r = data::<SharedMutex>(m);
    let mut s = r.state.lock().unwrap_or_else(|e| e.into_inner());
    if s.1 || s.0 > 0 {
        return 0;
    }
    s.1 = true;
    1
}
unsafe extern "C" fn basesharedmutex_unlock_read(m: Obj) -> Obj {
    let r = data::<SharedMutex>(m);
    let mut s = r.state.lock().unwrap_or_else(|e| e.into_inner());
    s.0 = s.0.saturating_sub(1);
    r.cv.notify_all();
    unit()
}
unsafe extern "C" fn basesharedmutex_unlock_write(m: Obj) -> Obj {
    let r = data::<SharedMutex>(m);
    r.state.lock().unwrap_or_else(|e| e.into_inner()).1 = false;
    r.cv.notify_all();
    unit()
}

// ───────────── 條件變數：以世代計數避免遺失喚醒 ─────────────

#[derive(Default)]
pub struct CondVar {
    gen: Mutex<u64>,
    cv: Condvar,
}
external_kind!(CondVar, condvar_finalize, condvar_class);

extern "C" fn condvar_new() -> Obj {
    unsafe { new_external(condvar_class(), CondVar::default()) }
}
/// `wait cv mutex`：放開 mutex、等待通知、再取回 mutex（先拿世代鎖再放 mutex，通知不會遺失）。
unsafe extern "C" fn condvar_wait(c: Obj, m: Obj) -> Obj {
    let cv = data::<CondVar>(c);
    let mut g = cv.gen.lock().unwrap_or_else(|e| e.into_inner());
    let start = *g;
    data::<BaseMutex>(m).unlock();
    while *g == start {
        g = cv.cv.wait(g).unwrap_or_else(|e| e.into_inner());
    }
    drop(g);
    data::<BaseMutex>(m).lock();
    unit()
}
unsafe extern "C" fn condvar_notify_one(c: Obj) -> Obj {
    let cv = data::<CondVar>(c);
    *cv.gen.lock().unwrap_or_else(|e| e.into_inner()) += 1;
    cv.cv.notify_one();
    unit()
}
unsafe extern "C" fn condvar_notify_all(c: Obj) -> Obj {
    let cv = data::<CondVar>(c);
    *cv.gen.lock().unwrap_or_else(|e| e.into_inner()) += 1;
    cv.cv.notify_all();
    unit()
}

// ───────────── 時間、ByteSlice ─────────────

/// `Timestamp.now : IO Timestamp`；Timestamp 是 Duration 的平凡包裝：[秒 : Int, 奈秒 : Int]。
extern "C" fn get_current_time() -> Obj {
    let d = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    unsafe {
        let o = alloc_ctor(0, 2, 0);
        wr(o, 8, crate::prim::int_obj(num_bigint::BigInt::from(d.as_secs())));
        wr(o, 16, crate::prim::int_obj(num_bigint::BigInt::from(d.subsec_nanos())));
        ok(o)
    }
}
/// ByteSlice = [byteArray, start, stop]。
unsafe extern "C" fn byteslice_beq(a: Obj, b: Obj) -> u8 {
    unsafe fn bytes<'a>(s: Obj) -> &'a [u8] {
        let ba = rd(s, 8);
        let n = rd(ba, 8) as usize;
        let start = if is_scalar(rd(s, 16)) { unbox(rd(s, 16)) as usize } else { n }.min(n);
        let stop = if is_scalar(rd(s, 24)) { unbox(rd(s, 24)) as usize } else { n }.min(n).max(start);
        std::slice::from_raw_parts((ba + 24 + start as u64) as *const u8, stop - start)
    }
    (bytes(a) == bytes(b)) as u8
}

// ───────────── Lean shell／FFI／建置資訊 ─────────────

extern "C" fn unit_of(_x: Obj) -> Obj {
    unit()
}
extern "C" fn unit_of_u8(_x: u8) -> Obj {
    unit()
}
extern "C" fn unit_of_usize(_x: usize) -> Obj {
    unit()
}
extern "C" fn false_of(_x: Obj) -> u8 {
    0
}
extern "C" fn true_of(_x: Obj) -> u8 {
    1
}
extern "C" fn empty_string(_x: Obj) -> Obj {
    unsafe { alloc_string("") }
}
extern "C" fn empty_string_u8(_x: u8) -> Obj {
    unsafe { alloc_string("") }
}
extern "C" fn build_type(_x: Obj) -> Obj {
    unsafe { alloc_string("Release") }
}
extern "C" fn believer_trust_level(_x: Obj) -> u32 {
    1024
}
extern "C" fn default_max_heartbeat(_x: Obj) -> Obj {
    box_nat(200_000)
}
extern "C" fn default_max_memory(_x: Obj) -> Obj {
    box_nat(8192)
}
extern "C" fn closure_max_args(_x: Obj) -> Obj {
    box_nat(16)
}
extern "C" fn max_small_nat(_x: Obj) -> Obj {
    box_nat(MAX_SMALL_NAT)
}
extern "C" fn zero_nat(_x: Obj) -> Obj {
    box_nat(0)
}
/// `profileit category opts fn decl`：直接執行（不計時）；C ABI 去掉 ◾。
extern "C" fn profileit(_cat: Obj, _opts: Obj, f: Obj, decl: Obj) -> Obj {
    rt_dec(decl);
    apply_vec(f, &[box_nat(0)])
}
extern "C" fn display_profiling_times() -> Obj {
    unit()
}
/// `hasCompileError env declName`：ruolean 不記錄編譯錯誤。
extern "C" fn has_compile_error(env: Obj, n: Obj) -> u8 {
    rt_dec(env);
    rt_dec(n);
    0
}

// ───────────── Dynlib（dlopen / dlsym） ─────────────

extern "C" {
    fn dlopen(path: *const std::ffi::c_char, mode: i32) -> *mut c_void;
    fn dlsym(h: *mut c_void, s: *const std::ffi::c_char) -> *mut c_void;
    fn dlerror() -> *const std::ffi::c_char;
}
pub struct Dynlib(usize);
pub struct DynSym(usize);
external_kind!(Dynlib, dynlib_finalize, dynlib_class);
external_kind!(DynSym, dynsym_finalize, dynsym_class);

fn io_user_error(msg: &str) -> Obj {
    crate::rt::io_error_result(msg, 1)
}
/// `Dynlib.load path : IO Dynlib`（RTLD_NOW | RTLD_GLOBAL，同 Lean）。
unsafe extern "C" fn dynlib_load(path: Obj) -> Obj {
    let p = string_of(path);
    let c = std::ffi::CString::new(p).unwrap_or_default();
    let h = dlopen(c.as_ptr(), 2 | 0x100);
    if h.is_null() {
        let e = dlerror();
        let msg = if e.is_null() { "?".into() } else { std::ffi::CStr::from_ptr(e).to_string_lossy().into_owned() };
        return io_user_error(&format!("error loading library {p}: {msg}"));
    }
    ok(new_external(dynlib_class(), Dynlib(h as usize)))
}
/// `Dynlib.get? lib sym : Option Symbol`。
unsafe extern "C" fn dynlib_get(lib: Obj, sym: Obj) -> Obj {
    let c = std::ffi::CString::new(string_of(sym)).unwrap_or_default();
    let p = dlsym(data::<Dynlib>(lib).0 as *mut c_void, c.as_ptr());
    if p.is_null() {
        return box_nat(0);
    }
    let o = alloc_ctor(1, 1, 0);
    wr(o, 8, new_external(dynsym_class(), DynSym(p as usize)));
    o
}
/// `Symbol.runAsInit`：以模組初始化函式的 C 簽名 `lean_object* init(uint8_t builtin)` 呼叫，回傳其 IO 結果。
unsafe extern "C" fn dynlib_symbol_run_as_init(_lib: Obj, sym: Obj) -> Obj {
    let f: extern "C" fn(u8) -> Obj = std::mem::transmute(data::<DynSym>(sym).0);
    f(1)
}

// ───────────── Windows 時區（其他平台不支援） ─────────────

extern "C" fn windows_tz_id(_t: u64) -> Obj {
    io_user_error("Windows time zone database is only available on Windows")
}
extern "C" fn windows_next_transition(_id: Obj, _t: u64, _b: u8) -> Obj {
    io_user_error("Windows time zone database is only available on Windows")
}

/// C 符號名 → 位址。
pub fn lookup(sym: &str) -> Option<usize> {
    macro_rules! t {
        ($($n:literal => $f:expr),* $(,)?) => {
            match sym { $($n => Some($f as *const () as usize),)* _ => None }
        };
    }
    t! {
        "lean_io_basemutex_new" => basemutex_new,
        "lean_io_basemutex_lock" => basemutex_lock,
        "lean_io_basemutex_try_lock" => basemutex_try_lock,
        "lean_io_basemutex_unlock" => basemutex_unlock,
        "lean_io_baserecmutex_new" => baserecmutex_new,
        "lean_io_baserecmutex_lock" => baserecmutex_lock,
        "lean_io_baserecmutex_try_lock" => baserecmutex_try_lock,
        "lean_io_baserecmutex_unlock" => baserecmutex_unlock,
        "lean_io_basesharedmutex_new" => basesharedmutex_new,
        "lean_io_basesharedmutex_read" => basesharedmutex_read,
        "lean_io_basesharedmutex_try_read" => basesharedmutex_try_read,
        "lean_io_basesharedmutex_write" => basesharedmutex_write,
        "lean_io_basesharedmutex_try_write" => basesharedmutex_try_write,
        "lean_io_basesharedmutex_unlock_read" => basesharedmutex_unlock_read,
        "lean_io_basesharedmutex_unlock_write" => basesharedmutex_unlock_write,
        "lean_io_condvar_new" => condvar_new,
        "lean_io_condvar_wait" => condvar_wait,
        "lean_io_condvar_notify_one" => condvar_notify_one,
        "lean_io_condvar_notify_all" => condvar_notify_all,
        "lean_get_current_time" => get_current_time,
        "lean_byteslice_beq" => byteslice_beq,
        "lean_internal_enable_debug" => unit_of,
        "lean_internal_set_exit_on_panic" => unit_of_u8,
        "lean_internal_set_max_heartbeat" => unit_of_usize,
        "lean_internal_set_max_memory" => unit_of_usize,
        "lean_internal_set_thread_stack_size" => unit_of_usize,
        "lean_internal_get_build_type" => build_type,
        "lean_internal_get_believer_trust_level" => believer_trust_level,
        "lean_internal_get_default_max_heartbeat" => default_max_heartbeat,
        "lean_internal_get_default_max_memory" => default_max_memory,
        "lean_internal_get_default_verbose" => true_of,
        "lean_internal_get_option_overrides" => zero_nat,
        "lean_internal_has_address_sanitizer" => false_of,
        "lean_internal_is_debug" => false_of,
        "lean_internal_is_multi_thread" => true_of,
        "lean_get_internal_linker_flags" => empty_string,
        "lean_get_linker_flags" => empty_string_u8,
        "lean_get_leanc_extra_flags" => empty_string,
        "lean_get_leanc_internal_flags" => empty_string,
        "lean_closure_max_args" => closure_max_args,
        "lean_max_small_nat" => max_small_nat,
        "lean_libuv_version" => zero_nat,
        "lean_openssl_version" => zero_nat,
        "lean_profileit" => profileit,
        "lean_display_cumulative_profiling_times" => display_profiling_times,
        "lean_has_compile_error" => has_compile_error,
        "lean_dynlib_load" => dynlib_load,
        "lean_dynlib_get" => dynlib_get,
        "lean_dynlib_symbol_run_as_init" => dynlib_symbol_run_as_init,
        "lean_get_windows_local_timezone_id_at" => windows_tz_id,
        "lean_windows_get_next_transition" => windows_next_transition,
    }
}
