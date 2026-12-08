//! IR → Cranelift 降階，以及 JIT 編譯。
//!
//! 每個 IR 宣告對應一個 Cranelift 函式：
//! - 變數用 Cranelift 的 `Variable`（SSA 由前端建構）。
//! - `jdecl` 的 join point 是帶區塊參數的基本區塊；`jmp` 是跳轉。
//! - `case` 讀取標籤（裝箱純量直接取值，物件讀取標頭的 tag）後做條件分支。
//! - 指向自身的尾呼叫（`let r := f xs; ret r`）改成跳回函式開頭，不增加棧深度。
//! - 無參數的宣告是常數：第一次存取時計算並快取（之後標記為持久物件）。
//! - 外部函式以 `ext:<名稱>` 符號連結到 `ext.rs` 的 Rust 實作；執行期輔助函式以 `rt:<名稱>` 連結。

use crate::ext;
use num_traits::ToPrimitive;
use crate::ir::{decode_decl, Alt, Arg, Decl, DeclKind, Expr, FnBody, IrType, LitVal, Param, VarId};
use crate::module::ModuleData;
use crate::name::Name;
use crate::olean::Olean;
use crate::rt;
use cranelift_codegen::ir::{ BlockArg,
    condcodes::IntCC, types, AbiParam, Block, FuncRef, InstBuilder, MemFlagsData, Signature,
    StackSlotData, StackSlotKind, Type, Value,
};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_codegen::Context;
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Variable};
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{FuncId, Linkage, Module};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;

// ───────────────────── 程式表 ─────────────────────

/// 從 olean 載入的所有 IR 宣告。
#[derive(Default)]
pub struct Program {
    decls: HashMap<Name, Decl>,
    /// extern 宣告 → `@[extern "…"]` 指定的 C 符號名
    extern_syms: HashMap<Name, String>,
    /// 已載入的 olean（正規化路徑），避免重複載入
    loaded: HashSet<std::path::PathBuf>,
}

impl Program {
    pub fn new() -> Program {
        Program::default()
    }

    /// 載入一個 olean 檔的 IR 宣告，回傳宣告數。
    /// Lean 4.36 的模組系統把完整 IR 放在同名的 `.ir` 檔（`.olean` 多半只剩無本體的簽名），
    /// 若 `.ir` 存在就一併載入並覆蓋。
    pub fn add_olean(&mut self, path: &Path) -> Result<usize, String> {
        let key = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        if !self.loaded.insert(key) {
            return Ok(0);
        }
        let n = self.add_ir_file(path)?;
        if path.extension().is_some_and(|x| x == "olean") {
            let ir = path.with_extension("ir");
            if ir.exists() {
                return self.add_ir_file_with(&ir, true);
            }
        }
        Ok(n)
    }

    fn add_ir_file(&mut self, path: &Path) -> Result<usize, String> {
        self.add_ir_file_with(path, false)
    }

    /// 載入單一模組檔案（`.olean` 或 `.ir`）的 IR 宣告。
    /// `keep_native`：已有內建原生實作（`ext::lookup`）的 extern 不被 `.ir` 的本體取代——
    /// 原生版本已經過差分測試，且本體常會用到更底層、尚未實作的 runtime 原語。
    fn add_ir_file_with(&mut self, path: &Path, keep_native: bool) -> Result<usize, String> {
        let olean = Olean::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let m = ModuleData::parse(&olean).map_err(|e| format!("{}: {e}", path.display()))?;
        let Some(entries) = m.ir_decl_entries() else {
            return Ok(0);
        };
        let addrs = olean.array(entries).map_err(|e| format!("{}: {e}", path.display()))?;
        for &a in &addrs {
            let d = decode_decl(&olean, a).map_err(|e| format!("{}: {e}", path.display()))?;
            if matches!(d.kind, DeclKind::Extern) {
                if let Some(sym) = crate::ir::extern_symbol(&olean, a)
                    .map_err(|e| format!("{}: {e}", path.display()))?
                {
                    self.extern_syms.insert(d.name.clone(), sym);
                }
            }
            if keep_native
                && self.decls.get(&d.name).is_some_and(|o| matches!(o.kind, DeclKind::Extern))
                && ext::lookup(&d.name.to_string()).is_some()
            {
                continue;
            }
            self.decls.insert(d.name.clone(), d);
        }
        Ok(addrs.len())
    }

    /// 載入一個 olean 及其所有（遞迴的）`import`，在 `search` 的各個根目錄中找
    /// `A/B/C.olean`。依賴先於被依賴者載入。回傳載入的模組數。
    pub fn add_olean_with_deps(&mut self, path: &Path, search: &[std::path::PathBuf]) -> Result<usize, String> {
        // 後序 DFS：先收集順序，再依序載入
        let mut order: Vec<std::path::PathBuf> = Vec::new();
        let mut seen: HashSet<std::path::PathBuf> = HashSet::new();
        let mut stack: Vec<(std::path::PathBuf, bool)> = vec![(path.to_path_buf(), false)];
        while let Some((p, expanded)) = stack.pop() {
            let key = p.canonicalize().unwrap_or_else(|_| p.clone());
            if expanded {
                order.push(p);
                continue;
            }
            if !seen.insert(key.clone()) || self.loaded.contains(&key) {
                continue;
            }
            stack.push((p.clone(), true));
            let olean = Olean::open(&p).map_err(|e| format!("{}: {e}", p.display()))?;
            let m = ModuleData::parse(&olean).map_err(|e| format!("{}: {e}", p.display()))?;
            for imp in m.imports.iter().rev() {
                let rel = module_rel_path(&imp.module);
                let found = search.iter().map(|r| r.join(&rel)).find(|c| c.exists());
                match found {
                    Some(c) => stack.push((c, false)),
                    None => return Err(format!("{}: 找不到依賴模組 {}（搜尋路徑：{:?}）", p.display(), imp.module, search)),
                }
            }
        }
        let count = order.len();
        for p in order {
            self.add_olean(&p)?;
        }
        Ok(count)
    }

    /// 遞迴載入目錄下所有 olean。
    pub fn add_dir(&mut self, dir: &Path) -> Result<usize, String> {
        let mut files = Vec::new();
        collect_oleans(dir, &mut files).map_err(|e| format!("{}: {e}", dir.display()))?;
        files.sort();
        let mut total = 0;
        for f in &files {
            total += self.add_olean(f)?;
        }
        Ok(total)
    }

    pub fn get(&self, n: &Name) -> Option<&Decl> {
        self.decls.get(n)
    }

    pub fn len(&self) -> usize {
        self.decls.len()
    }

    pub fn is_empty(&self) -> bool {
        self.decls.is_empty()
    }

    pub fn names(&self) -> Vec<Name> {
        self.decls.keys().cloned().collect()
    }

    /// extern 宣告的 C 符號名（`@[extern "…"]`）；沒有記錄時回傳宣告名本身。
    pub fn extern_symbol(&self, n: &Name) -> String {
        self.extern_syms.get(n).cloned().unwrap_or_else(|| n.to_string())
    }
}

/// 模組名 `A.B.C` → 相對路徑 `A/B/C.olean`。
fn module_rel_path(m: &Name) -> std::path::PathBuf {
    let mut p = std::path::PathBuf::new();
    for c in &m.0 {
        match c {
            crate::name::Component::Str(s) => p.push(s),
            crate::name::Component::Num(n) => p.push(n.to_string()),
        }
    }
    p.set_extension("olean");
    p
}

/// 預設的模組搜尋路徑：`LEAN_PATH`（冒號分隔）、`LEAN_LIB`（或 elan 的 v4.36.0 工具鏈），
/// 以及每個給定 olean 檔所在的 `…/build/lib/lean` 根目錄（lake 專案）。
pub fn default_search_path(files: &[&Path]) -> Vec<std::path::PathBuf> {
    let mut v: Vec<std::path::PathBuf> = Vec::new();
    if let Ok(lp) = std::env::var("LEAN_PATH") {
        v.extend(lp.split(':').filter(|s| !s.is_empty()).map(std::path::PathBuf::from));
    }
    let lib = std::env::var("LEAN_LIB").map(std::path::PathBuf::from).unwrap_or_else(|_| {
        std::path::PathBuf::from(std::env::var("HOME").unwrap_or_default())
            .join(".elan/toolchains/leanprover--lean4---v4.36.0/lib/lean")
    });
    v.push(lib);
    for f in files {
        let f = f.canonicalize().unwrap_or_else(|_| f.to_path_buf());
        if let Some(root) = f.ancestors().find(|a| a.ends_with("build/lib/lean")) {
            v.push(root.to_path_buf());
        }
    }
    v.dedup();
    v
}

fn collect_oleans(dir: &Path, out: &mut Vec<std::path::PathBuf>) -> std::io::Result<()> {
    for e in std::fs::read_dir(dir)? {
        let p = e?.path();
        if p.is_dir() {
            collect_oleans(&p, out)?;
        } else if p.extension().is_some_and(|x| x == "olean") {
            out.push(p);
        }
    }
    Ok(())
}

// ───────────────────── 型別對應 ─────────────────────

fn cl(t: &IrType) -> Result<Type, String> {
    Ok(match t {
        IrType::Float => types::F64,
        IrType::Float32 => types::F32,
        IrType::UInt8 => types::I8,
        IrType::UInt16 => types::I16,
        IrType::UInt32 => types::I32,
        IrType::UInt64 | IrType::USize => types::I64,
        IrType::Irrelevant | IrType::Object | IrType::TObject | IrType::Tagged | IrType::Void => {
            types::I64
        }
        IrType::Struct { .. } | IrType::Union { .. } => {
            return Err("結構與聯合型別尚不支援".into())
        }
    })
}

fn is_obj(t: &IrType) -> bool {
    matches!(
        t,
        IrType::Irrelevant | IrType::Object | IrType::TObject | IrType::Tagged | IrType::Void
    )
}

/// 指定型別的零值。浮點數不能用整數常數產生（驗證器會拒絕），必須用 fconst。
fn zero_of(fb: &mut FunctionBuilder, t: Type) -> Value {
    match t {
        types::F64 => fb.ins().f64const(0.0),
        types::F32 => fb.ins().f32const(0.0),
        _ => fb.ins().iconst(t, 0),
    }
}

fn signature(module: &JITModule, params: &[Param], result: &IrType) -> Result<Signature, String> {
    let mut sig = module.make_signature();
    // Apple arm64 的 ABI 要求小於 32 位元的整數參數與回傳值做擴充；
    // 我們的純量型別都是無號數，一律用 uext。
    let abi = |t: &IrType| -> Result<AbiParam, String> {
        let a = AbiParam::new(cl(t)?);
        Ok(match a.value_type {
            types::I8 | types::I16 | types::I32 => a.uext(),
            _ => a,
        })
    };
    for p in params {
        sig.params.push(abi(&p.ty)?);
    }
    sig.returns.push(abi(result)?);
    Ok(sig)
}

// ───────────────────── 執行期輔助函式的登錄 ─────────────────────

struct RtHelper {
    name: &'static str,
    ptr: usize,
    params: Vec<Type>,
    ret: Option<Type>,
}

fn rt_helpers() -> Vec<RtHelper> {
    let i = types::I64;
    let h = |name, ptr: usize, params: Vec<Type>, ret| RtHelper { name, ptr, params, ret };
    vec![
        h("alloc_ctor", rt::rt_alloc_ctor as *const () as usize, vec![i, i, i], Some(i)),
        h("inc", rt::rt_inc as *const () as usize, vec![i, i], None),
        h("dec", rt::rt_dec as *const () as usize, vec![i], None),
        h("del", rt::rt_del as *const () as usize, vec![i, i], None),
        h("reset", rt::rt_reset as *const () as usize, vec![i, i], Some(i)),
        h("reuse", rt::rt_reuse as *const () as usize, vec![i, i, i, i, i], Some(i)),
        h("closure", rt::rt_closure as *const () as usize, vec![i, i, i], Some(i)),
        h("apply", rt::rt_apply as *const () as usize, vec![i, i, i], Some(i)),
        h("mk_string", rt::rt_mk_string as *const () as usize, vec![i, i], Some(i)),
        h("is_shared", rt::rt_is_shared as *const () as usize, vec![i], Some(i)),
        h("box_u64", rt::rt_box_u64 as *const () as usize, vec![i], Some(i)),
        h("unbox_u64", rt::rt_unbox_u64 as *const () as usize, vec![i], Some(i)),
        h("box_f64", rt::rt_box_f64 as *const () as usize, vec![types::F64], Some(i)),
        h("unbox_f64", rt::rt_unbox_f64 as *const () as usize, vec![i], Some(types::F64)),
        h("box_f32", rt::rt_box_f32 as *const () as usize, vec![types::F32], Some(i)),
        h("unbox_f32", rt::rt_unbox_f32 as *const () as usize, vec![i], Some(types::F32)),
        h("mark_persistent", rt::rt_mark_persistent as *const () as usize, vec![i], None),
        h("mk_big", crate::ext::rt_mk_big as *const () as usize, vec![i, i], Some(i)),
        h("pending", rt::rt_pending as *const () as usize, vec![], Some(i)),
        h("take_io_error", rt::rt_take_io_error as *const () as usize, vec![i], Some(i)),
        h("fail", rt::rt_fail as *const () as usize, vec![i, i], None),
    ]
}

// ───────────────────── 編譯 ─────────────────────

/// 已編譯並 finalize 的程式。
pub struct Compiled {
    module: JITModule,
    fns: HashMap<Name, FuncId>,
    /// 外部函式的實作位址（它們不是 JIT 編譯的，只是 import）。
    externs: HashMap<Name, usize>,
}

impl Compiled {
    /// 取得宣告的可呼叫位址。常數回傳其取值函式（無參數）；外部函式回傳 Rust 實作。
    pub fn entry(&self, name: &Name) -> Option<*const u8> {
        if let Some(p) = self.externs.get(name) {
            return Some(*p as *const u8);
        }
        self.fns.get(name).map(|id| self.module.get_finalized_function(*id))
    }
}

/// 收集一段 IR 中呼叫到的宣告名稱（fap 與 pap）。
pub fn callees_pub(body: &FnBody, out: &mut Vec<Name>) {
    callees(body, out)
}

/// 收集一段 IR 中呼叫到的宣告名稱（fap 與 pap）。
fn callees(body: &FnBody, out: &mut Vec<Name>) {
    let mut cur = body;
    loop {
        match cur {
            FnBody::VDecl { e, b, .. } => {
                if let Expr::Fap(c, _) | Expr::Pap(c, _) = e {
                    out.push(c.clone());
                }
                cur = b;
            }
            FnBody::JDecl { v, b, .. } => {
                callees(v, out);
                cur = b;
            }
            FnBody::Set { b, .. }
            | FnBody::SetTag { b, .. }
            | FnBody::USet { b, .. }
            | FnBody::SSet { b, .. }
            | FnBody::Inc { b, .. }
            | FnBody::Dec { b, .. }
            | FnBody::Del { b, .. } => cur = b,
            FnBody::Case { alts, .. } => {
                for a in alts {
                    match a {
                        Alt::Ctor(_, b) | Alt::Default(b) => callees(b, out),
                    }
                }
                return;
            }
            _ => return,
        }
    }
}

/// 收集一段 IR 中出現的所有變數與其型別。
fn collect_vars(body: &FnBody, tys: &mut HashMap<VarId, Type>) -> Result<(), String> {
    let mut cur = body;
    loop {
        match cur {
            FnBody::VDecl { x, ty, b, .. } => {
                tys.insert(*x, cl(ty)?);
                cur = b;
            }
            FnBody::JDecl { params, v, b, .. } => {
                for p in params {
                    tys.insert(p.x, cl(&p.ty)?);
                }
                collect_vars(v, tys)?;
                cur = b;
            }
            FnBody::Set { b, .. }
            | FnBody::SetTag { b, .. }
            | FnBody::USet { b, .. }
            | FnBody::SSet { b, .. }
            | FnBody::Inc { b, .. }
            | FnBody::Dec { b, .. }
            | FnBody::Del { b, .. } => cur = b,
            FnBody::Case { alts, .. } => {
                for a in alts {
                    match a {
                        Alt::Ctor(_, b) | Alt::Default(b) => collect_vars(b, tys)?,
                    }
                }
                return Ok(());
            }
            _ => return Ok(()),
        }
    }
}

/// 跨函式共用的資訊。
struct Shared<'a> {
    prog: &'a Program,
    fns: &'a HashMap<Name, FuncId>,
    rts: &'a HashMap<&'static str, FuncId>,
}

struct Lower<'a, 'b> {
    fb: FunctionBuilder<'b>,
    module: &'a mut JITModule,
    sh: &'a Shared<'a>,
    self_name: Name,
    is_const: bool,
    ret: IrType,
    params: Vec<Param>,
    header: Block,
    refs: HashMap<FuncId, FuncRef>,
    jps: HashMap<u64, (Block, Vec<Type>)>,
    case_blocks: HashMap<usize, Block>,
    /// IR 變數編號 → Cranelift Variable（0.138 的 declare_var 自行配置索引）
    vmap: HashMap<VarId, Variable>,
}

impl<'a, 'b> Lower<'a, 'b> {
    fn fref(&mut self, id: FuncId) -> FuncRef {
        if let Some(r) = self.refs.get(&id) {
            return *r;
        }
        let r = self.module.declare_func_in_func(id, self.fb.func);
        self.refs.insert(id, r);
        r
    }

    fn call_id(&mut self, id: FuncId, args: &[Value]) -> Option<Value> {
        let r = self.fref(id);
        let inst = self.fb.ins().call(r, args);
        self.fb.inst_results(inst).first().copied()
    }

    /// 呼叫執行期輔助函式；沒有回傳值時回傳 None。
    fn rt(&mut self, name: &str, args: &[Value]) -> Option<Value> {
        let id = self.sh.rts[name];
        self.call_id(id, args)
    }

    fn rt_val(&mut self, name: &str, args: &[Value]) -> Value {
        match self.rt(name, args) {
            Some(v) => v,
            None => self.fb.ins().iconst(types::I64, 0),
        }
    }

    /// 回傳型別的預設值（錯誤路徑用；呼叫端在檢查旗標後不會檢視它）。
    fn default_ret(&mut self) -> Value {
        if is_obj(&self.ret) {
            return self.fb.ins().iconst(types::I64, 1); // box(0)
        }
        let ty = cl(&self.ret).unwrap_or(types::I64);
        zero_of(&mut self.fb, ty)
    }

    /// 呼叫之後檢查錯誤旗標。
    /// 有錯誤時：若從這裡到下一個 `case[EStateM.Result]` 的路徑只有直線程式碼，就跳到那個 case，
    /// 並以具體化的 IO 錯誤作為 scrutinee（讓 try/catch 能攔截）；否則立即回傳預設值（向上傳播）。
    fn check_call(&mut self, v: Value, b: &FnBody) -> Value {
        let target = find_error_target(b);
        let ty = self.fb.func.dfg.value_type(v);
        let p = self.rt_val("pending", &[]);
        let errb = self.fb.create_block();
        let okb = self.fb.create_block();
        let join = self.fb.create_block();
        self.fb.append_block_param(join, ty);
        self.fb.ins().brif(p, errb, &[], okb, &[]);
        self.fb.switch_to_block(errb);
        match target {
            Some((cidx, node)) => {
                let blk = self.case_block(node);
                let c = self.fb.ins().iconst(types::I64, cidx as i64);
                let e = self.rt_val("take_io_error", &[c]);
                self.fb.ins().jump(blk, &[e.into()]);
            }
            None => {
                let d = self.default_ret();
                self.fb.ins().return_(&[d]);
            }
        }
        self.fb.switch_to_block(okb);
        self.fb.ins().jump(join, &[v.into()]);
        self.fb.switch_to_block(join);
        self.fb.block_params(join)[0]
    }

    /// `case[EStateM.Result]` 節點的分派區塊（參數為 scrutinee）。正常路徑與錯誤路徑都會跳到這裡。
    fn case_block(&mut self, node: &FnBody) -> Block {
        let key = node as *const FnBody as usize;
        if let Some(b) = self.case_blocks.get(&key) {
            return *b;
        }
        let blk = self.fb.create_block();
        self.fb.append_block_param(blk, types::I64);
        self.case_blocks.insert(key, blk);
        blk
    }

    /// 執行期發現的錯誤（例如不可達的分支）：設定旗標並回傳。
    fn raise_and_return(&mut self, msg: &str) {
        let bytes: &'static [u8] = Box::leak(msg.as_bytes().to_vec().into_boxed_slice());
        let ptr = self.fb.ins().iconst(types::I64, bytes.as_ptr() as i64);
        let len = self.fb.ins().iconst(types::I64, bytes.len() as i64);
        self.rt("fail", &[ptr, len]);
        let d = self.default_ret();
        self.fb.ins().return_(&[d]);
    }

    /// 內嵌的 inc：純量跳過；持久物件（rc = 0）不變；否則直接加到計數上。
    fn emit_inc(&mut self, v: Value, n: u64) {
        let cont = self.fb.create_block();
        let chk = self.fb.create_block();
        let upd = self.fb.create_block();
        let low = self.fb.ins().band_imm_s(v, 1);
        self.fb.ins().brif(low, cont, &[], chk, &[]);
        self.fb.switch_to_block(chk);
        let rc = self.load_at(types::I32, v, 0);
        let pos = self.fb.ins().icmp_imm_s(IntCC::SignedGreaterThan, rc, 0);
        self.fb.ins().brif(pos, upd, &[], cont, &[]);
        self.fb.switch_to_block(upd);
        let nrc = self.fb.ins().iadd_imm_s(rc, n as i64);
        self.store_at(nrc, v, 0);
        self.fb.ins().jump(cont, &[]);
        self.fb.switch_to_block(cont);
    }

    /// 內嵌的 dec：rc > 1 時減一；rc == 1 時交給執行期釋放；純量與持久物件不動。
    fn emit_dec(&mut self, v: Value) {
        let cont = self.fb.create_block();
        let chk = self.fb.create_block();
        let c2 = self.fb.create_block();
        let dec1 = self.fb.create_block();
        let slow = self.fb.create_block();
        let low = self.fb.ins().band_imm_s(v, 1);
        self.fb.ins().brif(low, cont, &[], chk, &[]);
        self.fb.switch_to_block(chk);
        let rc = self.load_at(types::I32, v, 0);
        let gt1 = self.fb.ins().icmp_imm_s(IntCC::SignedGreaterThan, rc, 1);
        self.fb.ins().brif(gt1, dec1, &[], c2, &[]);
        self.fb.switch_to_block(dec1);
        let nrc = self.fb.ins().iadd_imm_s(rc, -1);
        self.store_at(nrc, v, 0);
        self.fb.ins().jump(cont, &[]);
        self.fb.switch_to_block(c2);
        let eq1 = self.fb.ins().icmp_imm_s(IntCC::Equal, rc, 1);
        self.fb.ins().brif(eq1, slow, &[], cont, &[]);
        self.fb.switch_to_block(slow);
        self.rt("dec", &[v]);
        self.fb.ins().jump(cont, &[]);
        self.fb.switch_to_block(cont);
    }

    fn use_var(&mut self, x: VarId) -> Value {
        let v = self.vmap[&x];
        self.fb.use_var(v)
    }

    fn arg(&mut self, a: &Arg) -> Value {
        match a {
            Arg::Var(x) => self.use_var(*x),
            Arg::Irrelevant => self.fb.ins().iconst(types::I64, 1),
        }
    }

    fn arg_vals(&mut self, args: &[Arg]) -> Vec<Value> {
        args.iter().map(|a| self.arg(a)).collect()
    }

    fn store_at(&mut self, v: Value, base: Value, off: u64) {
        self.fb.ins().store(MemFlagsData::trusted(), v, base, off as i32);
    }

    fn load_at(&mut self, ty: Type, base: Value, off: u64) -> Value {
        self.fb.ins().load(ty, MemFlagsData::trusted(), base, off as i32)
    }

    fn run(&mut self, body: &FnBody) -> Result<(), String> {
        let mut tys: HashMap<VarId, Type> = HashMap::new();
        for p in &self.params {
            tys.insert(p.x, cl(&p.ty)?);
        }
        collect_vars(body, &mut tys)?;
        // 依變數編號排序宣告（0.138 的 declare_var 依宣告順序配置 Variable 索引）
        let mut sorted: Vec<(VarId, Type)> = tys.iter().map(|(x, t)| (*x, *t)).collect();
        sorted.sort_by_key(|(x, _)| *x);
        for (x, t) in sorted {
            let v = self.fb.declare_var(t);
            self.vmap.insert(x, v);
        }

        let entry = self.fb.create_block();
        self.fb.append_block_params_for_function_params(entry);
        self.fb.switch_to_block(entry);
        let arg_vals: Vec<Value> = self.fb.block_params(entry).to_vec();

        self.header = self.fb.create_block();
        let ptys: Vec<Type> = self.params.iter().map(|p| cl(&p.ty)).collect::<Result<_, _>>()?;
        for t in &ptys {
            self.fb.append_block_param(self.header, *t);
        }
        let ba: Vec<BlockArg> = arg_vals.iter().map(|v| BlockArg::Value(*v)).collect();
        self.fb.ins().jump(self.header, &ba);
        self.fb.switch_to_block(self.header);
        let hv: Vec<Value> = self.fb.block_params(self.header).to_vec();
        for (i, v) in hv.into_iter().enumerate() {
            let x = self.params[i].x;
            self.fb.def_var(self.vmap[&x], v);
        }

        self.lower_body(body)?;
        self.fb.seal_all_blocks();
        Ok(())
    }

    fn lower_body(&mut self, body: &FnBody) -> Result<(), String> {
        match body {
            FnBody::VDecl { x, ty, e, b } => {
                // 自我尾呼叫：改成跳回函式開頭
                if let (Expr::Fap(c, args), FnBody::Ret(Arg::Var(r))) = (e, b.as_ref()) {
                    if r == x && *c == self.self_name && !self.is_const && args.len() == self.params.len() {
                        let vals: Vec<BlockArg> = self.arg_vals(args).iter().map(|v| BlockArg::Value(*v)).collect();
                        let h = self.header;
                        self.fb.ins().jump(h, &vals);
                        return Ok(());
                    }
                }
                let mut v = self.lower_expr(e, ty)?;
                if matches!(e, Expr::Fap(..) | Expr::Ap(..)) {
                    v = self.check_call(v, b);
                }
                self.fb.def_var(self.vmap[x], v);
                self.lower_body(b)
            }
            FnBody::JDecl { j, params, v, b } => {
                let tys: Vec<Type> = params.iter().map(|p| cl(&p.ty)).collect::<Result<_, _>>()?;
                let jb = self.fb.create_block();
                for t in &tys {
                    self.fb.append_block_param(jb, *t);
                }
                self.jps.insert(*j, (jb, tys));
                self.lower_body(b)?;
                self.fb.switch_to_block(jb);
                let pv: Vec<Value> = self.fb.block_params(jb).to_vec();
                for (p, val) in params.iter().zip(pv) {
                    self.fb.def_var(self.vmap[&p.x], val);
                }
                self.lower_body(v)
            }
            FnBody::Set { x, i, y, b } => {
                let p = self.use_var(*x);
                let w = self.arg(y);
                self.store_at(w, p, 8 + 8 * i);
                self.lower_body(b)
            }
            FnBody::SetTag { x, cidx, b } => {
                let p = self.use_var(*x);
                let c = self.fb.ins().iconst(types::I8, *cidx as i64);
                self.store_at(c, p, 7);
                self.lower_body(b)
            }
            FnBody::USet { x, i, y, b } => {
                let p = self.use_var(*x);
                let w = self.use_var(*y);
                self.store_at(w, p, 8 + 8 * i);
                self.lower_body(b)
            }
            FnBody::SSet { x, i, offset, y, b, .. } => {
                let p = self.use_var(*x);
                let w = self.use_var(*y);
                self.store_at(w, p, 8 + 8 * i + offset);
                self.lower_body(b)
            }
            FnBody::Inc { x, n, b, .. } => {
                let v = self.use_var(*x);
                self.emit_inc(v, *n);
                self.lower_body(b)
            }
            FnBody::Dec { x, b, .. } => {
                let v = self.use_var(*x);
                self.emit_dec(v);
                self.lower_body(b)
            }
            FnBody::Del { x, b } => {
                let v = self.use_var(*x);
                // 第二個參數：所在函式名（除錯模式下錯誤的 del 會印出來）
                let name: &'static str = Box::leak(format!("{}\0", self.self_name).into_boxed_str());
                let w = self.fb.ins().iconst(types::I64, name.as_ptr() as i64);
                self.rt("del", &[v, w]);
                self.lower_body(b)
            }
            FnBody::Case { tid, x, xty, alts }
                if tid.to_string() == "EStateM.Result" || io_result_error_cidx(alts).is_some() =>
            {
                let blk = self.case_block(body);
                let cur = self.use_var(*x);
                self.fb.ins().jump(blk, &[cur.into()]);
                self.fb.switch_to_block(blk);
                let scrut = self.fb.block_params(blk)[0];
                self.fb.def_var(self.vmap[x], scrut);
                self.lower_case(*x, xty, alts)
            }
            FnBody::Case { x, xty, alts, .. } => self.lower_case(*x, xty, alts),
            FnBody::Ret(a) => {
                let v = self.arg(a);
                self.fb.ins().return_(&[v]);
                Ok(())
            }
            FnBody::Jmp(j, ys) => {
                let (jb, _) = self
                    .jps
                    .get(j)
                    .cloned()
                    .ok_or_else(|| format!("未宣告的 join point block_{j}"))?;
                let vals: Vec<BlockArg> = self.arg_vals(ys).iter().map(|v| BlockArg::Value(*v)).collect();
                self.fb.ins().jump(jb, &vals);
                Ok(())
            }
            FnBody::Unreachable => {
                self.raise_and_return("執行到不可達的程式碼（unreachable）");
                Ok(())
            }
        }
    }

    fn lower_case(&mut self, x: VarId, xty: &IrType, alts: &[Alt]) -> Result<(), String> {
        let xv = self.use_var(x);
        let tag: Value = if is_obj(xty) {
            // 裝箱純量：標籤即值；否則讀取標頭的 tag 欄位
            let join = self.fb.create_block();
            self.fb.append_block_param(join, types::I64);
            let sc = self.fb.create_block();
            let ob = self.fb.create_block();
            let low = self.fb.ins().band_imm_s(xv, 1);
            self.fb.ins().brif(low, sc, &[], ob, &[]);
            self.fb.switch_to_block(sc);
            let t1 = self.fb.ins().ushr_imm_s(xv, 1);
            self.fb.ins().jump(join, &[t1.into()]);
            self.fb.switch_to_block(ob);
            let t8 = self.load_at(types::I8, xv, 7);
            let t2 = self.fb.ins().uextend(types::I64, t8);
            self.fb.ins().jump(join, &[t2.into()]);
            self.fb.switch_to_block(join);
            self.fb.block_params(join)[0]
        } else {
            let t = cl(xty)?;
            if t == types::I64 {
                xv
            } else {
                self.fb.ins().uextend(types::I64, xv)
            }
        };

        let mut default: Option<&FnBody> = None;
        for alt in alts {
            match alt {
                Alt::Ctor(info, body) => {
                    let yes = self.fb.create_block();
                    let no = self.fb.create_block();
                    let c = self.fb.ins().icmp_imm_s(IntCC::Equal, tag, info.cidx as i64);
                    self.fb.ins().brif(c, yes, &[], no, &[]);
                    self.fb.switch_to_block(yes);
                    self.lower_body(body)?;
                    self.fb.switch_to_block(no);
                }
                Alt::Default(body) => default = Some(body),
            }
        }
        match default {
            Some(body) => self.lower_body(body),
            None => {
                self.raise_and_return("case 沒有符合的分支");
                Ok(())
            }
        }
    }

    fn lower_expr(&mut self, e: &Expr, ty: &IrType) -> Result<Value, String> {
        let i = types::I64;
        Ok(match e {
            Expr::Ctor(info, args) => {
                if info.size == 0 && info.usize == 0 && info.ssize == 0 {
                    // 沒有欄位的建構子是裝箱純量
                    self.fb.ins().iconst(i, rt::box_nat(info.cidx) as i64)
                } else {
                    let tag = self.fb.ins().iconst(i, info.cidx as i64);
                    let nobj = self.fb.ins().iconst(i, info.size as i64);
                    let ssz = self.fb.ins().iconst(i, (info.usize * 8 + info.ssize) as i64);
                    let p = self.rt_val("alloc_ctor", &[tag, nobj, ssz]);
                    for (k, a) in args.iter().enumerate() {
                        let v = self.arg(a);
                        self.store_at(v, p, 8 + 8 * k as u64);
                    }
                    p
                }
            }
            Expr::Reset(n, x) => {
                let v = self.use_var(*x);
                let k = self.fb.ins().iconst(i, *n as i64);
                self.rt_val("reset", &[v, k])
            }
            Expr::Reuse { x, info, update_header, args } => {
                let v = self.use_var(*x);
                let tag = self.fb.ins().iconst(i, info.cidx as i64);
                let nobj = self.fb.ins().iconst(i, info.size as i64);
                let ssz = self.fb.ins().iconst(i, (info.usize * 8 + info.ssize) as i64);
                let upd = self.fb.ins().iconst(i, *update_header as i64);
                let p = self.rt_val("reuse", &[v, tag, nobj, ssz, upd]);
                for (k, a) in args.iter().enumerate() {
                    let w = self.arg(a);
                    self.store_at(w, p, 8 + 8 * k as u64);
                }
                p
            }
            Expr::Proj(k, x) | Expr::UProj(k, x) => {
                let p = self.use_var(*x);
                self.load_at(i, p, 8 + 8 * k)
            }
            Expr::SProj(n, off, x) => {
                let p = self.use_var(*x);
                let t = cl(ty)?;
                self.load_at(t, p, 8 + 8 * n + off)
            }
            Expr::Fap(c, args) => {
                let vals = self.arg_vals(args);
                let id = *self
                    .sh
                    .fns
                    .get(c)
                    .ok_or_else(|| format!("未編譯的宣告: {c}"))?;
                // 常數（無參數）呼叫的是取值函式，參數為空，正好符合
                self.call_id(id, &vals).ok_or_else(|| format!("{c}: 沒有回傳值"))?
            }
            Expr::Pap(c, args) => {
                let id = *self
                    .sh
                    .fns
                    .get(c)
                    .ok_or_else(|| format!("未編譯的宣告: {c}"))?;
                let arity = self
                    .sh
                    .prog
                    .get(c)
                    .map(|d| d.params.len())
                    .ok_or_else(|| format!("找不到宣告: {c}"))?;
                let r = self.fref(id);
                let addr = self.fb.ins().func_addr(i, r);
                let ar = self.fb.ins().iconst(i, arity as i64);
                let nf = self.fb.ins().iconst(i, args.len() as i64);
                let clo = self.rt_val("closure", &[addr, ar, nf]);
                for (k, a) in args.iter().enumerate() {
                    let v = self.arg(a);
                    self.store_at(v, clo, 24 + 8 * k as u64);
                }
                clo
            }
            Expr::Ap(x, args) => {
                let f = self.use_var(*x);
                let vals = self.arg_vals(args);
                let n = vals.len().max(1) as u32;
                let slot = self
                    .fb
                    .create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 8 * n, 0));
                let base = self.fb.ins().stack_addr(i, slot, 0);
                for (k, v) in vals.iter().enumerate() {
                    self.store_at(*v, base, 8 * k as u64);
                }
                let cnt = self.fb.ins().iconst(i, vals.len() as i64);
                self.rt_val("apply", &[f, cnt, base])
            }
            Expr::Box(src, x) => {
                let v = self.use_var(*x);
                match src {
                    IrType::UInt8 | IrType::UInt16 | IrType::UInt32 => {
                        let e64 = self.fb.ins().uextend(i, v);
                        let sh = self.fb.ins().ishl_imm_s(e64, 1);
                        self.fb.ins().bor_imm_s(sh, 1)
                    }
                    IrType::UInt64 | IrType::USize => self.rt_val("box_u64", &[v]),
                    IrType::Float => self.rt_val("box_f64", &[v]),
                    IrType::Float32 => self.rt_val("box_f32", &[v]),
                    _ => v,
                }
            }
            Expr::Unbox(x) => {
                let v = self.use_var(*x);
                match ty {
                    IrType::UInt8 | IrType::UInt16 | IrType::UInt32 => {
                        let sh = self.fb.ins().ushr_imm_s(v, 1);
                        self.fb.ins().ireduce(cl(ty)?, sh)
                    }
                    IrType::UInt64 | IrType::USize => self.rt_val("unbox_u64", &[v]),
                    IrType::Float => self.rt("unbox_f64", &[v]).ok_or("unbox_f64")?,
                    IrType::Float32 => self.rt("unbox_f32", &[v]).ok_or("unbox_f32")?,
                    _ => v,
                }
            }
            Expr::Lit(LitVal::Num(n)) => {
                if is_obj(ty) {
                    match n.to_u64() {
                        Some(v) if v <= rt::MAX_SMALL_NAT => self.fb.ins().iconst(i, rt::box_nat(v) as i64),
                        _ => {
                            // 大數：limb 永久保存，執行期建立大數物件
                            let limbs: &'static [u64] = Box::leak(n.to_u64_digits().into_boxed_slice());
                            let ptr = self.fb.ins().iconst(i, limbs.as_ptr() as i64);
                            let len = self.fb.ins().iconst(i, limbs.len() as i64);
                            self.rt_val("mk_big", &[ptr, len])
                        }
                    }
                } else {
                    let v = n.to_u64().ok_or("標量字面值超過 64 位元")?;
                    self.fb.ins().iconst(cl(ty)?, v as i64)
                }
            }
            Expr::Lit(LitVal::Str(s)) => {
                // 字串常數的位元組永久保存（程式碼產生時配置，不釋放）
                let bytes: &'static [u8] = Box::leak(s.as_bytes().to_vec().into_boxed_slice());
                let ptr = self.fb.ins().iconst(i, bytes.as_ptr() as i64);
                let len = self.fb.ins().iconst(i, bytes.len() as i64);
                self.rt_val("mk_string", &[ptr, len])
            }
            Expr::IsShared(x) => {
                let v = self.use_var(*x);
                let r = self.rt_val("is_shared", &[v]);
                self.fb.ins().ireduce(types::I8, r)
            }
        })
    }
}

/// 定義一個函式本體（一般函式，或常數的取值本體）。
#[allow(clippy::too_many_arguments)]
fn define_body(
#[allow(clippy::too_many_arguments)]
    module: &mut JITModule,
    ctx: &mut Context,
    fbctx: &mut FunctionBuilderContext,
    sh: &Shared,
    name: &Name,
    params: &[Param],
    result: &IrType,
    body: &FnBody,
    id: FuncId,
    is_const: bool,
) -> Result<(), String> {
    ctx.func.signature = signature(module, params, result)?;
    {
        let fb = FunctionBuilder::new(&mut ctx.func, fbctx);
        let mut l = Lower {
            fb,
            module: &mut *module,
            sh,
            self_name: name.clone(),
            is_const,
            ret: result.clone(),
            params: params.to_vec(),
            header: Block::from_u32(0),
            refs: HashMap::new(),
            jps: HashMap::new(),
            case_blocks: HashMap::new(),
            vmap: HashMap::new(),
        };
        l.run(body).map_err(|e| format!("{name}: {e}"))?;
        l.fb.finalize(module.target_config());
    }
    module
        .define_function(id, ctx)
        .map_err(|e| format!("{name}: 編譯失敗: {e:?}"))?;
    module.clear_context(ctx);
    Ok(())
}

/// 定義常數的取值函式：第一次呼叫時計算、快取，並把結果標記為持久。
fn define_getter(
    module: &mut JITModule,
    ctx: &mut Context,
    fbctx: &mut FunctionBuilderContext,
    sh: &Shared,
    result: &IrType,
    id: FuncId,
    body_id: FuncId,
) -> Result<(), String> {
    let i = types::I64;
    let t = cl(result)?;
    ctx.func.signature = signature(module, &[], result)?;
    let val_cell: &'static mut u64 = Box::leak(Box::new(0u64));
    let flag_cell: &'static mut u64 = Box::leak(Box::new(0u64));
    let val_addr = val_cell as *mut u64 as i64;
    let flag_addr = flag_cell as *mut u64 as i64;
    let obj = is_obj(result);
    {
        let mut fb = FunctionBuilder::new(&mut ctx.func, fbctx);
        let entry = fb.create_block();
        let done = fb.create_block();
        fb.append_block_param(done, t);
        let comp = fb.create_block();
        fb.switch_to_block(entry);
        // 多執行緒（Task）可能同時第一次取值：先讀旗標、fence（acquire）後才讀值；
        // 寫入端先寫值、fence（release）後才設旗標。兩個執行緒同時計算時各自得到有效值
        //（值已標為永久物件，晚到的那份只是不被快取）。
        let fa = fb.ins().iconst(i, flag_addr);
        let flag = fb.ins().load(i, MemFlagsData::trusted(), fa, 0);
        let va = fb.ins().iconst(i, val_addr);
        let hit = fb.create_block();
        fb.ins().brif(flag, hit, &[], comp, &[]);

        fb.switch_to_block(hit);
        fb.ins().fence();
        let cached = fb.ins().load(t, MemFlagsData::trusted(), va, 0);
        fb.ins().jump(done, &[cached.into()]);

        fb.switch_to_block(comp);
        let bref = module.declare_func_in_func(body_id, fb.func);
        let inst = fb.ins().call(bref, &[]);
        let v = fb.inst_results(inst)[0];
        // 本體失敗時不快取，直接把錯誤往上回傳
        let pr = sh.rts["pending"];
        let pref = module.declare_func_in_func(pr, fb.func);
        let pinst = fb.ins().call(pref, &[]);
        let pend = fb.inst_results(pinst)[0];
        let errb = fb.create_block();
        let okb = fb.create_block();
        fb.ins().brif(pend, errb, &[], okb, &[]);
        fb.switch_to_block(errb);
        let dflt = if obj { fb.ins().iconst(i, 1) } else { zero_of(&mut fb, t) };
        fb.ins().return_(&[dflt]);
        fb.switch_to_block(okb);
        if obj {
            let mp = sh.rts["mark_persistent"];
            let r = module.declare_func_in_func(mp, fb.func);
            fb.ins().call(r, &[v]);
        }
        fb.ins().store(MemFlagsData::trusted(), v, va, 0);
        fb.ins().fence();
        let one = fb.ins().iconst(i, 1);
        fb.ins().store(MemFlagsData::trusted(), one, fa, 0);
        fb.ins().jump(done, &[v.into()]);

        fb.switch_to_block(done);
        let r = fb.block_params(done)[0];
        fb.ins().return_(&[r]);
        fb.seal_all_blocks();
        fb.finalize(module.target_config());
    }
    module
        .define_function(id, ctx)
        .map_err(|e| format!("取值函式編譯失敗: {e:?}"))?;
    module.clear_context(ctx);
    Ok(())
}

/// 嚴格編譯：若有未實作的外部函式，回傳錯誤並列出名稱（不會等到執行時才失敗）。
pub fn compile(prog: &Program, roots: &[Name]) -> Result<Compiled, String> {
    compile_native(prog, roots, &HashMap::new())
}

/// 編譯，並把 `native` 中的符號位址（來自 dlsym 的 dylib）當作外部函式實作。
pub fn compile_native(
    prog: &Program,
    roots: &[Name],
    native: &HashMap<String, usize>,
) -> Result<Compiled, String> {
    compile_with(prog, roots, false, native)
}

/// 寬鬆編譯：未實作的外部函式變成 stub，被呼叫時才設定「未實作」的執行期錯誤。
pub fn compile_lenient(prog: &Program, roots: &[Name]) -> Result<Compiled, String> {
    compile_with(prog, roots, true, &HashMap::new())
}

fn compile_with(
    prog: &Program,
    roots: &[Name],
    lenient: bool,
    native: &HashMap<String, usize>,
) -> Result<Compiled, String> {
    // 1. 收集可達宣告
    let mut order: Vec<Name> = Vec::new();
    let mut seen: HashSet<Name> = HashSet::new();
    let mut queue: VecDeque<Name> = roots.iter().cloned().collect();
    let mut missing: Vec<String> = Vec::new();
    while let Some(n) = queue.pop_front() {
        if !seen.insert(n.clone()) {
            continue;
        }
        let decl = prog.get(&n).ok_or_else(|| format!("找不到 IR 宣告: {n}"))?;
        match &decl.kind {
            DeclKind::Extern => {
                if ext::lookup(&n.to_string()).is_none() && !native.contains_key(&n.to_string()) {
                    missing.push(n.to_string());
                }
            }
            DeclKind::Fn(body) => {
                let mut cs = Vec::new();
                callees(body, &mut cs);
                queue.extend(cs);
            }
        }
        order.push(n);
    }
    if !missing.is_empty() && !lenient {
        return Err(format!("缺少外部函式實作: {}", missing.join(", ")));
    }
    let stubs: HashSet<Name> = order
        .iter()
        .filter(|n| {
            matches!(prog.get(n).map(|d| &d.kind), Some(DeclKind::Extern))
                && ext::lookup(&n.to_string()).is_none()
                && !native.contains_key(&n.to_string())
        })
        .cloned()
        .collect();

    // 2. JIT 模組與符號表
    let mut flags = settings::builder();
    flags.set("use_colocated_libcalls", "false").map_err(|e| e.to_string())?;
    flags.set("is_pic", "false").map_err(|e| e.to_string())?;
    let isa = cranelift_native::builder()
        .map_err(|e| e.to_string())?
        .finish(settings::Flags::new(flags))
        .map_err(|e| e.to_string())?;
    let mut jb = JITBuilder::with_isa(isa, cranelift_module::default_libcall_names());
    let helpers = rt_helpers();
    for h in &helpers {
        jb.symbol(format!("rt:{}", h.name), h.ptr as *const u8);
    }
    let mut externs: HashMap<Name, usize> = HashMap::new();
    for n in &order {
        if prog.get(n).is_some_and(|d| matches!(d.kind, DeclKind::Extern)) && !stubs.contains(n) {
            // 優先使用內建實作，其次 dylib（dlsym）的符號位址
            let p = match ext::lookup(&n.to_string()) {
                Some(p) => p,
                None => *native
                    .get(&n.to_string())
                    .ok_or_else(|| format!("缺少外部函式實作: {n}"))?,
            };
            jb.symbol(format!("ext:{n}"), p as *const u8);
            externs.insert(n.clone(), p);
        }
    }
    let mut module = JITModule::new(jb);

    // 3. 宣告所有函式（前向參照需要先宣告）
    let mut rts: HashMap<&'static str, FuncId> = HashMap::new();
    for h in &helpers {
        let mut sig = module.make_signature();
        for t in &h.params {
            sig.params.push(AbiParam::new(*t));
        }
        if let Some(r) = h.ret {
            sig.returns.push(AbiParam::new(r));
        }
        let id = module
            .declare_function(&format!("rt:{}", h.name), Linkage::Import, &sig)
            .map_err(|e| e.to_string())?;
        rts.insert(h.name, id);
    }
    let mut fns: HashMap<Name, FuncId> = HashMap::new();
    let mut bodies: HashMap<Name, FuncId> = HashMap::new();
    for n in &order {
        let decl = prog.get(n).expect("已檢查");
        let sig = signature(&module, &decl.params, &decl.result)?;
        let id = match &decl.kind {
            DeclKind::Extern if stubs.contains(n) => module
                .declare_function(&format!("stub:{n}"), Linkage::Local, &sig)
                .map_err(|e| e.to_string())?,
            DeclKind::Extern => module
                .declare_function(&format!("ext:{n}"), Linkage::Import, &sig)
                .map_err(|e| e.to_string())?,
            DeclKind::Fn(_) if decl.params.is_empty() => {
                let bid = module
                    .declare_function(&format!("body:{n}"), Linkage::Local, &sig)
                    .map_err(|e| e.to_string())?;
                bodies.insert(n.clone(), bid);
                module
                    .declare_function(&format!("get:{n}"), Linkage::Local, &sig)
                    .map_err(|e| e.to_string())?
            }
            DeclKind::Fn(_) => module
                .declare_function(&format!("fn:{n}"), Linkage::Local, &sig)
                .map_err(|e| e.to_string())?,
        };
        fns.insert(n.clone(), id);
    }

    // 4. 定義函式本體
    let shared = Shared {
        prog,
        fns: &fns,
        rts: &rts,
    };
    let mut ctx = module.make_context();
    let mut fbctx = FunctionBuilderContext::new();
    for n in &order {
        let decl = prog.get(n).expect("已檢查");
        if stubs.contains(n) {
            define_stub(&mut module, &mut ctx, &mut fbctx, n, &decl.params, &decl.result, fns[n], &rts)?;
            continue;
        }
        let DeclKind::Fn(body) = &decl.kind else { continue };
        if decl.params.is_empty() {
            let bid = bodies[n];
            define_body(&mut module, &mut ctx, &mut fbctx, &shared, n, &decl.params, &decl.result, body, bid, true)?;
            define_getter(&mut module, &mut ctx, &mut fbctx, &shared, &decl.result, fns[n], bid)?;
        } else {
            define_body(
                &mut module,
                &mut ctx,
                &mut fbctx,
                &shared,
                n,
                &decl.params,
                &decl.result,
                body,
                fns[n],
                false,
            )?;
        }
    }

    module.finalize_definitions().map_err(|e| e.to_string())?;
    Ok(Compiled { module, fns, externs })
}

/// 回傳從 `roots` 可達、但尚未實作的外部函式名稱（不編譯）。
pub fn unimplemented_externs(prog: &Program, roots: &[Name]) -> Vec<String> {
    let mut seen: HashSet<Name> = HashSet::new();
    let mut queue: VecDeque<Name> = roots.iter().cloned().collect();
    let mut missing: Vec<String> = Vec::new();
    while let Some(n) = queue.pop_front() {
        if !seen.insert(n.clone()) {
            continue;
        }
        let Some(decl) = prog.get(&n) else {
            missing.push(format!("{n}（找不到）"));
            continue;
        };
        match &decl.kind {
            DeclKind::Extern => {
                if ext::lookup(&n.to_string()).is_none() {
                    missing.push(n.to_string());
                }
            }
            DeclKind::Fn(body) => {
                let mut cs = Vec::new();
                callees(body, &mut cs);
                queue.extend(cs);
            }
        }
    }
    missing
}

/// 未實作外部函式的 stub：被呼叫時設定執行期錯誤並回傳預設值。
#[allow(clippy::too_many_arguments)]
fn define_stub(
    module: &mut JITModule,
    ctx: &mut Context,
    fbctx: &mut FunctionBuilderContext,
    name: &Name,
    params: &[Param],
    result: &IrType,
    id: FuncId,
    rts: &HashMap<&'static str, FuncId>,
) -> Result<(), String> {
    ctx.func.signature = signature(module, params, result)?;
    let msg = format!("未實作的外部函式: {name}");
    {
        let mut fb = FunctionBuilder::new(&mut ctx.func, fbctx);
        let entry = fb.create_block();
        fb.append_block_params_for_function_params(entry);
        fb.switch_to_block(entry);
        let bytes: &'static [u8] = Box::leak(msg.into_bytes().into_boxed_slice());
        let ptr = fb.ins().iconst(types::I64, bytes.as_ptr() as i64);
        let len = fb.ins().iconst(types::I64, bytes.len() as i64);
        let fr = module.declare_func_in_func(rts["fail"], fb.func);
        fb.ins().call(fr, &[ptr, len]);
        let d = if is_obj(result) {
            fb.ins().iconst(types::I64, 1)
        } else {
            zero_of(&mut fb, cl(result)?)
        };
        fb.ins().return_(&[d]);
        fb.seal_all_blocks();
        fb.finalize(module.target_config());
    }
    module
        .define_function(id, ctx)
        .map_err(|e| format!("stub 編譯失敗: {e:?}"))?;
    module.clear_context(ctx);
    Ok(())
}

/// 收集一段 IR 的變數使用（用於判斷錯誤路徑是否安全）。
fn uses_in_expr(e: &Expr, out: &mut HashSet<VarId>) {
    let arg = |a: &Arg, out: &mut HashSet<VarId>| {
        if let Arg::Var(x) = a {
            out.insert(*x);
        }
    };
    match e {
        Expr::Ctor(_, ys) | Expr::Fap(_, ys) | Expr::Pap(_, ys) => ys.iter().for_each(|a| arg(a, out)),
        Expr::Reuse { x, args, .. } => {
            out.insert(*x);
            args.iter().for_each(|a| arg(a, out));
        }
        Expr::Ap(x, ys) => {
            out.insert(*x);
            ys.iter().for_each(|a| arg(a, out));
        }
        Expr::Reset(_, x) | Expr::Proj(_, x) | Expr::UProj(_, x) | Expr::SProj(_, _, x) => {
            out.insert(*x);
        }
        Expr::Box(_, x) | Expr::Unbox(x) | Expr::IsShared(x) => {
            out.insert(*x);
        }
        Expr::Lit(_) => {}
    }
}

fn uses_in_body(body: &FnBody, out: &mut HashSet<VarId>) {
    let mut cur = body;
    loop {
        match cur {
            FnBody::VDecl { e, b, .. } => {
                uses_in_expr(e, out);
                cur = b;
            }
            FnBody::JDecl { v, b, .. } => {
                uses_in_body(v, out);
                cur = b;
            }
            FnBody::Set { x, y, b, .. } => {
                out.insert(*x);
                if let Arg::Var(y) = y {
                    out.insert(*y);
                }
                cur = b;
            }
            FnBody::SetTag { x, b, .. } | FnBody::Inc { x, b, .. } | FnBody::Dec { x, b, .. } | FnBody::Del { x, b } => {
                out.insert(*x);
                cur = b;
            }
            FnBody::USet { x, y, b, .. } | FnBody::SSet { x, y, b, .. } => {
                out.insert(*x);
                out.insert(*y);
                cur = b;
            }
            FnBody::Case { x, alts, .. } => {
                out.insert(*x);
                for a in alts {
                    match a {
                        Alt::Ctor(_, b) | Alt::Default(b) => uses_in_body(b, out),
                    }
                }
                return;
            }
            FnBody::Ret(a) => {
                if let Arg::Var(x) = a {
                    out.insert(*x);
                }
                return;
            }
            FnBody::Jmp(_, ys) => {
                for a in ys {
                    if let Arg::Var(x) = a {
                        out.insert(*x);
                    }
                }
                return;
            }
            FnBody::Unreachable => return,
        }
    }
}

/// 判斷 case 的分支是否為 IO 結果的分派（4.22 的 `EStateM.Result` 或 4.36 的 `EST.Out`），
/// 回傳 error 分支的建構子編號。
fn io_result_error_cidx(alts: &[Alt]) -> Option<u64> {
    alts.iter().find_map(|a| match a {
        Alt::Ctor(info, _) => {
            let n = info.name.to_string();
            (n.ends_with(".error")
                && (n.starts_with("EStateM.Result") || n.starts_with("EST.Out")))
            .then_some(info.cidx)
        }
        Alt::Default(_) => None,
    })
}

/// 從呼叫之後的程式碼 `b` 找出錯誤的目標：下一個 IO 結果的 case。
/// 路徑上只允許直線程式碼；若 case 的分支使用了路徑上定義的變數，回傳 None（不攔截）。
fn find_error_target(b: &FnBody) -> Option<(u64, &FnBody)> {
    let mut defined: HashSet<VarId> = HashSet::new();
    let mut cur = b;
    loop {
        match cur {
            FnBody::VDecl { x, b: nb, .. } => {
                defined.insert(*x);
                cur = nb;
            }
            FnBody::Inc { b: nb, .. }
            | FnBody::Dec { b: nb, .. }
            | FnBody::Del { b: nb, .. }
            | FnBody::Set { b: nb, .. }
            | FnBody::SetTag { b: nb, .. }
            | FnBody::USet { b: nb, .. }
            | FnBody::SSet { b: nb, .. } => cur = nb,
            FnBody::Case { x, alts, .. } => {
                let cidx = io_result_error_cidx(alts)?;
                // scrutinee 由錯誤路徑重新提供，不算「被跳過的定義」
                defined.remove(x);
                let mut used = HashSet::new();
                for a in alts {
                    match a {
                        Alt::Ctor(_, body) | Alt::Default(body) => uses_in_body(body, &mut used),
                    }
                }
                if used.iter().any(|u| defined.contains(u)) {
                    return None;
                }
                return Some((cidx, cur));
            }
            _ => return None,
        }
    }
}
