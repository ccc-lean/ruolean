//! Lean 的 Task API 與相關 IO 原語（`BaseIO.asTask`、`Task.get`、`IO.wait`、`IO.sleep` …）。
//!
//! 每個非同步 Task 以一條作業系統執行緒執行（不實作 Lean 的執行緒池與優先度排程；
//! `.dedicated` 與其他優先度一視同仁）。引用計數是原子的，物件可跨執行緒共享。
//!
//! 4.36 的呼叫慣例：`BaseIO α` 編譯後直接回傳值；`IO α`/`EIO ε α` 回傳 `EST.Out`
//!（ctor 0 = ok [值]，ctor 1 = error [錯誤]）。`◾`（型別等無關參數）與世界狀態照樣佔一個參數位置。

use crate::rt::{
    alloc_ctor, alloc_task, apply_vec, box_nat, rd, rt_dec, rt_inc, string_of, tag_of, task_complete,
    task_done, task_wait, wr,
};

/// Task 執行緒的堆疊大小（非尾遞迴的 Lean 函式可能很深）。
const STACK: usize = 256 * 1024 * 1024;

/// 在新執行緒執行 `work`，其結果成為新 Task 的值。回傳 Task（引用計數 1，歸呼叫端）。
fn spawn_task(work: impl FnOnce() -> u64 + Send + 'static) -> u64 {
    unsafe {
        let t = alloc_task(None);
        rt_inc(t, 1); // 執行緒持有一個引用，完成後放掉
        let tt = t;
        let r = std::thread::Builder::new().stack_size(STACK).spawn(move || {
            let v = work();
            task_complete(tt, v);
            rt_dec(tt);
        });
        if r.is_err() {
            crate::rt::fatal("無法建立 Task 執行緒");
        }
        t
    }
}

/// 取得 Task 的結果並放掉 Task 的引用（擁有 t）；回傳值歸呼叫端。
unsafe fn get_own(t: u64) -> u64 {
    let v = task_wait(t);
    rt_inc(v, 1);
    rt_dec(t);
    v
}

/// `EST.Out`（ok=0 / error=1）→ `Except`（error=0 / ok=1）；擁有 r。
unsafe fn out_to_except(r: u64) -> u64 {
    let ok = tag_of(r) == 0;
    let v = rd(r, 8);
    rt_inc(v, 1);
    rt_dec(r);
    let e = alloc_ctor(if ok { 1 } else { 0 }, 1, 0);
    wr(e, 8, v);
    e
}

pub(crate) extern "C" fn task_pure(_a: u64, v: u64) -> u64 {
    unsafe { alloc_task(Some(v)) }
}

/// `Task.spawn (fn : Unit → α) (prio)`
pub(crate) extern "C" fn task_spawn(_a: u64, f: u64, _prio: u64) -> u64 {
    spawn_task(move || apply_vec(f, &[box_nat(0)]))
}

/// `Task.get`（lean_task_get_own：擁有 Task）
pub(crate) extern "C" fn task_get(_a: u64, t: u64) -> u64 {
    unsafe { get_own(t) }
}

/// `Task.map (f : α → β) (x : Task α) (prio) (sync)`
pub(crate) extern "C" fn task_map(_a: u64, _b: u64, f: u64, t: u64, _prio: u64, _sync: u8) -> u64 {
    spawn_task(move || unsafe { apply_vec(f, &[get_own(t)]) })
}

/// `Task.bind (x : Task α) (f : α → Task β) (prio) (sync)`
pub(crate) extern "C" fn task_bind(_a: u64, _b: u64, t: u64, f: u64, _prio: u64, _sync: u8) -> u64 {
    spawn_task(move || unsafe { get_own(apply_vec(f, &[get_own(t)])) })
}

/// `BaseIO.asTask (act : BaseIO α) (prio)`
pub(crate) extern "C" fn base_io_as_task(_a: u64, act: u64, _prio: u64, _w: u64) -> u64 {
    spawn_task(move || apply_vec(act, &[box_nat(0)]))
}

/// `IO.asTask (act : IO α) (prio) : BaseIO (Task (Except IO.Error α))`
pub(crate) extern "C" fn io_as_task(_a: u64, act: u64, _prio: u64, _w: u64) -> u64 {
    spawn_task(move || unsafe { out_to_except(io_run(act)) })
}

/// `EIO.asTask (act : EIO ε α) (prio) : BaseIO (Task (Except ε α))`
pub(crate) extern "C" fn eio_as_task(_e: u64, _a: u64, act: u64, _prio: u64, _w: u64) -> u64 {
    io_as_task(0, act, _prio, _w)
}

/// 執行 IO 動作；執行期錯誤（未實作的外部函式等）轉成 IO 錯誤結果。
fn io_run(act: u64) -> u64 {
    let r = apply_vec(act, &[box_nat(0)]);
    crate::rt::finish_io(r, 1)
}

/// `BaseIO.mapTask (f : α → BaseIO β) (t : Task α) (prio) (sync)`
pub(crate) extern "C" fn base_io_map_task(_a: u64, _b: u64, f: u64, t: u64, _prio: u64, _sync: u8, _w: u64) -> u64 {
    spawn_task(move || unsafe { apply_vec(f, &[get_own(t), box_nat(0)]) })
}

/// `BaseIO.bindTask (t : Task α) (f : α → BaseIO (Task β)) (prio) (sync)`
pub(crate) extern "C" fn base_io_bind_task(_a: u64, _b: u64, t: u64, f: u64, _prio: u64, _sync: u8, _w: u64) -> u64 {
    spawn_task(move || unsafe { get_own(apply_vec(f, &[get_own(t), box_nat(0)])) })
}

/// `IO.wait (t : Task α) : BaseIO α`
pub(crate) extern "C" fn io_wait(_a: u64, t: u64, _w: u64) -> u64 {
    unsafe { get_own(t) }
}

/// `IO.waitAny (tasks : @& List (Task α)) (h : tasks.length > 0) : BaseIO α`
pub(crate) extern "C" fn io_wait_any(_a: u64, tasks: u64, _h: u64, _w: u64) -> u64 {
    let ts = crate::ext::list_elems(tasks);
    loop {
        for &t in &ts {
            unsafe {
                if task_done(t) {
                    let v = task_wait(t);
                    rt_inc(v, 1);
                    return v;
                }
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

/// `IO.cancel`：不支援取消，視為無作用。
pub(crate) extern "C" fn io_cancel(_a: u64, _t: u64, _w: u64) -> u64 {
    box_nat(0)
}

/// `IO.checkCanceled`：永遠回傳 false。
pub(crate) extern "C" fn io_check_canceled(_w: u64) -> u8 {
    0
}

pub(crate) extern "C" fn prio_default() -> u64 {
    box_nat(0)
}
pub(crate) extern "C" fn prio_max() -> u64 {
    box_nat(8)
}
pub(crate) extern "C" fn prio_dedicated() -> u64 {
    box_nat(9)
}

/// `IO.sleep (ms : UInt32) : BaseIO Unit`
pub(crate) extern "C" fn io_sleep(ms: u32, _w: u64) -> u64 {
    std::thread::sleep(std::time::Duration::from_millis(ms as u64));
    box_nat(0)
}

/// `IO.FS.readFile (fname : @& FilePath) : IO String`（FilePath 是包著 String 的結構，執行期即 String）
pub(crate) extern "C" fn io_fs_read_file(path: u64, w: u64) -> u64 {
    let p = unsafe { string_of(path) }.to_string();
    match std::fs::read(&p) {
        Ok(bytes) => match String::from_utf8(bytes) {
            Ok(s) => unsafe { crate::ext::io_ok(crate::rt::alloc_string(&s), w) },
            Err(_) => crate::rt::io_error_result(&format!("{p}: 檔案內容不是有效的 UTF-8"), 1),
        },
        Err(e) => crate::rt::io_error_result(&format!("{p}: {e}"), 1),
    }
}

/// 單調時鐘的起點（行程內第一次取用時）。
fn mono_origin() -> std::time::Instant {
    static T0: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    *T0.get_or_init(std::time::Instant::now)
}

/// `IO.monoMsNow : BaseIO Nat`
pub(crate) extern "C" fn io_mono_ms_now(_w: u64) -> u64 {
    box_nat(mono_origin().elapsed().as_millis() as u64)
}

/// `IO.monoNanosNow : BaseIO Nat`
pub(crate) extern "C" fn io_mono_nanos_now(_w: u64) -> u64 {
    box_nat(mono_origin().elapsed().as_nanos() as u64)
}

/// `IO.getEnv (var : @& String) : BaseIO (Option String)`
pub(crate) extern "C" fn io_get_env(var: u64, _w: u64) -> u64 {
    match std::env::var(unsafe { string_of(var) }) {
        Ok(v) => unsafe {
            let o = alloc_ctor(1, 1, 0); // Option.some
            wr(o, 8, crate::rt::alloc_string(&v));
            o
        },
        Err(_) => box_nat(0), // Option.none
    }
}

/// ext::lookup 的 Task/IO 部分。
pub(crate) fn lookup(name: &str) -> Option<usize> {
    Some(match name {
        "Task.pure" => task_pure as *const () as usize,
        "Task.spawn" => task_spawn as *const () as usize,
        "Task.get" => task_get as *const () as usize,
        "Task.map" => task_map as *const () as usize,
        "Task.bind" => task_bind as *const () as usize,
        "Task.Priority.default" => prio_default as *const () as usize,
        "Task.Priority.max" => prio_max as *const () as usize,
        "Task.Priority.dedicated" => prio_dedicated as *const () as usize,
        "BaseIO.asTask" => base_io_as_task as *const () as usize,
        "IO.asTask" => io_as_task as *const () as usize,
        "EIO.asTask" => eio_as_task as *const () as usize,
        "BaseIO.mapTask" => base_io_map_task as *const () as usize,
        "BaseIO.bindTask" => base_io_bind_task as *const () as usize,
        "IO.wait" => io_wait as *const () as usize,
        "IO.waitAny" => io_wait_any as *const () as usize,
        "IO.cancel" => io_cancel as *const () as usize,
        "IO.checkCanceled" => io_check_canceled as *const () as usize,
        "IO.sleep" => io_sleep as *const () as usize,
        "IO.getEnv" => io_get_env as *const () as usize,
        "IO.monoMsNow" => io_mono_ms_now as *const () as usize,
        "IO.monoNanosNow" => io_mono_nanos_now as *const () as usize,
        "IO.FS.readFile" => io_fs_read_file as *const () as usize,
        _ => return None,
    })
}
