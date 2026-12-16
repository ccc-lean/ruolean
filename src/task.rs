//! Lean 的 Task API 與相關 IO 原語（`BaseIO.asTask`、`Task.get`、`IO.wait`、`IO.sleep` …）。
//!
//! 每個非同步 Task 以一條作業系統執行緒執行（不實作 Lean 的執行緒池與優先度排程；
//! `.dedicated` 與其他優先度一視同仁）。帶到 Task 執行緒的物件先標成跨執行緒物件（引用計數改用原子操作，v1.36）。
//!
//! 4.36 的呼叫慣例：`BaseIO α` 編譯後直接回傳值；`IO α`/`EIO ε α` 回傳 `EST.Out`
//!（ctor 0 = ok [值]，ctor 1 = error [錯誤]）。`◾`（型別等無關參數）與世界狀態照樣佔一個參數位置。

use crate::rt::{
    alloc_ctor, alloc_task, apply_vec, box_nat, rd, rt_dec, rt_inc, string_of, tag_of, task_complete,
    task_done, task_wait, wr,
};

thread_local! {
    /// 這條執行緒正在執行的 Task（`IO.checkCanceled` 用）；0 表示不在 Task 中。
    static CURRENT: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Task 執行緒的堆疊大小（非尾遞迴的 Lean 函式可能很深）。
const STACK: usize = 256 * 1024 * 1024;

/// 在新執行緒執行 `work`，其結果成為新 Task 的值。回傳 Task（一個引用，歸呼叫端）。
/// `shared`：`work` 帶到新執行緒的 Lean 物件，先標成跨執行緒物件（v1.36）。
pub(crate) fn spawn_task(shared: &[u64], work: impl FnOnce() -> u64 + Send + 'static) -> u64 {
    for &o in shared {
        crate::rt::mark_mt(o);
    }
    unsafe {
        let t = alloc_task(None);
        rt_inc(t, 1); // 執行緒持有一個引用，完成後放掉
        let tt = t;
        let r = std::thread::Builder::new().stack_size(STACK).spawn(move || {
            CURRENT.with(|c| c.set(tt));
            let v = work();
            CURRENT.with(|c| c.set(0));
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
pub(crate) unsafe fn get_own(t: u64) -> u64 {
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
    spawn_task(&[f], move || apply_vec(f, &[box_nat(0)]))
}

/// `Task.get`（lean_task_get_own：擁有 Task）
pub(crate) extern "C" fn task_get(_a: u64, t: u64) -> u64 {
    unsafe { get_own(t) }
}

/// `Task.map (f : α → β) (x : Task α) (prio) (sync)`
pub(crate) extern "C" fn task_map(_a: u64, _b: u64, f: u64, t: u64, _prio: u64, _sync: u8) -> u64 {
    spawn_task(&[f, t], move || unsafe { apply_vec(f, &[get_own(t)]) })
}

/// `Task.bind (x : Task α) (f : α → Task β) (prio) (sync)`
pub(crate) extern "C" fn task_bind(_a: u64, _b: u64, t: u64, f: u64, _prio: u64, _sync: u8) -> u64 {
    spawn_task(&[f, t], move || unsafe { get_own(apply_vec(f, &[get_own(t)])) })
}

/// `BaseIO.asTask (act : BaseIO α) (prio)`
pub(crate) extern "C" fn base_io_as_task(_a: u64, act: u64, _prio: u64, _w: u64) -> u64 {
    spawn_task(&[act], move || apply_vec(act, &[box_nat(0)]))
}

/// `IO.asTask (act : IO α) (prio) : BaseIO (Task (Except IO.Error α))`
pub(crate) extern "C" fn io_as_task(_a: u64, act: u64, _prio: u64, _w: u64) -> u64 {
    spawn_task(&[act], move || unsafe { out_to_except(io_run(act)) })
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
    spawn_task(&[f, t], move || unsafe { apply_vec(f, &[get_own(t), box_nat(0)]) })
}

/// `BaseIO.bindTask (t : Task α) (f : α → BaseIO (Task β)) (prio) (sync)`
pub(crate) extern "C" fn base_io_bind_task(_a: u64, _b: u64, t: u64, f: u64, _prio: u64, _sync: u8, _w: u64) -> u64 {
    spawn_task(&[f, t], move || unsafe { get_own(apply_vec(f, &[get_own(t), box_nat(0)])) })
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

/// `IO.cancel t`：設定取消旗標（協作式：Task 以 `IO.checkCanceled` 檢查後自行結束）。
pub(crate) extern "C" fn io_cancel(_a: u64, t: u64, _w: u64) -> u64 {
    if !crate::rt::is_scalar(t) && unsafe { crate::rt::tag_of(t) } == crate::rt::TAG_TASK {
        unsafe { crate::rt::task_state(t) }.canceled.store(true, std::sync::atomic::Ordering::SeqCst);
    }
    box_nat(0)
}

/// `IO.checkCanceled`：目前執行緒的 Task 是否已被取消（不在 Task 中則為 false）。
pub(crate) extern "C" fn io_check_canceled(_w: u64) -> u8 {
    let t = CURRENT.with(|c| c.get());
    (t != 0 && unsafe { crate::rt::task_state(t) }.canceled.load(std::sync::atomic::Ordering::SeqCst)) as u8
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
    // Lean 執行期模式：Task／Promise 一律用 Lean 的（物件佈局不同）
    if crate::leanmode::enabled() && (name.starts_with("Task.") || name.contains("Task") || name.starts_with("IO.wait") || name == "IO.cancel" || name == "IO.checkCanceled") {
        return None;
    }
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
        _ => return None,
    })
}
