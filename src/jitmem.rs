//! JIT 機器碼的記憶體（v1.43）。
//!
//! cranelift-jit 的 `SystemMemoryProvider` 每次 `finalize_definitions` 都結束目前的區塊：已經設成可執行的頁
//! 不能再寫，下一個函式從新的一頁開始。惰性編譯每次只放入一兩個函式（約 1～2 KB）就 finalize，每次卻用掉
//! 一整頁（Apple Silicon 是 16 KB），冷啟動的前端因此多用約 900 MB（5.8 萬個區塊）。
//!
//! macOS arm64 上改用 `MAP_JIT` 的區段：頁面一直是可讀寫可執行，由每條執行緒各自切換「可寫」或「可執行」
//! （`pthread_jit_write_protect_np`）。寫入機器碼的執行緒在配置時切到可寫，finalize 時清除指令快取並切回
//! 可執行；其他執行緒同時執行同一頁的舊函式不受影響。函式因此一個接一個緊密排列。
//! 資料（可寫與唯讀）從一般的讀寫區段配置（唯讀的資料不另外設保護）。
//!
//! `RUOLEAN_JIT_MEM=system` 改回 cranelift-jit 的預設（比較用）。

use cranelift_jit::{BranchProtection, JITMemoryKind, JITMemoryProvider};

/// 是否使用緊密配置（macOS arm64，且沒有設 `RUOLEAN_JIT_MEM=system`）。
pub fn provider() -> Option<Box<dyn JITMemoryProvider + Send>> {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        if std::env::var("RUOLEAN_JIT_MEM").as_deref() != Ok("system") {
            return Some(Box::new(imp::Packed::default()));
        }
    }
    None
}

/// 讓目前的執行緒回到「可執行」（編譯中途出錯、沒有走到 finalize 時呼叫；其他平台不做事）。
pub fn exec_mode() {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    imp::exec_mode();
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
mod imp {
    use super::*;
    use std::cell::Cell;
    use std::io;

    extern "C" {
        fn mmap(addr: *mut u8, len: usize, prot: i32, flags: i32, fd: i32, off: i64) -> *mut u8;
        fn munmap(addr: *mut u8, len: usize) -> i32;
        fn pthread_jit_write_protect_np(enabled: i32);
        fn sys_icache_invalidate(start: *mut u8, len: usize);
    }
    const PROT_READ: i32 = 1;
    const PROT_WRITE: i32 = 2;
    const PROT_EXEC: i32 = 4;
    const MAP_PRIVATE: i32 = 0x2;
    const MAP_ANON: i32 = 0x1000;
    const MAP_JIT: i32 = 0x800;
    const MAP_FAILED: *mut u8 = !0usize as *mut u8;

    /// 機器碼區段的大小（虛擬位址；只有寫到的頁才佔實體記憶體）
    const CODE_CHUNK: usize = 64 << 20;
    /// 資料區段的大小
    const DATA_CHUNK: usize = 4 << 20;

    thread_local! {
        /// 這條執行緒目前是否切到「可寫」
        static WRITING: Cell<bool> = const { Cell::new(false) };
    }

    pub(super) fn exec_mode() {
        WRITING.with(|w| {
            if w.get() {
                unsafe { pthread_jit_write_protect_np(1) };
                w.set(false);
            }
        });
    }

    fn write_mode() {
        WRITING.with(|w| {
            if !w.get() {
                unsafe { pthread_jit_write_protect_np(0) };
                w.set(true);
            }
        });
    }

    /// 一種記憶體的遞增配置器。
    #[derive(Default)]
    struct Bump {
        cur: usize,
        end: usize,
        chunks: Vec<(usize, usize)>,
    }

    impl Bump {
        fn alloc(&mut self, size: usize, align: u64, code: bool) -> io::Result<*mut u8> {
            let align = (align as usize).max(1);
            let start = self.cur.div_ceil(align) * align;
            if self.cur != 0 && start + size <= self.end {
                self.cur = start + size;
                return Ok(start as *mut u8);
            }
            let chunk = if code { CODE_CHUNK } else { DATA_CHUNK };
            // 對齊不超過頁的大小（16 KB）：區段的開頭已經對齊
            let len = size.max(1).next_multiple_of(16 << 10).max(chunk);
            let (prot, flags) = if code {
                (PROT_READ | PROT_WRITE | PROT_EXEC, MAP_PRIVATE | MAP_ANON | MAP_JIT)
            } else {
                (PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANON)
            };
            let p = unsafe { mmap(std::ptr::null_mut(), len, prot, flags, -1, 0) };
            if p == MAP_FAILED {
                return Err(io::Error::last_os_error());
            }
            let base = p as usize;
            self.chunks.push((base, len));
            self.cur = base + size;
            self.end = base + len;
            Ok(p)
        }
    }

    #[derive(Default)]
    pub(super) struct Packed {
        code: Bump,
        data: Bump,
        /// 上次 finalize 之後寫入的機器碼範圍（相鄰的合併）
        dirty: Vec<(usize, usize)>,
    }

    impl JITMemoryProvider for Packed {
        fn allocate(&mut self, size: usize, align: u64, kind: JITMemoryKind) -> io::Result<*mut u8> {
            match kind {
                JITMemoryKind::Executable => {
                    // 呼叫端在配置之後立刻複製機器碼，finalize 時再寫入重定位
                    write_mode();
                    let p = self.code.alloc(size, align, true)? as usize;
                    match self.dirty.last_mut() {
                        Some((s, n)) if *s + *n <= p && p - (*s + *n) < 64 => *n = p + size - *s,
                        _ => self.dirty.push((p, size)),
                    }
                    Ok(p as *mut u8)
                }
                JITMemoryKind::Writable | JITMemoryKind::ReadOnly => self.data.alloc(size, align, false),
            }
        }

        unsafe fn free_memory(&mut self) {
            exec_mode();
            for b in [&mut self.code, &mut self.data] {
                for (p, n) in b.chunks.drain(..) {
                    munmap(p as *mut u8, n);
                }
                b.cur = 0;
                b.end = 0;
            }
            self.dirty.clear();
        }

        fn finalize(&mut self, _bp: BranchProtection) -> cranelift_module::ModuleResult<()> {
            for (p, n) in self.dirty.drain(..) {
                unsafe { sys_icache_invalidate(p as *mut u8, n) };
            }
            exec_mode();
            Ok(())
        }
    }
}
