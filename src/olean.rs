//! `.olean` 的檔頭與物件圖的讀取。
//!
//! 檔案格式（Lean 4.22–4.36 為 header version 2；4.37 起為 version 4，見下方說明）：
//!
//! ```text
//! offset  size  內容
//! 0x00    5     魔術字串 "olean"
//! 0x05    1     格式版本（目前為 2）
//! 0x06    1     旗標
//! 0x07    33    Lean 版本字串（以 NUL 結尾，例如 "4.22.0"）
//! 0x28    40    Lean 原始碼的 git hash（十六進位文字）
//! 0x50    8     基底位址 base
//! 0x58    8     根物件的位址（絕對位址）
//! 0x60    ...   物件資料
//! ```
//!
//! Version 4（Lean 4.37）在 0x58 多了 8 位元組的「資料大小」（檔案長度 − 檔頭長度），
//! 根物件位址移到 0x60，物件資料從 0x68 開始。
//!
//! 檔案中的所有指標都是「絕對位址」，檔案偏移 = 位址 − base。
//! 物件的記憶體佈局與 `lean.h` 相同：8 位元組的標頭（rc:i32, cs_sz:u16, other:u8, tag:u8），
//! 之後是欄位。最低位為 1 的值是「裝箱的純量」（值 = 指標 >> 1）。

use std::fmt;
use std::path::Path;

/// 檔頭的最小長度（version 2）；第一個物件不會在這之前。
pub const HEADER_LEN: usize = 0x60;
const MAGIC: &[u8; 5] = b"olean";
/// 支援的檔頭版本：2（Lean ≤ 4.36）與 4（Lean 4.37）。
const SUPPORTED_VERSIONS: [u8; 2] = [2, 4];

/// lean.h 中的物件標籤。
pub const MAX_CTOR_TAG: u8 = 244;
pub const TAG_ARRAY: u8 = 246;
pub const TAG_STRING: u8 = 249;
pub const TAG_MPZ: u8 = 250;

#[derive(Debug)]
pub enum OleanError {
    Io(std::io::Error),
    BadMagic,
    UnsupportedVersion(u8),
    /// 位址不在檔案範圍內（檔案損壞，或基底位址不符）。
    OutOfRange { addr: u64 },
    /// 物件的標籤是目前還不支援的種類。
    UnsupportedObject { addr: u64, tag: u8 },
    /// 字串或名稱格式錯誤。
    Malformed(String),
}

impl fmt::Display for OleanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            OleanError::Io(e) => write!(f, "讀取檔案失敗: {e}"),
            OleanError::BadMagic => write!(f, "不是 .olean 檔案（魔術字串不符）"),
            OleanError::UnsupportedVersion(v) => write!(f, "不支援的 olean 格式版本 {v}"),
            OleanError::OutOfRange { addr } => write!(f, "位址 0x{addr:x} 超出檔案範圍"),
            OleanError::UnsupportedObject { addr, tag } => {
                write!(f, "位址 0x{addr:x} 的物件標籤 {tag} 尚不支援")
            }
            OleanError::Malformed(msg) => write!(f, "格式錯誤: {msg}"),
        }
    }
}

impl std::error::Error for OleanError {}

impl From<std::io::Error> for OleanError {
    fn from(e: std::io::Error) -> Self {
        OleanError::Io(e)
    }
}

pub type Result<T> = std::result::Result<T, OleanError>;

/// 檔頭資訊。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Header {
    pub version: u8,
    pub flags: u8,
    pub lean_version: String,
    pub githash: String,
    pub base: u64,
    pub root: u64,
}

/// 物件的檢視。欄位以位址（或裝箱純量）保存，需要時再用 [`Olean::obj`] 展開。
#[derive(Debug)]
pub enum Obj<'a> {
    /// 裝箱的純量（例如 `Name.anonymous` 是 `box(0)`）。
    Scalar(u64),
    /// 建構子物件：標籤、物件欄位的值、以及尾端的純量資料（例如 `Bool`、`UInt64`）。
    Ctor {
        tag: u8,
        fields: Vec<u64>,
        scalars: &'a [u8],
    },
    /// 字串（UTF-8）。
    Str(&'a str),
    /// 物件陣列。
    Array(Vec<u64>),
    /// 大整數（mpz）的 limb，小端序（每個 limb 是 64 位元）。
    Mpz { limbs: Vec<u64> },
    /// 其他種類（閉包、thunk 等），目前只記錄標籤。
    Other { tag: u8 },
}

/// 已讀入記憶體的 `.olean` 檔案。
/// 模組檔案的內容：記憶體中的位元組，或唯讀的記憶體映射（v1.31）。
/// 映射的頁面是檔案的乾淨頁面：不算進行程的記憶體用量，系統記憶體不足時可以直接丟掉再讀回。
/// 工具鏈的 2,485 個 `.ir` 檔約 437 MB，原本整個讀進記憶體。
pub enum Bytes {
    Owned(Vec<u8>),
    Mapped(memmap2::Mmap),
}

impl std::ops::Deref for Bytes {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        match self {
            Bytes::Owned(v) => v,
            Bytes::Mapped(m) => m,
        }
    }
}

/// 讀取檔案：映射成功就用映射（之後檔案被改寫的話內容會變，但 Lean 寫 olean 是先寫暫存檔再改名），
/// 否則（例如空檔案）讀進記憶體。
fn read_file(path: &Path) -> std::io::Result<Bytes> {
    let f = std::fs::File::open(path)?;
    // SAFETY：唯讀映射；Lean/Lake 以改名的方式替換模組檔，不會就地改寫映射中的檔案
    match unsafe { memmap2::Mmap::map(&f) } {
        Ok(m) => Ok(Bytes::Mapped(m)),
        Err(_) => std::fs::read(path).map(Bytes::Owned),
    }
}

pub struct Olean {
    data: Bytes,
    pub header: Header,
    /// 同一組模組檔案中、排在本檔之前的部分（Lean 4.36 的模組系統把一個模組存成多個檔案，
    /// 後面的部分可以指向前面部分的物件）：`(base, 檔案內容)`。
    parts: Vec<(u64, Bytes)>,
}

/// 模組檔案組：`X.ir` 之前是 `X.ir.sig`；`X.olean.server` / `X.olean.private` 之前是
/// `X.olean`（與 `X.olean.server`）。回傳需要先載入的檔案路徑（依順序）。
fn preceding_parts(path: &Path) -> Vec<std::path::PathBuf> {
    let s = path.to_string_lossy();
    let with = |suffix: &str, add: &[&str]| -> Vec<std::path::PathBuf> {
        let stem = &s[..s.len() - suffix.len()];
        add.iter().map(|a| std::path::PathBuf::from(format!("{stem}{a}"))).filter(|p| p.exists()).collect()
    };
    if s.ends_with(".ir") {
        with(".ir", &[".ir.sig"])
    } else if s.ends_with(".olean.server") {
        with(".olean.server", &[".olean"])
    } else if s.ends_with(".olean.private") {
        with(".olean.private", &[".olean", ".olean.server"])
    } else {
        Vec::new()
    }
}

impl Olean {
    /// 讀取並解析檔頭。物件圖在需要時才展開（惰性）。
    /// 開啟一個模組檔案；若它是多檔模組的後段（`.ir`、`.olean.private` 等），
    /// 一併載入前段，讓跨檔的指標可以解析。
    pub fn open(path: impl AsRef<Path>) -> Result<Olean> {
        let path = path.as_ref();
        let mut olean = Olean::from_data(read_file(path)?)?;
        for p in preceding_parts(path) {
            let part = Olean::from_data(read_file(&p)?)?;
            olean.parts.push((part.header.base, part.data));
        }
        Ok(olean)
    }

    pub fn from_bytes(data: Vec<u8>) -> Result<Olean> {
        Olean::from_data(Bytes::Owned(data))
    }

    fn from_data(data: Bytes) -> Result<Olean> {
        if data.len() < HEADER_LEN || &data[0..5] != MAGIC {
            return Err(OleanError::BadMagic);
        }
        let version = data[5];
        if !SUPPORTED_VERSIONS.contains(&version) {
            return Err(OleanError::UnsupportedVersion(version));
        }
        let flags = data[6];
        let lean_version = c_string(&data[7..0x28]);
        let githash = c_string(&data[0x28..0x50]);
        let base = read_u64(&data, 0x50)?;
        let root = if version >= 4 {
            // 0x58 是資料大小（檔案長度 − 0x68），用來檢查檔案是否完整
            let size = read_u64(&data, 0x58)? as usize;
            if size + 0x68 != data.len() {
                return Err(OleanError::Malformed(format!("檔頭的資料大小 {size} 與檔案長度 {} 不符", data.len())));
            }
            read_u64(&data, 0x60)?
        } else {
            read_u64(&data, 0x58)?
        };
        let header = Header {
            version,
            flags,
            lean_version,
            githash,
            base,
            root,
        };
        Ok(Olean { data, header, parts: Vec::new() })
    }

    /// 檔案大小（位元組）。
    pub fn len(&self) -> usize {
        self.data.len()
    }

    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    /// 原始位元組（除錯用）。
    pub fn bytes(&self) -> &[u8] {
        &self.data
    }

    /// 根物件（`Lean.ModuleData`）的位址。
    pub fn root_addr(&self) -> u64 {
        self.header.root
    }

    /// 把絕對位址轉成檔案偏移。
    /// 把絕對位址換成（所在檔案的內容, 檔案偏移）；先找本檔，再找前段。
    fn locate(&self, addr: u64) -> Result<(&[u8], usize)> {
        if !addr.is_multiple_of(8) {
            return Err(OleanError::OutOfRange { addr });
        }
        let segs = std::iter::once((self.header.base, &*self.data)).chain(self.parts.iter().map(|(b, d)| (*b, &**d)));
        for (base, data) in segs {
            if addr >= base {
                let off = (addr - base) as usize;
                if off >= HEADER_LEN && off + 8 <= data.len() {
                    return Ok((data, off));
                }
            }
        }
        Err(OleanError::OutOfRange { addr })
    }

    pub fn obj(&self, v: u64) -> Result<Obj<'_>> {
        if v & 1 == 1 {
            return Ok(Obj::Scalar(v >> 1));
        }
        let (d, off) = self.locate(v)?;
        let cs_sz = read_u16(d, off + 4)? as usize;
        let other = d[off + 6] as usize;
        let tag = d[off + 7];
        match tag {
            0..=MAX_CTOR_TAG => {
                let fields = (0..other)
                    .map(|i| read_u64(d, off + 8 + 8 * i))
                    .collect::<Result<Vec<_>>>()?;
                let scalar_start = off + 8 + 8 * other;
                let scalar_end = off + cs_sz;
                let scalars = d
                    .get(scalar_start..scalar_end)
                    .ok_or(OleanError::OutOfRange { addr: v })?;
                Ok(Obj::Ctor {
                    tag,
                    fields,
                    scalars,
                })
            }
            TAG_ARRAY => {
                let size = read_u64(d, off + 8)? as usize;
                let fields = (0..size)
                    .map(|i| read_u64(d, off + 24 + 8 * i))
                    .collect::<Result<Vec<_>>>()?;
                Ok(Obj::Array(fields))
            }
            TAG_STRING => {
                // 欄位：size（含結尾 NUL 的位元組數）、capacity、length（字元數）、資料
                let size = read_u64(d, off + 8)? as usize;
                if size == 0 {
                    return Err(OleanError::Malformed("字串長度為 0".into()));
                }
                let start = off + 32;
                let bytes = d
                    .get(start..start + size - 1)
                    .ok_or(OleanError::OutOfRange { addr: v })?;
                let s = std::str::from_utf8(bytes)
                    .map_err(|e| OleanError::Malformed(format!("字串不是 UTF-8: {e}")))?;
                Ok(Obj::Str(s))
            }
            TAG_MPZ => {
                // 佈局：header | alloc:i32 @8 | size:i32 @12 | limb 指標 @16（絕對位址）
                let size = i32::from_le_bytes(
                    d
                        .get(off + 12..off + 16)
                        .ok_or(OleanError::OutOfRange { addr: v })?
                        .try_into()
                        .expect("4 bytes"),
                );
                let n = size.unsigned_abs() as usize;
                let ptr = read_u64(d, off + 16)?;
                let (ld, loff) = self.locate(ptr)?;
                let limbs = (0..n)
                    .map(|i| read_u64(ld, loff + 8 * i))
                    .collect::<Result<Vec<_>>>()?;
                Ok(Obj::Mpz { limbs })
            }
            _ => Ok(Obj::Other { tag }),
        }
    }

    /// 取得某個建構子物件的第 i 個物件欄位（以位址表示）。
    pub fn field(&self, v: u64, i: usize) -> Result<u64> {
        match self.obj(v)? {
            Obj::Ctor { fields, .. } => fields
                .get(i)
                .copied()
                .ok_or_else(|| OleanError::Malformed(format!("欄位 {i} 不存在"))),
            _ => Err(OleanError::Malformed("預期建構子物件".into())),
        }
    }

    /// 讀取陣列物件的所有元素位址。
    pub fn array(&self, v: u64) -> Result<Vec<u64>> {
        match self.obj(v)? {
            Obj::Array(xs) => Ok(xs),
            _ => Err(OleanError::Malformed("預期陣列物件".into())),
        }
    }

    /// 讀取字串物件。
    pub fn string(&self, v: u64) -> Result<&str> {
        match self.obj(v)? {
            Obj::Str(s) => Ok(s),
            _ => Err(OleanError::Malformed("預期字串物件".into())),
        }
    }
}

fn read_u64(data: &[u8], off: usize) -> Result<u64> {
    let b = data
        .get(off..off + 8)
        .ok_or(OleanError::Malformed(format!("偏移 0x{off:x} 超出檔案範圍")))?;
    Ok(u64::from_le_bytes(b.try_into().expect("8 bytes")))
}

fn read_u16(data: &[u8], off: usize) -> Result<u16> {
    let b = data
        .get(off..off + 2)
        .ok_or(OleanError::Malformed(format!("偏移 0x{off:x} 超出檔案範圍")))?;
    Ok(u16::from_le_bytes(b.try_into().expect("2 bytes")))
}

/// 讀取以 NUL 結尾的 C 字串（欄位內可能有後續的填充位元組）。
fn c_string(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}
