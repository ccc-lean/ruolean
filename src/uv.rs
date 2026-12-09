//! `Std.Internal.UV.*` 與 `Std.Net.*`（Lean 以 libuv 實作的部分），C 符號名、C ABI。
//!
//! - 非同步操作（connect/send/recv/accept/DNS/random/計時器/訊號）回傳 `IO.Promise`：以 ruolean 的
//!   Task 物件表示，由背景執行緒完成（值為 `Option α`，同 `io.rs` 的 Promise）。
//! - Socket 直接用系統呼叫（bind、listen、accept 分開，同 libuv）；阻塞操作以 poll 每 50 ms 檢查一次
//!   取消旗標（`cancelRecv`/`cancelAccept` → 以 ECANCELED 結束）。
//! - 位址佈局：IPv4Addr/IPv6Addr 是 Vector（Array of 裝箱 UInt8/UInt16）的平凡包裝；
//!   SocketAddressV4/V6 = [addr] + port:u16；IPAddr、SocketAddress：ctor 0 = v4、1 = v6。
//! - Except：error = ctor 0、ok = ctor 1。

#![allow(clippy::missing_safety_doc)]

use crate::io::{alloc_external, err, io_err_result, lean_register_external_class, mk_str, no_foreach, ok, ok_unit, pair, some, ExternalClass};
use crate::prim::alloc_byte_array;
use crate::rt::*;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Condvar, Mutex};

type Obj = u64;

// ───────────── 系統呼叫 ─────────────

extern "C" {
    fn socket(domain: c_int, ty: c_int, proto: c_int) -> c_int;
    fn bind(fd: c_int, addr: *const u8, len: u32) -> c_int;
    fn listen(fd: c_int, backlog: c_int) -> c_int;
    fn accept(fd: c_int, addr: *mut u8, len: *mut u32) -> c_int;
    fn connect(fd: c_int, addr: *const u8, len: u32) -> c_int;
    fn send(fd: c_int, buf: *const u8, n: usize, flags: c_int) -> isize;
    fn sendto(fd: c_int, buf: *const u8, n: usize, flags: c_int, addr: *const u8, len: u32) -> isize;
    fn recv(fd: c_int, buf: *mut u8, n: usize, flags: c_int) -> isize;
    fn recvfrom(fd: c_int, buf: *mut u8, n: usize, flags: c_int, addr: *mut u8, len: *mut u32) -> isize;
    fn shutdown(fd: c_int, how: c_int) -> c_int;
    fn close(fd: c_int) -> c_int;
    fn getsockname(fd: c_int, addr: *mut u8, len: *mut u32) -> c_int;
    fn getpeername(fd: c_int, addr: *mut u8, len: *mut u32) -> c_int;
    fn setsockopt(fd: c_int, level: c_int, name: c_int, val: *const c_void, len: u32) -> c_int;
    fn poll(fds: *mut PollFd, n: u32, timeout: c_int) -> c_int;
    fn getaddrinfo(node: *const c_char, service: *const c_char, hints: *const AddrInfo, res: *mut *mut AddrInfo) -> c_int;
    fn freeaddrinfo(res: *mut AddrInfo);
    fn gai_strerror(e: c_int) -> *const c_char;
    fn getnameinfo(sa: *const u8, len: u32, host: *mut c_char, hl: u32, serv: *mut c_char, sl: u32, flags: c_int) -> c_int;
    fn getifaddrs(ifap: *mut *mut IfAddrs) -> c_int;
    fn freeifaddrs(ifa: *mut IfAddrs);
    fn signal(sig: c_int, handler: usize) -> usize;
    fn gethostname(name: *mut c_char, len: usize) -> c_int;
    fn getppid() -> c_int;
    fn getuid() -> u32;
    fn getpwuid(uid: u32) -> *const Passwd;
    fn getgrgid(gid: u32) -> *const Group;
    fn getpriority(which: c_int, who: u32) -> c_int;
    fn setpriority(which: c_int, who: u32, prio: c_int) -> c_int;
    fn uname(buf: *mut u8) -> c_int;
    fn getrusage(who: c_int, usage: *mut i64) -> c_int;
    fn clock_gettime(clk: c_int, ts: *mut [i64; 2]) -> c_int;
    fn sysconf(name: c_int) -> i64;
}
#[cfg(target_os = "macos")]
extern "C" {
    fn sysctlbyname(name: *const c_char, old: *mut c_void, oldlen: *mut usize, new: *const c_void, newlen: usize) -> c_int;
}

#[repr(C)]
struct PollFd {
    fd: c_int,
    events: i16,
    revents: i16,
}
#[repr(C)]
struct AddrInfo {
    flags: c_int,
    family: c_int,
    socktype: c_int,
    protocol: c_int,
    addrlen: u32,
    #[cfg(target_os = "macos")]
    canonname: *mut c_char,
    #[cfg(target_os = "macos")]
    addr: *mut u8,
    #[cfg(not(target_os = "macos"))]
    addr: *mut u8,
    #[cfg(not(target_os = "macos"))]
    canonname: *mut c_char,
    next: *mut AddrInfo,
}
#[repr(C)]
struct IfAddrs {
    next: *mut IfAddrs,
    name: *const c_char,
    flags: u32,
    addr: *const u8,
    netmask: *const u8,
    dstaddr: *const u8,
    data: *mut c_void,
}
#[repr(C)]
struct Group {
    name: *const c_char,
    passwd: *const c_char,
    gid: u32,
    mem: *const *const c_char,
}
#[cfg(target_os = "macos")]
#[repr(C)]
struct Passwd {
    name: *const c_char,
    passwd: *const c_char,
    uid: u32,
    gid: u32,
    change: i64,
    class: *const c_char,
    gecos: *const c_char,
    dir: *const c_char,
    shell: *const c_char,
    expire: i64,
}
#[cfg(not(target_os = "macos"))]
#[repr(C)]
struct Passwd {
    name: *const c_char,
    passwd: *const c_char,
    uid: u32,
    gid: u32,
    gecos: *const c_char,
    dir: *const c_char,
    shell: *const c_char,
}

#[cfg(target_os = "macos")]
mod c {
    pub const AF_INET6: i32 = 30;
    pub const SOL_SOCKET: i32 = 0xffff;
    pub const SO_REUSEADDR: i32 = 4;
    pub const SO_BROADCAST: i32 = 0x20;
    pub const SO_KEEPALIVE: i32 = 8;
    pub const TCP_KEEPIDLE: i32 = 0x10;
    pub const IP_TTL: i32 = 4;
    pub const IP_MULTICAST_IF: i32 = 9;
    pub const IP_MULTICAST_TTL: i32 = 10;
    pub const IP_MULTICAST_LOOP: i32 = 11;
    pub const IP_ADD_MEMBERSHIP: i32 = 12;
    pub const IP_DROP_MEMBERSHIP: i32 = 13;
    pub const ECANCELED: i32 = 89;
    pub const AF_LINK: i32 = 18;
    pub const CLOCK_MONOTONIC: i32 = 6;
    pub const SC_NPROCESSORS: i32 = 58;
}
#[cfg(not(target_os = "macos"))]
mod c {
    pub const AF_INET6: i32 = 10;
    pub const SOL_SOCKET: i32 = 1;
    pub const SO_REUSEADDR: i32 = 2;
    pub const SO_BROADCAST: i32 = 6;
    pub const SO_KEEPALIVE: i32 = 9;
    pub const TCP_KEEPIDLE: i32 = 4;
    pub const IP_TTL: i32 = 2;
    pub const IP_MULTICAST_IF: i32 = 32;
    pub const IP_MULTICAST_TTL: i32 = 33;
    pub const IP_MULTICAST_LOOP: i32 = 34;
    pub const IP_ADD_MEMBERSHIP: i32 = 35;
    pub const IP_DROP_MEMBERSHIP: i32 = 36;
    pub const ECANCELED: i32 = 125;
    pub const AF_LINK: i32 = 17; // AF_PACKET
    pub const CLOCK_MONOTONIC: i32 = 1;
    pub const SC_NPROCESSORS: i32 = 84;
}
const AF_INET: i32 = 2;
const SOCK_STREAM: i32 = 1;
const SOCK_DGRAM: i32 = 2;
const IPPROTO_TCP: i32 = 6;
const IPPROTO_IP: i32 = 0;
const TCP_NODELAY: i32 = 1;
const POLLIN: i16 = 1;

fn errno() -> i32 {
    std::io::Error::last_os_error().raw_os_error().unwrap_or(0)
}
fn os_err() -> Obj {
    crate::io::decode_io_error(errno(), None)
}
fn os_err_result() -> Obj {
    err(os_err())
}
fn except_ok(v: Obj) -> Obj {
    unsafe {
        let o = alloc_ctor(1, 1, 0);
        wr(o, 8, v);
        o
    }
}
fn except_err(e: Obj) -> Obj {
    unsafe {
        let o = alloc_ctor(0, 1, 0);
        wr(o, 8, e);
        o
    }
}

// ───────────── Promise ─────────────

/// 新的 Promise（Task）：回傳 (給 Lean 的引用, 給背景執行緒的引用)。
fn promise() -> (Obj, Obj) {
    unsafe {
        let p = alloc_task(None);
        rt_inc(p, 1);
        (p, p)
    }
}
/// 解決 Promise（值為 `some v`）並放掉背景執行緒的引用。
fn resolve(p: Obj, v: Obj) {
    unsafe {
        if task_done(p) {
            rt_dec(v);
        } else {
            task_complete(p, some(v));
        }
    }
    rt_dec(p);
}
fn spawn(f: impl FnOnce() + Send + 'static) {
    let _ = std::thread::Builder::new().stack_size(8 << 20).spawn(f);
}
/// 背景執行 `work`，結果解決一個新 Promise；回傳 `IO (Promise α)`。
fn async_op(work: impl FnOnce() -> Obj + Send + 'static) -> Obj {
    let (p, q) = promise();
    spawn(move || resolve(q, work()));
    ok(p)
}

// ───────────── 位址 ─────────────

unsafe fn arr_elems(a: Obj) -> Vec<u64> {
    (0..rd(a, 8)).map(|i| unbox(rd(a, 24 + 8 * i))).collect()
}
fn mk_arr(xs: &[u64]) -> Obj {
    unsafe {
        let a = alloc_array(xs.len());
        for (i, x) in xs.iter().enumerate() {
            wr(a, 24 + 8 * i as u64, box_nat(*x));
        }
        wr(a, 8, xs.len() as u64);
        a
    }
}
#[derive(Clone, Copy)]
enum Ip {
    V4([u8; 4]),
    V6([u16; 8]),
}
unsafe fn ip_of(o: Obj) -> Ip {
    let a = rd(o, 8);
    let v = arr_elems(a);
    if tag_of(o) == 0 {
        Ip::V4([v[0] as u8, v[1] as u8, v[2] as u8, v[3] as u8])
    } else {
        let mut s = [0u16; 8];
        for (i, x) in v.iter().take(8).enumerate() {
            s[i] = *x as u16;
        }
        Ip::V6(s)
    }
}
fn ip_obj(ip: Ip) -> Obj {
    unsafe {
        let (tag, arr) = match ip {
            Ip::V4(b) => (0, mk_arr(&b.map(|x| x as u64))),
            Ip::V6(s) => (1, mk_arr(&s.map(|x| x as u64))),
        };
        let o = alloc_ctor(tag, 1, 0);
        wr(o, 8, arr);
        o
    }
}
/// SocketAddress → (ip, port)。
unsafe fn sockaddr_of(o: Obj) -> (Ip, u16) {
    let sa = rd(o, 8);
    let port = ((sa + 16) as *const u16).read();
    let ip = ip_of_raw(tag_of(o), rd(sa, 8));
    (ip, port)
}
unsafe fn ip_of_raw(tag: u8, arr: Obj) -> Ip {
    let v = arr_elems(arr);
    if tag == 0 {
        Ip::V4([v[0] as u8, v[1] as u8, v[2] as u8, v[3] as u8])
    } else {
        let mut s = [0u16; 8];
        for (i, x) in v.iter().take(8).enumerate() {
            s[i] = *x as u16;
        }
        Ip::V6(s)
    }
}
fn sockaddr_obj(ip: Ip, port: u16) -> Obj {
    unsafe {
        let (tag, arr) = match ip {
            Ip::V4(b) => (0, mk_arr(&b.map(|x| x as u64))),
            Ip::V6(s) => (1, mk_arr(&s.map(|x| x as u64))),
        };
        let sa = alloc_ctor(0, 1, 2);
        wr(sa, 8, arr);
        ((sa + 16) as *mut u16).write(port);
        let o = alloc_ctor(tag, 1, 0);
        wr(o, 8, sa);
        o
    }
}
/// 編碼成 sockaddr（macOS 有 sin_len 欄位）。
fn encode(ip: Ip, port: u16) -> ([u8; 128], u32) {
    let mut b = [0u8; 128];
    let p = port.to_be_bytes();
    match ip {
        Ip::V4(a) => {
            set_family(&mut b, AF_INET, 16);
            b[2..4].copy_from_slice(&p);
            b[4..8].copy_from_slice(&a);
            (b, 16)
        }
        Ip::V6(s) => {
            set_family(&mut b, c::AF_INET6, 28);
            b[2..4].copy_from_slice(&p);
            for (i, x) in s.iter().enumerate() {
                b[8 + 2 * i..10 + 2 * i].copy_from_slice(&x.to_be_bytes());
            }
            (b, 28)
        }
    }
}
fn set_family(b: &mut [u8], fam: i32, len: u8) {
    if cfg!(target_os = "macos") {
        b[0] = len;
        b[1] = fam as u8;
    } else {
        b[0..2].copy_from_slice(&(fam as u16).to_ne_bytes());
    }
}
fn family(b: &[u8]) -> i32 {
    if cfg!(target_os = "macos") {
        b[1] as i32
    } else {
        u16::from_ne_bytes([b[0], b[1]]) as i32
    }
}
fn decode(b: &[u8]) -> Option<(Ip, u16)> {
    let port = u16::from_be_bytes([b[2], b[3]]);
    match family(b) {
        AF_INET => Some((Ip::V4([b[4], b[5], b[6], b[7]]), port)),
        f if f == c::AF_INET6 => {
            let mut s = [0u16; 8];
            for (i, x) in s.iter_mut().enumerate() {
                *x = u16::from_be_bytes([b[8 + 2 * i], b[9 + 2 * i]]);
            }
            Some((Ip::V6(s), port))
        }
        _ => None,
    }
}

// ───────────── Socket ─────────────

pub struct Sock {
    fd: AtomicI32,
    stream: bool,
    cancel_recv: AtomicBool,
    cancel_accept: AtomicBool,
}
impl Drop for Sock {
    fn drop(&mut self) {
        let fd = self.fd.load(Ordering::SeqCst);
        if fd >= 0 {
            unsafe { close(fd) };
        }
    }
}
unsafe extern "C" fn sock_finalize(p: *mut c_void) {
    drop(Box::from_raw(p as *mut Arc<Sock>));
}
fn sock_class() -> *const ExternalClass {
    struct Cls(*mut ExternalClass);
    unsafe impl Send for Cls {}
    unsafe impl Sync for Cls {}
    static C: std::sync::OnceLock<Cls> = std::sync::OnceLock::new();
    C.get_or_init(|| Cls(lean_register_external_class(sock_finalize, no_foreach))).0
}
fn new_sock(stream: bool, fd: i32) -> Obj {
    let s = Arc::new(Sock { fd: AtomicI32::new(fd), stream, cancel_recv: AtomicBool::new(false), cancel_accept: AtomicBool::new(false) });
    unsafe { alloc_external(sock_class(), Box::into_raw(Box::new(s)) as *mut c_void) }
}
unsafe fn sock(o: Obj) -> Arc<Sock> {
    (*(rd(o, 16) as *const Arc<Sock>)).clone()
}
/// 取得 fd；尚未建立時依位址族建立（同 libuv 的延遲建立）。
fn ensure_fd(s: &Sock, fam: i32) -> Result<i32, Obj> {
    let fd = s.fd.load(Ordering::SeqCst);
    if fd >= 0 {
        return Ok(fd);
    }
    let fd = unsafe { socket(fam, if s.stream { SOCK_STREAM } else { SOCK_DGRAM }, 0) };
    if fd < 0 {
        return Err(os_err());
    }
    if s.stream {
        let one: c_int = 1;
        unsafe { setsockopt(fd, c::SOL_SOCKET, c::SO_REUSEADDR, &one as *const c_int as *const c_void, 4) };
    }
    s.fd.store(fd, Ordering::SeqCst);
    Ok(fd)
}
fn fam_of(ip: Ip) -> i32 {
    match ip {
        Ip::V4(_) => AF_INET,
        Ip::V6(_) => c::AF_INET6,
    }
}
/// 等到 fd 可讀；取消時回傳 Err(ECANCELED)。
fn wait_readable(fd: i32, cancel: &AtomicBool) -> Result<(), i32> {
    loop {
        if cancel.swap(false, Ordering::SeqCst) {
            return Err(c::ECANCELED);
        }
        let mut p = PollFd { fd, events: POLLIN, revents: 0 };
        let r = unsafe { poll(&mut p, 1, 50) };
        if r > 0 {
            return Ok(());
        }
        if r < 0 && errno() != 4 {
            return Err(errno());
        }
    }
}
fn errno_obj(e: i32) -> Obj {
    crate::io::decode_io_error(e, None)
}

extern "C" fn tcp_new() -> Obj {
    ok(new_sock(true, -1))
}
extern "C" fn udp_new() -> Obj {
    ok(new_sock(false, -1))
}
unsafe extern "C" fn sock_bind(so: Obj, addr: Obj) -> Obj {
    let s = sock(so);
    let (ip, port) = sockaddr_of(addr);
    let fd = match ensure_fd(&s, fam_of(ip)) {
        Ok(fd) => fd,
        Err(e) => return err(e),
    };
    let (b, l) = encode(ip, port);
    if bind(fd, b.as_ptr(), l) != 0 {
        return os_err_result();
    }
    ok_unit()
}
unsafe extern "C" fn tcp_listen(so: Obj, backlog: u32) -> Obj {
    let s = sock(so);
    let fd = match ensure_fd(&s, AF_INET) {
        Ok(fd) => fd,
        Err(e) => return err(e),
    };
    if listen(fd, backlog as c_int) != 0 {
        return os_err_result();
    }
    ok_unit()
}
unsafe extern "C" fn tcp_connect(so: Obj, addr: Obj) -> Obj {
    let s = sock(so);
    let (ip, port) = sockaddr_of(addr);
    let fd = match ensure_fd(&s, fam_of(ip)) {
        Ok(fd) => fd,
        Err(e) => return ok_promise_now(except_err(e)),
    };
    async_op(move || {
        let _keep = &s; // 背景操作期間保持 socket 存活（Lean 可能已放掉引用）
        let (b, l) = encode(ip, port);
        if connect(fd, b.as_ptr(), l) != 0 {
            except_err(os_err())
        } else {
            except_ok(box_nat(0))
        }
    })
}
/// 已完成的 Promise。
fn ok_promise_now(v: Obj) -> Obj {
    let (p, q) = promise();
    resolve(q, v);
    ok(p)
}
unsafe fn byte_arrays(a: Obj) -> Vec<u8> {
    let mut out = Vec::new();
    for i in 0..rd(a, 8) {
        let ba = rd(a, 24 + 8 * i);
        out.extend_from_slice(std::slice::from_raw_parts((ba + 24) as *const u8, rd(ba, 8) as usize));
    }
    out
}
unsafe extern "C" fn tcp_send(so: Obj, data: Obj) -> Obj {
    let s = sock(so);
    let bytes = byte_arrays(data);
    rt_dec(data);
    async_op(move || {
        let fd = s.fd.load(Ordering::SeqCst);
        let mut off = 0;
        while off < bytes.len() {
            let n = send(fd, bytes[off..].as_ptr(), bytes.len() - off, 0);
            if n < 0 {
                return except_err(os_err());
            }
            off += n as usize;
        }
        except_ok(box_nat(0))
    })
}
/// `recv? size`：Some 資料；None 表示連線結束（EOF）。
unsafe extern "C" fn tcp_recv(so: Obj, size: u64) -> Obj {
    let s = sock(so);
    async_op(move || {
        let fd = s.fd.load(Ordering::SeqCst);
        if let Err(e) = wait_readable(fd, &s.cancel_recv) {
            return except_err(errno_obj(e));
        }
        let mut buf = vec![0u8; size.max(1) as usize];
        let n = recv(fd, buf.as_mut_ptr(), buf.len(), 0);
        if n < 0 {
            except_err(os_err())
        } else if n == 0 {
            except_ok(box_nat(0))
        } else {
            except_ok(some(alloc_byte_array(&buf[..n as usize])))
        }
    })
}
unsafe extern "C" fn tcp_wait_readable(so: Obj) -> Obj {
    let s = sock(so);
    async_op(move || match wait_readable(s.fd.load(Ordering::SeqCst), &s.cancel_recv) {
        Ok(()) => except_ok(box_nat(1)),
        Err(e) if e == c::ECANCELED => except_ok(box_nat(0)),
        Err(e) => except_err(errno_obj(e)),
    })
}
unsafe extern "C" fn cancel_recv(so: Obj) -> Obj {
    sock(so).cancel_recv.store(true, Ordering::SeqCst);
    ok_unit()
}
unsafe extern "C" fn cancel_accept(so: Obj) -> Obj {
    sock(so).cancel_accept.store(true, Ordering::SeqCst);
    ok_unit()
}
fn do_accept(fd: i32) -> Obj {
    let mut b = [0u8; 128];
    let mut l = 128u32;
    let c = unsafe { accept(fd, b.as_mut_ptr(), &mut l) };
    if c < 0 {
        except_err(os_err())
    } else {
        except_ok(new_sock(true, c))
    }
}
unsafe extern "C" fn tcp_accept(so: Obj) -> Obj {
    let s = sock(so);
    async_op(move || {
        let fd = s.fd.load(Ordering::SeqCst);
        match wait_readable(fd, &s.cancel_accept) {
            Ok(()) => do_accept(fd),
            Err(e) => except_err(errno_obj(e)),
        }
    })
}
/// `tryAccept`：沒有等待中的連線時回傳 none。
unsafe extern "C" fn tcp_try_accept(so: Obj) -> Obj {
    let s = sock(so);
    let fd = s.fd.load(Ordering::SeqCst);
    let mut p = PollFd { fd, events: POLLIN, revents: 0 };
    if poll(&mut p, 1, 0) <= 0 {
        return ok(except_ok(box_nat(0)));
    }
    let r = do_accept(fd);
    // except_ok(socket) → except_ok(some socket)
    if tag_of(r) == 1 {
        let v = rd(r, 8);
        rt_inc(v, 1);
        rt_dec(r);
        ok(except_ok(some(v)))
    } else {
        ok(r)
    }
}
unsafe extern "C" fn tcp_wait_acceptable(so: Obj) -> Obj {
    let s = sock(so);
    async_op(move || match wait_readable(s.fd.load(Ordering::SeqCst), &s.cancel_accept) {
        Ok(()) => except_ok(box_nat(0)),
        Err(e) => except_err(errno_obj(e)),
    })
}
unsafe extern "C" fn tcp_shutdown(so: Obj) -> Obj {
    let s = sock(so);
    async_op(move || {
        if shutdown(s.fd.load(Ordering::SeqCst), 1) != 0 {
            except_err(os_err())
        } else {
            except_ok(box_nat(0))
        }
    })
}
unsafe fn name_of(so: Obj, peer: bool) -> Obj {
    let fd = sock(so).fd.load(Ordering::SeqCst);
    let mut b = [0u8; 128];
    let mut l = 128u32;
    let r = if peer { getpeername(fd, b.as_mut_ptr(), &mut l) } else { getsockname(fd, b.as_mut_ptr(), &mut l) };
    if r != 0 {
        return os_err_result();
    }
    match decode(&b) {
        Some((ip, port)) => ok(sockaddr_obj(ip, port)),
        None => err(errno_obj(22)),
    }
}
unsafe extern "C" fn get_peer_name(so: Obj) -> Obj {
    name_of(so, true)
}
unsafe extern "C" fn get_sock_name(so: Obj) -> Obj {
    name_of(so, false)
}
unsafe fn setopt(so: Obj, level: i32, name: i32, val: c_int) -> Obj {
    let s = sock(so);
    let fd = match ensure_fd(&s, AF_INET) {
        Ok(fd) => fd,
        Err(e) => return err(e),
    };
    if setsockopt(fd, level, name, &val as *const c_int as *const c_void, 4) != 0 {
        return os_err_result();
    }
    ok_unit()
}
unsafe extern "C" fn tcp_no_delay(so: Obj) -> Obj {
    setopt(so, IPPROTO_TCP, TCP_NODELAY, 1)
}
unsafe extern "C" fn tcp_keep_alive(so: Obj, enable: u8, delay: u32) -> Obj {
    let r = setopt(so, c::SOL_SOCKET, c::SO_KEEPALIVE, (enable != 0) as c_int);
    if enable != 0 && tag_of(r) == 0 {
        rt_dec(r);
        return setopt(so, IPPROTO_TCP, c::TCP_KEEPIDLE, delay as c_int);
    }
    r
}

// ───────────── UDP ─────────────

unsafe extern "C" fn udp_connect(so: Obj, addr: Obj) -> Obj {
    let s = sock(so);
    let (ip, port) = sockaddr_of(addr);
    let fd = match ensure_fd(&s, fam_of(ip)) {
        Ok(fd) => fd,
        Err(e) => return err(e),
    };
    let (b, l) = encode(ip, port);
    if connect(fd, b.as_ptr(), l) != 0 {
        return os_err_result();
    }
    ok_unit()
}
unsafe extern "C" fn udp_send(so: Obj, data: Obj, addr: Obj) -> Obj {
    let s = sock(so);
    let bytes = byte_arrays(data);
    rt_dec(data);
    let dest = if is_scalar(addr) { None } else { Some(sockaddr_of(rd(addr, 8))) };
    let fd = match ensure_fd(&s, dest.map(|(ip, _)| fam_of(ip)).unwrap_or(AF_INET)) {
        Ok(fd) => fd,
        Err(e) => return ok_promise_now(except_err(e)),
    };
    async_op(move || {
        let _keep = &s; // 背景操作期間保持 socket 存活
        let n = match dest {
            Some((ip, port)) => {
                let (b, l) = encode(ip, port);
                sendto(fd, bytes.as_ptr(), bytes.len(), 0, b.as_ptr(), l)
            }
            None => send(fd, bytes.as_ptr(), bytes.len(), 0),
        };
        if n < 0 {
            except_err(os_err())
        } else {
            except_ok(box_nat(0))
        }
    })
}
/// `recv size`：(資料, 來源位址)。
unsafe extern "C" fn udp_recv(so: Obj, size: u64) -> Obj {
    let s = sock(so);
    async_op(move || {
        let fd = s.fd.load(Ordering::SeqCst);
        if let Err(e) = wait_readable(fd, &s.cancel_recv) {
            return except_err(errno_obj(e));
        }
        let mut buf = vec![0u8; size.max(1) as usize];
        let mut b = [0u8; 128];
        let mut l = 128u32;
        let n = recvfrom(fd, buf.as_mut_ptr(), buf.len(), 0, b.as_mut_ptr(), &mut l);
        if n < 0 {
            return except_err(os_err());
        }
        let from = match decode(&b) {
            Some((ip, port)) if l > 0 => some(sockaddr_obj(ip, port)),
            _ => box_nat(0),
        };
        except_ok(pair(alloc_byte_array(&buf[..n as usize]), from))
    })
}
unsafe extern "C" fn udp_wait_readable(so: Obj) -> Obj {
    let s = sock(so);
    async_op(move || match wait_readable(s.fd.load(Ordering::SeqCst), &s.cancel_recv) {
        Ok(()) => except_ok(box_nat(0)),
        Err(e) => except_err(errno_obj(e)),
    })
}
unsafe extern "C" fn udp_set_broadcast(so: Obj, on: u8) -> Obj {
    setopt(so, c::SOL_SOCKET, c::SO_BROADCAST, on as c_int)
}
unsafe extern "C" fn udp_set_multicast_loop(so: Obj, on: u8) -> Obj {
    setopt(so, IPPROTO_IP, c::IP_MULTICAST_LOOP, on as c_int)
}
unsafe extern "C" fn udp_set_multicast_ttl(so: Obj, ttl: u32) -> Obj {
    setopt(so, IPPROTO_IP, c::IP_MULTICAST_TTL, ttl as c_int)
}
unsafe extern "C" fn udp_set_ttl(so: Obj, ttl: u32) -> Obj {
    setopt(so, IPPROTO_IP, c::IP_TTL, ttl as c_int)
}
unsafe fn v4_bytes(ip: Obj) -> [u8; 4] {
    match ip_of(ip) {
        Ip::V4(b) => b,
        Ip::V6(_) => [0; 4],
    }
}
unsafe extern "C" fn udp_set_membership(so: Obj, group: Obj, iface: Obj, membership: u8) -> Obj {
    let s = sock(so);
    let fd = match ensure_fd(&s, AF_INET) {
        Ok(fd) => fd,
        Err(e) => return err(e),
    };
    let mut mreq = [0u8; 8];
    mreq[0..4].copy_from_slice(&v4_bytes(group));
    if !is_scalar(iface) {
        mreq[4..8].copy_from_slice(&v4_bytes(rd(iface, 8)));
    }
    // membership：0 = 離開、1 = 加入（同 libuv 的 UV_LEAVE_GROUP/UV_JOIN_GROUP）
    let opt = if membership == 0 { c::IP_DROP_MEMBERSHIP } else { c::IP_ADD_MEMBERSHIP };
    if setsockopt(fd, IPPROTO_IP, opt, mreq.as_ptr() as *const c_void, 8) != 0 {
        return os_err_result();
    }
    ok_unit()
}
unsafe extern "C" fn udp_set_multicast_interface(so: Obj, iface: Obj) -> Obj {
    let s = sock(so);
    let fd = match ensure_fd(&s, AF_INET) {
        Ok(fd) => fd,
        Err(e) => return err(e),
    };
    let b = v4_bytes(iface);
    if setsockopt(fd, IPPROTO_IP, c::IP_MULTICAST_IF, b.as_ptr() as *const c_void, 4) != 0 {
        return os_err_result();
    }
    ok_unit()
}

// ───────────── DNS ─────────────

/// `getAddrInfo host service family`（family：0 不限、1 IPv4、2 IPv6）。
unsafe extern "C" fn dns_get_info(host: Obj, service: Obj, fam: u8) -> Obj {
    let h = CString::new(string_of(host)).unwrap_or_default();
    let sv = string_of(service).to_string();
    async_op(move || {
        let mut hints: AddrInfo = std::mem::zeroed();
        hints.family = match fam {
            1 => AF_INET,
            2 => c::AF_INET6,
            _ => 0,
        };
        hints.socktype = SOCK_STREAM;
        let svc = CString::new(sv).unwrap_or_default();
        let mut res: *mut AddrInfo = std::ptr::null_mut();
        let r = getaddrinfo(h.as_ptr(), if svc.as_bytes().is_empty() { std::ptr::null() } else { svc.as_ptr() }, &hints, &mut res);
        if r != 0 {
            let msg = CStr::from_ptr(gai_strerror(r)).to_string_lossy().into_owned();
            return except_err(crate::rt::io_error_result(&msg, 1).pipe_take());
        }
        let mut ips = Vec::new();
        let mut cur = res;
        while !cur.is_null() {
            let a = &*cur;
            let b = std::slice::from_raw_parts(a.addr, a.addrlen as usize);
            if let Some((ip, _)) = decode(b) {
                ips.push(ip_obj(ip));
            }
            cur = a.next;
        }
        freeaddrinfo(res);
        let arr = alloc_array(ips.len());
        for (i, v) in ips.iter().enumerate() {
            wr(arr, 24 + 8 * i as u64, *v);
        }
        wr(arr, 8, ips.len() as u64);
        except_ok(arr)
    })
}
trait PipeTake {
    fn pipe_take(self) -> Obj;
}
impl PipeTake for Obj {
    /// IO 錯誤結果 → 其中的 IO.Error。
    fn pipe_take(self) -> Obj {
        unsafe {
            let e = rd(self, 8);
            rt_inc(e, 1);
            rt_dec(self);
            e
        }
    }
}
unsafe extern "C" fn dns_get_name(addr: Obj) -> Obj {
    let (ip, port) = sockaddr_of(addr);
    async_op(move || {
        let (b, l) = encode(ip, port);
        let mut host = [0 as c_char; 1025];
        let mut serv = [0 as c_char; 32];
        let r = getnameinfo(b.as_ptr(), l, host.as_mut_ptr(), 1025, serv.as_mut_ptr(), 32, 0);
        if r != 0 {
            let msg = CStr::from_ptr(gai_strerror(r)).to_string_lossy().into_owned();
            return except_err(crate::rt::io_error_result(&msg, 1).pipe_take());
        }
        let hs = CStr::from_ptr(host.as_ptr()).to_string_lossy().into_owned();
        let ss = CStr::from_ptr(serv.as_ptr()).to_string_lossy().into_owned();
        except_ok(pair(mk_str(&hs), mk_str(&ss)))
    })
}

// ───────────── Std.Net ─────────────

unsafe extern "C" fn ipv4_of_string(s: Obj) -> Obj {
    match string_of(s).parse::<std::net::Ipv4Addr>() {
        Ok(a) => some(mk_arr(&a.octets().map(|x| x as u64))),
        Err(_) => box_nat(0),
    }
}
unsafe extern "C" fn ipv4_to_string(a: Obj) -> Obj {
    let v = arr_elems(a);
    mk_str(&std::net::Ipv4Addr::new(v[0] as u8, v[1] as u8, v[2] as u8, v[3] as u8).to_string())
}
unsafe extern "C" fn ipv6_of_string(s: Obj) -> Obj {
    match string_of(s).parse::<std::net::Ipv6Addr>() {
        Ok(a) => some(mk_arr(&a.segments().map(|x| x as u64))),
        Err(_) => box_nat(0),
    }
}
unsafe extern "C" fn ipv6_to_string(a: Obj) -> Obj {
    let v = arr_elems(a);
    let mut s = [0u16; 8];
    for (i, x) in v.iter().take(8).enumerate() {
        s[i] = *x as u16;
    }
    mk_str(&std::net::Ipv6Addr::from(s).to_string())
}
/// `interfaceAddresses`：InterfaceAddress = [name, physicalAddress, address, netMask] + isLoopback:u8。
extern "C" fn interface_addresses() -> Obj {
    unsafe {
        let mut head: *mut IfAddrs = std::ptr::null_mut();
        if getifaddrs(&mut head) != 0 {
            return os_err_result();
        }
        // 先收集各介面的 MAC（AF_LINK / AF_PACKET）
        let mut macs: std::collections::HashMap<String, [u8; 6]> = std::collections::HashMap::new();
        let mut cur = head;
        while !cur.is_null() {
            let a = &*cur;
            if !a.addr.is_null() && family(std::slice::from_raw_parts(a.addr, 2)) == c::AF_LINK {
                let name = CStr::from_ptr(a.name).to_string_lossy().into_owned();
                let mut mac = [0u8; 6];
                if cfg!(target_os = "macos") {
                    // sockaddr_dl：nlen @5、alen @6、資料 @8
                    let nlen = *a.addr.add(5) as usize;
                    let alen = *a.addr.add(6) as usize;
                    if alen == 6 {
                        std::ptr::copy_nonoverlapping(a.addr.add(8 + nlen), mac.as_mut_ptr(), 6);
                    }
                } else {
                    // sockaddr_ll：halen @11、addr @12
                    if *a.addr.add(11) == 6 {
                        std::ptr::copy_nonoverlapping(a.addr.add(12), mac.as_mut_ptr(), 6);
                    }
                }
                macs.insert(name, mac);
            }
            cur = a.next;
        }
        let mut out = Vec::new();
        cur = head;
        while !cur.is_null() {
            let a = &*cur;
            cur = a.next;
            if a.addr.is_null() {
                continue;
            }
            let Some((ip, _)) = decode(std::slice::from_raw_parts(a.addr, 28)) else { continue };
            let mask = if a.netmask.is_null() {
                None
            } else {
                // netmask 的 family 欄位可能是 0：依位址的族群解讀
                let mut m = [0u8; 28];
                std::ptr::copy_nonoverlapping(a.netmask, m.as_mut_ptr(), 28);
                set_family(&mut m, fam_of(ip), if matches!(ip, Ip::V4(_)) { 16 } else { 28 });
                decode(&m).map(|(i, _)| i)
            };
            let name = CStr::from_ptr(a.name).to_string_lossy().into_owned();
            let mac = macs.get(&name).copied().unwrap_or([0; 6]);
            let o = alloc_ctor(0, 4, 1);
            wr(o, 8, mk_str(&name));
            wr(o, 16, mk_arr(&mac.map(|x| x as u64)));
            wr(o, 24, ip_obj(ip));
            wr(o, 32, ip_obj(mask.unwrap_or(match ip {
                Ip::V4(_) => Ip::V4([0; 4]),
                Ip::V6(_) => Ip::V6([0; 8]),
            })));
            ((o + 40) as *mut u8).write((a.flags & 0x8 != 0) as u8); // IFF_LOOPBACK
            out.push(o);
        }
        freeifaddrs(head);
        let arr = alloc_array(out.len());
        for (i, v) in out.iter().enumerate() {
            wr(arr, 24 + 8 * i as u64, *v);
        }
        wr(arr, 8, out.len() as u64);
        ok(arr)
    }
}

// ───────────── Timer ─────────────

#[derive(PartialEq)]
enum TState {
    Initial,
    Running,
    Finished,
}
pub struct Timer {
    timeout: u64,
    repeating: bool,
    st: Mutex<(TState, std::time::Instant, Option<Obj>, u64)>, // (狀態, 下次觸發, 待解決的 promise, 世代)
    cv: Condvar,
}
unsafe impl Send for Timer {}
unsafe impl Sync for Timer {}
/// 沒有引用時：執行中的單次計時器照常觸發（背景執行緒持有狀態，同 libuv 的 handle）；
/// 重複的計時器停止。
unsafe extern "C" fn timer_finalize(p: *mut c_void) {
    let t = Box::from_raw(p as *mut Arc<Timer>);
    if t.repeating {
        let mut g = t.st.lock().unwrap_or_else(|e| e.into_inner());
        g.0 = TState::Finished;
        g.3 += 1;
        if let Some(p) = g.2.take() {
            rt_dec(p);
        }
        t.cv.notify_all();
    }
}
fn timer_class() -> *const ExternalClass {
    struct Cls(*mut ExternalClass);
    unsafe impl Send for Cls {}
    unsafe impl Sync for Cls {}
    static C: std::sync::OnceLock<Cls> = std::sync::OnceLock::new();
    C.get_or_init(|| Cls(lean_register_external_class(timer_finalize, no_foreach))).0
}
unsafe fn timer(o: Obj) -> Arc<Timer> {
    (*(rd(o, 16) as *const Arc<Timer>)).clone()
}
extern "C" fn timer_mk(timeout: u64, repeating: u8) -> Obj {
    let t = Arc::new(Timer {
        timeout,
        repeating: repeating != 0,
        st: Mutex::new((TState::Initial, std::time::Instant::now(), None, 0)),
        cv: Condvar::new(),
    });
    unsafe { ok(alloc_external(timer_class(), Box::into_raw(Box::new(t)) as *mut c_void)) }
}
/// 計時執行緒：到期時解決目前的 promise；重複的計時器繼續下一輪。
fn timer_thread(t: Arc<Timer>, gen: u64) {
    let mut g = t.st.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        if g.3 != gen || g.0 != TState::Running {
            return;
        }
        let now = std::time::Instant::now();
        if now < g.1 {
            let d = g.1 - now;
            g = t.cv.wait_timeout(g, d).unwrap_or_else(|e| e.into_inner()).0;
            continue;
        }
        if let Some(p) = g.2.take() {
            resolve(p, box_nat(0));
        }
        if t.repeating {
            g.1 += std::time::Duration::from_millis(t.timeout.max(1));
        } else {
            g.0 = TState::Finished;
            return;
        }
    }
}
unsafe extern "C" fn timer_next(to: Obj) -> Obj {
    let t = timer(to);
    let mut g = t.st.lock().unwrap_or_else(|e| e.into_inner());
    match g.0 {
        TState::Initial => {
            let (p, q) = promise();
            g.0 = TState::Running;
            g.1 = std::time::Instant::now() + std::time::Duration::from_millis(t.timeout);
            g.2 = Some(q);
            g.3 += 1;
            let gen = g.3;
            let tt = t.clone();
            spawn(move || timer_thread(tt, gen));
            ok(p)
        }
        TState::Running => match g.2 {
            Some(q) if !task_done(q) => {
                rt_inc(q, 1);
                ok(q)
            }
            _ => {
                let (p, q) = promise();
                if let Some(old) = g.2.replace(q) {
                    rt_dec(old);
                }
                ok(p)
            }
        },
        // 已結束：永遠不會解決的 promise
        TState::Finished => ok(promise().0),
    }
}
unsafe extern "C" fn timer_reset(to: Obj) -> Obj {
    let t = timer(to);
    let mut g = t.st.lock().unwrap_or_else(|e| e.into_inner());
    if g.0 == TState::Running {
        g.1 = std::time::Instant::now() + std::time::Duration::from_millis(t.timeout);
        t.cv.notify_all();
    }
    ok_unit()
}
unsafe extern "C" fn timer_stop(to: Obj) -> Obj {
    let t = timer(to);
    let mut g = t.st.lock().unwrap_or_else(|e| e.into_inner());
    if g.0 == TState::Running {
        g.0 = TState::Finished;
        g.3 += 1;
        if let Some(p) = g.2.take() {
            rt_dec(p);
        }
        t.cv.notify_all();
    }
    ok_unit()
}
unsafe extern "C" fn timer_cancel(to: Obj) -> Obj {
    let t = timer(to);
    let mut g = t.st.lock().unwrap_or_else(|e| e.into_inner());
    if g.0 == TState::Running {
        if let Some(p) = g.2.take() {
            rt_dec(p);
        }
        if !t.repeating {
            g.0 = TState::Initial;
            g.3 += 1;
            t.cv.notify_all();
        }
    }
    ok_unit()
}

// ───────────── Signal ─────────────

static SIG_COUNT: [std::sync::atomic::AtomicU32; 65] = [const { std::sync::atomic::AtomicU32::new(0) }; 65];
extern "C" fn on_signal(sig: c_int) {
    if (0..65).contains(&sig) {
        SIG_COUNT[sig as usize].fetch_add(1, Ordering::SeqCst);
    }
}
pub struct Signal {
    signum: i32,
    repeating: bool,
    st: Mutex<(TState, Option<Obj>, u64)>,
}
unsafe impl Send for Signal {}
unsafe impl Sync for Signal {}
/// 沒有引用時：單次的訊號監看照常等待；重複的停止（同 Lean 文件的說明）。
unsafe extern "C" fn signal_finalize(p: *mut c_void) {
    let s = Box::from_raw(p as *mut Arc<Signal>);
    if s.repeating {
        let mut g = s.st.lock().unwrap_or_else(|e| e.into_inner());
        g.0 = TState::Finished;
        g.2 += 1;
        if let Some(p) = g.1.take() {
            rt_dec(p);
        }
    }
}
fn signal_class() -> *const ExternalClass {
    struct Cls(*mut ExternalClass);
    unsafe impl Send for Cls {}
    unsafe impl Sync for Cls {}
    static C: std::sync::OnceLock<Cls> = std::sync::OnceLock::new();
    C.get_or_init(|| Cls(lean_register_external_class(signal_finalize, no_foreach))).0
}
unsafe fn sigobj(o: Obj) -> Arc<Signal> {
    (*(rd(o, 16) as *const Arc<Signal>)).clone()
}
extern "C" fn signal_mk(signum: u32, repeating: u8) -> Obj {
    let s = Arc::new(Signal { signum: signum as i32, repeating: repeating != 0, st: Mutex::new((TState::Initial, None, 0)) });
    unsafe { ok(alloc_external(signal_class(), Box::into_raw(Box::new(s)) as *mut c_void)) }
}
/// 監看執行緒：訊號計數增加時解決目前的 promise（值為訊號編號 Int）。
fn signal_thread(s: Arc<Signal>, gen: u64) {
    let idx = s.signum as usize;
    let mut seen = SIG_COUNT[idx].load(Ordering::SeqCst);
    loop {
        std::thread::sleep(std::time::Duration::from_millis(5));
        let mut g = s.st.lock().unwrap_or_else(|e| e.into_inner());
        if g.2 != gen || g.0 != TState::Running {
            return;
        }
        let now = SIG_COUNT[idx].load(Ordering::SeqCst);
        if now != seen {
            seen = now;
            if let Some(p) = g.1.take() {
                resolve(p, box_nat(s.signum as u64));
            }
            if !s.repeating {
                g.0 = TState::Finished;
                return;
            }
        }
    }
}
unsafe extern "C" fn signal_next(so: Obj) -> Obj {
    let s = sigobj(so);
    let mut g = s.st.lock().unwrap_or_else(|e| e.into_inner());
    match g.0 {
        TState::Initial => {
            if !(1..65).contains(&s.signum) {
                return err(errno_obj(22));
            }
            signal(s.signum, on_signal as *const () as usize);
            let (p, q) = promise();
            g.0 = TState::Running;
            g.1 = Some(q);
            g.2 += 1;
            let gen = g.2;
            let ss = s.clone();
            spawn(move || signal_thread(ss, gen));
            ok(p)
        }
        TState::Running => match g.1 {
            Some(q) if !task_done(q) => {
                rt_inc(q, 1);
                ok(q)
            }
            _ => {
                let (p, q) = promise();
                if let Some(old) = g.1.replace(q) {
                    rt_dec(old);
                }
                ok(p)
            }
        },
        TState::Finished => ok(promise().0),
    }
}
unsafe extern "C" fn signal_stop(so: Obj) -> Obj {
    let s = sigobj(so);
    let mut g = s.st.lock().unwrap_or_else(|e| e.into_inner());
    if g.0 == TState::Running {
        g.0 = TState::Finished;
        g.2 += 1;
        if let Some(p) = g.1.take() {
            rt_dec(p);
        }
    }
    ok_unit()
}
unsafe extern "C" fn signal_cancel(so: Obj) -> Obj {
    let s = sigobj(so);
    let mut g = s.st.lock().unwrap_or_else(|e| e.into_inner());
    if g.0 == TState::Running {
        if let Some(p) = g.1.take() {
            rt_dec(p);
        }
        if !s.repeating {
            g.0 = TState::Initial;
            g.2 += 1;
        }
    }
    ok_unit()
}

// ───────────── Loop ─────────────

extern "C" fn loop_configure(_opts: Obj) -> Obj {
    ok_unit()
}
/// 沒有獨立的事件迴圈（每個操作在自己的執行緒）。
extern "C" fn loop_alive() -> u8 {
    0
}

// ───────────── System ─────────────

fn ok_u64(v: u64) -> Obj {
    ok(rt_box_u64(v))
}
fn cstr(p: *const c_char) -> String {
    if p.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(p).to_string_lossy().into_owned() }
    }
}
static TITLE: Mutex<Option<String>> = Mutex::new(None);
extern "C" fn get_process_title() -> Obj {
    let t = TITLE.lock().unwrap_or_else(|e| e.into_inner()).clone();
    ok(mk_str(&t.unwrap_or_else(|| std::env::args().next().unwrap_or_default())))
}
unsafe extern "C" fn set_process_title(s: Obj) -> Obj {
    *TITLE.lock().unwrap_or_else(|e| e.into_inner()) = Some(string_of(s).to_string());
    ok_unit()
}
#[cfg(target_os = "macos")]
fn sysctl_u64(name: &str) -> Option<u64> {
    let c = CString::new(name).ok()?;
    let mut v = [0u8; 16];
    let mut len = 16usize;
    if unsafe { sysctlbyname(c.as_ptr(), v.as_mut_ptr() as *mut c_void, &mut len, std::ptr::null(), 0) } != 0 {
        return None;
    }
    Some(match len {
        4 => u32::from_ne_bytes(v[..4].try_into().ok()?) as u64,
        _ => u64::from_ne_bytes(v[..8].try_into().ok()?),
    })
}
fn uptime_secs() -> u64 {
    #[cfg(target_os = "macos")]
    {
        // kern.boottime 是 timeval：開機時間
        let boot = sysctl_u64("kern.boottime").unwrap_or(0);
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        now.saturating_sub(boot)
    }
    #[cfg(not(target_os = "macos"))]
    {
        std::fs::read_to_string("/proc/uptime")
            .ok()
            .and_then(|s| s.split('.').next().and_then(|x| x.parse().ok()))
            .unwrap_or(0)
    }
}
extern "C" fn uptime() -> Obj {
    ok_u64(uptime_secs())
}
extern "C" fn os_get_pid() -> Obj {
    ok_u64(std::process::id() as u64)
}
extern "C" fn os_get_ppid() -> Obj {
    ok_u64(unsafe { getppid() } as u64)
}
/// CPUInfo = [model, times] + speed:u64；CPUTimes 是 5 個 u64 純量。
extern "C" fn cpu_info() -> Obj {
    let n = unsafe { sysconf(c::SC_NPROCESSORS) }.max(1) as usize;
    #[cfg(target_os = "macos")]
    let model = {
        let c = CString::new("machdep.cpu.brand_string").unwrap();
        let mut buf = [0u8; 256];
        let mut len = 256usize;
        if unsafe { sysctlbyname(c.as_ptr(), buf.as_mut_ptr() as *mut c_void, &mut len, std::ptr::null(), 0) } == 0 {
            String::from_utf8_lossy(&buf[..len.saturating_sub(1)]).into_owned()
        } else {
            String::new()
        }
    };
    #[cfg(not(target_os = "macos"))]
    let model = std::fs::read_to_string("/proc/cpuinfo")
        .ok()
        .and_then(|s| s.lines().find(|l| l.starts_with("model name")).map(|l| l.split(':').nth(1).unwrap_or("").trim().to_string()))
        .unwrap_or_default();
    unsafe {
        let arr = alloc_array(n);
        for i in 0..n {
            let times = alloc_ctor(0, 0, 40);
            let o = alloc_ctor(0, 2, 8);
            wr(o, 8, mk_str(&model));
            wr(o, 16, times);
            wr(o, 24, 0);
            wr(arr, 24 + 8 * i as u64, o);
        }
        wr(arr, 8, n as u64);
        ok(arr)
    }
}
extern "C" fn cwd() -> Obj {
    match std::env::current_dir() {
        Ok(p) => ok(mk_str(&p.to_string_lossy())),
        Err(e) => io_err_result(&e, None),
    }
}
unsafe extern "C" fn chdir(p: Obj) -> Obj {
    match std::env::set_current_dir(string_of(p)) {
        Ok(()) => ok_unit(),
        Err(e) => io_err_result(&e, Some(string_of(p))),
    }
}
extern "C" fn homedir() -> Obj {
    let h = std::env::var("HOME").ok().unwrap_or_else(|| unsafe {
        let pw = getpwuid(getuid());
        if pw.is_null() { String::new() } else { cstr((*pw).dir) }
    });
    ok(mk_str(&h))
}
extern "C" fn tmpdir() -> Obj {
    let t = std::env::var("TMPDIR").unwrap_or_else(|_| "/tmp".into());
    let t = if t.len() > 1 { t.trim_end_matches('/').to_string() } else { t };
    ok(mk_str(&t))
}
fn opt_u64(v: u64) -> Obj {
    some(rt_box_u64(v))
}
fn opt_str(s: String) -> Obj {
    some(mk_str(&s))
}
/// PasswdInfo = [username, uid?, gid?, shell?, homedir?]。
extern "C" fn get_passwd() -> Obj {
    unsafe {
        let pw = getpwuid(getuid());
        if pw.is_null() {
            return os_err_result();
        }
        let p = &*pw;
        let o = alloc_ctor(0, 5, 0);
        wr(o, 8, mk_str(&cstr(p.name)));
        wr(o, 16, opt_u64(p.uid as u64));
        wr(o, 24, opt_u64(p.gid as u64));
        wr(o, 32, opt_str(cstr(p.shell)));
        wr(o, 40, opt_str(cstr(p.dir)));
        ok(o)
    }
}
/// GroupInfo = [groupname, members] + gid:u64。
extern "C" fn get_group(gid: u64) -> Obj {
    unsafe {
        let g = getgrgid(gid as u32);
        if g.is_null() {
            return ok(box_nat(0));
        }
        let g = &*g;
        let mut mem = Vec::new();
        let mut m = g.mem;
        while !m.is_null() && !(*m).is_null() {
            mem.push(mk_str(&cstr(*m)));
            m = m.add(1);
        }
        let arr = alloc_array(mem.len());
        for (i, v) in mem.iter().enumerate() {
            wr(arr, 24 + 8 * i as u64, *v);
        }
        wr(arr, 8, mem.len() as u64);
        let o = alloc_ctor(0, 2, 8);
        wr(o, 8, mk_str(&cstr(g.name)));
        wr(o, 16, arr);
        wr(o, 24, g.gid as u64);
        ok(some(o))
    }
}
extern "C" fn environ() -> Obj {
    let vs: Vec<(String, String)> = std::env::vars().collect();
    unsafe {
        let arr = alloc_array(vs.len());
        for (i, (k, v)) in vs.iter().enumerate() {
            wr(arr, 24 + 8 * i as u64, pair(mk_str(k), mk_str(v)));
        }
        wr(arr, 8, vs.len() as u64);
        ok(arr)
    }
}
unsafe extern "C" fn os_getenv(k: Obj) -> Obj {
    match std::env::var(string_of(k)) {
        Ok(v) => ok(opt_str(v)),
        Err(_) => ok(box_nat(0)),
    }
}
unsafe extern "C" fn os_setenv(k: Obj, v: Obj) -> Obj {
    std::env::set_var(string_of(k), string_of(v));
    ok_unit()
}
unsafe extern "C" fn os_unsetenv(k: Obj) -> Obj {
    std::env::remove_var(string_of(k));
    ok_unit()
}
extern "C" fn hostname() -> Obj {
    let mut b = [0 as c_char; 256];
    if unsafe { gethostname(b.as_mut_ptr(), 256) } != 0 {
        return os_err_result();
    }
    ok(mk_str(&cstr(b.as_ptr())))
}
extern "C" fn get_priority(pid: u64) -> Obj {
    let p = unsafe { getpriority(0, pid as u32) };
    ok(rt_box_u64(p as i64 as u64))
}
extern "C" fn set_priority(pid: u64, prio: u64) -> Obj {
    if unsafe { setpriority(0, pid as u32, prio as i64 as c_int) } != 0 {
        return os_err_result();
    }
    ok_unit()
}
/// UnameInfo = [sysname, release, version, machine]（utsname：macOS 每欄 256、Linux 65 位元組）。
extern "C" fn os_uname() -> Obj {
    let w = if cfg!(target_os = "macos") { 256 } else { 65 };
    let mut buf = vec![0u8; w * 6];
    if unsafe { uname(buf.as_mut_ptr()) } != 0 {
        return os_err_result();
    }
    let field = |i: usize| cstr(buf[i * w..].as_ptr() as *const c_char);
    unsafe {
        let o = alloc_ctor(0, 4, 0);
        wr(o, 8, mk_str(&field(0)));
        wr(o, 16, mk_str(&field(2)));
        wr(o, 24, mk_str(&field(3)));
        wr(o, 32, mk_str(&field(4)));
        ok(o)
    }
}
extern "C" fn hrtime() -> Obj {
    let mut ts = [0i64; 2];
    unsafe { clock_gettime(c::CLOCK_MONOTONIC, &mut ts) };
    ok_u64(ts[0] as u64 * 1_000_000_000 + ts[1] as u64)
}
extern "C" fn random_bytes(n: u64) -> Obj {
    async_op(move || {
        let mut buf = vec![0u8; n as usize];
        use std::io::Read;
        match std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut buf)) {
            Ok(()) => except_ok(unsafe { alloc_byte_array(&buf) }),
            Err(e) => except_err(io_err_result(&e, None).pipe_take()),
        }
    })
}
/// RUsage：16 個 u64（時間以毫秒計）。
extern "C" fn rusage() -> Obj {
    let mut r = [0i64; 18];
    if unsafe { getrusage(0, r.as_mut_ptr()) } != 0 {
        return os_err_result();
    }
    // struct rusage：ru_utime、ru_stime 各為 timeval（秒、微秒），之後 14 個 long
    let ms = |s: i64, us: i64| (s * 1000 + us / 1000) as u64;
    let mut vals = vec![ms(r[0], r[1]), ms(r[2], r[3])];
    vals.extend(r[4..18].iter().map(|x| *x as u64));
    unsafe {
        let o = alloc_ctor(0, 0, 128);
        for (i, v) in vals.iter().enumerate() {
            wr(o, 8 + 8 * i as u64, *v);
        }
        ok(o)
    }
}
extern "C" fn exe_path() -> Obj {
    match std::env::current_exe() {
        Ok(p) => ok(mk_str(&p.to_string_lossy())),
        Err(e) => io_err_result(&e, None),
    }
}
fn total_mem() -> u64 {
    #[cfg(target_os = "macos")]
    {
        sysctl_u64("hw.memsize").unwrap_or(0)
    }
    #[cfg(not(target_os = "macos"))]
    {
        meminfo("MemTotal")
    }
}
fn free_mem() -> u64 {
    #[cfg(target_os = "macos")]
    {
        sysctl_u64("vm.page_free_count").unwrap_or(0) * unsafe { sysconf(29) } as u64
    }
    #[cfg(not(target_os = "macos"))]
    {
        meminfo("MemAvailable")
    }
}
#[cfg(not(target_os = "macos"))]
fn meminfo(key: &str) -> u64 {
    std::fs::read_to_string("/proc/meminfo")
        .ok()
        .and_then(|s| s.lines().find(|l| l.starts_with(key)).and_then(|l| l.split_whitespace().nth(1)).and_then(|v| v.parse::<u64>().ok()))
        .unwrap_or(0)
        * 1024
}
extern "C" fn free_memory() -> Obj {
    ok_u64(free_mem())
}
extern "C" fn total_memory() -> Obj {
    ok_u64(total_mem())
}
extern "C" fn constrained_memory() -> Obj {
    ok_u64(0)
}
extern "C" fn available_memory() -> Obj {
    ok_u64(free_mem())
}

/// C 符號名 → 位址（以 Lean 原始碼中的 `@[extern]` 名稱）。
pub fn lookup(sym: &str) -> Option<usize> {
    macro_rules! t {
        ($($n:literal => $f:expr),* $(,)?) => {
            match sym { $($n => Some($f as *const () as usize),)* _ => None }
        };
    }
    t! {
        "lean_uv_tcp_new" => tcp_new,
        "lean_uv_tcp_connect" => tcp_connect,
        "lean_uv_tcp_send" => tcp_send,
        "lean_uv_tcp_recv" => tcp_recv,
        "lean_uv_tcp_wait_readable" => tcp_wait_readable,
        "lean_uv_tcp_cancel_recv" => cancel_recv,
        "lean_uv_tcp_bind" => sock_bind,
        "lean_uv_tcp_listen" => tcp_listen,
        "lean_uv_tcp_accept" => tcp_accept,
        "lean_uv_tcp_try_accept" => tcp_try_accept,
        "lean_uv_tcp_wait_acceptable" => tcp_wait_acceptable,
        "lean_uv_tcp_cancel_accept" => cancel_accept,
        "lean_uv_tcp_shutdown" => tcp_shutdown,
        "lean_uv_tcp_getpeername" => get_peer_name,
        "lean_uv_tcp_getsockname" => get_sock_name,
        "lean_uv_tcp_nodelay" => tcp_no_delay,
        "lean_uv_tcp_keepalive" => tcp_keep_alive,
        "lean_uv_udp_new" => udp_new,
        "lean_uv_udp_bind" => sock_bind,
        "lean_uv_udp_connect" => udp_connect,
        "lean_uv_udp_send" => udp_send,
        "lean_uv_udp_recv" => udp_recv,
        "lean_uv_udp_wait_readable" => udp_wait_readable,
        "lean_uv_udp_cancel_recv" => cancel_recv,
        "lean_uv_udp_getpeername" => get_peer_name,
        "lean_uv_udp_getsockname" => get_sock_name,
        "lean_uv_udp_set_broadcast" => udp_set_broadcast,
        "lean_uv_udp_set_multicast_loop" => udp_set_multicast_loop,
        "lean_uv_udp_set_multicast_ttl" => udp_set_multicast_ttl,
        "lean_uv_udp_set_membership" => udp_set_membership,
        "lean_uv_udp_set_multicast_interface" => udp_set_multicast_interface,
        "lean_uv_udp_set_ttl" => udp_set_ttl,
        "lean_uv_dns_get_info" => dns_get_info,
        "lean_uv_dns_get_name" => dns_get_name,
        "lean_uv_pton_v4" => ipv4_of_string,
        "lean_uv_ntop_v4" => ipv4_to_string,
        "lean_uv_pton_v6" => ipv6_of_string,
        "lean_uv_ntop_v6" => ipv6_to_string,
        "lean_uv_interface_addresses" => interface_addresses,
        "lean_uv_timer_mk" => timer_mk,
        "lean_uv_timer_next" => timer_next,
        "lean_uv_timer_reset" => timer_reset,
        "lean_uv_timer_stop" => timer_stop,
        "lean_uv_timer_cancel" => timer_cancel,
        "lean_uv_signal_mk" => signal_mk,
        "lean_uv_signal_next" => signal_next,
        "lean_uv_signal_stop" => signal_stop,
        "lean_uv_signal_cancel" => signal_cancel,
        "lean_uv_event_loop_configure" => loop_configure,
        "lean_uv_event_loop_alive" => loop_alive,
        "lean_uv_get_process_title" => get_process_title,
        "lean_uv_set_process_title" => set_process_title,
        "lean_uv_uptime" => uptime,
        "lean_uv_os_getpid" => os_get_pid,
        "lean_uv_os_getppid" => os_get_ppid,
        "lean_uv_cpu_info" => cpu_info,
        "lean_uv_cwd" => cwd,
        "lean_uv_chdir" => chdir,
        "lean_uv_os_homedir" => homedir,
        "lean_uv_os_tmpdir" => tmpdir,
        "lean_uv_os_get_passwd" => get_passwd,
        "lean_uv_os_get_group" => get_group,
        "lean_uv_os_environ" => environ,
        "lean_uv_os_getenv" => os_getenv,
        "lean_uv_os_setenv" => os_setenv,
        "lean_uv_os_unsetenv" => os_unsetenv,
        "lean_uv_os_gethostname" => hostname,
        "lean_uv_os_getpriority" => get_priority,
        "lean_uv_os_setpriority" => set_priority,
        "lean_uv_os_uname" => os_uname,
        "lean_uv_hrtime" => hrtime,
        "lean_uv_random" => random_bytes,
        "lean_uv_getrusage" => rusage,
        "lean_uv_exepath" => exe_path,
        "lean_uv_get_free_memory" => free_memory,
        "lean_uv_get_total_memory" => total_memory,
        "lean_uv_get_constrained_memory" => constrained_memory,
        "lean_uv_get_available_memory" => available_memory,
    }
}
