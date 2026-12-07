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
    Str(String),
    Num(u64),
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
                comps.push(Component::Str(s));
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
                _ => Component::Str(part.to_string()),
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
