//! `Lean.ModuleData` 的解碼。
//!
//! ```lean
//! structure ModuleData where
//!   imports         : Array Import
//!   constNames      : Array Name
//!   constants       : Array ConstantInfo
//!   extraConstNames : Array Name
//!   entries         : Array (Name × Array EnvExtensionEntry)
//! ```

use crate::name::{read_name, Name};
use crate::olean::{Olean, Result};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Import {
    pub module: Name,
    pub runtime_only: bool,
}

/// 環境擴充的一筆資料：擴充名稱與其條目數量（條目本身尚未解碼）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtEntries {
    pub name: Name,
    pub count: usize,
    /// 條目陣列的位址，之後解碼 IR 時會用到。
    pub entries_addr: u64,
}

#[derive(Debug)]
pub struct ModuleData {
    pub imports: Vec<Import>,
    pub const_names: Vec<Name>,
    pub const_count: usize,
    pub extra_const_names: Vec<Name>,
    pub entries: Vec<ExtEntries>,
}

impl ModuleData {
    pub fn parse(olean: &Olean) -> Result<ModuleData> {
        let root = olean.root_addr();

        let imports = olean
            .array(olean.field(root, 0)?)?
            .into_iter()
            .map(|imp| -> Result<Import> {
                let module = read_name(olean, olean.field(imp, 0)?)?;
                // Import 的純量欄位 runtimeOnly：Bool 存在尾端第一個位元組
                let runtime_only = match olean.obj(imp)? {
                    crate::olean::Obj::Ctor { scalars, .. } => scalars.first().copied() == Some(1),
                    _ => false,
                };
                Ok(Import { module, runtime_only })
            })
            .collect::<Result<Vec<_>>>()?;

        let const_names = olean
            .array(olean.field(root, 1)?)?
            .into_iter()
            .map(|n| read_name(olean, n))
            .collect::<Result<Vec<_>>>()?;

        let const_count = olean.array(olean.field(root, 2)?)?.len();

        let extra_const_names = olean
            .array(olean.field(root, 3)?)?
            .into_iter()
            .map(|n| read_name(olean, n))
            .collect::<Result<Vec<_>>>()?;

        let entries = olean
            .array(olean.field(root, 4)?)?
            .into_iter()
            .map(|pair| -> Result<ExtEntries> {
                let name = read_name(olean, olean.field(pair, 0)?)?;
                let entries_addr = olean.field(pair, 1)?;
                let count = olean.array(entries_addr)?.len();
                Ok(ExtEntries {
                    name,
                    count,
                    entries_addr,
                })
            })
            .collect::<Result<Vec<_>>>()?;

        Ok(ModuleData {
            imports,
            const_names,
            const_count,
            extra_const_names,
            entries,
        })
    }

    /// 依名稱找出環境擴充的條目。
    pub fn extension(&self, name: &str) -> Option<&ExtEntries> {
        self.entries.iter().find(|e| e.name.to_string() == name)
    }

    /// 取得 Lean IR 的宣告條目位址（`Lean.IR.declMapExt`）。
    pub fn ir_decl_entries(&self) -> Option<u64> {
        self.extension("Lean.IR.declMapExt").map(|e| e.entries_addr)
    }
}

/// 只讀 import 與 IR 宣告陣列（不解碼常數名等其他欄位），供快速載入。
pub fn imports_and_ir_entries(olean: &Olean) -> Result<(Vec<Name>, Option<u64>)> {
    let root = olean.root_addr();
    let imports = olean
        .array(olean.field(root, 0)?)?
        .into_iter()
        .map(|imp| read_name(olean, olean.field(imp, 0)?))
        .collect::<Result<Vec<_>>>()?;
    let mut ir = None;
    for pair in olean.array(olean.field(root, 4)?)? {
        if read_name(olean, olean.field(pair, 0)?)?.to_string() == "Lean.IR.declMapExt" {
            ir = Some(olean.field(pair, 1)?);
            break;
        }
    }
    Ok((imports, ir))
}

/// `@[export sym]` 屬性：(宣告名, C 符號名)。在 `.olean` 的 `Lean.exportAttr` 擴充中。
pub fn export_entries(olean: &Olean) -> Result<Vec<(Name, String)>> {
    let root = olean.root_addr();
    for pair in olean.array(olean.field(root, 4)?)? {
        if read_name(olean, olean.field(pair, 0)?)?.to_string() != "Lean.exportAttr" {
            continue;
        }
        return olean
            .array(olean.field(pair, 1)?)?
            .into_iter()
            .map(|e| Ok((read_name(olean, olean.field(e, 0)?)?, read_name(olean, olean.field(e, 1)?)?.to_string())))
            .collect();
    }
    Ok(Vec::new())
}

/// 一個模組的全部 `@[export]` 屬性（`X.olean` 路徑）：模組系統中私有宣告的屬性只在
/// `X.olean.private`（例如 `Lean.Shell` 的 `lean_shell_main`），所以兩個檔案都讀。
pub fn module_export_entries(olean_path: &std::path::Path) -> Vec<(Name, String)> {
    let mut out: Vec<(Name, String)> = Vec::new();
    let private = olean_path.with_extension("olean.private");
    for p in [olean_path.to_path_buf(), private] {
        if let Ok(o) = Olean::open(&p) {
            for e in export_entries(&o).unwrap_or_default() {
                if !out.contains(&e) {
                    out.push(e);
                }
            }
        }
    }
    out
}

/// `initialize`／`builtin_initialize`：(宣告名, 初始化函式名)，依宣告順序。
/// 存在 `Lean.regularInitAttr` 與 `Lean.builtinInitAttr` 擴充中（ParametricAttribute 的 (Name × Name) 陣列）。
pub fn init_entries(olean: &Olean) -> Result<Vec<(Name, Name)>> {
    let root = olean.root_addr();
    let mut out = Vec::new();
    for pair in olean.array(olean.field(root, 4)?)? {
        let ext = read_name(olean, olean.field(pair, 0)?)?.to_string();
        if ext != "Lean.regularInitAttr" && ext != "Lean.builtinInitAttr" {
            continue;
        }
        for e in olean.array(olean.field(pair, 1)?)? {
            out.push((read_name(olean, olean.field(e, 0)?)?, read_name(olean, olean.field(e, 1)?)?));
        }
    }
    Ok(out)
}
