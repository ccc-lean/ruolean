//! 行程內的指令位址取樣（v1.45，`RUOLEAN_PROF=1`）。
//!
//! macOS 的 `sample` 只按函式彙總（同一行的多個位移合併），沒有 Xcode 也不能用 `xctrace`，看不出 JIT 程式碼或
//! 執行期函式裡是哪幾條指令熱。這裡以 `ITIMER_PROF`（行程的 CPU 時間）定時送 `SIGPROF`，訊號處理函式記下被中斷的
//! PC；行程結束時寫出 `/tmp/ruolean-prof-<pid>.txt`（每行「位址 次數」，第一行是 `prof::start` 的位址，用來換算
//! ruolean 執行檔的 ASLR 位移）。搭配 `RUOLEAN_PERFMAP=1` 的 `/tmp/perf-<pid>.map` 對應 JIT 函式；
//! `scripts/prof.py` 彙總。只支援 macOS arm64。

use std::sync::atomic::{AtomicUsize, Ordering};

const CAP: usize = 1 << 22;
static SAMPLES: [AtomicUsize; CAP] = [const { AtomicUsize::new(0) }; CAP];
static N: AtomicUsize = AtomicUsize::new(0);

/// `RUOLEAN_PROF` 有設定時開始取樣（每 250 µs 的 CPU 時間一次）。
pub fn start() {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    unsafe {
        if std::env::var_os("RUOLEAN_PROF").is_none() {
            return;
        }
        #[repr(C)]
        struct SigAction {
            handler: usize,
            mask: u32,
            flags: i32,
        }
        #[repr(C)]
        struct TimeVal {
            sec: i64,
            usec: i32,
            _pad: i32,
        }
        #[repr(C)]
        struct ITimerVal {
            interval: TimeVal,
            value: TimeVal,
        }
        extern "C" {
            fn sigaction(sig: i32, act: *const SigAction, old: *mut SigAction) -> i32;
            fn setitimer(which: i32, new: *const ITimerVal, old: *mut ITimerVal) -> i32;
            fn atexit(f: extern "C" fn()) -> i32;
        }
        const SIGPROF: i32 = 27;
        const SA_SIGINFO: i32 = 0x40;
        const SA_RESTART: i32 = 0x2;
        const ITIMER_PROF: i32 = 2;
        let act = SigAction { handler: handler as *const () as usize, mask: 0, flags: SA_SIGINFO | SA_RESTART };
        sigaction(SIGPROF, &act, std::ptr::null_mut());
        let tv = TimeVal { sec: 0, usec: 250, _pad: 0 };
        let it = ITimerVal { interval: TimeVal { ..tv }, value: TimeVal { sec: 0, usec: 250, _pad: 0 } };
        setitimer(ITIMER_PROF, &it, std::ptr::null_mut());
        atexit(dump);
    }
}

/// 訊號處理函式：從 `ucontext_t` 取出被中斷的 PC（arm64：`uc_mcontext` @48，其中 `__ss.__pc` @272）。
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
extern "C" fn handler(_sig: i32, _info: *mut u8, uc: *mut u8) {
    unsafe {
        let mc = *(uc.add(48) as *const *const u8);
        if mc.is_null() {
            return;
        }
        let pc = *(mc.add(272) as *const usize);
        let i = N.fetch_add(1, Ordering::Relaxed);
        if i < CAP {
            SAMPLES[i].store(pc, Ordering::Relaxed);
        }
    }
}

extern "C" fn dump() {
    let n = N.load(Ordering::Relaxed).min(CAP);
    let mut counts: std::collections::HashMap<usize, usize> = std::collections::HashMap::new();
    for s in &SAMPLES[..n] {
        *counts.entry(s.load(Ordering::Relaxed)).or_default() += 1;
    }
    let mut v: Vec<(usize, usize)> = counts.into_iter().collect();
    v.sort_by_key(|x| std::cmp::Reverse(x.1));
    let mut out = format!("{:x} start\n", start as *const () as usize);
    #[repr(C)]
    struct DlInfo {
        fname: *const std::ffi::c_char,
        fbase: usize,
        sname: *const std::ffi::c_char,
        saddr: usize,
    }
    extern "C" {
        fn dladdr(addr: usize, info: *mut DlInfo) -> i32;
    }
    for (pc, c) in v {
        // 動態函式庫中的位址（系統的 malloc 等）直接以 dladdr 取得符號名
        let mut info = DlInfo { fname: std::ptr::null(), fbase: 0, sname: std::ptr::null(), saddr: 0 };
        let sym = unsafe {
            if dladdr(pc, &mut info) != 0 && !info.sname.is_null() && !info.fname.is_null() {
                let f = std::ffi::CStr::from_ptr(info.fname).to_string_lossy();
                if f.ends_with("/ruolean") {
                    String::new()
                } else {
                    format!(" {}", std::ffi::CStr::from_ptr(info.sname).to_string_lossy())
                }
            } else {
                String::new()
            }
        };
        out.push_str(&format!("{pc:x} {c}{sym}\n"));
    }
    let path = format!("/tmp/ruolean-prof-{}.txt", std::process::id());
    let _ = std::fs::write(&path, out);
    eprintln!("[prof] {n} 個樣本 → {path}");
}
