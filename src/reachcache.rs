//! v1.20：可達性與宣告結果的快取。
//!
//! 暖啟動時最花時間的是兩趟可達性走訪（`unimplemented_externs` 與 `compile_with` 的第一階段）：
//! 每一趟都要解碼每個可達函式的 IR 才能取得 callees，加上 31 萬次 `declare_function`。
//! 這裡把走訪的結果（可達順序、函式角色、參數簽名、extern 對應、初始化對應）以模組檔案的
//! fingerprint 為鍵存到磁碟，暖啟動直接重放，不必解碼任何 IR 本體。
//!
//! 檔案與 `codecache` 放在同一個目錄（`RUOLEAN_CODE_CACHE`），
//! 但鍵與格式獨立；`RUOLEAN_CODE_CACHE=0` 時也一併停用。

use crate::ir::{IrType, Param};
use crate::name::{Component, Name};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::PathBuf;

/// 一個宣告的降階所需資訊（不含本體）。
#[derive(Clone, Debug)]
pub struct Meta {
    pub params: Vec<Param>,
    pub result: IrType,
    pub is_extern: bool,
}

/// 一次走訪的結果。
#[derive(Default)]
pub struct Plan {
    /// `unimplemented_externs` 的結果（runtime 尚未啟用時計算）。
    pub missing: Vec<String>,
    /// 可達宣告（BFS 順序）。
    pub order: Vec<Name>,
    /// extern → 帶 `@[export]` 目標。
    pub aliases: Vec<(Name, Name)>,
    /// Lean 執行期模式下連到 libleanshared 的宣告 → 符號名。
    pub lean_natives: Vec<(Name, String)>,
    /// `initialize` 常數 → 初始化函式。
    pub init_decls: Vec<(Name, Name)>,
    /// order 中每個名稱的降階資訊。
    pub meta: Vec<(Name, Meta)>,
}

// ───────────────────── 序列化 ─────────────────────

const MAGIC: &[u8; 8] = b"RUOLRP01";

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
    fn str(&mut self, s: &str) {
        self.u32(s.len() as u32);
        self.0.extend_from_slice(s.as_bytes());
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
    fn ty(&mut self, t: &IrType) {
        match t {
            IrType::Float => self.u8(0),
            IrType::UInt8 => self.u8(1),
            IrType::UInt16 => self.u8(2),
            IrType::UInt32 => self.u8(3),
            IrType::UInt64 => self.u8(4),
            IrType::USize => self.u8(5),
            IrType::Irrelevant => self.u8(6),
            IrType::Object => self.u8(7),
            IrType::TObject => self.u8(8),
            IrType::Float32 => self.u8(9),
            IrType::Struct { name, types } => {
                self.u8(10);
                match name {
                    Some(n) => {
                        self.u8(1);
                        self.name(n);
                    }
                    None => self.u8(0),
                }
                self.u32(types.len() as u32);
                for x in types {
                    self.ty(x);
                }
            }
            IrType::Union { name, types } => {
                self.u8(11);
                self.name(name);
                self.u32(types.len() as u32);
                for x in types {
                    self.ty(x);
                }
            }
            IrType::Tagged => self.u8(12),
            IrType::Void => self.u8(13),
        }
    }
    fn param(&mut self, p: &Param) {
        self.u64(p.x);
        self.u8(p.borrow as u8);
        self.ty(&p.ty);
    }
    fn meta(&mut self, m: &Meta) {
        self.u32(m.params.len() as u32);
        for p in &m.params {
            self.param(p);
        }
        self.ty(&m.result);
        self.u8(m.is_extern as u8);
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
    fn string(&mut self) -> Option<String> {
        let n = self.u32()? as usize;
        String::from_utf8(self.take(n)?.to_vec()).ok()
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
    fn ty(&mut self) -> Option<IrType> {
        Some(match self.u8()? {
            0 => IrType::Float,
            1 => IrType::UInt8,
            2 => IrType::UInt16,
            3 => IrType::UInt32,
            4 => IrType::UInt64,
            5 => IrType::USize,
            6 => IrType::Irrelevant,
            7 => IrType::Object,
            8 => IrType::TObject,
            9 => IrType::Float32,
            10 => {
                let name = match self.u8()? {
                    0 => None,
                    1 => Some(self.name()?),
                    _ => return None,
                };
                let k = self.u32()? as usize;
                let mut types = Vec::with_capacity(k);
                for _ in 0..k {
                    types.push(self.ty()?);
                }
                IrType::Struct { name, types }
            }
            11 => {
                let name = self.name()?;
                let k = self.u32()? as usize;
                let mut types = Vec::with_capacity(k);
                for _ in 0..k {
                    types.push(self.ty()?);
                }
                IrType::Union { name, types }
            }
            12 => IrType::Tagged,
            13 => IrType::Void,
            _ => return None,
        })
    }
    fn param(&mut self) -> Option<Param> {
        Some(Param { x: self.u64()?, borrow: self.u8()? != 0, ty: self.ty()? })
    }
    fn meta(&mut self) -> Option<Meta> {
        let k = self.u32()? as usize;
        let mut params = Vec::with_capacity(k);
        for _ in 0..k {
            params.push(self.param()?);
        }
        Some(Meta { params, result: self.ty()?, is_extern: self.u8()? != 0 })
    }
}

fn encode(p: &Plan) -> Vec<u8> {
    let mut w = W(MAGIC.to_vec());
    w.u32(p.missing.len() as u32);
    for s in &p.missing {
        w.str(s);
    }
    w.u32(p.order.len() as u32);
    for n in &p.order {
        w.name(n);
    }
    w.u32(p.aliases.len() as u32);
    for (a, b) in &p.aliases {
        w.name(a);
        w.name(b);
    }
    w.u32(p.lean_natives.len() as u32);
    for (a, b) in &p.lean_natives {
        w.name(a);
        w.str(b);
    }
    w.u32(p.init_decls.len() as u32);
    for (a, b) in &p.init_decls {
        w.name(a);
        w.name(b);
    }
    w.u32(p.meta.len() as u32);
    for (n, m) in &p.meta {
        w.name(n);
        w.meta(m);
    }
    w.0
}

fn decode(data: &[u8]) -> Option<Plan> {
    let mut r = R(data);
    if r.take(8)? != MAGIC {
        return None;
    }
    let mut p = Plan::default();
    for _ in 0..r.u32()? {
        p.missing.push(r.string()?);
    }
    for _ in 0..r.u32()? {
        p.order.push(r.name()?);
    }
    for _ in 0..r.u32()? {
        p.aliases.push((r.name()?, r.name()?));
    }
    for _ in 0..r.u32()? {
        p.lean_natives.push((r.name()?, r.string()?));
    }
    for _ in 0..r.u32()? {
        p.init_decls.push((r.name()?, r.name()?));
    }
    for _ in 0..r.u32()? {
        p.meta.push((r.name()?, r.meta()?));
    }
    Some(p)
}

// ───────────────────── 檔案 ─────────────────────

fn path(key: u64, tag: &str) -> Option<PathBuf> {
    let dir = crate::codecache::cache_dir()?;
    Some(dir.join(format!("{tag}-{key:016x}.bin")))
}

/// 檔案的身分（ruolean 執行檔與版本）加入鍵，避免跨版本誤用。
fn keyed(key: u64) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    key.hash(&mut h);
    if let Ok(exe) = std::env::current_exe() {
        crate::codecache::hash_file(&mut h, &exe);
    }
    env!("CARGO_PKG_VERSION").hash(&mut h);
    h.finish()
}

pub fn load(key: u64) -> Option<Plan> {
    let path = path(keyed(key), "reach")?;
    let mut v = Vec::new();
    std::fs::File::open(&path).ok()?.read_to_end(&mut v).ok()?;
    let p = decode(&v)?;
    if std::env::var_os("RUOLEAN_TIMING").is_some() {
        eprintln!(
            "[reachcache] {}：{} 條可達、{} 個函式資訊，讀取完成",
            path.display(),
            p.order.len(),
            p.meta.len()
        );
    }
    Some(p)
}

pub fn store(key: u64, p: &Plan) {
    let Some(path) = path(keyed(key), "reach") else { return };
    let Ok(_) = std::fs::create_dir_all(path.parent().expect("快取目錄")) else { return };
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    if std::fs::File::create(&tmp).and_then(|mut f| f.write_all(&encode(p))).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
    if std::env::var_os("RUOLEAN_TIMING").is_some() {
        eprintln!("[reachcache] 寫入 {}", path.display());
    }
}

// ───────────────────── 兩趟小快取 ─────────────────────

/// `unimplemented_externs` 的結果（`runtime` 尚未啟用時計算）。
pub fn load_missing(key: u64) -> Option<Vec<String>> {
    let path = path(keyed(key), "miss")?;
    let mut v = Vec::new();
    std::fs::File::open(&path).ok()?.read_to_end(&mut v).ok()?;
    let mut r = R(&v);
    if r.take(8)? != MAGIC {
        return None;
    }
    let mut out = Vec::new();
    for _ in 0..r.u32()? {
        out.push(r.string()?);
    }
    if std::env::var_os("RUOLEAN_TIMING").is_some() {
        eprintln!("[reachcache] 讀取缺少的 extern（{} 個）", out.len());
    }
    Some(out)
}

pub fn store_missing(key: u64, missing: &[String]) {
    let Some(path) = path(keyed(key), "miss") else { return };
    let Ok(_) = std::fs::create_dir_all(path.parent().expect("快取目錄")) else { return };
    let mut w = W(MAGIC.to_vec());
    w.u32(missing.len() as u32);
    for s in missing {
        w.str(s);
    }
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    if std::fs::File::create(&tmp).and_then(|mut f| f.write_all(&w.0)).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
}

/// 供 `compile_with` 使用的雜湊鍵（程式檔案、root、模式與環境設定）。
pub fn plan_key(
    prog: &crate::lower::Program,
    roots: &[Name],
    lenient: bool,
    lazy: bool,
    native: &HashMap<String, usize>,
) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    prog.fingerprint(&mut h);
    roots.hash(&mut h);
    (lenient, lazy, crate::leanmode::enabled(), crate::leanmode::jit_toolchain()).hash(&mut h);
    for v in ["RUOLEAN_EXT_FIRST", "RUOLEAN_LEAN_RUNTIME"] {
        std::env::var(v).ok().hash(&mut h);
    }
    let mut nk: Vec<&String> = native.keys().collect();
    nk.sort();
    nk.hash(&mut h);
    h.finish()
}

/// `unimplemented_externs` 的鍵（runtime 尚未啟用；不需要 lazy/lenient）。
pub fn missing_key(prog: &crate::lower::Program, roots: &[Name]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    h.write_u8(0x6d);
    prog.fingerprint(&mut h);
    roots.hash(&mut h);
    crate::leanmode::jit_toolchain().hash(&mut h);
    for v in ["RUOLEAN_EXT_FIRST", "RUOLEAN_LEAN_RUNTIME"] {
        std::env::var(v).ok().hash(&mut h);
    }
    h.finish()
}
