//! Lean 的 IO 執行期：檔案 Handle、檔案系統、行程、Promise、標準串流（C 符號名、C ABI）。
//!
//! - `IO α` 回傳 `EST.Out`：ok = ctor 0 [值]，error = ctor 1 [IO.Error]；`BaseIO α` 直接回傳值。
//! - Handle 是 lean.h 相容的外部物件（tag 254：類別指標 @8、資料 @16），由 `lean_register_external_class`
//!   登記的 finalize 在釋放時關檔；專案的 C 程式用 lean.h 建立的外部物件也走同一套。
//! - 錯誤依 errno 對應到 `IO.Error` 的建構子（同 Lean 的 `lean_decode_io_error`）。

#![allow(clippy::missing_safety_doc)]

use crate::prim::alloc_byte_array;
use crate::rt::*;
use std::ffi::c_void;
use std::io::{BufRead, Read, Seek, Write};

type Obj = u64;

pub const TAG_EXTERNAL: u8 = 254;

// ───────────── 外部物件（lean.h 的 lean_external_class） ─────────────

#[repr(C)]
pub struct ExternalClass {
    pub finalize: unsafe extern "C" fn(*mut c_void),
    pub foreach: unsafe extern "C" fn(*mut c_void, Obj),
}

/// lean.h：`lean_register_external_class(finalize, foreach)`。
#[no_mangle]
pub extern "C" fn lean_register_external_class(
    finalize: unsafe extern "C" fn(*mut c_void),
    foreach: unsafe extern "C" fn(*mut c_void, Obj),
) -> *mut ExternalClass {
    Box::into_raw(Box::new(ExternalClass { finalize, foreach }))
}

/// 釋放外部物件時由 `rt::release` 呼叫：執行類別的 finalize。
pub unsafe fn finalize_external(o: Obj) {
    let cls = rd(o, 8) as *const ExternalClass;
    let data = rd(o, 16) as *mut c_void;
    if !cls.is_null() {
        ((*cls).finalize)(data);
    }
}

pub(crate) unsafe fn alloc_external(cls: *const ExternalClass, data: *mut c_void) -> Obj {
    let o = alloc_raw(24);
    (o as *mut i32).write(1);
    ((o + 6) as *mut u8).write(0);
    ((o + 7) as *mut u8).write(TAG_EXTERNAL);
    wr(o, 8, cls as u64);
    wr(o, 16, data as u64);
    o
}

// ───────────── IO 結果與錯誤 ─────────────

pub(crate) fn ok(v: Obj) -> Obj {
    unsafe {
        let r = alloc_ctor(0, 1, 0);
        wr(r, 8, v);
        r
    }
}
pub(crate) fn ok_unit() -> Obj {
    ok(box_nat(0))
}
pub(crate) fn err(e: Obj) -> Obj {
    unsafe {
        let r = alloc_ctor(1, 1, 0);
        wr(r, 8, e);
        r
    }
}
pub(crate) fn mk_str(s: &str) -> Obj {
    unsafe { alloc_string(s) }
}
pub(crate) fn some(v: Obj) -> Obj {
    unsafe {
        let o = alloc_ctor(1, 1, 0);
        wr(o, 8, v);
        o
    }
}
pub(crate) fn pair(a: Obj, b: Obj) -> Obj {
    unsafe {
        let o = alloc_ctor(0, 2, 0);
        wr(o, 8, a);
        wr(o, 16, b);
        o
    }
}
unsafe fn sstr<'a>(s: Obj) -> &'a str {
    string_of(s)
}

/// `IO.Error` 建構子：物件欄位（檔名、說明）之後是 UInt32 的 osCode。
fn io_error(cidx: u8, fname: Option<Obj>, code: u32, details: &str) -> Obj {
    unsafe {
        let objs: Vec<Obj> = match fname {
            Some(f) => vec![f, mk_str(details)],
            None => vec![mk_str(details)],
        };
        let e = alloc_ctor(cidx, objs.len() as u32, 4);
        for (i, v) in objs.iter().enumerate() {
            wr(e, 8 + 8 * i as u64, *v);
        }
        ((e + 8 + 8 * objs.len() as u64) as *mut u32).write(code);
        e
    }
}

/// errno → IO.Error（同 Lean 的 `lean_decode_io_error`）。`fname` 借用。
pub fn decode_io_error(errno: i32, fname: Option<&str>) -> Obj {
    let details = std::io::Error::from_raw_os_error(errno).to_string();
    let details = details.split(" (os error").next().unwrap_or(&details).to_string();
    let code = errno as u32;
    let opt = |f: Option<&str>| -> Obj { f.map(|s| some(mk_str(s))).unwrap_or(box_nat(0)) };
    let req = |f: Option<&str>| -> Obj { mk_str(f.unwrap_or("")) };
    use libc_errno::*;
    match errno {
        EINTR => io_error(10, Some(req(fname)), code, &details),
        ELOOP | ENAMETOOLONG | EDESTADDRREQ | EILSEQ | EINVAL | EDOM | EBADF => {
            io_error(12, Some(opt(fname)), code, &details)
        }
        ENOENT => io_error(11, Some(req(fname)), code, &details),
        EACCES | EROFS | ECONNREFUSED | EPERM => io_error(13, Some(opt(fname)), code, &details),
        EMFILE | ENFILE | ENOSPC | E2BIG | EAGAIN | EMLINK => io_error(14, Some(opt(fname)), code, &details),
        EISDIR | EBADMSG | ENOTDIR => io_error(15, Some(opt(fname)), code, &details),
        ENXIO | EHOSTUNREACH | ENETUNREACH | ECHILD | ESRCH => io_error(16, Some(opt(fname)), code, &details),
        EEXIST | EINPROGRESS | EISCONN => io_error(0, Some(opt(fname)), code, &details),
        EIO => io_error(5, None, code, &details),
        ENOTEMPTY => io_error(6, None, code, &details),
        ENOTTY => io_error(7, None, code, &details),
        ECONNRESET | EIDRM | ENETDOWN | ENETRESET | ENOLINK | EPIPE => io_error(3, None, code, &details),
        EPROTO | EPROTONOSUPPORT | EPROTOTYPE => io_error(8, None, code, &details),
        ETIMEDOUT => io_error(9, None, code, &details),
        EADDRINUSE | EBUSY | EDEADLK | ETXTBSY => io_error(2, None, code, &details),
        EAFNOSUPPORT | ENODEV | ENOPROTOOPT | ENOSYS | EOPNOTSUPP | ERANGE | ESPIPE | EXDEV => {
            io_error(4, None, code, &details)
        }
        _ => io_error(1, None, code, &details),
    }
}

/// errno 常數（macOS 與 Linux 不同）。
#[allow(dead_code)]
mod libc_errno {
    pub const EPERM: i32 = 1;
    pub const ENOENT: i32 = 2;
    pub const ESRCH: i32 = 3;
    pub const EINTR: i32 = 4;
    pub const EIO: i32 = 5;
    pub const ENXIO: i32 = 6;
    pub const E2BIG: i32 = 7;
    pub const EBADF: i32 = 9;
    pub const ECHILD: i32 = 10;
    pub const EACCES: i32 = 13;
    pub const EBUSY: i32 = 16;
    pub const EEXIST: i32 = 17;
    pub const EXDEV: i32 = 18;
    pub const ENODEV: i32 = 19;
    pub const ENOTDIR: i32 = 20;
    pub const EISDIR: i32 = 21;
    pub const EINVAL: i32 = 22;
    pub const ENFILE: i32 = 23;
    pub const EMFILE: i32 = 24;
    pub const ENOTTY: i32 = 25;
    pub const ETXTBSY: i32 = 26;
    pub const ENOSPC: i32 = 28;
    pub const ESPIPE: i32 = 29;
    pub const EROFS: i32 = 30;
    pub const EMLINK: i32 = 31;
    pub const EPIPE: i32 = 32;
    pub const EDOM: i32 = 33;
    pub const ERANGE: i32 = 34;
    #[cfg(target_os = "macos")]
    mod os {
        pub const EAGAIN: i32 = 35;
        pub const EINPROGRESS: i32 = 36;
        pub const EDESTADDRREQ: i32 = 39;
        pub const EPROTOTYPE: i32 = 41;
        pub const ENOPROTOOPT: i32 = 42;
        pub const EPROTONOSUPPORT: i32 = 43;
        pub const EOPNOTSUPP: i32 = 45;
        pub const EAFNOSUPPORT: i32 = 47;
        pub const EADDRINUSE: i32 = 48;
        pub const ENETDOWN: i32 = 50;
        pub const ENETUNREACH: i32 = 51;
        pub const ENETRESET: i32 = 52;
        pub const ECONNRESET: i32 = 54;
        pub const EISCONN: i32 = 56;
        pub const ETIMEDOUT: i32 = 60;
        pub const ECONNREFUSED: i32 = 61;
        pub const ELOOP: i32 = 62;
        pub const ENAMETOOLONG: i32 = 63;
        pub const EHOSTUNREACH: i32 = 65;
        pub const ENOTEMPTY: i32 = 66;
        pub const EDEADLK: i32 = 11;
        pub const ENOSYS: i32 = 78;
        pub const EIDRM: i32 = 90;
        pub const EILSEQ: i32 = 92;
        pub const EBADMSG: i32 = 94;
        pub const ENOLINK: i32 = 97;
        pub const EPROTO: i32 = 100;
    }
    #[cfg(not(target_os = "macos"))]
    mod os {
        pub const EAGAIN: i32 = 11;
        pub const EDEADLK: i32 = 35;
        pub const ENAMETOOLONG: i32 = 36;
        pub const ENOSYS: i32 = 38;
        pub const ENOTEMPTY: i32 = 39;
        pub const ELOOP: i32 = 40;
        pub const EIDRM: i32 = 43;
        pub const ENOLINK: i32 = 67;
        pub const EPROTO: i32 = 71;
        pub const EBADMSG: i32 = 74;
        pub const EILSEQ: i32 = 84;
        pub const EDESTADDRREQ: i32 = 89;
        pub const EPROTOTYPE: i32 = 91;
        pub const ENOPROTOOPT: i32 = 92;
        pub const EPROTONOSUPPORT: i32 = 93;
        pub const EOPNOTSUPP: i32 = 95;
        pub const EAFNOSUPPORT: i32 = 97;
        pub const EADDRINUSE: i32 = 98;
        pub const ENETDOWN: i32 = 100;
        pub const ENETUNREACH: i32 = 101;
        pub const ENETRESET: i32 = 102;
        pub const ECONNRESET: i32 = 104;
        pub const EISCONN: i32 = 106;
        pub const ETIMEDOUT: i32 = 110;
        pub const ECONNREFUSED: i32 = 111;
        pub const EHOSTUNREACH: i32 = 113;
        pub const EINPROGRESS: i32 = 115;
    }
    pub use os::*;
}

pub(crate) fn io_err_result(e: &std::io::Error, fname: Option<&str>) -> Obj {
    match e.raw_os_error() {
        Some(n) => err(decode_io_error(n, fname)),
        None if e.kind() == std::io::ErrorKind::UnexpectedEof => err(box_nat(17)),
        None => err(io_error(1, None, 0, &e.to_string())),
    }
}

// ───────────── Handle ─────────────

pub struct Handle {
    file: std::sync::Mutex<std::io::BufReader<std::fs::File>>,
}

unsafe extern "C" fn handle_finalize(p: *mut c_void) {
    drop(Box::from_raw(p as *mut Handle));
}
pub(crate) unsafe extern "C" fn no_foreach(_p: *mut c_void, _f: Obj) {}

fn handle_class() -> *const ExternalClass {
    struct Cls(*mut ExternalClass);
    unsafe impl Send for Cls {}
    unsafe impl Sync for Cls {}
    static C: std::sync::OnceLock<Cls> = std::sync::OnceLock::new();
    C.get_or_init(|| Cls(lean_register_external_class(handle_finalize, no_foreach))).0
}

fn mk_handle(f: std::fs::File) -> Obj {
    let h = Box::new(Handle { file: std::sync::Mutex::new(std::io::BufReader::new(f)) });
    unsafe { alloc_external(handle_class(), Box::into_raw(h) as *mut c_void) }
}

unsafe fn handle<'a>(h: Obj) -> std::sync::MutexGuard<'a, std::io::BufReader<std::fs::File>> {
    let p = rd(h, 16) as *const Handle;
    (*p).file.lock().unwrap_or_else(|e| e.into_inner())
}

/// `Handle.mk fname mode`：read | write | writeNew | readWrite | append。
unsafe extern "C" fn handle_mk(fname: Obj, mode: u8) -> Obj {
    let path = sstr(fname);
    let mut o = std::fs::OpenOptions::new();
    match mode {
        0 => o.read(true),
        1 => o.write(true).create(true).truncate(true),
        2 => o.write(true).create_new(true),
        3 => o.read(true).write(true),
        _ => o.append(true).create(true),
    };
    match o.open(path) {
        Ok(f) => ok(mk_handle(f)),
        Err(e) => io_err_result(&e, Some(path)),
    }
}
unsafe extern "C" fn handle_flush(h: Obj) -> Obj {
    match handle(h).get_mut().flush() {
        Ok(()) => ok_unit(),
        Err(e) => io_err_result(&e, None),
    }
}
unsafe extern "C" fn handle_get_line(h: Obj) -> Obj {
    let mut buf = Vec::new();
    match handle(h).read_until(b'\n', &mut buf) {
        Ok(_) => ok(mk_str(&String::from_utf8_lossy(&buf))),
        Err(e) => io_err_result(&e, None),
    }
}
unsafe extern "C" fn handle_is_tty(_h: Obj) -> u8 {
    0
}
unsafe extern "C" fn handle_read(h: Obj, n: usize) -> Obj {
    let mut buf = vec![0u8; n];
    let mut g = handle(h);
    let mut got = 0;
    // 讀到 n 位元組或 EOF
    while got < n {
        match g.read(&mut buf[got..]) {
            Ok(0) => break,
            Ok(k) => got += k,
            Err(e) => return io_err_result(&e, None),
        }
    }
    ok(alloc_byte_array(&buf[..got]))
}
unsafe extern "C" fn handle_write(h: Obj, ba: Obj) -> Obj {
    let bytes = std::slice::from_raw_parts((ba + 24) as *const u8, rd(ba, 8) as usize);
    match handle(h).get_mut().write_all(bytes) {
        Ok(()) => ok_unit(),
        Err(e) => io_err_result(&e, None),
    }
}
unsafe extern "C" fn handle_put_str(h: Obj, s: Obj) -> Obj {
    match handle(h).get_mut().write_all(sstr(s).as_bytes()) {
        Ok(()) => ok_unit(),
        Err(e) => io_err_result(&e, None),
    }
}
unsafe extern "C" fn handle_rewind(h: Obj) -> Obj {
    match handle(h).rewind() {
        Ok(()) => ok_unit(),
        Err(e) => io_err_result(&e, None),
    }
}
unsafe extern "C" fn handle_truncate(h: Obj) -> Obj {
    let mut g = handle(h);
    let pos = match g.stream_position() {
        Ok(p) => p,
        Err(e) => return io_err_result(&e, None),
    };
    match g.get_ref().set_len(pos) {
        Ok(()) => ok_unit(),
        Err(e) => io_err_result(&e, None),
    }
}
extern "C" {
    fn flock(fd: i32, op: i32) -> i32;
}
const LOCK_SH: i32 = 1;
const LOCK_EX: i32 = 2;
const LOCK_NB: i32 = 4;
const LOCK_UN: i32 = 8;
unsafe fn handle_flock(h: Obj, op: i32) -> Result<bool, std::io::Error> {
    use std::os::fd::AsRawFd;
    let fd = handle(h).get_ref().as_raw_fd();
    if flock(fd, op) == 0 {
        Ok(true)
    } else {
        let e = std::io::Error::last_os_error();
        if op & LOCK_NB != 0 && e.kind() == std::io::ErrorKind::WouldBlock {
            Ok(false)
        } else {
            Err(e)
        }
    }
}
unsafe extern "C" fn handle_lock(h: Obj, exclusive: u8) -> Obj {
    match handle_flock(h, if exclusive != 0 { LOCK_EX } else { LOCK_SH }) {
        Ok(_) => ok_unit(),
        Err(e) => io_err_result(&e, None),
    }
}
unsafe extern "C" fn handle_try_lock(h: Obj, exclusive: u8) -> Obj {
    match handle_flock(h, LOCK_NB | if exclusive != 0 { LOCK_EX } else { LOCK_SH }) {
        Ok(b) => ok(box_nat(b as u64)),
        Err(e) => io_err_result(&e, None),
    }
}
unsafe extern "C" fn handle_unlock(h: Obj) -> Obj {
    match handle_flock(h, LOCK_UN) {
        Ok(_) => ok_unit(),
        Err(e) => io_err_result(&e, None),
    }
}

// ───────────── 檔案系統 ─────────────

fn unit_or(r: std::io::Result<()>, f: &str) -> Obj {
    match r {
        Ok(()) => ok_unit(),
        Err(e) => io_err_result(&e, Some(f)),
    }
}
unsafe extern "C" fn create_dir(p: Obj) -> Obj {
    unit_or(std::fs::create_dir(sstr(p)), sstr(p))
}
unsafe extern "C" fn remove_dir(p: Obj) -> Obj {
    unit_or(std::fs::remove_dir(sstr(p)), sstr(p))
}
unsafe extern "C" fn remove_file(p: Obj) -> Obj {
    unit_or(std::fs::remove_file(sstr(p)), sstr(p))
}
unsafe extern "C" fn rename(a: Obj, b: Obj) -> Obj {
    unit_or(std::fs::rename(sstr(a), sstr(b)), sstr(a))
}
/// `IO.FS.renameIfNew`：目的地已存在時失敗（不覆寫）。
unsafe extern "C" fn rename_if_new(a: Obj, b: Obj) -> Obj {
    use std::ffi::CString;
    let (Ok(x), Ok(y)) = (CString::new(sstr(a)), CString::new(sstr(b))) else {
        return unit_or(Err(std::io::Error::from(std::io::ErrorKind::InvalidInput)), sstr(a));
    };
    #[cfg(target_os = "macos")]
    let rc = {
        extern "C" {
            fn renamex_np(from: *const std::ffi::c_char, to: *const std::ffi::c_char, flags: u32) -> i32;
        }
        const RENAME_EXCL: u32 = 0x4;
        renamex_np(x.as_ptr(), y.as_ptr(), RENAME_EXCL)
    };
    #[cfg(not(target_os = "macos"))]
    let rc = {
        extern "C" {
            fn renameat2(olddirfd: i32, old: *const std::ffi::c_char, newdirfd: i32, new: *const std::ffi::c_char, flags: u32) -> i32;
        }
        const AT_FDCWD: i32 = -100;
        const RENAME_NOREPLACE: u32 = 1;
        renameat2(AT_FDCWD, x.as_ptr(), AT_FDCWD, y.as_ptr(), RENAME_NOREPLACE)
    };
    let r = if rc == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) };
    unit_or(r, sstr(a))
}
/// `Runtime.deepCopy`（借用 a）：值語意相同，回傳 a 的新引用。
unsafe extern "C" fn runtime_deep_copy(a: Obj) -> Obj {
    crate::rt::rt_inc(a, 1);
    ok(a)
}
unsafe extern "C" fn hard_link(a: Obj, b: Obj) -> Obj {
    unit_or(std::fs::hard_link(sstr(a), sstr(b)), sstr(a))
}
unsafe extern "C" fn chmod(p: Obj, mode: u32) -> Obj {
    use std::os::unix::fs::PermissionsExt;
    unit_or(std::fs::set_permissions(sstr(p), std::fs::Permissions::from_mode(mode)), sstr(p))
}
/// `realPath`（擁有 fname）。
unsafe extern "C" fn realpath(p: Obj) -> Obj {
    let r = match std::fs::canonicalize(sstr(p)) {
        Ok(q) => ok(mk_str(&q.to_string_lossy())),
        Err(e) => io_err_result(&e, Some(sstr(p))),
    };
    rt_dec(p);
    r
}
fn temp_name() -> std::path::PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    std::env::temp_dir().join(format!("tmp.lean.{}.{}.{}", std::process::id(), t, N.fetch_add(1, Ordering::Relaxed)))
}
/// `createTempFile : IO (Handle × FilePath)`
extern "C" fn create_tempfile() -> Obj {
    let p = temp_name();
    match std::fs::OpenOptions::new().read(true).write(true).create_new(true).open(&p) {
        Ok(f) => ok(pair(mk_handle(f), mk_str(&p.to_string_lossy()))),
        Err(e) => io_err_result(&e, None),
    }
}
extern "C" fn create_tempdir() -> Obj {
    let p = temp_name();
    match std::fs::create_dir(&p) {
        Ok(()) => ok(mk_str(&p.to_string_lossy())),
        Err(e) => io_err_result(&e, None),
    }
}
/// `SystemTime { sec : Int, nsec : UInt32 }`
fn system_time(t: std::io::Result<std::time::SystemTime>) -> Obj {
    let (sec, nsec) = match t.ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()) {
        Some(d) => (d.as_secs() as i64, d.subsec_nanos()),
        None => (0, 0),
    };
    unsafe {
        let o = alloc_ctor(0, 1, 4);
        wr(o, 8, crate::prim::int_obj(num_bigint::BigInt::from(sec)));
        ((o + 16) as *mut u32).write(nsec);
        o
    }
}
/// `Metadata { accessed modified : SystemTime, byteSize : UInt64, type : FileType, numLinks : UInt64 }`
/// 佈局：物件欄位 [accessed, modified]，純量依大小排序：byteSize, numLinks（u64），type（u8）。
fn metadata(m: std::io::Result<std::fs::Metadata>, path: &str) -> Obj {
    use std::os::unix::fs::MetadataExt;
    let m = match m {
        Ok(m) => m,
        Err(e) => return io_err_result(&e, Some(path)),
    };
    let ft = m.file_type();
    let ty: u8 = if ft.is_dir() {
        0
    } else if ft.is_file() {
        1
    } else if ft.is_symlink() {
        2
    } else {
        3
    };
    unsafe {
        let o = alloc_ctor(0, 2, 17);
        wr(o, 8, system_time(m.accessed()));
        wr(o, 16, system_time(m.modified()));
        wr(o, 24, m.len());
        wr(o, 32, m.nlink());
        ((o + 40) as *mut u8).write(ty);
        ok(o)
    }
}
unsafe extern "C" fn file_metadata(p: Obj) -> Obj {
    metadata(std::fs::metadata(sstr(p)), sstr(p))
}
unsafe extern "C" fn symlink_metadata(p: Obj) -> Obj {
    metadata(std::fs::symlink_metadata(sstr(p)), sstr(p))
}
/// `readDir : IO (Array DirEntry)`；DirEntry = [root, fileName]。
unsafe extern "C" fn read_dir(p: Obj) -> Obj {
    let rd_ = match std::fs::read_dir(sstr(p)) {
        Ok(r) => r,
        Err(e) => return io_err_result(&e, Some(sstr(p))),
    };
    let mut names = Vec::new();
    for e in rd_ {
        match e {
            Ok(e) => names.push(e.file_name().to_string_lossy().into_owned()),
            Err(e) => return io_err_result(&e, Some(sstr(p))),
        }
    }
    let arr = alloc_array(names.len());
    for (i, n) in names.iter().enumerate() {
        rt_inc(p, 1);
        wr(arr, 24 + 8 * i as u64, pair(p, mk_str(n)));
    }
    wr(arr, 8, names.len() as u64);
    ok(arr)
}
extern "C" fn current_dir() -> Obj {
    match std::env::current_dir() {
        Ok(p) => ok(mk_str(&p.to_string_lossy())),
        Err(e) => io_err_result(&e, None),
    }
}
unsafe extern "C" fn set_current_dir(p: Obj) -> Obj {
    unit_or(std::env::set_current_dir(sstr(p)), sstr(p))
}
extern "C" fn app_path() -> Obj {
    match std::env::current_exe() {
        Ok(p) => ok(mk_str(&p.to_string_lossy())),
        Err(e) => io_err_result(&e, None),
    }
}

// ───────────── 行程 ─────────────

pub struct ChildProc {
    child: std::sync::Mutex<std::process::Child>,
}
unsafe extern "C" fn child_finalize(p: *mut c_void) {
    drop(Box::from_raw(p as *mut ChildProc));
}
fn child_class() -> *const ExternalClass {
    struct Cls(*mut ExternalClass);
    unsafe impl Send for Cls {}
    unsafe impl Sync for Cls {}
    static C: std::sync::OnceLock<Cls> = std::sync::OnceLock::new();
    C.get_or_init(|| Cls(lean_register_external_class(child_finalize, no_foreach))).0
}
unsafe fn child_proc<'a>(c: Obj) -> std::sync::MutexGuard<'a, std::process::Child> {
    let p = rd(rd(c, 32), 16) as *const ChildProc;
    (*p).child.lock().unwrap_or_else(|e| e.into_inner())
}
fn stdio(kind: u64) -> std::process::Stdio {
    match kind {
        0 => std::process::Stdio::piped(),
        2 => std::process::Stdio::null(),
        _ => std::process::Stdio::inherit(),
    }
}
/// `spawn (args : SpawnArgs) : IO (Child args.toStdioConfig)`（擁有 args）。
/// SpawnArgs = [toStdioConfig, cmd, args, cwd, env] + 純量 [inheritEnv, setsid]；
/// StdioConfig 的三個列舉欄位是 u8 純量。Child = [stdin, stdout, stderr, 行程外部物件]。
unsafe extern "C" fn process_spawn(a: Obj) -> Obj {
    let cfg = rd(a, 8);
    // StdioConfig 只有三個列舉欄位：存成 u8 純量（不是物件欄位）
    let kinds: Vec<u64> =
        if is_scalar(cfg) { vec![1, 1, 1] } else { (0..3).map(|i| ((cfg + 8 + i) as *const u8).read() as u64).collect() };
    let cmd = sstr(rd(a, 16)).to_string();
    let argv: Vec<String> = {
        let arr = rd(a, 24);
        (0..rd(arr, 8)).map(|i| sstr(rd(arr, 24 + 8 * i)).to_string()).collect()
    };
    let cwd = rd(a, 32);
    let env = rd(a, 40);
    let inherit_env = ((a + 48) as *const u8).read() != 0;
    let mut c = std::process::Command::new(&cmd);
    c.args(&argv).stdin(stdio(kinds[0])).stdout(stdio(kinds[1])).stderr(stdio(kinds[2]));
    if !is_scalar(cwd) {
        c.current_dir(sstr(rd(cwd, 8)));
    }
    if !inherit_env {
        c.env_clear();
    }
    for i in 0..rd(env, 8) {
        let kv = rd(env, 24 + 8 * i);
        let k = sstr(rd(kv, 8));
        let v = rd(kv, 16);
        if is_scalar(v) {
            c.env_remove(k);
        } else {
            c.env(k, sstr(rd(v, 8)));
        }
    }
    let r = match c.spawn() {
        Ok(mut ch) => {
            use std::os::fd::{FromRawFd, IntoRawFd};
            let to_handle = |fd: Option<i32>| -> Obj {
                match fd {
                    Some(fd) => mk_handle(std::fs::File::from_raw_fd(fd)),
                    None => box_nat(0),
                }
            };
            let i = to_handle(ch.stdin.take().map(|s| s.into_raw_fd()));
            let o = to_handle(ch.stdout.take().map(|s| s.into_raw_fd()));
            let e = to_handle(ch.stderr.take().map(|s| s.into_raw_fd()));
            let proc_ = alloc_external(child_class(), Box::into_raw(Box::new(ChildProc { child: std::sync::Mutex::new(ch) })) as *mut c_void);
            let child = alloc_ctor(0, 4, 0);
            wr(child, 8, i);
            wr(child, 16, o);
            wr(child, 24, e);
            wr(child, 32, proc_);
            ok(child)
        }
        Err(e) => io_err_result(&e, Some(&cmd)),
    };
    rt_dec(a);
    r
}
fn exit_code(s: std::process::ExitStatus) -> u32 {
    use std::os::unix::process::ExitStatusExt;
    s.code().map(|c| c as u32).unwrap_or_else(|| 128 + s.signal().unwrap_or(0) as u32)
}
unsafe extern "C" fn child_wait(_cfg: Obj, c: Obj) -> Obj {
    match child_proc(c).wait() {
        Ok(s) => ok(box_nat(exit_code(s) as u64)),
        Err(e) => io_err_result(&e, None),
    }
}
unsafe extern "C" fn child_try_wait(_cfg: Obj, c: Obj) -> Obj {
    match child_proc(c).try_wait() {
        Ok(Some(s)) => ok(some(box_nat(exit_code(s) as u64))),
        Ok(None) => ok(box_nat(0)),
        Err(e) => io_err_result(&e, None),
    }
}
unsafe extern "C" fn child_kill(_cfg: Obj, c: Obj) -> Obj {
    match child_proc(c).kill() {
        Ok(()) => ok_unit(),
        Err(e) => io_err_result(&e, None),
    }
}
/// `pid`（擁有 child）。
unsafe extern "C" fn child_pid(_cfg: Obj, c: Obj) -> u32 {
    let p = child_proc(c).id();
    rt_dec(c);
    p
}
/// `takeStdin`（擁有 child）：回傳 (stdin, 新的 Child（stdin 為 ()）)。
unsafe extern "C" fn child_take_stdin(_cfg: Obj, c: Obj) -> Obj {
    let fields: Vec<Obj> = (0..4).map(|i| rd(c, 8 + 8 * i)).collect();
    for &f in &fields {
        rt_inc(f, 1);
    }
    rt_dec(c);
    let n = alloc_ctor(0, 4, 0);
    wr(n, 8, box_nat(0));
    wr(n, 16, fields[1]);
    wr(n, 24, fields[2]);
    wr(n, 32, fields[3]);
    ok(pair(fields[0], n))
}
extern "C" fn process_exit(code: u8) -> Obj {
    std::process::exit(code as i32)
}
extern "C" fn get_pid() -> u32 {
    std::process::id()
}

// ───────────── Promise（以 ruolean 的 Task 表示；值為 Option α） ─────────────

extern "C" fn promise_new() -> Obj {
    unsafe { alloc_task(None) }
}
/// `resolve value promise`：只有第一次有效（擁有 value，借用 promise）。
extern "C" fn promise_resolve(v: Obj, p: Obj) -> Obj {
    unsafe {
        if task_done(p) {
            rt_dec(v);
        } else {
            task_complete(p, some(v));
        }
    }
    box_nat(0)
}
/// `result? : Task (Option α)`：Promise 本身就是那個 Task。
extern "C" fn promise_result_opt(p: Obj) -> Obj {
    rt_inc(p, 1);
    p
}
/// `Option.getOrBlock!`：some a → a；none 表示 Promise 被丟棄（Lean 會永久阻塞）。
extern "C" fn option_get_or_block(o: Obj) -> Obj {
    if is_scalar(o) {
        eprintln!("PANIC: Promise 在解決前被丟棄");
        loop {
            std::thread::park();
        }
    }
    let v = unsafe { rd(o, 8) };
    rt_inc(v, 1);
    rt_dec(o);
    v
}
extern "C" fn get_task_state(t: Obj) -> u8 {
    if unsafe { task_done(t) } {
        2
    } else {
        1
    }
}

// ───────────── 其他 ─────────────

static INITIALIZING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 設定 `IO.initializing` 的值（`ruolean run` 在執行模組初始化期間為 true）。
pub fn set_initializing(b: bool) {
    INITIALIZING.store(b, std::sync::atomic::Ordering::SeqCst);
}
extern "C" fn initializing() -> u8 {
    INITIALIZING.load(std::sync::atomic::Ordering::SeqCst) as u8
}
extern "C" fn get_num_heartbeats() -> Obj {
    box_nat(0)
}
extern "C" fn set_heartbeats(n: Obj) -> Obj {
    rt_dec(n);
    box_nat(0)
}
extern "C" fn get_tid() -> u64 {
    thread_local! { static ID: u64 = { use std::sync::atomic::*; static N: AtomicU64 = AtomicU64::new(1); N.fetch_add(1, Ordering::Relaxed) } }
    ID.with(|i| *i)
}
extern "C" fn get_random_bytes(n: usize) -> Obj {
    let mut buf = vec![0u8; n];
    match std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut buf)) {
        Ok(()) => ok(unsafe { alloc_byte_array(&buf) }),
        Err(e) => io_err_result(&e, None),
    }
}
/// `timeit msg act`：執行並印出耗時（借用 msg，擁有 act）。
unsafe extern "C" fn timeit(msg: Obj, act: Obj) -> Obj {
    let t0 = std::time::Instant::now();
    let r = apply_vec(act, &[box_nat(0)]);
    eprintln!("{} {:.3}ms", sstr(msg), t0.elapsed().as_secs_f64() * 1000.0);
    r
}
extern "C" fn allocprof(_msg: Obj, act: Obj) -> Obj {
    apply_vec(act, &[box_nat(0)])
}

// ───────────── 標準串流（IO.FS.Stream：flush, read, write, getLine, putStr, isTty） ─────────────

#[derive(Clone, Copy)]
enum Std {
    In,
    Out,
    Err,
}
fn std_write(k: Std, b: &[u8]) -> std::io::Result<()> {
    match k {
        Std::Out => {
            // 測試可擷取標準輸出
            crate::rt::write_stdout(&String::from_utf8_lossy(b));
            Ok(())
        }
        Std::Err => std::io::stderr().write_all(b),
        Std::In => Ok(()),
    }
}
macro_rules! std_stream_fns {
    ($k:expr, $flush:ident, $read:ident, $write:ident, $getline:ident, $putstr:ident, $istty:ident) => {
        extern "C" fn $flush(_w: Obj) -> Obj {
            let _ = std::io::stdout().flush();
            ok_unit()
        }
        extern "C" fn $read(n: Obj, _w: Obj) -> Obj {
            let n = rt_unbox_u64(n) as usize;
            let mut buf = vec![0u8; n];
            let got = if matches!($k, Std::In) { std::io::stdin().read(&mut buf).unwrap_or(0) } else { 0 };
            ok(unsafe { alloc_byte_array(&buf[..got]) })
        }
        extern "C" fn $write(ba: Obj, _w: Obj) -> Obj {
            let b = unsafe { std::slice::from_raw_parts((ba + 24) as *const u8, rd(ba, 8) as usize) }.to_vec();
            rt_dec(ba);
            match std_write($k, &b) {
                Ok(()) => ok_unit(),
                Err(e) => io_err_result(&e, None),
            }
        }
        extern "C" fn $getline(_w: Obj) -> Obj {
            let mut s = String::new();
            if matches!($k, Std::In) {
                let _ = std::io::stdin().lock().read_line(&mut s);
            }
            ok(mk_str(&s))
        }
        extern "C" fn $putstr(s: Obj, _w: Obj) -> Obj {
            let t = unsafe { sstr(s).to_string() };
            rt_dec(s);
            match std_write($k, t.as_bytes()) {
                Ok(()) => ok_unit(),
                Err(e) => io_err_result(&e, None),
            }
        }
        extern "C" fn $istty(_w: Obj) -> Obj {
            use std::io::IsTerminal;
            let t = match $k {
                Std::In => std::io::stdin().is_terminal(),
                Std::Out => std::io::stdout().is_terminal(),
                Std::Err => std::io::stderr().is_terminal(),
            };
            box_nat(t as u64)
        }
    };
}
std_stream_fns!(Std::In, in_flush, in_read, in_write, in_getline, in_putstr, in_istty);
std_stream_fns!(Std::Out, out_flush, out_read, out_write, out_getline, out_putstr, out_istty);
std_stream_fns!(Std::Err, err_flush, err_read, err_write, err_getline, err_putstr, err_istty);

fn mk_std_stream(k: Std) -> Obj {
    let fns: [(u64, u16); 6] = match k {
        Std::In => [(in_flush as *const () as u64, 1), (in_read as *const () as u64, 2), (in_write as *const () as u64, 2), (in_getline as *const () as u64, 1), (in_putstr as *const () as u64, 2), (in_istty as *const () as u64, 1)],
        Std::Out => [(out_flush as *const () as u64, 1), (out_read as *const () as u64, 2), (out_write as *const () as u64, 2), (out_getline as *const () as u64, 1), (out_putstr as *const () as u64, 2), (out_istty as *const () as u64, 1)],
        Std::Err => [(err_flush as *const () as u64, 1), (err_read as *const () as u64, 2), (err_write as *const () as u64, 2), (err_getline as *const () as u64, 1), (err_putstr as *const () as u64, 2), (err_istty as *const () as u64, 1)],
    };
    unsafe {
        let s = alloc_ctor(0, 6, 0);
        for (i, (f, ar)) in fns.iter().enumerate() {
            wr(s, 8 + 8 * i as u64, alloc_closure(*f, *ar, 0));
        }
        s
    }
}

// 目前的標準串流（`IO.setStdout` 等可替換；每個執行緒各自一份，同 Lean）。
thread_local! {
    static CUR: std::cell::RefCell<[Option<Obj>; 3]> = const { std::cell::RefCell::new([None, None, None]) };
}
fn current(k: Std) -> Obj {
    let i = k as usize;
    CUR.with(|c| {
        let mut c = c.borrow_mut();
        let v = *c[i].get_or_insert_with(|| {
            let s = mk_std_stream(k);
            rt_mark_persistent(s);
            s
        });
        rt_inc(v, 1);
        v
    })
}
/// `IO.getStdout : BaseIO Stream`（IR 簽名：(void) → obj）。
pub extern "C" fn get_stdout(_w: Obj) -> Obj {
    current(Std::Out)
}
pub extern "C" fn get_stderr(_w: Obj) -> Obj {
    current(Std::Err)
}
pub extern "C" fn get_stdin(_w: Obj) -> Obj {
    current(Std::In)
}
fn set_std(k: Std, s: Obj) -> Obj {
    let old = current(k);
    CUR.with(|c| {
        let mut c = c.borrow_mut();
        let prev = c[k as usize].replace(s);
        if let Some(p) = prev {
            rt_dec(p);
        }
    });
    old
}
extern "C" fn set_stdout(s: Obj) -> Obj {
    set_std(Std::Out, s)
}
extern "C" fn set_stderr(s: Obj) -> Obj {
    set_std(Std::Err, s)
}
extern "C" fn set_stdin(s: Obj) -> Obj {
    set_std(Std::In, s)
}

/// C 符號名 → 位址。
pub fn lookup(sym: &str) -> Option<usize> {
    macro_rules! t {
        ($($n:literal => $f:expr),* $(,)?) => {
            match sym { $($n => Some($f as *const () as usize),)* _ => None }
        };
    }
    t! {
        "lean_io_prim_handle_mk" => handle_mk,
        "lean_io_prim_handle_flush" => handle_flush,
        "lean_io_prim_handle_get_line" => handle_get_line,
        "lean_io_prim_handle_is_tty" => handle_is_tty,
        "lean_io_prim_handle_read" => handle_read,
        "lean_io_prim_handle_write" => handle_write,
        "lean_io_prim_handle_put_str" => handle_put_str,
        "lean_io_prim_handle_rewind" => handle_rewind,
        "lean_io_prim_handle_truncate" => handle_truncate,
        "lean_io_prim_handle_lock" => handle_lock,
        "lean_io_prim_handle_try_lock" => handle_try_lock,
        "lean_io_prim_handle_unlock" => handle_unlock,
        "lean_io_create_dir" => create_dir,
        "lean_io_remove_dir" => remove_dir,
        "lean_io_remove_file" => remove_file,
        "lean_io_rename" => rename,
        "lean_io_rename_if_new" => rename_if_new,
        "lean_runtime_deep_copy" => runtime_deep_copy,
        "lean_io_hard_link" => hard_link,
        "lean_chmod" => chmod,
        "lean_io_realpath" => realpath,
        "lean_io_create_tempfile" => create_tempfile,
        "lean_io_create_tempdir" => create_tempdir,
        "lean_io_metadata" => file_metadata,
        "lean_io_symlink_metadata" => symlink_metadata,
        "lean_io_read_dir" => read_dir,
        "lean_io_current_dir" => current_dir,
        "lean_io_process_get_current_dir" => current_dir,
        "lean_io_process_set_current_dir" => set_current_dir,
        "lean_io_app_path" => app_path,
        "lean_io_process_spawn" => process_spawn,
        "lean_io_process_child_wait" => child_wait,
        "lean_io_process_child_try_wait" => child_try_wait,
        "lean_io_process_child_kill" => child_kill,
        "lean_io_process_child_pid" => child_pid,
        "lean_io_process_child_take_stdin" => child_take_stdin,
        "lean_io_exit" => process_exit,
        "lean_io_force_exit" => process_exit,
        "lean_io_process_get_pid" => get_pid,
        "lean_io_promise_new" => promise_new,
        "lean_io_promise_resolve" => promise_resolve,
        "lean_io_promise_result_opt" => promise_result_opt,
        "lean_option_get_or_block" => option_get_or_block,
        "lean_io_get_task_state" => get_task_state,
        "lean_io_initializing" => initializing,
        "lean_io_get_num_heartbeats" => get_num_heartbeats,
        "lean_io_set_heartbeats" => set_heartbeats,
        "lean_io_get_tid" => get_tid,
        "lean_io_get_random_bytes" => get_random_bytes,
        "lean_io_timeit" => timeit,
        "lean_io_allocprof" => allocprof,
        "lean_get_set_stdout" => set_stdout,
        "lean_get_set_stderr" => set_stderr,
        "lean_get_set_stdin" => set_stdin,
    }
}
