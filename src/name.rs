//! Lean 的 `Name` 解碼。
//!
//! `Name` 的表示：
//! - `Name.anonymous` 是 `box(0)`（裝箱純量 0）。
//! - `Name.str p s` 是 tag 1 的建構子：欄位 (p, s)，尾端有 8 位元組的雜湊。
//! - `Name.num p n` 是 tag 2 的建構子：欄位 (p, n)，尾端有 8 位元組的雜湊。

use crate::olean::{Obj, Olean, OleanError, Result};
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Component {
    /// 字串片段，經 [`intern`] 全域共用（v1.32）：工具鏈有 41 萬個名稱，`Lean`、`Elab`、`Meta` 這類片段
    /// 原本每次出現都是一個獨立的 `String`
    Str(std::sync::Arc<str>),
    Num(u64),
}

impl Component {
    /// 字串片段（經 [`intern`]）。
    pub fn str(s: &str) -> Component {
        Component::Str(intern(s))
    }
}

const INTERN_SHARDS: usize = 64;
type InternShard = std::sync::Mutex<std::collections::HashSet<std::sync::Arc<str>>>;
static INTERN: std::sync::OnceLock<Vec<InternShard>> = std::sync::OnceLock::new();

/// 全域共用的字串：同樣內容只存一份，行程結束前不釋放。分成多個分片以免平行解碼時搶同一把鎖。
pub fn intern(s: &str) -> std::sync::Arc<str> {
    let shards = INTERN.get_or_init(|| (0..INTERN_SHARDS).map(|_| Default::default()).collect());
    // 分片只需要穩定（同一個字串落在同一個分片）：FNV-1a
    let mut f: u64 = 0xcbf29ce484222325;
    for b in s.bytes() {
        f = (f ^ b as u64).wrapping_mul(0x100000001b3);
    }
    let mut set = shards[(f as usize) % INTERN_SHARDS].lock().unwrap();
    if let Some(a) = set.get(s) {
        return a.clone();
    }
    let a: std::sync::Arc<str> = std::sync::Arc::from(s);
    set.insert(a.clone());
    a
}

/// 名稱的各個片段（由根到葉）。空陣列代表 `Name.anonymous`。
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct Name(pub Vec<Component>);

impl Name {
    pub fn anonymous() -> Name {
        Name(Vec::new())
    }

    pub fn is_anonymous(&self) -> bool {
        self.0.is_empty()
    }
}

impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0.is_empty() {
            return write!(f, "[anonymous]");
        }
        for (i, c) in self.0.iter().enumerate() {
            if i > 0 {
                write!(f, ".")?;
            }
            match c {
                Component::Str(s) => write!(f, "{s}")?,
                Component::Num(n) => write!(f, "{n}")?,
            }
        }
        Ok(())
    }
}

/// 從位址解碼 `Name`。
pub fn read_name(olean: &Olean, addr: u64) -> Result<Name> {
    let mut comps = Vec::new();
    let mut cur = addr;
    loop {
        match olean.obj(cur)? {
            Obj::Scalar(0) => break,
            Obj::Scalar(v) => {
                return Err(OleanError::Malformed(format!("Name 中出現非零純量 {v}")))
            }
            Obj::Ctor { tag: 1, fields, .. } => {
                let s = olean.string(fields[1])?.to_string();
                comps.push(Component::Str(intern(&s)));
                cur = fields[0];
            }
            Obj::Ctor { tag: 2, fields, .. } => {
                let n = match olean.obj(fields[1])? {
                    Obj::Scalar(n) => n,
                    _ => {
                        return Err(OleanError::Malformed(
                            "數字片段超出裝箱範圍（大數尚不支援）".into(),
                        ))
                    }
                };
                comps.push(Component::Num(n));
                cur = fields[0];
            }
            other => {
                return Err(OleanError::Malformed(format!(
                    "無法辨識的 Name 物件（位址 0x{cur:x}）: {}",
                    describe_obj(&other)
                )))
            }
        }
    }
    comps.reverse();
    Ok(Name(comps))
}

/// 把點分隔的字串解析成 `Name`（純數字的片段視為數字片段）。
pub fn parse_name(s: &str) -> Name {
    if s.is_empty() {
        return Name::anonymous();
    }
    Name(
        s.split('.')
            .map(|part| match part.parse::<u64>() {
                Ok(n) if !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()) => Component::Num(n),
                _ => Component::str(part),
            })
            .collect(),
    )
}

/// 除錯用：描述一個物件的種類（標籤與欄位數）。
pub fn describe_obj(o: &Obj<'_>) -> String {
    match o {
        Obj::Scalar(n) => format!("純量 {n}"),
        Obj::Ctor { tag, fields, scalars } => format!("建構子 tag={tag}, 欄位 {}, 純量區 {} 位元組", fields.len(), scalars.len()),
        Obj::Str(s) => format!("字串 {s:?}"),
        Obj::Array(a) => format!("陣列 {} 個元素", a.len()),
        Obj::Mpz { limbs } => format!("大數 {} 個 limb", limbs.len()),
        Obj::Other { tag } => format!("其他物件 tag={tag}"),
    }
}

/// 讀取 olean 中 `Name` 物件已存的雜湊（純量區的前 8 位元組）。
pub fn stored_hash(olean: &Olean, addr: u64) -> Option<u64> {
    match olean.obj(addr).ok()? {
        Obj::Scalar(0) => Some(crate::hash::ANONYMOUS_HASH),
        Obj::Ctor { scalars, .. } if scalars.len() >= 8 => {
            Some(u64::from_le_bytes(scalars[0..8].try_into().ok()?))
        }
        _ => None,
    }
}

/// 依 Lean 的定義計算 `Name` 的雜湊（從根到葉）。
pub fn computed_hash(n: &Name) -> u64 {
    let mut h = crate::hash::ANONYMOUS_HASH;
    for c in &n.0 {
        h = match c {
            Component::Str(s) => crate::hash::mix_hash(h, crate::hash::string_hash(s)),
            // Hashable Nat：UInt64.ofNat n
            Component::Num(k) => crate::hash::mix_hash(h, *k),
        };
    }
    h
}

// ───────────── 名稱編碼（Lean 4.36 的 `Name.mangle`，Lean/Compiler/NameMangling.lean） ─────────────

fn mangle_str(s: &str) -> String {
    let mut r = String::new();
    for c in s.chars() {
        if c.is_ascii_alphanumeric() {
            r.push(c);
        } else if c == '_' {
            r.push_str("__");
        } else if (c as u32) < 0x100 {
            r.push_str(&format!("_x{:02x}", c as u32));
        } else if (c as u32) < 0x10000 {
            r.push_str(&format!("_u{:04x}", c as u32));
        } else {
            r.push_str(&format!("_U{:08x}", c as u32));
        }
    }
    r
}

fn check_lower_hex(k: usize, s: &[u8]) -> bool {
    s.len() >= k && s[..k].iter().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(b))
}

/// 編碼後的字串開頭是否可能與其他段混淆（需要加 "00"）。
fn check_disambiguation(m: &str) -> bool {
    let b = m.as_bytes();
    let mut i = 0;
    while i < b.len() && b[i] == b'_' {
        i += 1;
    }
    if i == b.len() {
        return true;
    }
    match b[i] {
        b'x' => check_lower_hex(2, &b[i + 1..]),
        b'u' => check_lower_hex(4, &b[i + 1..]),
        b'U' => check_lower_hex(8, &b[i + 1..]),
        c => c.is_ascii_digit(),
    }
}

fn mangle_aux(c: &[Component]) -> String {
    let Some((last, prefix)) = c.split_last() else { return String::new() };
    match last {
        Component::Str(s) => {
            let m = mangle_str(s);
            if prefix.is_empty() {
                if check_disambiguation(&m) {
                    format!("00{m}")
                } else {
                    m
                }
            } else {
                let prev_ends_us = matches!(prefix.last(), Some(Component::Str(p)) if p.ends_with('_'));
                let sep = if prev_ends_us || check_disambiguation(&m) { "_00" } else { "_" };
                format!("{}{sep}{m}", mangle_aux(prefix))
            }
        }
        Component::Num(n) => {
            if prefix.is_empty() {
                format!("{n}_")
            } else {
                format!("{}_{n}_", mangle_aux(prefix))
            }
        }
    }
}

/// Lean 編譯成 C 時的符號名（`Name.mangle n pre`）。
pub fn mangle(n: &Name, pre: &str) -> String {
    format!("{pre}{}", mangle_aux(&n.0))
}
