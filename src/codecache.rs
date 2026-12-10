//! v1.19：機器碼快取。
//!
//! JIT 產生的機器碼存到磁碟，下次執行同一個程式時直接載入、不再降階與產生機器碼。
//! 為此產生的程式碼不可以內嵌行程相關的位址：
//! - 洩漏的位元組（字串常數、大數的 limb、錯誤訊息、函式名稱）與常數取值函式的快取格放在
//!   [常數池](pool_base)，程式碼經由資料符號 `rt:pool` 的重定位（加上位移）取得；
//! - `PENDING_ANY`、惰性編譯的位址槽、libleanshared 的全域變數都是具名資料符號的重定位。
//!
//! 快取以函式的連結名稱（`fn:…`、`body:…`、`get:…`）記錄機器碼與重定位（目標也以名稱記錄），
//! 所以 `FuncId` 的編號不必相同；常數池的內容一起存入，載入時放回相同的索引。
//! 鍵是 ruolean 執行檔、載入的每個模組檔案、入口與影響降階的設定的雜湊。
//!
//! `RUOLEAN_CODE_CACHE`：`0` 關閉、`1` 開啟（`~/.cache/ruolean/code/`）、其他值為目錄；
//! `ruolean lean` 預設開啟，`ruolean run` 預設關閉。`RUOLEAN_CODE_CACHE_VERIFY=1`：不使用快取，
//! 重新編譯並與快取逐位元組比較（找出仍內嵌行程位址的程式碼）。

use cranelift_codegen::binemit::Reloc;
use cranelift_jit::JITModule;
use cranelift_module::{FuncId, FuncOrDataId, Module, ModuleDeclarations, ModuleReloc, ModuleRelocTarget};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

// ───────────────────── 常數池 ─────────────────────

/// 常數池的容量（項）。以 `alloc_zeroed` 配置，沒用到的頁面不佔實體記憶體。
const POOL_CAP: usize = 1 << 23;

#[derive(Clone, PartialEq, Eq, Hash)]
enum PoolEntry {
    /// 可寫的 8 位元組格（初值 0），以名稱識別（例如常數的取值函式）
    Cell(String),
    /// 永久保存的位元組（8 位元組對齊）；池中存放它們的位址
    Bytes(Vec<u8>),
}

#[derive(Default)]
struct PoolState {
    entries: Vec<PoolEntry>,
    index: HashMap<PoolEntry, u32>,
}

static POOL_STATE: Mutex<Option<PoolState>> = Mutex::new(None);

fn pool() -> &'static [AtomicU64] {
    static POOL: OnceLock<&'static [AtomicU64]> = OnceLock::new();
    POOL.get_or_init(|| unsafe {
        let layout = std::alloc::Layout::array::<AtomicU64>(POOL_CAP).expect("常數池");
        let p = std::alloc::alloc_zeroed(layout) as *mut AtomicU64;
        assert!(!p.is_null(), "無法配置常數池");
        std::slice::from_raw_parts(p, POOL_CAP)
    })
}

/// 常數池的起點（資料符號 `rt:pool`）。
pub fn pool_base() -> *const u8 {
    pool().as_ptr() as *const u8
}

fn pool_add(st: &mut PoolState, e: PoolEntry) -> u32 {
    if let Some(&i) = st.index.get(&e) {
        return i;
    }
    let i = st.entries.len() as u32;
    assert!((i as usize) < POOL_CAP, "常數池已滿");
    if let PoolEntry::Bytes(b) = &e {
        let words: Box<[u64]> = vec![0u64; b.len().div_ceil(8).max(1)].into_boxed_slice();
        let p = Box::leak(words).as_mut_ptr() as *mut u8;
        unsafe { std::ptr::copy_nonoverlapping(b.as_ptr(), p, b.len()) };
        pool()[i as usize].store(p as u64, Ordering::Release);
    }
    st.entries.push(e.clone());
    st.index.insert(e, i);
    i
}

/// 把位元組放進常數池（相同內容共用一項），回傳索引；池中該項存放位元組的位址。
pub fn intern_bytes(b: &[u8]) -> u32 {
    let mut g = POOL_STATE.lock().unwrap();
    pool_add(g.get_or_insert_with(Default::default), PoolEntry::Bytes(b.to_vec()))
}

/// 具名的可寫格（同名共用），回傳索引；程式碼直接使用該項的位址。
pub fn named_cell(name: &str) -> u32 {
    let mut g = POOL_STATE.lock().unwrap();
    pool_add(g.get_or_insert_with(Default::default), PoolEntry::Cell(name.to_string()))
}

fn pool_is_empty() -> bool {
    POOL_STATE.lock().unwrap().as_ref().is_none_or(|s| s.entries.is_empty())
}

// ───────────────────── 快取的內容 ─────────────────────

/// 一個函式的機器碼（`define_function_bytes` 的參數）。
pub type Code = (FuncId, u64, Vec<u8>, Vec<ModuleReloc>);

/// 重定位的目標：名稱表的索引；`LIBCALL` 位元表示 Cranelift 的 libcall（名稱是它的字串形式）。
const LIBCALL: u32 = 1 << 31;

#[derive(Clone, PartialEq, Debug)]
struct StoredReloc {
    offset: u32,
    kind: u8,
    target: u32,
    addend: i64,
}

#[derive(Clone, PartialEq, Debug)]
struct Stored {
    align: u64,
    bytes: Vec<u8>,
    relocs: Vec<StoredReloc>,
}

/// 序列化用的重定位種類（`Reloc` 沒有 `FromStr`）。
const RELOCS: &[Reloc] = &[
    Reloc::Abs4,
    Reloc::Abs8,
    Reloc::X86PCRel4,
    Reloc::X86CallPCRel4,
    Reloc::X86CallPLTRel4,
    Reloc::X86GOTPCRel4,
    Reloc::Arm64Call,
    Reloc::Aarch64AdrGotPage21,
    Reloc::Aarch64Ld64GotLo12Nc,
    Reloc::Aarch64AdrPrelPgHi21,
    Reloc::Aarch64AddAbsLo12Nc,
];

/// 名稱表（函式與資料符號的連結名稱、libcall 名稱）：快取中的名稱都以索引表示。
#[derive(Default)]
struct Names {
    list: Vec<String>,
    index: HashMap<String, u32>,
}

impl Names {
    fn id(&mut self, n: &str) -> u32 {
        if let Some(&i) = self.index.get(n) {
            return i;
        }
        let i = self.list.len() as u32;
        self.list.push(n.to_string());
        self.index.insert(n.to_string(), i);
        i
    }
}

fn to_stored(names: &mut Names, decls: &ModuleDeclarations, code: &Code) -> Option<(u32, Stored)> {
    let (id, align, bytes, relocs) = code;
    let name = names.id(decls.get_function_decl(*id).name.as_deref()?);
    let mut rs = Vec::with_capacity(relocs.len());
    for r in relocs {
        let kind = RELOCS.iter().position(|k| *k == r.kind)? as u8;
        let target = match &r.name {
            ModuleRelocTarget::User { namespace: 0, index } => {
                names.id(decls.get_function_decl(FuncId::from_u32(*index)).name.as_deref()?)
            }
            ModuleRelocTarget::User { namespace: 1, index } => {
                names.id(decls.get_data_decl(cranelift_module::DataId::from_u32(*index)).name.as_deref()?)
            }
            ModuleRelocTarget::LibCall(l) => names.id(&l.to_string()) | LIBCALL,
            _ => return None,
        };
        rs.push(StoredReloc { offset: r.offset, kind, target, addend: r.addend });
    }
    Some((name, Stored { align: *align, bytes: bytes.clone(), relocs: rs }))
}

// ───────────────────── 檔案格式 ─────────────────────

const MAGIC: &[u8; 8] = b"RUOLCC02";

struct W(Vec<u8>);
impl W {
    fn u8(&mut self, v: u8) {
        self.0.push(v);
    }
    fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn u64(&mut self, v: u64) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn bytes(&mut self, b: &[u8]) {
        self.u32(b.len() as u32);
        self.0.extend_from_slice(b);
    }
}

struct R<'a>(&'a [u8]);
impl R<'_> {
    fn take(&mut self, n: usize) -> Option<&[u8]> {
        if self.0.len() < n {
            return None;
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Some(a)
    }
    fn u8(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }
    fn u32(&mut self) -> Option<u32> {
        self.take(4).map(|b| u32::from_le_bytes(b.try_into().unwrap()))
    }
    fn u64(&mut self) -> Option<u64> {
        self.take(8).map(|b| u64::from_le_bytes(b.try_into().unwrap()))
    }
    fn bytes(&mut self) -> Option<Vec<u8>> {
        let n = self.u32()? as usize;
        self.take(n).map(|b| b.to_vec())
    }
    fn string(&mut self) -> Option<String> {
        String::from_utf8(self.bytes()?).ok()
    }
}

fn encode(lazy_jobs: u64, names: &Names, pool: &[PoolEntry], funcs: &HashMap<u32, Stored>) -> Vec<u8> {
    let mut w = W(MAGIC.to_vec());
    w.u64(lazy_jobs);
    w.u32(names.list.len() as u32);
    for n in &names.list {
        w.bytes(n.as_bytes());
    }
    w.u32(pool.len() as u32);
    for e in pool {
        match e {
            PoolEntry::Cell(n) => {
                w.u8(0);
                w.bytes(n.as_bytes());
            }
            PoolEntry::Bytes(b) => {
                w.u8(1);
                w.bytes(b);
            }
        }
    }
    let mut ks: Vec<&u32> = funcs.keys().collect();
    ks.sort();
    w.u32(ks.len() as u32);
    for k in ks {
        let s = &funcs[k];
        w.u32(*k);
        w.u64(s.align);
        w.bytes(&s.bytes);
        w.u32(s.relocs.len() as u32);
        for r in &s.relocs {
            w.u32(r.offset);
            w.u8(r.kind);
            w.u32(r.target);
            w.u64(r.addend as u64);
        }
    }
    w.0
}

struct File {
    lazy_jobs: u64,
    names: Names,
    pool: Vec<PoolEntry>,
    funcs: HashMap<u32, Stored>,
}

fn decode(data: &[u8]) -> Option<File> {
    let mut r = R(data);
    if r.take(8)? != MAGIC {
        return None;
    }
    let lazy_jobs = r.u64()?;
    let mut names = Names::default();
    for _ in 0..r.u32()? {
        let n = r.string()?;
        names.id(&n);
    }
    let n = r.u32()? as usize;
    let mut pool = Vec::with_capacity(n);
    for _ in 0..n {
        pool.push(match r.u8()? {
            0 => PoolEntry::Cell(r.string()?),
            1 => PoolEntry::Bytes(r.bytes()?),
            _ => return None,
        });
    }
    let n = r.u32()? as usize;
    let mut funcs = HashMap::with_capacity(n);
    for _ in 0..n {
        let name = r.u32()?;
        let align = r.u64()?;
        let bytes = r.bytes()?;
        let k = r.u32()? as usize;
        let mut relocs = Vec::with_capacity(k);
        for _ in 0..k {
            let offset = r.u32()?;
            let kind = r.u8()?;
            RELOCS.get(kind as usize)?;
            let target = r.u32()?;
            names.list.get((target & !LIBCALL) as usize)?;
            relocs.push(StoredReloc { offset, kind, target, addend: r.u64()? as i64 });
        }
        funcs.insert(name, Stored { align, bytes, relocs });
    }
    Some(File { lazy_jobs, names, pool, funcs })
}

// ───────────────────── 一次執行的快取狀態 ─────────────────────

struct State {
    path: PathBuf,
    verify: bool,
    lazy_jobs: u64,
    names: Names,
    /// 從檔案載入的（用到的也留著，寫回時一起寫）
    loaded: HashMap<u32, Stored>,
    /// 名稱索引 → 這個模組中的重定位目標（載入時解析一次）
    targets: Vec<Option<ModuleRelocTarget>>,
    /// 這次新編譯的
    fresh: HashMap<u32, Stored>,
    hits: usize,
    same: usize,
    differ: Vec<String>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

/// 快取的目錄；`None` 表示關閉。
fn cache_dir() -> Option<PathBuf> {
    match std::env::var("RUOLEAN_CODE_CACHE").ok()?.as_str() {
        "" | "0" => None,
        "1" => {
            let base = std::env::var_os("XDG_CACHE_HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".cache"));
            Some(base.join("ruolean/code"))
        }
        d => Some(PathBuf::from(d)),
    }
}

/// 檔案的身分（路徑、大小、修改時間）加入雜湊。
pub fn hash_file(h: &mut impl std::hash::Hasher, p: &std::path::Path) {
    use std::hash::Hash;
    p.hash(h);
    if let Ok(m) = std::fs::metadata(p) {
        m.len().hash(h);
        if let Ok(t) = m.modified() {
            t.hash(h);
        }
    }
}

fn resolve(module: &JITModule, names: &Names) -> Vec<Option<ModuleRelocTarget>> {
    names
        .list
        .iter()
        .map(|n| match module.get_name(n) {
            Some(FuncOrDataId::Func(f)) => Some(ModuleRelocTarget::user(0, f.as_u32())),
            Some(FuncOrDataId::Data(d)) => Some(ModuleRelocTarget::user(1, d.as_u32())),
            None => n.parse().ok().map(ModuleRelocTarget::LibCall),
        })
        .collect()
}

/// 開始一次編譯（函式都已宣告）：載入快取檔（若有）並放回常數池。`key` 已含程式與設定。
/// 常數池已有內容（同一行程中之前的編譯）時不使用快取。
pub fn begin(module: &JITModule, key: u64, lazy_jobs: usize) {
    let Some(dir) = cache_dir() else { return };
    if !pool_is_empty() {
        return;
    }
    let mut h = std::collections::hash_map::DefaultHasher::new();
    use std::hash::{Hash, Hasher};
    key.hash(&mut h);
    if let Ok(exe) = std::env::current_exe() {
        hash_file(&mut h, &exe);
    }
    env!("CARGO_PKG_VERSION").hash(&mut h);
    let path = dir.join(format!("{:016x}.bin", h.finish()));
    let verify = std::env::var("RUOLEAN_CODE_CACHE_VERIFY").as_deref() == Ok("1");
    let t = std::time::Instant::now();
    let file = std::fs::File::open(&path)
        .ok()
        .and_then(|mut fh| {
            let mut v = Vec::new();
            fh.read_to_end(&mut v).ok()?;
            decode(&v)
        })
        .filter(|f| f.lazy_jobs == lazy_jobs as u64);
    let (names, loaded) = match file {
        Some(f) => {
            let mut g = POOL_STATE.lock().unwrap();
            let st = g.get_or_insert_with(Default::default);
            for e in f.pool {
                pool_add(st, e);
            }
            (f.names, f.funcs)
        }
        None => Default::default(),
    };
    let targets = resolve(module, &names);
    if std::env::var_os("RUOLEAN_TIMING").is_some() {
        eprintln!("[codecache] {}：{} 個函式，讀取 {:?}", path.display(), loaded.len(), t.elapsed());
    }
    *STATE.lock().unwrap() = Some(State {
        path,
        verify,
        lazy_jobs: lazy_jobs as u64,
        names,
        loaded,
        targets,
        fresh: HashMap::new(),
        hits: 0,
        same: 0,
        differ: Vec::new(),
    });
}

/// 快取中有 `id` 時直接把機器碼放進模組，回傳 true（驗證模式不使用快取）。
pub fn define_cached(module: &mut JITModule, id: FuncId) -> Result<bool, String> {
    let mut g = STATE.lock().unwrap();
    let Some(st) = g.as_mut() else { return Ok(false) };
    if st.verify {
        return Ok(false);
    }
    let Some(name) = module.declarations().get_function_decl(id).name.as_deref() else { return Ok(false) };
    let Some(&k) = st.names.index.get(name) else { return Ok(false) };
    let Some(s) = st.loaded.get(&k) else { return Ok(false) };
    let mut relocs = Vec::with_capacity(s.relocs.len());
    for r in &s.relocs {
        let Some(Some(t)) = st.targets.get((r.target & !LIBCALL) as usize) else { return Ok(false) };
        relocs.push(ModuleReloc { offset: r.offset, kind: RELOCS[r.kind as usize], name: t.clone(), addend: r.addend });
    }
    module.define_function_bytes(id, s.align, &s.bytes, &relocs).map_err(|e| format!("{}: {e:?}", st.names.list[k as usize]))?;
    st.hits += 1;
    Ok(true)
}

/// 記錄新編譯的機器碼（驗證模式下與快取比較）。
pub fn record(decls: &ModuleDeclarations, codes: &[Code]) {
    let mut g = STATE.lock().unwrap();
    let Some(st) = g.as_mut() else { return };
    for c in codes {
        let Some((name, s)) = to_stored(&mut st.names, decls, c) else { continue };
        if st.verify {
            if let Some(old) = st.loaded.get(&name) {
                if *old == s {
                    st.same += 1;
                } else {
                    st.differ.push(st.names.list[name as usize].clone());
                }
            }
        }
        st.fresh.insert(name, s);
    }
}

/// 寫回快取檔（有新編譯的函式時）；驗證模式回報比較結果。回傳（從快取載入、新編譯）的函式數。
pub fn finish() -> Option<(usize, usize)> {
    let mut g = STATE.lock().unwrap();
    let st = g.as_mut()?;
    if st.verify {
        eprintln!("[codecache] 驗證：{} 個與快取相同，{} 個不同", st.same, st.differ.len());
        st.differ.sort();
        for n in st.differ.iter().take(20) {
            eprintln!("[codecache]   不同：{n}");
        }
        return Some((0, st.fresh.len()));
    }
    let r = (st.hits, st.fresh.len());
    if st.fresh.is_empty() {
        return Some(r);
    }
    let mut funcs = std::mem::take(&mut st.loaded);
    funcs.extend(st.fresh.drain());
    let pool = POOL_STATE.lock().unwrap().as_ref().map(|p| p.entries.clone()).unwrap_or_default();
    let data = encode(st.lazy_jobs, &st.names, &pool, &funcs);
    let write = || -> std::io::Result<()> {
        std::fs::create_dir_all(st.path.parent().expect("快取目錄"))?;
        let tmp = st.path.with_extension(format!("tmp{}", std::process::id()));
        std::fs::File::create(&tmp)?.write_all(&data)?;
        std::fs::rename(&tmp, &st.path)
    };
    if let Err(e) = write() {
        eprintln!("[codecache] 無法寫入 {}: {e}", st.path.display());
    } else if std::env::var_os("RUOLEAN_TIMING").is_some() {
        eprintln!("[codecache] 寫入 {}（{} 位元組）", st.path.display(), data.len());
    }
    Some(r)
}

/// 驗證模式下與快取不同的函式（測試用）。
pub fn differences() -> Vec<String> {
    STATE.lock().unwrap().as_ref().map(|s| s.differ.clone()).unwrap_or_default()
}
