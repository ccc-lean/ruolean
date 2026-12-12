//! v1.21：模組索引的快取。
//!
//! 暖啟動時「開啟模組與 import」「索引宣告」仍要讀取並解析約 5,000 個模組檔，才能知道
//! 每個宣告的（檔案、位址、是否原生）與初始化項目。這些結果只依賴模組檔案內容，
//! 這裡以檔案清單與 fingerprint（大小、修改時間）為鍵存到磁碟；暖啟動只核對 fingerprint，
//! 不開啟任何檔案（本體與 extern 屬性在真正需要時才惰性讀取）。
//!
//! 與 `codecache`、`reachcache` 放在同一目錄（`RUOLEAN_CODE_CACHE`）；`RUOLEAN_CODE_CACHE=0` 時停用。

use crate::name::{Component, Name};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

const MAGIC: &[u8; 8] = b"RUOLPG02";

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

fn valid(files: &[FileScan]) -> bool {
    for f in files {
        for (p, size, mtime) in &f.fingerprints {
            match fingerprint(p) {
                Some((s, t)) if s == *size && t == *mtime => {}
                _ => return false,
            }
        }
    }
    true
}

// ───────────────────── 序列化 ─────────────────────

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
                0 => Component::Str(self.string()?),
                1 => Component::Num(self.u64()?),
                _ => return None,
            });
        }
        Some(Name(c))
    }
}

fn encode(files: &[FileScan]) -> Vec<u8> {
    let mut w = W(MAGIC.to_vec());
    w.u32(files.len() as u32);
    for f in files {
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
        w.u32(f.decls.len() as u32);
        for (name, addr, native, is_extern, ext) in &f.decls {
            w.name(name);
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
        w.u32(f.inits.len() as u32);
        for (a, b) in &f.inits {
            w.name(a);
            w.name(b);
        }
        w.u32(f.exports.len() as u32);
        for (a, s) in &f.exports {
            w.name(a);
            w.str(s);
        }
    }
    w.0
}

fn decode(data: &[u8]) -> Option<Vec<FileScan>> {
    let mut r = R::new(data);
    if r.take(8)? != MAGIC {
        return None;
    }
    let nfiles = r.u32()? as usize;
    let mut files = Vec::with_capacity(nfiles);
    for _ in 0..nfiles {
        let path = r.path()?;
        let src = r.path()?;
        let lean_version = r.string()?;
        let has_ir = r.u8()? != 0;
        let mut fingerprints = Vec::new();
        for _ in 0..r.u32()? {
            fingerprints.push((r.path()?, r.u64()?, r.u128()?));
        }
        let mut decls = Vec::new();
        for _ in 0..r.u32()? {
            let name = r.name()?;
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
        let mut inits = Vec::new();
        for _ in 0..r.u32()? {
            inits.push((r.name()?, r.name()?));
        }
        let mut exports = Vec::new();
        for _ in 0..r.u32()? {
            exports.push((r.name()?, r.string()?));
        }
        files.push(FileScan { path, src, lean_version, has_ir, decls, inits, exports, fingerprints });
    }
    Some(files)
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

pub fn load(key: u64) -> Option<Vec<FileScan>> {
    let path = path(key)?;
    let mut v = Vec::new();
    std::fs::File::open(&path).ok()?.read_to_end(&mut v).ok()?;
    let files = decode(&v)?;
    if !valid(&files) {
        return None;
    }
    if std::env::var_os("RUOLEAN_TIMING").is_some() {
        eprintln!("[progcache] {}：{} 個模組，讀取完成", path.display(), files.len());
    }
    Some(files)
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
