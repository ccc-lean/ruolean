//! v1.21：模組索引的快取。
//!
//! 暖啟動時「開啟模組與 import」「索引宣告」仍要讀取並解析約 5,000 個模組檔，才能知道
//! 每個宣告的（檔案、位址、是否原生）與初始化項目。這些結果只依賴模組檔案內容，
//! 這裡以檔案清單與 fingerprint（大小、修改時間）為鍵存到磁碟；暖啟動只核對 fingerprint，
//! 不開啟任何檔案（本體與 extern 屬性在真正需要時才惰性讀取）。
//!
//! 與 `codecache`、`reachcache` 放在同一目錄（`RUOLEAN_CODE_CACHE`）；`RUOLEAN_CODE_CACHE=0` 時停用。

use crate::name::{Component, Name};
use std::io::Write;
use std::path::{Path, PathBuf};

const MAGIC: &[u8; 8] = b"RUOLPG05";

/// 一個模組檔案的掃描結果（`scan_module` 的輸出加上檔案身分）。
pub struct FileScan {
    pub path: PathBuf,
    pub src: PathBuf,
    pub lean_version: String,
    /// 這個檔案是否有 IR 宣告條目（沒有時只記錄路徑，不建立檔案槽）
    pub has_ir: bool,
    /// (名稱、物件位址、是否改用原生實作、是否為 extern、`@[extern]` 的符號名)
    pub decls: Vec<(Name, u64, bool, bool, Option<String>)>,
    pub inits: Vec<(Name, Name)>,
    pub exports: Vec<(Name, String)>,
    /// 需要核對的檔案（路徑、大小、mtime 奈秒）
    pub fingerprints: Vec<(PathBuf, u64, u128)>,
}

fn fingerprint(p: &Path) -> Option<(u64, u128)> {
    let m = std::fs::metadata(p).ok()?;
    let t = m.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_nanos();
    Some((m.len(), t))
}

/// 建立一個 `FileScan` 的 fingerprint（模組檔與實際開啟的 IR 檔）。
pub fn make_fingerprints(path: &Path, src: &Path) -> Vec<(PathBuf, u64, u128)> {
    let mut v = Vec::new();
    for p in [path, src] {
        if v.iter().any(|(q, _, _): &(PathBuf, u64, u128)| q == p) {
            continue;
        }
        if let Some((size, mtime)) = fingerprint(p) {
            v.push((p.to_path_buf(), size, mtime));
        }
    }
    v
}


// ───────────────────── 序列化 ─────────────────────
//
// v1.25 的格式（mmap）：先是每個模組的「表頭」（路徑、版本、fingerprint、初始化項目、宣告數、
// 本體的位置），暖啟動只解碼表頭；宣告與 export 放在後面的「本體」區，查詢時直接在 mmap 上
// 比對編碼後的名稱位元組，建立索引時才平行解碼。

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
    fn u128(&mut self, v: u128) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn str(&mut self, s: &str) {
        self.u32(s.len() as u32);
        self.0.extend_from_slice(s.as_bytes());
    }
    fn path(&mut self, p: &Path) {
        self.str(&p.to_string_lossy());
    }
    fn name(&mut self, n: &Name) {
        self.u32(n.0.len() as u32);
        for c in &n.0 {
            match c {
                Component::Str(s) => {
                    self.u8(0);
                    self.str(s);
                }
                Component::Num(k) => {
                    self.u8(1);
                    self.u64(*k);
                }
            }
        }
    }
}

/// 名稱編碼的雜湊（FNV-1a；寫進檔案，所以不用會隨 Rust 版本改變的 `DefaultHasher`）。
fn fnv(b: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &x in b {
        h ^= x as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// 名稱的編碼（查詢時與本體中的位元組直接比對）。
fn name_bytes(n: &Name) -> Vec<u8> {
    let mut w = W(Vec::new());
    w.name(n);
    w.0
}

struct R<'a> {
    d: &'a [u8],
    pos: usize,
}
impl<'a> R<'a> {
    fn new(d: &'a [u8]) -> Self {
        R { d, pos: 0 }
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
    fn u128(&mut self) -> Option<u128> {
        self.take(16).map(|b| u128::from_le_bytes(b.try_into().unwrap()))
    }
    fn string(&mut self) -> Option<String> {
        let n = self.u32()? as usize;
        String::from_utf8(self.take(n)?.to_vec()).ok()
    }
    fn path(&mut self) -> Option<PathBuf> {
        Some(PathBuf::from(self.string()?))
    }
    fn name(&mut self) -> Option<Name> {
        let n = self.u32()? as usize;
        let mut c = Vec::with_capacity(n);
        for _ in 0..n {
            c.push(match self.u8()? {
                0 => Component::str(&self.string()?),
                1 => Component::Num(self.u64()?),
                _ => return None,
            });
        }
        Some(Name(c))
    }
}

/// 一個模組的本體：宣告（名稱以長度前綴，查詢時可以整段比對）與 export。
fn encode_body(w: &mut W, f: &FileScan, file: u32, table: &mut Vec<(u64, u32, u32)>) {
    let start = w.0.len();
    w.u32(f.decls.len() as u32);
    for (name, addr, native, is_extern, ext) in &f.decls {
        let nb = name_bytes(name);
        if f.has_ir {
            table.push((fnv(&nb), file, (w.0.len() - start) as u32));
        }
        w.u32(nb.len() as u32);
        w.0.extend_from_slice(&nb);
        w.u64(*addr);
        w.u8(*native as u8);
        w.u8(*is_extern as u8);
        match ext {
            Some(s) => {
                w.u8(1);
                w.str(s);
            }
            None => w.u8(0),
        }
    }
    w.u32(f.exports.len() as u32);
    for (a, s) in &f.exports {
        w.name(a);
        w.str(s);
    }
}

fn encode(files: &[FileScan]) -> Vec<u8> {
    let mut bodies = W(Vec::new());
    let mut ranges = Vec::with_capacity(files.len());
    // 雜湊表：(名稱雜湊, 模組, 宣告記錄在本體中的位移)，依雜湊排序（查詢時二分搜尋）
    let mut table = Vec::new();
    for (i, f) in files.iter().enumerate() {
        let start = bodies.0.len();
        encode_body(&mut bodies, f, i as u32, &mut table);
        ranges.push((start as u64, (bodies.0.len() - start) as u64));
    }
    table.sort_unstable();
    let mut w = W(MAGIC.to_vec());
    w.u32(files.len() as u32);
    for (f, (off, len)) in files.iter().zip(&ranges) {
        w.path(&f.path);
        w.path(&f.src);
        w.str(&f.lean_version);
        w.u8(f.has_ir as u8);
        w.u32(f.fingerprints.len() as u32);
        for (p, size, mtime) in &f.fingerprints {
            w.path(p);
            w.u64(*size);
            w.u128(*mtime);
        }
        w.u32(f.inits.len() as u32);
        for (a, b) in &f.inits {
            w.name(a);
            w.name(b);
        }
        w.u32(f.decls.len() as u32);
        w.u64(*off);
        w.u64(*len);
    }
    // 本體區的起點（相對於檔案開頭），之後是雜湊表
    let base = w.0.len() as u64 + 24;
    w.u64(base + bodies.0.len() as u64);
    w.u64(table.len() as u64);
    w.u64(base);
    w.0.extend_from_slice(&bodies.0);
    for (h, file, off) in table {
        w.u64(h);
        w.u32(file);
        w.u32(off);
    }
    w.0
}

/// 一個模組在快取中的表頭（暖啟動只解碼這部分）。
pub struct Head {
    pub path: PathBuf,
    pub src: PathBuf,
    pub lean_version: String,
    pub has_ir: bool,
    pub inits: Vec<(Name, Name)>,
    fingerprints: Vec<(PathBuf, u64, u128)>,
    ndecls: usize,
    /// 本體在檔案中的位置
    body: std::ops::Range<usize>,
}

/// 快取中一個宣告的資訊：(IR 檔, 位址, 改用原生實作, extern, `@[extern]` 符號)。
pub type Hit = (PathBuf, u64, bool, bool, Option<String>);

/// mmap 的模組清單快取：表頭已解碼，本體留在映射中。
pub struct Mapped {
    map: memmap2::Mmap,
    pub heads: Vec<Head>,
    /// 雜湊表在檔案中的位置（每項 16 位元組）
    table: std::ops::Range<usize>,
}

const TABLE_ENTRY: usize = 16;

fn decode_heads(data: &[u8]) -> Option<(Vec<Head>, std::ops::Range<usize>)> {
    let mut r = R::new(data);
    if r.take(8)? != MAGIC {
        return None;
    }
    let nfiles = r.u32()? as usize;
    let mut heads = Vec::with_capacity(nfiles);
    let mut ranges = Vec::with_capacity(nfiles);
    for _ in 0..nfiles {
        let path = r.path()?;
        let src = r.path()?;
        let lean_version = r.string()?;
        let has_ir = r.u8()? != 0;
        let mut fingerprints = Vec::new();
        for _ in 0..r.u32()? {
            fingerprints.push((r.path()?, r.u64()?, r.u128()?));
        }
        let mut inits = Vec::new();
        for _ in 0..r.u32()? {
            inits.push((r.name()?, r.name()?));
        }
        let ndecls = r.u32()? as usize;
        ranges.push((r.u64()? as usize, r.u64()? as usize));
        heads.push(Head { path, src, lean_version, has_ir, inits, fingerprints, ndecls, body: 0..0 });
    }
    let table_base = r.u64()? as usize;
    let table_len = (r.u64()? as usize).checked_mul(TABLE_ENTRY)?;
    let table = table_base..table_base.checked_add(table_len)?;
    if table.end > data.len() {
        return None;
    }
    let base = r.u64()? as usize;
    for (h, (off, len)) in heads.iter_mut().zip(ranges) {
        let start = base.checked_add(off)?;
        let end = start.checked_add(len)?;
        if end > data.len() {
            return None;
        }
        h.body = start..end;
    }
    Some((heads, table))
}

/// 解碼一個模組的本體：(宣告, export)。
#[allow(clippy::type_complexity)]
fn decode_body(data: &[u8]) -> Option<(Vec<(Name, u64, bool, bool, Option<String>)>, Vec<(Name, String)>)> {
    let mut r = R::new(data);
    let n = r.u32()? as usize;
    let mut decls = Vec::with_capacity(n);
    for _ in 0..n {
        let len = r.u32()? as usize;
        let name = R::new(r.take(len)?).name()?;
        let addr = r.u64()?;
        let native = r.u8()? != 0;
        let is_extern = r.u8()? != 0;
        let ext = match r.u8()? {
            0 => None,
            1 => Some(r.string()?),
            _ => return None,
        };
        decls.push((name, addr, native, is_extern, ext));
    }
    let mut exports = Vec::new();
    for _ in 0..r.u32()? {
        exports.push((r.name()?, r.string()?));
    }
    Some((decls, exports))
}

impl Mapped {
    /// 所有模組的宣告數（重複定義的名稱會多算）。
    pub fn decl_count(&self) -> usize {
        self.heads.iter().filter(|h| h.has_ir).map(|h| h.ndecls).sum()
    }

    /// 找宣告（後面的模組覆蓋前面的，與索引的插入順序相同）：在雜湊表二分搜尋，
    /// 再於映射上比對名稱的編碼，不解碼其他宣告。
    pub fn find(&self, n: &Name) -> Option<Hit> {
        let target = name_bytes(n);
        let h = fnv(&target);
        let table = &self.map[self.table.clone()];
        let entry = |i: usize| {
            let e = &table[i * TABLE_ENTRY..(i + 1) * TABLE_ENTRY];
            let hash = u64::from_le_bytes(e[..8].try_into().unwrap());
            let file = u32::from_le_bytes(e[8..12].try_into().unwrap()) as usize;
            let off = u32::from_le_bytes(e[12..16].try_into().unwrap()) as usize;
            (hash, file, off)
        };
        let count = table.len() / TABLE_ENTRY;
        // 第一個雜湊 ≥ h 的位置
        let (mut lo, mut hi) = (0, count);
        while lo < hi {
            let mid = (lo + hi) / 2;
            if entry(mid).0 < h {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        // 同一個雜湊可能有多項（同名的重複定義或碰撞）：與索引的插入順序相同，取最後插入的
        //（模組索引最大、同一模組中位移最大）
        let mut best: Option<(usize, usize)> = None;
        let mut i = lo;
        while i < count {
            let (hash, file, off) = entry(i);
            if hash != h {
                break;
            }
            i += 1;
            let head = self.heads.get(file)?;
            let body = self.map.get(head.body.clone())?;
            let mut r = R { d: body, pos: off };
            let len = r.u32()? as usize;
            if r.take(len)? != target.as_slice() {
                continue;
            }
            if best.is_none_or(|b| (file, off) > b) {
                best = Some((file, off));
            }
        }
        let (file, off) = best?;
        let head = &self.heads[file];
        let mut r = R { d: &self.map[head.body.clone()], pos: off };
        let len = r.u32()? as usize;
        r.take(len)?;
        let addr = r.u64()?;
        let native = r.u8()? != 0;
        let is_extern = r.u8()? != 0;
        let sym = match r.u8()? {
            0 => None,
            _ => Some(r.string()?),
        };
        Some((head.src.clone(), addr, native, is_extern, sym))
    }

    /// 解碼全部本體（平行），得到完整的模組清單（建立宣告索引時用）。
    pub fn into_scans(self) -> Vec<FileScan> {
        let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).min(8);
        let next = std::sync::atomic::AtomicUsize::new(0);
        let map = &self.map;
        let heads = &self.heads;
        let mut bodies: Vec<_> = std::thread::scope(|sc| {
            let hs: Vec<_> = (0..threads)
                .map(|_| {
                    let next = &next;
                    sc.spawn(move || {
                        let mut out = Vec::new();
                        loop {
                            let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            let Some(h) = heads.get(i) else { break };
                            out.push((i, decode_body(&map[h.body.clone()]).unwrap_or_default()));
                        }
                        out
                    })
                })
                .collect();
            hs.into_iter().flat_map(|h| h.join().expect("解碼執行緒")).collect()
        });
        bodies.sort_unstable_by_key(|(i, _)| *i);
        self.heads
            .into_iter()
            .zip(bodies)
            .map(|(h, (_, (decls, exports)))| FileScan {
                path: h.path,
                src: h.src,
                lean_version: h.lean_version,
                has_ir: h.has_ir,
                decls,
                inits: h.inits,
                exports,
                fingerprints: h.fingerprints,
            })
            .collect()
    }
}

// ───────────────────── 檔案存取 ─────────────────────

/// 以入口檔案與搜尋路徑建立快取鍵（另含執行檔與版本，由 `codecache` 的目錄區隔）。
pub fn key(root: &Path, search: &[PathBuf], tag: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    root.canonicalize().unwrap_or_else(|_| root.to_path_buf()).hash(&mut h);
    search.hash(&mut h);
    tag.hash(&mut h);
    env!("CARGO_PKG_VERSION").hash(&mut h);
    h.finish()
}

fn path(key: u64) -> Option<PathBuf> {
    Some(crate::codecache::cache_dir()?.join(format!("prog-{key:016x}.bin")))
}

/// 載入快取（mmap，只解碼表頭並核對 fingerprint）。
pub fn load(key: u64) -> Option<Mapped> {
    let path = path(key)?;
    let fh = std::fs::File::open(&path).ok()?;
    let map = unsafe { memmap2::Mmap::map(&fh) }.ok()?;
    let (heads, table) = decode_heads(&map)?;
    for h in &heads {
        for (p, size, mtime) in &h.fingerprints {
            match fingerprint(p) {
                Some((s, t)) if s == *size && t == *mtime => {}
                _ => return None,
            }
        }
    }
    if std::env::var_os("RUOLEAN_TIMING").is_some() {
        eprintln!("[progcache] {}：{} 個模組，讀取完成", path.display(), heads.len());
    }
    Some(Mapped { map, heads, table })
}

pub fn store(key: u64, files: &[FileScan]) {
    let Some(path) = path(key) else { return };
    let Ok(_) = std::fs::create_dir_all(path.parent().expect("快取目錄")) else { return };
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    if std::fs::File::create(&tmp).and_then(|mut f| f.write_all(&encode(files))).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
    if std::env::var_os("RUOLEAN_TIMING").is_some() {
        eprintln!("[progcache] 寫入 {}", path.display());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::name::parse_name;

    fn scan(src: &str, has_ir: bool, decls: &[(&str, u64, Option<&str>)]) -> FileScan {
        FileScan {
            path: PathBuf::from(format!("{src}.olean")),
            src: PathBuf::from(src),
            lean_version: "4.37.0".into(),
            has_ir,
            decls: decls.iter().map(|(n, a, s)| (parse_name(n), *a, false, s.is_some(), s.map(str::to_string))).collect(),
            inits: vec![(parse_name("x"), parse_name("x.init"))],
            exports: Vec::new(),
            fingerprints: Vec::new(),
        }
    }

    /// `find` 的結果要與宣告索引相同：後面的模組覆蓋前面的，同一模組中後面的覆蓋前面的；
    /// 沒有 IR 的模組不算。`into_scans` 解碼回原本的內容。
    #[test]
    fn mapped_find_matches_index_order() {
        let files = vec![
            scan("A", true, &[("f", 1, None), ("g", 2, Some("lean_g")), ("dup", 3, None), ("dup", 4, None)]),
            scan("B", true, &[("f", 10, None), ("h.1", 11, None)]),
            scan("C", false, &[("f", 20, None)]),
        ];
        let dir = std::env::temp_dir().join(format!("ruolean-progcache-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("t.bin");
        std::fs::write(&p, encode(&files)).unwrap();
        let map = unsafe { memmap2::Mmap::map(&std::fs::File::open(&p).unwrap()) }.unwrap();
        let (heads, table) = decode_heads(&map).unwrap();
        let m = Mapped { map, heads, table };
        assert_eq!(m.decl_count(), 6);
        let hit = |n: &str| m.find(&parse_name(n)).map(|h| (h.0.to_string_lossy().into_owned(), h.1, h.4));
        assert_eq!(hit("f"), Some(("B".into(), 10, None)));
        assert_eq!(hit("g"), Some(("A".into(), 2, Some("lean_g".into()))));
        assert_eq!(hit("dup"), Some(("A".into(), 4, None)));
        assert_eq!(hit("h.1"), Some(("B".into(), 11, None)));
        assert_eq!(hit("nope"), None);
        assert_eq!(m.heads[0].inits, files[0].inits);
        let back = m.into_scans();
        assert_eq!(back.len(), 3);
        assert_eq!(back[0].decls, files[0].decls);
        assert_eq!(back[1].decls, files[1].decls);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
