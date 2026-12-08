//! Lean IR（`Lean.IR.Decl` 等）的 Rust 表示與解碼。
//!
//! 構造子的標籤（cidx）與欄位順序由 Lean 4.36 的 `Lean.Compiler.IR.Basic` 查證：
//! - 物件欄位依宣告順序排在前面；`Bool` 等純量欄位排在尾端的純量區（每個 1 位元組）。
//! - `VarId`、`JoinPointId` 是只有一個欄位的結構，Lean 會直接表示成內部的 `Nat`。
//! - 沒有欄位的構造子是裝箱純量，值等於其 cidx。

use crate::name::{read_name, Name};
use crate::olean::{Obj, Olean, OleanError, Result};
use std::fmt;

pub type VarId = u64;
pub type JoinPointId = u64;

#[derive(Debug, Clone, PartialEq)]
pub enum IrType {
    Float,
    UInt8,
    UInt16,
    UInt32,
    UInt64,
    USize,
    Irrelevant,
    Object,
    TObject,
    Float32,
    Struct { name: Option<Name>, types: Vec<IrType> },
    Union { name: Name, types: Vec<IrType> },
    /// 標籤指標型別（Lean ≥ 4.36）。
    Tagged,
    /// 無值型別（Lean ≥ 4.36）。
    Void,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Arg {
    Var(VarId),
    Irrelevant,
}

#[derive(Debug, Clone, PartialEq)]
pub enum LitVal {
    Num(num_bigint::BigUint),
    Str(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct CtorInfo {
    pub name: Name,
    pub cidx: u64,
    pub size: u64,
    pub usize: u64,
    pub ssize: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Expr {
    Ctor(CtorInfo, Vec<Arg>),
    Reset(u64, VarId),
    Reuse {
        x: VarId,
        info: CtorInfo,
        update_header: bool,
        args: Vec<Arg>,
    },
    Proj(u64, VarId),
    UProj(u64, VarId),
    SProj(u64, u64, VarId),
    Fap(Name, Vec<Arg>),
    Pap(Name, Vec<Arg>),
    Ap(VarId, Vec<Arg>),
    Box(IrType, VarId),
    Unbox(VarId),
    Lit(LitVal),
    IsShared(VarId),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Param {
    pub x: VarId,
    pub borrow: bool,
    pub ty: IrType,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Alt {
    Ctor(CtorInfo, FnBody),
    Default(FnBody),
}

#[derive(Debug, Clone, PartialEq)]
pub enum FnBody {
    VDecl {
        x: VarId,
        ty: IrType,
        e: Expr,
        b: Box<FnBody>,
    },
    JDecl {
        j: JoinPointId,
        params: Vec<Param>,
        v: Box<FnBody>,
        b: Box<FnBody>,
    },
    Set {
        x: VarId,
        i: u64,
        y: Arg,
        b: Box<FnBody>,
    },
    SetTag {
        x: VarId,
        cidx: u64,
        b: Box<FnBody>,
    },
    USet {
        x: VarId,
        i: u64,
        y: VarId,
        b: Box<FnBody>,
    },
    SSet {
        x: VarId,
        i: u64,
        offset: u64,
        y: VarId,
        ty: IrType,
        b: Box<FnBody>,
    },
    Inc {
        x: VarId,
        n: u64,
        checked: bool,
        persistent: bool,
        b: Box<FnBody>,
    },
    Dec {
        x: VarId,
        n: u64,
        checked: bool,
        persistent: bool,
        b: Box<FnBody>,
    },
    Del {
        x: VarId,
        b: Box<FnBody>,
    },
    Case {
        tid: Name,
        x: VarId,
        xty: IrType,
        alts: Vec<Alt>,
    },
    Ret(Arg),
    Jmp(JoinPointId, Vec<Arg>),
    Unreachable,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Decl {
    pub name: Name,
    pub params: Vec<Param>,
    pub result: IrType,
    pub kind: DeclKind,
}

#[derive(Debug, Clone, PartialEq)]
pub enum DeclKind {
    /// 有函式本體的宣告。
    Fn(FnBody),
    /// 外部函式（實作在執行期中）。
    Extern,
}

// ───────────────────────── 解碼 ─────────────────────────

/// 本檔案支援的最低 Lean 版本（4.36：FnBody 移除 mdata、IRType 加 tagged/void、fdecl 加 DeclInfo）。
const MIN_LEAN_MINOR: u32 = 36;

/// 檢查 olean 的 Lean 版本；舊版 olean 的 IR 佈局不同，會解碼成錯誤結果。
fn check_version(o: &Olean) -> Result<()> {
    let minor: u32 = o
        .header
        .lean_version
        .split('.')
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    if minor >= MIN_LEAN_MINOR {
        Ok(())
    } else {
        malformed(format!(
            "不支援的 Lean 版本 {}（需要 ≥ 4.36）",
            o.header.lean_version
        ))
    }
}

fn malformed<T>(msg: impl Into<String>) -> Result<T> {
    Err(OleanError::Malformed(msg.into()))
}

/// 把物件拆成 (標籤, 物件欄位, 純量區)。裝箱純量視為沒有欄位的構造子，標籤即其值。
fn parts(o: &Olean, v: u64) -> Result<(u8, Vec<u64>, Vec<u8>)> {
    match o.obj(v)? {
        Obj::Scalar(n) => Ok((n as u8, Vec::new(), Vec::new())),
        Obj::Ctor {
            tag,
            fields,
            scalars,
        } => Ok((tag, fields, scalars.to_vec())),
        _ => malformed("預期建構子物件"),
    }
}

fn small_nat(o: &Olean, v: u64) -> Result<u64> {
    match o.obj(v)? {
        Obj::Scalar(n) => Ok(n),
        _ => malformed("Nat 超出裝箱範圍（大數尚不支援）"),
    }
}

fn field(fs: &[u64], i: usize) -> Result<u64> {
    fs.get(i)
        .copied()
        .ok_or_else(|| OleanError::Malformed(format!("缺少第 {i} 個欄位")))
}

fn scalar_bool(sc: &[u8], i: usize) -> Result<bool> {
    match sc.get(i) {
        Some(0) => Ok(false),
        Some(1) => Ok(true),
        Some(b) => malformed(format!("Bool 的值不是 0 或 1: {b}")),
        None => malformed("純量區長度不足"),
    }
}

fn decode_option_name(o: &Olean, v: u64) -> Result<Option<Name>> {
    let (tag, fs, _) = parts(o, v)?;
    match tag {
        0 => Ok(None),
        1 => Ok(Some(read_name(o, field(&fs, 0)?)?)),
        t => malformed(format!("Option 的標籤異常: {t}")),
    }
}

fn decode_var(o: &Olean, v: u64) -> Result<VarId> {
    small_nat(o, v)
}

fn decode_arg(o: &Olean, v: u64) -> Result<Arg> {
    let (tag, fs, _) = parts(o, v)?;
    match tag {
        0 => Ok(Arg::Var(decode_var(o, field(&fs, 0)?)?)),
        1 => Ok(Arg::Irrelevant),
        t => malformed(format!("Arg 的標籤異常: {t}")),
    }
}

fn decode_args(o: &Olean, v: u64) -> Result<Vec<Arg>> {
    o.array(v)?.into_iter().map(|a| decode_arg(o, a)).collect()
}

fn decode_types(o: &Olean, v: u64) -> Result<Vec<IrType>> {
    o.array(v)?.into_iter().map(|t| decode_type(o, t)).collect()
}

fn decode_type(o: &Olean, v: u64) -> Result<IrType> {
    let (tag, fs, _) = parts(o, v)?;
    Ok(match tag {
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
        10 => IrType::Struct {
            name: decode_option_name(o, field(&fs, 0)?)?,
            types: decode_types(o, field(&fs, 1)?)?,
        },
        11 => IrType::Union {
            name: read_name(o, field(&fs, 0)?)?,
            types: decode_types(o, field(&fs, 1)?)?,
        },
        12 => IrType::Tagged,
        13 => IrType::Void,
        t => return malformed(format!("IRType 的標籤異常: {t}")),
    })
}

fn decode_ctor_info(o: &Olean, v: u64) -> Result<CtorInfo> {
    let (_, fs, _) = parts(o, v)?;
    Ok(CtorInfo {
        name: read_name(o, field(&fs, 0)?)?,
        cidx: small_nat(o, field(&fs, 1)?)?,
        size: small_nat(o, field(&fs, 2)?)?,
        usize: small_nat(o, field(&fs, 3)?)?,
        ssize: small_nat(o, field(&fs, 4)?)?,
    })
}

/// 解碼任意精度的自然數：裝箱純量或 mpz 物件。
pub fn nat_value(o: &Olean, v: u64) -> Result<num_bigint::BigUint> {
    match o.obj(v)? {
        Obj::Scalar(n) => Ok(num_bigint::BigUint::from(n)),
        Obj::Mpz { limbs } => {
            let bytes: Vec<u8> = limbs.iter().flat_map(|l| l.to_le_bytes()).collect();
            Ok(num_bigint::BigUint::from_bytes_le(&bytes))
        }
        _ => malformed("預期自然數"),
    }
}

fn decode_lit(o: &Olean, v: u64) -> Result<LitVal> {
    let (tag, fs, _) = parts(o, v)?;
    match tag {
        0 => Ok(LitVal::Num(nat_value(o, field(&fs, 0)?)?)),
        1 => Ok(LitVal::Str(o.string(field(&fs, 0)?)?.to_string())),
        t => malformed(format!("LitVal 的標籤異常: {t}")),
    }
}

fn decode_expr(o: &Olean, v: u64) -> Result<Expr> {
    let (tag, fs, sc) = parts(o, v)?;
    let f = |i| field(&fs, i);
    Ok(match tag {
        0 => Expr::Ctor(decode_ctor_info(o, f(0)?)?, decode_args(o, f(1)?)?),
        1 => Expr::Reset(small_nat(o, f(0)?)?, decode_var(o, f(1)?)?),
        2 => Expr::Reuse {
            x: decode_var(o, f(0)?)?,
            info: decode_ctor_info(o, f(1)?)?,
            update_header: scalar_bool(&sc, 0)?,
            args: decode_args(o, f(2)?)?,
        },
        3 => Expr::Proj(small_nat(o, f(0)?)?, decode_var(o, f(1)?)?),
        4 => Expr::UProj(small_nat(o, f(0)?)?, decode_var(o, f(1)?)?),
        5 => Expr::SProj(
            small_nat(o, f(0)?)?,
            small_nat(o, f(1)?)?,
            decode_var(o, f(2)?)?,
        ),
        6 => Expr::Fap(read_name(o, f(0)?)?, decode_args(o, f(1)?)?),
        7 => Expr::Pap(read_name(o, f(0)?)?, decode_args(o, f(1)?)?),
        8 => Expr::Ap(decode_var(o, f(0)?)?, decode_args(o, f(1)?)?),
        9 => Expr::Box(decode_type(o, f(0)?)?, decode_var(o, f(1)?)?),
        10 => Expr::Unbox(decode_var(o, f(0)?)?),
        11 => Expr::Lit(decode_lit(o, f(0)?)?),
        12 => Expr::IsShared(decode_var(o, f(0)?)?),
        t => return malformed(format!("Expr 的標籤異常: {t}")),
    })
}

fn decode_param(o: &Olean, v: u64) -> Result<Param> {
    let (_, fs, sc) = parts(o, v)?;
    Ok(Param {
        x: decode_var(o, field(&fs, 0)?)?,
        ty: decode_type(o, field(&fs, 1)?)?,
        borrow: scalar_bool(&sc, 0)?,
    })
}

fn decode_params(o: &Olean, v: u64) -> Result<Vec<Param>> {
    o.array(v)?.into_iter().map(|p| decode_param(o, p)).collect()
}

fn decode_alt(o: &Olean, v: u64) -> Result<Alt> {
    let (tag, fs, _) = parts(o, v)?;
    match tag {
        0 => Ok(Alt::Ctor(
            decode_ctor_info(o, field(&fs, 0)?)?,
            decode_body(o, field(&fs, 1)?)?,
        )),
        1 => Ok(Alt::Default(decode_body(o, field(&fs, 0)?)?)),
        t => malformed(format!("Alt 的標籤異常: {t}")),
    }
}

/// 鏈中一個「還沒接上後續指令」的節點（不含 continuation `b`）。
enum Open {
    VDecl { x: VarId, ty: IrType, e: Expr },
    JDecl { j: JoinPointId, params: Vec<Param>, v: FnBody },
    Set { x: VarId, i: u64, y: Arg },
    SetTag { x: VarId, cidx: u64 },
    USet { x: VarId, i: u64, y: VarId },
    SSet { x: VarId, i: u64, offset: u64, y: VarId, ty: IrType },
    Inc { x: VarId, n: u64, checked: bool, persistent: bool },
    Dec { x: VarId, n: u64, checked: bool, persistent: bool },
    Del { x: VarId },
}

impl Open {
    fn close(self, b: Box<FnBody>) -> FnBody {
        match self {
            Open::VDecl { x, ty, e } => FnBody::VDecl { x, ty, e, b },
            Open::JDecl { j, params, v } => FnBody::JDecl { j, params, v: Box::new(v), b },
            Open::Set { x, i, y } => FnBody::Set { x, i, y, b },
            Open::SetTag { x, cidx } => FnBody::SetTag { x, cidx, b },
            Open::USet { x, i, y } => FnBody::USet { x, i, y, b },
            Open::SSet { x, i, offset, y, ty } => FnBody::SSet { x, i, offset, y, ty, b },
            Open::Inc { x, n, checked, persistent } => FnBody::Inc { x, n, checked, persistent, b },
            Open::Dec { x, n, checked, persistent } => FnBody::Dec { x, n, checked, persistent, b },
            Open::Del { x } => FnBody::Del { x, b },
        }
    }
}

/// 解碼 FnBody。沿著 continuation 的鏈以迴圈走訪（不遞迴），
/// 所以即使函式本體有數萬條指令，棧深度也不會隨之增加；只有 case 的分支與 join point 的本體會遞迴。
pub fn decode_body(o: &Olean, v: u64) -> Result<FnBody> {
    check_version(o)?;
    let mut chain: Vec<Open> = Vec::new();
    let mut cur = v;
    let tail: FnBody = loop {
        let (tag, fs, sc) = parts(o, cur)?;
        let f = |i| field(&fs, i);
        // 每個分支：要嘛是鏈上的節點（記錄並前進到 continuation），要嘛是結尾節點（結束迴圈）。
        let next: u64 = match tag {
            0 => {
                chain.push(Open::VDecl {
                    x: decode_var(o, f(0)?)?,
                    ty: decode_type(o, f(1)?)?,
                    e: decode_expr(o, f(2)?)?,
                });
                f(3)?
            }
            1 => {
                chain.push(Open::JDecl {
                    j: decode_var(o, f(0)?)?,
                    params: decode_params(o, f(1)?)?,
                    v: decode_body(o, f(2)?)?,
                });
                f(3)?
            }
            2 => {
                chain.push(Open::Set {
                    x: decode_var(o, f(0)?)?,
                    i: small_nat(o, f(1)?)?,
                    y: decode_arg(o, f(2)?)?,
                });
                f(3)?
            }
            3 => {
                chain.push(Open::SetTag {
                    x: decode_var(o, f(0)?)?,
                    cidx: small_nat(o, f(1)?)?,
                });
                f(2)?
            }
            4 => {
                chain.push(Open::USet {
                    x: decode_var(o, f(0)?)?,
                    i: small_nat(o, f(1)?)?,
                    y: decode_var(o, f(2)?)?,
                });
                f(3)?
            }
            5 => {
                chain.push(Open::SSet {
                    x: decode_var(o, f(0)?)?,
                    i: small_nat(o, f(1)?)?,
                    offset: small_nat(o, f(2)?)?,
                    y: decode_var(o, f(3)?)?,
                    ty: decode_type(o, f(4)?)?,
                });
                f(5)?
            }
            6 => {
                chain.push(Open::Inc {
                    x: decode_var(o, f(0)?)?,
                    n: small_nat(o, f(1)?)?,
                    checked: scalar_bool(&sc, 0)?,
                    persistent: scalar_bool(&sc, 1)?,
                });
                f(2)?
            }
            7 => {
                chain.push(Open::Dec {
                    x: decode_var(o, f(0)?)?,
                    n: small_nat(o, f(1)?)?,
                    checked: scalar_bool(&sc, 0)?,
                    persistent: scalar_bool(&sc, 1)?,
                });
                f(2)?
            }
            8 => {
                chain.push(Open::Del {
                    x: decode_var(o, f(0)?)?,
                });
                f(1)?
            }
            9 => {
                // case 是結尾節點：分支各自遞迴，之後不再有鏈
                break FnBody::Case {
                    tid: read_name(o, f(0)?)?,
                    x: decode_var(o, f(1)?)?,
                    xty: decode_type(o, f(2)?)?,
                    alts: o
                        .array(f(3)?)?
                        .into_iter()
                        .map(|a| decode_alt(o, a))
                        .collect::<Result<Vec<_>>>()?,
                };
            }
            10 => break FnBody::Ret(decode_arg(o, f(0)?)?),
            11 => break FnBody::Jmp(decode_var(o, f(0)?)?, decode_args(o, f(1)?)?),
            12 => break FnBody::Unreachable,
            t => return malformed(format!("FnBody 的標籤異常: {t}")),
        };
        cur = next;
    };
    // 從尾端往前接回去
    let mut body = tail;
    while let Some(node) = chain.pop() {
        body = node.close(Box::new(body));
    }
    Ok(body)
}

/// 解碼一個 `Lean.IR.Decl`。
pub fn decode_decl(o: &Olean, v: u64) -> Result<Decl> {
    check_version(o)?;
    let (tag, fs, _) = parts(o, v)?;
    let f = |i| field(&fs, i);
    match tag {
        // fdecl：第 5 欄 DeclInfo（sorryDep?、maxJp、maxVar）忽略
        0 => Ok(Decl {
            name: read_name(o, f(0)?)?,
            params: decode_params(o, f(1)?)?,
            result: decode_type(o, f(2)?)?,
            kind: DeclKind::Fn(decode_body(o, f(3)?)?),
        }),
        // extern：多出的 ExternAttrData 欄位忽略
        1 => Ok(Decl {
            name: read_name(o, f(0)?)?,
            params: decode_params(o, f(1)?)?,
            result: decode_type(o, f(2)?)?,
            kind: DeclKind::Extern,
        }),
        t => malformed(format!("Decl 的標籤異常: {t}")),
    }
}

/// 解碼 extern 宣告的 C 符號名（`@[extern "名稱"]` 的字串）。
///
/// extern 宣告的第 4 欄是 `ExternAttrData { entries : List ExternEntry }`；
/// 單欄位結構被 Lean 消去，執行期就是 List 本身：cons = ctor tag 1 [entry, tail]、
/// nil = box(0)。`ExternEntry`：adhoc(backend)=0、inline(backend, pattern)=1、
/// standard(backend, fn)=2、opaque=3（只出現為裝箱純量）。取 backend `all` 的
/// standard 條目；沒有則取第一個 standard 條目。
/// 只讀宣告的名稱與是否為 extern（不解碼本體），供建立索引。
pub fn decl_name(o: &Olean, v: u64) -> Result<(Name, bool)> {
    let (tag, fs, _) = parts(o, v)?;
    Ok((read_name(o, field(&fs, 0)?)?, tag == 1))
}

pub fn extern_symbol(o: &Olean, v: u64) -> Result<Option<String>> {
    let (tag, fs, _) = parts(o, v)?;
    if tag != 1 {
        return Ok(None); // 只有 extern 宣告有 ExternAttrData
    }
    let Some(data) = fs.get(3).copied() else {
        return Ok(None);
    };
    let mut cur = data;
    let mut first: Option<String> = None;
    loop {
        match o.obj(cur)? {
            Obj::Scalar(_) => break, // nil（box(0)）或其他純量
            Obj::Ctor { tag: 1, fields, .. } => {
                // cons [entry, tail]
                let entry = *fields.first().unwrap_or(&0);
                cur = *fields.get(1).unwrap_or(&0);
                if let Obj::Ctor { tag: 2, fields: ef, .. } = o.obj(entry)? {
                    // standard (backend : Name) (fn : String)
                    let backend = read_name(o, field(&ef, 0)?)?.to_string();
                    let sym = o.string(field(&ef, 1)?)?.to_string();
                    if backend == "all" {
                        return Ok(Some(sym));
                    }
                    if first.is_none() {
                        first = Some(sym);
                    }
                }
            }
            Obj::Ctor { tag, .. } => return malformed(format!("ExternAttrData 的標籤異常: {tag}")),
            _ => break,
        }
    }
    Ok(first)
}

// ───────────────────────── 顯示（對照 Lean 的 IR 輸出） ─────────────────────────

impl fmt::Display for IrType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            IrType::Float => write!(f, "float"),
            IrType::UInt8 => write!(f, "u8"),
            IrType::UInt16 => write!(f, "u16"),
            IrType::UInt32 => write!(f, "u32"),
            IrType::UInt64 => write!(f, "u64"),
            IrType::USize => write!(f, "usize"),
            IrType::Irrelevant => write!(f, "◾"),
            IrType::Object => write!(f, "obj"),
            IrType::TObject => write!(f, "tobj"),
            IrType::Float32 => write!(f, "float32"),
            IrType::Struct { .. } => write!(f, "struct"),
            IrType::Union { .. } => write!(f, "union"),
            IrType::Tagged => write!(f, "tagged"),
            IrType::Void => write!(f, "void"),
        }
    }
}

impl fmt::Display for Arg {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Arg::Var(x) => write!(f, "x_{x}"),
            Arg::Irrelevant => write!(f, "◾"),
        }
    }
}

fn join_args(args: &[Arg]) -> String {
    args.iter().map(|a| format!(" {a}")).collect()
}

impl fmt::Display for Expr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Expr::Ctor(i, ys) => write!(f, "ctor_{}.{}.{}[{}]{}", i.cidx, i.usize, i.ssize, i.name, join_args(ys)),
            Expr::Reset(n, x) => write!(f, "reset[{n}] x_{x}"),
            Expr::Reuse { x, info, args, .. } => {
                write!(f, "reuse x_{x} in ctor_{}[{}]{}", info.cidx, info.name, join_args(args))
            }
            Expr::Proj(i, x) => write!(f, "proj[{i}] x_{x}"),
            Expr::UProj(i, x) => write!(f, "uproj[{i}] x_{x}"),
            Expr::SProj(n, off, x) => write!(f, "sproj[{n}, {off}] x_{x}"),
            Expr::Fap(c, ys) => write!(f, "{c}{}", join_args(ys)),
            Expr::Pap(c, ys) => write!(f, "pap {c}{}", join_args(ys)),
            Expr::Ap(x, ys) => write!(f, "app x_{x}{}", join_args(ys)),
            Expr::Box(_, x) => write!(f, "box x_{x}"),
            Expr::Unbox(x) => write!(f, "unbox x_{x}"),
            Expr::Lit(LitVal::Num(n)) => write!(f, "{n}"),
            Expr::Lit(LitVal::Str(s)) => write!(f, "{s:?}"),
            Expr::IsShared(x) => write!(f, "isShared x_{x}"),
        }
    }
}

fn write_body(f: &mut fmt::Formatter<'_>, body: &FnBody, indent: usize) -> fmt::Result {
    let pad = " ".repeat(indent);
    let mut cur = body;
    loop {
        match cur {
            FnBody::VDecl { x, ty, e, b } => {
                writeln!(f, "{pad}let x_{x} : {ty} := {e};")?;
                cur = b;
            }
            FnBody::JDecl { j, params, v, b } => {
                writeln!(f, "{pad}block_{j} {} :=", fmt_params(params))?;
                write_body(f, v, indent + 2)?;
                cur = b;
            }
            FnBody::Set { x, i, y, b } => {
                writeln!(f, "{pad}set x_{x}[{i}] := {y};")?;
                cur = b;
            }
            FnBody::SetTag { x, cidx, b } => {
                writeln!(f, "{pad}setTag x_{x} := {cidx};")?;
                cur = b;
            }
            FnBody::USet { x, i, y, b } => {
                writeln!(f, "{pad}uset x_{x}[{i}] := x_{y};")?;
                cur = b;
            }
            FnBody::SSet { x, i, offset, y, ty, b } => {
                writeln!(f, "{pad}sset x_{x}[{i}, {offset}] : {ty} := x_{y};")?;
                cur = b;
            }
            FnBody::Inc { x, n, b, .. } => {
                writeln!(f, "{pad}inc x_{x} {n};")?;
                cur = b;
            }
            FnBody::Dec { x, n, b, .. } => {
                writeln!(f, "{pad}dec x_{x} {n};")?;
                cur = b;
            }
            FnBody::Del { x, b } => {
                writeln!(f, "{pad}del x_{x};")?;
                cur = b;
            }
            FnBody::Case { tid, x, alts, .. } => {
                writeln!(f, "{pad}case[{tid}] x_{x} of")?;
                for alt in alts {
                    match alt {
                        Alt::Ctor(info, b) => {
                            writeln!(f, "{pad}{} →", info.name)?;
                            write_body(f, b, indent + 2)?;
                        }
                        Alt::Default(b) => {
                            writeln!(f, "{pad}default →")?;
                            write_body(f, b, indent + 2)?;
                        }
                    }
                }
                return Ok(());
            }
            FnBody::Ret(a) => {
                writeln!(f, "{pad}ret {a}")?;
                return Ok(());
            }
            FnBody::Jmp(j, ys) => {
                writeln!(f, "{pad}jmp block_{j}{}", join_args(ys))?;
                return Ok(());
            }
            FnBody::Unreachable => {
                writeln!(f, "{pad}⊥")?;
                return Ok(());
            }
        }
    }
}

fn fmt_params(ps: &[Param]) -> String {
    ps.iter()
        .map(|p| {
            format!(
                "(x_{} : {}{})",
                p.x,
                if p.borrow { "@& " } else { "" },
                p.ty
            )
        })
        .collect::<Vec<_>>()
        .join(" ")
}

impl fmt::Display for Decl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let kw = match self.kind {
            DeclKind::Fn(_) => "def",
            DeclKind::Extern => "extern",
        };
        writeln!(f, "{kw} {} {} : {} :=", self.name, fmt_params(&self.params), self.result)?;
        match &self.kind {
            DeclKind::Fn(body) => write_body(f, body, 2),
            DeclKind::Extern => writeln!(f, "  <extern>"),
        }
    }
}
