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
//! `ruolean lean` 與 `ruolean exe`（v1.39）預設開啟，`ruolean run` 預設關閉。`RUOLEAN_CODE_CACHE_VERIFY=1`：不使用快取，
//! 重新編譯並與快取逐位元組比較（找出仍內嵌行程位址的程式碼）。

use cranelift_codegen::binemit::Reloc;
use cranelift_jit::JITModule;
use cranelift_module::{FuncId, FuncOrDataId, Module, ModuleDeclarations, ModuleReloc, ModuleRelocTarget};
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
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

// v1.46 的格式：檔頭是整個程式的 fingerprint 與惰性編譯位址槽的順序（每槽一個連結名稱，空字串是空槽），
// 每個函式另存一個 tag（它所在模組的 trace 加上整個程式的共同設定）。程式改了以後，tag 沒變的函式照樣沿用。
const MAGIC: &[u8; 8] = b"RUOLCC04";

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

/// 每個函式獨立壓縮（各自一個 zstd frame，可隨機解壓）。
fn compress(bytes: &[u8]) -> Option<Vec<u8>> {
    zstd::bulk::compress(bytes, 3).ok().filter(|c| c.len() < bytes.len())
}

struct R<'a> {
    d: &'a [u8],
    pos: usize,
}
impl<'a> R<'a> {
    fn new(d: &'a [u8]) -> Self {
        R { d, pos: 0 }
    }
    fn pos(&self) -> usize {
        self.pos
    }
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        if self.d.len() - self.pos < n {
            return None;
        }
        let s = &self.d[self.pos..self.pos + n];
        self.pos += n;
        Some(s)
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

/// 寫出快取檔：檔頭、名稱表、常數池先組好（不大），各函式的項目直接串流寫入（v1.33，
/// 原本整個檔案約 160 MB 先在記憶體裡組好，正好在行程記憶體最高的時候）。
fn encode(out: &mut impl Write, prog_fp: u64, slots: &[String], names: &Names, pool: &[PoolEntry], funcs: &HashMap<u32, (u64, &[u8])>) -> std::io::Result<u64> {
    let mut w = W(MAGIC.to_vec());
    w.u64(prog_fp);
    w.u32(slots.len() as u32);
    for n in slots {
        w.bytes(n.as_bytes());
    }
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
    out.write_all(&w.0)?;
    let mut total = w.0.len() as u64;
    for k in ks {
        let (tag, e) = funcs[k];
        out.write_all(&k.to_le_bytes())?;
        out.write_all(&tag.to_le_bytes())?;
        out.write_all(e)?;
        total += 12 + e.len() as u64;
    }
    Ok(total)
}

/// 一個函式在檔案中的內容（名稱索引之後：對齊、壓縮後的機器碼、重定位）。
/// v1.33 起新編譯的函式在記錄時就編碼並壓縮，不把未壓縮的機器碼留到行程結束。
fn encode_entry(s: &Stored) -> Vec<u8> {
    let mut w = W(Vec::new());
    w.u64(s.align);
    match compress(&s.bytes) {
        Some(c) => {
            w.u8(1);
            w.u32(s.bytes.len() as u32);
            w.bytes(&c);
        }
        None => {
            w.u8(0);
            w.u32(s.bytes.len() as u32);
            w.bytes(&s.bytes);
        }
    }
    w.u32(s.relocs.len() as u32);
    for r in &s.relocs {
        w.u32(r.offset);
        w.u8(r.kind);
        w.u32(r.target);
        w.u64(r.addend as u64);
    }
    w.0
}

/// 一個函式在檔案中的位置（延遲解碼：用到時才從 mmap 取位元組、解析重定位）。
struct EntryInfo {
    align: u64,
    orig_len: u32,
    compressed: bool,
    bytes: std::ops::Range<usize>,
    relocs: std::ops::Range<usize>,
    nrelocs: u32,
    /// 整個項目（名稱索引與 tag 之後）在檔案中的範圍：寫回時原樣複製
    whole: std::ops::Range<usize>,
    /// 產生時的 tag（見 [`begin`]）
    tag: u64,
}

struct File {
    prog_fp: u64,
    slots: Vec<String>,
    names: Names,
    pool: Vec<PoolEntry>,
    funcs: HashMap<u32, EntryInfo>,
}

fn decode(data: &[u8]) -> Option<File> {
    let mut r = R::new(data);
    if r.take(8)? != MAGIC {
        return None;
    }
    let prog_fp = r.u64()?;
    let mut slots = Vec::new();
    for _ in 0..r.u32()? {
        slots.push(r.string()?);
    }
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
        let tag = r.u64()?;
        let wstart = r.pos();
        let align = r.u64()?;
        let compressed = r.u8()? != 0;
        let orig_len = r.u32()?;
        let clen = r.u32()? as usize;
        let bstart = r.pos();
        r.take(clen)?;
        let b = r.pos();
        let k = r.u32()? as usize;
        let rstart = r.pos();
        for _ in 0..k {
            let _offset = r.u32()?;
            let kind = r.u8()?;
            RELOCS.get(kind as usize)?;
            let target = r.u32()?;
            names.list.get((target & !LIBCALL) as usize)?;
            let _addend = r.u64()?;
        }
        funcs.insert(name, EntryInfo { align, orig_len, compressed, bytes: bstart..b, relocs: rstart..r.pos(), nrelocs: k as u32, whole: wstart..r.pos(), tag });
    }
    Some(File { prog_fp, slots, names, pool, funcs })
}

/// 從 mmap 的一塊位元組解析重定位（`define_cached` 用）。
fn parse_relocs(data: &[u8], info: &EntryInfo, names: &Names) -> Option<Vec<StoredReloc>> {
    let mut r = R::new(&data[info.relocs.clone()]);
    let mut relocs = Vec::with_capacity(info.nrelocs as usize);
    for _ in 0..info.nrelocs {
        let offset = r.u32()?;
        let kind = r.u8()?;
        RELOCS.get(kind as usize)?;
        let target = r.u32()?;
        names.list.get((target & !LIBCALL) as usize)?;
        let addend = r.u64()? as i64;
        relocs.push(StoredReloc { offset, kind, target, addend });
    }
    Some(relocs)
}

/// 把一個快取項目還原成完整的 `Stored`（寫回或驗證比對用）。
fn entry_stored(data: &[u8], info: &EntryInfo, names: &Names) -> Option<Stored> {
    let raw = &data[info.bytes.clone()];
    let bytes = if info.compressed {
        zstd::bulk::decompress(raw, info.orig_len as usize).ok()?
    } else {
        raw.to_vec()
    };
    let relocs = parse_relocs(data, info, names)?;
    Some(Stored { align: info.align, bytes, relocs })
}


// ───────────────────── 一次執行的快取狀態 ─────────────────────

/// 函式的連結名稱 → 這次執行的 tag（見 [`begin`]）。
pub type Tagger = Box<dyn Fn(&str) -> Option<u64> + Send>;

struct State {
    path: PathBuf,
    verify: bool,
    prog_fp: u64,
    slots: Vec<String>,
    tagger: Tagger,
    /// 載入時檔案中的函式數（寫回時判斷另一個行程是否已寫入）
    orig_count: usize,
    names: Names,
    /// 快取檔（mmap）：函式的位元組直接從這裡切片，不另外配置。
    data: Option<memmap2::Mmap>,
    /// 從檔案載入的（用到的也留著，寫回時一起寫）
    loaded: HashMap<u32, EntryInfo>,
    /// 名稱索引 → 這個模組中的重定位目標（載入時解析一次）
    targets: Vec<Option<ModuleRelocTarget>>,
    /// 這次新編譯的（已編碼、壓縮，見 `encode_entry`）：在 `spill` 中的位置、長度與 tag
    fresh: HashMap<u32, (u64, u32, u64)>,
    /// 新編譯的函式寫到暫存檔，不留在記憶體到行程結束（v1.43：冷啟動的前端約 160 MB）
    spill: Spill,
    /// 解壓縮用的常駐解壓器與緩衝（避免每個函式配置）
    decompressor: zstd::bulk::Decompressor<'static>,
    scratch: Vec<u8>,
    hits: usize,
    same: usize,
    differ: Vec<String>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

/// 快取的目錄；`None` 表示關閉。
pub(crate) fn cache_dir() -> Option<PathBuf> {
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
    names.list.iter().map(|n| resolve_one(module, n)).collect()
}

fn resolve_one(module: &JITModule, n: &str) -> Option<ModuleRelocTarget> {
    match module.get_name(n) {
        Some(FuncOrDataId::Func(f)) => Some(ModuleRelocTarget::user(0, f.as_u32())),
        Some(FuncOrDataId::Data(d)) => Some(ModuleRelocTarget::user(1, d.as_u32())),
        None => n.parse().ok().map(ModuleRelocTarget::LibCall),
    }
}

/// 開始一次編譯（函式都已宣告）：載入快取檔（若有）並放回常數池。`key` 已含程式與設定。
/// 常數池已有內容（同一行程中之前的編譯）時不使用快取。
/// 清掉超過 `RUOLEAN_CODE_CACHE_DAYS`（預設 7）天沒用的快取檔與殘留的暫存檔。
fn clean_stale(dir: &Path) {
    let days: u64 = std::env::var("RUOLEAN_CODE_CACHE_DAYS").ok().and_then(|s| s.parse().ok()).unwrap_or(7);
    if days == 0 {
        return;
    }
    let max = std::time::Duration::from_secs(days.saturating_mul(86400));
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if !(name.ends_with(".bin") || name.contains(".tmp")) {
            continue;
        }
        let stale = e.metadata().ok().and_then(|m| m.modified().ok()).and_then(|t| t.elapsed().ok()).map(|d| d > max).unwrap_or(false);
        if stale {
            let _ = std::fs::remove_file(&p);
        }
    }
}

/// `open` 讀好、`begin` 才使用的快取檔。
struct Opened {
    path: PathBuf,
    file: Option<(memmap2::Mmap, File)>,
}

static OPENED: Mutex<Option<Opened>> = Mutex::new(None);

/// 打開這個程式（`key`：入口與影響降階的設定，不含模組內容）的快取檔，回傳上次的惰性編譯位址槽順序
///（呼叫端讓同名的函式用同一個槽，沿用的機器碼裡的槽號才對得上）。常數池已有內容時不使用快取。
pub fn open(key: u64) -> Vec<String> {
    *OPENED.lock().unwrap() = None;
    let Some(dir) = cache_dir() else { return Vec::new() };
    if !pool_is_empty() {
        return Vec::new();
    }
    let mut h = std::collections::hash_map::DefaultHasher::new();
    use std::hash::{Hash, Hasher};
    key.hash(&mut h);
    if let Ok(exe) = std::env::current_exe() {
        hash_file(&mut h, &exe);
    }
    env!("CARGO_PKG_VERSION").hash(&mut h);
    // 產生機器碼的設定不同，快取也要分開
    crate::lower::opt_level().hash(&mut h);
    crate::lower::regalloc_algorithm().hash(&mut h);
    crate::lower::codegen_switches().hash(&mut h);
    let path = dir.join(format!("{:016x}.bin", h.finish()));
    clean_stale(&dir);
    let mapped = std::fs::File::open(&path).ok().and_then(|fh| unsafe { memmap2::Mmap::map(&fh) }.ok());
    let mut file = mapped.and_then(|m| decode(&m).map(|f| (m, f)));
    let slots = file.as_mut().map(|(_, f)| std::mem::take(&mut f.slots)).unwrap_or_default();
    *OPENED.lock().unwrap() = Some(Opened { path, file });
    slots
}

/// 開始一次編譯（函式都已宣告）：使用 `open` 讀到的快取檔並放回常數池。
/// `prog_fp` 與檔案中的相同（程式沒改）時全部沿用；不同時只沿用 tag 與 `tagger` 算出的相同的函式。
/// `slots` 是這次的位址槽順序（寫回用）；`reset` 表示槽號與上次對不上，全部重新編譯。
pub fn begin(module: &JITModule, slots: Vec<String>, reset: bool, prog_fp: u64, tagger: Tagger) {
    let Some(Opened { path, file }) = OPENED.lock().unwrap().take() else { return };
    let verify = std::env::var("RUOLEAN_CODE_CACHE_VERIFY").as_deref() == Ok("1");
    let t = std::time::Instant::now();
    let orig_count = file.as_ref().map_or(0, |(_, f)| f.funcs.len());
    let file = file.map(|(m, mut f)| {
        if reset {
            f.funcs.clear();
        } else if f.prog_fp != prog_fp {
            let names = &f.names;
            f.funcs.retain(|k, info| tagger(&names.list[*k as usize]) == Some(info.tag));
        }
        (m, f)
    });
    let (data, names, loaded) = match file {
        Some((m, f)) if !f.funcs.is_empty() => {
            let mut g = POOL_STATE.lock().unwrap();
            let st = g.get_or_insert_with(Default::default);
            for e in f.pool {
                pool_add(st, e);
            }
            (Some(m), f.names, f.funcs)
        }
        _ => (None, Names::default(), HashMap::new()),
    };
    let targets = resolve(module, &names);
    if std::env::var_os("RUOLEAN_TIMING").is_some() {
        eprintln!("[codecache] {}：沿用 {} 個函式（檔案中 {} 個），讀取 {:?}", path.display(), loaded.len(), orig_count, t.elapsed());
    }
    *STATE.lock().unwrap() = Some(State {
        path,
        verify,
        prog_fp,
        slots,
        tagger,
        orig_count,
        names,
        data,
        loaded,
        targets,
        fresh: HashMap::new(),
        spill: Spill::default(),
        decompressor: zstd::bulk::Decompressor::new().expect("zstd 解壓器"),
        scratch: Vec::new(),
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
    // 分開借用各欄位，才能一邊讀 mmap、一邊更新 hits
    let State { data, names, loaded, targets, hits, decompressor, scratch, .. } = st;
    let Some(info) = loaded.get(&k) else { return Ok(false) };
    let Some(data) = data.as_ref() else { return Ok(false) };
    let raw = &data[info.bytes.clone()];
    let bytes: &[u8] = if info.compressed {
        scratch.clear();
        scratch.reserve(info.orig_len as usize);
        let n = decompressor.decompress_to_buffer(raw, &mut *scratch).map_err(|e| format!("{}: 解壓失敗：{e}", names.list[k as usize]))?;
        &scratch[..n]
    } else {
        raw
    };
    let Some(stored) = parse_relocs(data, info, names) else { return Ok(false) };
    let mut relocs = Vec::with_capacity(stored.len());
    for r in &stored {
        let i = (r.target & !LIBCALL) as usize;
        // `begin` 之後才宣告的符號（例如原生常數的資料符號 `lnat:…`）在這時才解析（v1.24）
        if let Some(slot @ None) = targets.get_mut(i) {
            *slot = resolve_one(module, &names.list[i]);
        }
        let Some(Some(t)) = targets.get(i) else { return Ok(false) };
        relocs.push(ModuleReloc { offset: r.offset, kind: RELOCS[r.kind as usize], name: t.clone(), addend: r.addend });
    }
    module.define_function_bytes(id, info.align, bytes, &relocs).map_err(|e| format!("{}: {e:?}", names.list[k as usize]))?;
    *hits += 1;
    Ok(true)
}

/// 記錄新編譯的機器碼（驗證模式下與快取比較）。
pub fn record(decls: &ModuleDeclarations, codes: &[Code]) {
    let mut g = STATE.lock().unwrap();
    let Some(st) = g.as_mut() else { return };
    for c in codes {
        let Some((name, s)) = to_stored(&mut st.names, decls, c) else { continue };
        if st.verify {
            let old = st.loaded.get(&name).and_then(|info| entry_stored(st.data.as_ref()?, info, &st.names));
            if let Some(old) = old {
                if old == s {
                    st.same += 1;
                } else {
                    st.differ.push(st.names.list[name as usize].clone());
                }
            }
        }
        let e = encode_entry(&s);
        let at = st.spill.push(&st.path, &e);
        let tag = (st.tagger)(&st.names.list[name as usize]).unwrap_or(0);
        st.fresh.insert(name, (at, e.len() as u32, tag));
    }
}

/// 新編譯函式的暫存檔（開啟後立即刪除檔名，行程結束時系統回收）。開不了檔時退回記憶體。
#[derive(Default)]
struct Spill {
    file: Option<std::io::BufWriter<std::fs::File>>,
    mem: Vec<u8>,
    len: u64,
    tried: bool,
}

impl Spill {
    /// 附加一筆，回傳它的位置。
    fn push(&mut self, cache: &std::path::Path, e: &[u8]) -> u64 {
        if !self.tried {
            self.tried = true;
            self.file = Self::open(cache).map(|f| std::io::BufWriter::with_capacity(1 << 20, f));
        }
        let at = self.len;
        self.len += e.len() as u64;
        if let Some(f) = self.file.as_mut() {
            if f.write_all(e).is_ok() {
                return at;
            }
            // 寫入失敗（例如磁碟滿）：之後的都放記憶體；已寫的位置不再可靠，整個放棄
            self.file = None;
            self.len = u64::MAX;
        }
        if self.len != u64::MAX {
            self.mem.extend_from_slice(e);
        }
        at
    }

    fn open(cache: &std::path::Path) -> Option<std::fs::File> {
        std::fs::create_dir_all(cache.parent()?).ok()?;
        let p = cache.with_extension(format!("spill{}", std::process::id()));
        let f = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(true).open(&p).ok()?;
        let _ = std::fs::remove_file(&p);
        Some(f)
    }

    /// 寫完的內容（mmap 暫存檔，或記憶體中的位元組）；寫入失敗過時回傳 `None`。
    fn finish(&mut self) -> Option<SpillData<'_>> {
        if self.len == u64::MAX {
            return None;
        }
        match self.file.take() {
            Some(w) => {
                let f = w.into_inner().ok()?;
                if self.len == 0 {
                    return Some(SpillData::Mem(&self.mem));
                }
                let m = unsafe { memmap2::Mmap::map(&f) }.ok()?;
                Some(SpillData::Map(m))
            }
            None => Some(SpillData::Mem(&self.mem)),
        }
    }
}

enum SpillData<'a> {
    Map(memmap2::Mmap),
    Mem(&'a [u8]),
}

impl SpillData<'_> {
    fn bytes(&self) -> &[u8] {
        match self {
            SpillData::Map(m) => m,
            SpillData::Mem(b) => b,
        }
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
    let timing = std::env::var_os("RUOLEAN_TIMING").is_some();
    if timing {
        eprintln!("[codecache] 寫回之前{}", crate::lower::footprint_note());

    }
    // 載入的項目原樣複製檔案中的位元組（不解壓縮再壓縮），新編譯的覆蓋同名的
    let mut funcs: HashMap<u32, (u64, &[u8])> = HashMap::with_capacity(st.loaded.len() + st.fresh.len());
    if let Some(data) = st.data.as_ref() {
        for (&k, info) in &st.loaded {
            funcs.insert(k, (info.tag, &data[info.whole.clone()]));
        }
    }
    let Some(spilled) = st.spill.finish() else {
        eprintln!("[codecache] 新編譯的函式暫存失敗，不寫回 {}", st.path.display());
        st.fresh = HashMap::new();
        st.spill = Spill::default();
        return Some(r);
    };
    let sb = spilled.bytes();
    for (k, &(at, n, tag)) in &st.fresh {
        funcs.insert(*k, (tag, &sb[at as usize..at as usize + n as usize]));
    }
    let pool_g = POOL_STATE.lock().unwrap();
    let pool: &[PoolEntry] = pool_g.as_ref().map(|p| &p.entries[..]).unwrap_or_default();
    let write = || -> std::io::Result<Option<u64>> {
        std::fs::create_dir_all(st.path.parent().expect("快取目錄"))?;
        // 多個行程同時執行同一個程式（v1.39）：寫入時持有鎖；另一個行程在我們載入之後已寫入
        // 至少一樣多的函式時保留它的（各自的常數池編號不同，不能逐項合併）
        let _lock = crate::ffi::lock_file(&st.path.with_extension("lock")).map_err(std::io::Error::other)?;
        if let Some(n) = on_disk_count(&st.path) {
            if n >= funcs.len() && n != st.orig_count {
                return Ok(None);
            }
        }
        let tmp = st.path.with_extension(format!("tmp{}", std::process::id()));
        let mut f = std::io::BufWriter::new(std::fs::File::create(&tmp)?);
        let n = encode(&mut f, st.prog_fp, &st.slots, &st.names, pool, &funcs)?;
        f.flush()?;
        drop(f);
        std::fs::rename(&tmp, &st.path)?;
        Ok(Some(n))
    };
    match write() {
        Err(e) => eprintln!("[codecache] 無法寫入 {}: {e}", st.path.display()),
        Ok(n) => {
            if timing {
                match n {
                    Some(n) => eprintln!("[codecache] 寫入 {}（{n} 位元組）{}", st.path.display(), crate::lower::footprint_note()),
                    None => eprintln!("[codecache] 保留另一個行程寫入的 {}（函式不比這次少）", st.path.display()),
                }
            }
        }
    }
    drop(funcs);
    drop(pool_g);
    drop(spilled);
    // 已寫出：清掉，同一個行程再呼叫一次（例如 atexit）時不重寫；之後再新編譯的從新的暫存檔開始
    st.fresh = HashMap::new();
    st.spill = Spill::default();
    Some(r)
}

/// 快取檔中的函式數（讀檔頭之後的函式表；檔案不存在或格式不對回傳 None）。
fn on_disk_count(path: &std::path::Path) -> Option<usize> {
    let fh = std::fs::File::open(path).ok()?;
    let m = unsafe { memmap2::Mmap::map(&fh) }.ok()?;
    decode(&m).map(|f| f.funcs.len())
}

/// 行程以 `exit` 結束（例如 Lean 的 `IO.Process.exit`）時也寫回快取：登記一個 `atexit` 處理函式。
/// 取不到鎖（另一個執行緒正在編譯）時放棄這次寫回，不會卡住結束。
pub fn finish_at_exit() {
    extern "C" fn hook() {
        if STATE.try_lock().is_ok() {
            let _ = finish();
        }
    }
    extern "C" {
        fn atexit(f: extern "C" fn()) -> i32;
    }
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| unsafe {
        atexit(hook);
    });
}

/// 驗證模式下與快取不同的函式（測試用）。
pub fn differences() -> Vec<String> {
    STATE.lock().unwrap().as_ref().map(|s| s.differ.clone()).unwrap_or_default()
}
