//! Cranelift JIT：把 Cranelift IR 編譯成機器碼，直接載入記憶體執行。
//!
//! 流程：
//! 1. `FunctionBuilder` 建立 Cranelift IR（基本區塊、指令、區塊參數）。
//! 2. `JITModule::define_function` 交給後端產生機器碼。
//! 3. `finalize_definitions` 之後，`get_finalized_function` 給出可呼叫的位址。

use cranelift_codegen::ir::{condcodes::IntCC, types, AbiParam, InstBuilder};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_codegen::Context;
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{FuncId, Linkage, Module};

pub struct Jit {
    module: JITModule,
    ctx: Context,
    builder_ctx: FunctionBuilderContext,
}

pub type JitResult<T> = Result<T, String>;

impl Jit {
    /// 建立指向本機 ISA 的 JIT 模組。
    pub fn new() -> JitResult<Jit> {
        let mut flags = settings::builder();
        // JIT 產生的程式碼在本行程內執行，不需要位置無關碼
        flags.set("use_colocated_libcalls", "false").map_err(|e| e.to_string())?;
        flags.set("is_pic", "false").map_err(|e| e.to_string())?;
        let isa_builder = cranelift_native::builder().map_err(|e| e.to_string())?;
        let isa = isa_builder
            .finish(settings::Flags::new(flags))
            .map_err(|e| e.to_string())?;
        let builder = JITBuilder::with_isa(isa, cranelift_module::default_libcall_names());
        Ok(Jit {
            module: JITModule::new(builder),
            ctx: Context::new(),
            builder_ctx: FunctionBuilderContext::new(),
        })
    }

    /// 定義 `fn(i64, i64) -> i64`：回傳 a + b。
    pub fn define_add(&mut self) -> JitResult<FuncId> {
        let mut sig = self.module.make_signature();
        sig.params.push(AbiParam::new(types::I64));
        sig.params.push(AbiParam::new(types::I64));
        sig.returns.push(AbiParam::new(types::I64));
        let id = self
            .module
            .declare_function("add", Linkage::Export, &sig)
            .map_err(|e| e.to_string())?;
        self.ctx.func.signature = sig;
        {
            let mut fb = FunctionBuilder::new(&mut self.ctx.func, &mut self.builder_ctx);
            let entry = fb.create_block();
            fb.append_block_params_for_function_params(entry);
            fb.switch_to_block(entry);
            fb.seal_block(entry);
            let a = fb.block_params(entry)[0];
            let b = fb.block_params(entry)[1];
            let r = fb.ins().iadd(a, b);
            fb.ins().return_(&[r]);
            fb.finalize(self.module.target_config());
        }
        self.finish_function(id)?;
        Ok(id)
    }

    /// 定義 `fn(i64) -> i64`：回傳 0 + 1 + … + n（n < 0 時回傳 0）。
    /// 使用迴圈（區塊參數當作迴圈變數）與條件分支。
    pub fn define_sum_to(&mut self) -> JitResult<FuncId> {
        let mut sig = self.module.make_signature();
        sig.params.push(AbiParam::new(types::I64));
        sig.returns.push(AbiParam::new(types::I64));
        let id = self
            .module
            .declare_function("sum_to", Linkage::Export, &sig)
            .map_err(|e| e.to_string())?;
        self.ctx.func.signature = sig;
        {
            let mut fb = FunctionBuilder::new(&mut self.ctx.func, &mut self.builder_ctx);

            let entry = fb.create_block();
            let header = fb.create_block();
            let body = fb.create_block();
            let exit = fb.create_block();

            // header(i, acc)：區塊參數取代 SSA 中的 phi 節點
            fb.append_block_param(header, types::I64);
            fb.append_block_param(header, types::I64);
            // exit(result)
            fb.append_block_param(exit, types::I64);

            fb.append_block_params_for_function_params(entry);
            fb.switch_to_block(entry);
            fb.seal_block(entry);
            let n = fb.block_params(entry)[0];
            let zero = fb.ins().iconst(types::I64, 0);
            fb.ins().jump(header, &[zero.into(), zero.into()]);

            fb.switch_to_block(header);
            let i = fb.block_params(header)[0];
            let acc = fb.block_params(header)[1];
            let cond = fb.ins().icmp(IntCC::SignedLessThanOrEqual, i, n);
            fb.ins().brif(cond, body, &[], exit, &[acc.into()]);

            fb.switch_to_block(body);
            fb.seal_block(body);
            let acc2 = fb.ins().iadd(acc, i);
            let i2 = fb.ins().iadd_imm_s(i, 1);
            fb.ins().jump(header, &[i2.into(), acc2.into()]);

            // header 的兩個前驅（entry 與 body）都已經確定，才能封閉
            fb.seal_block(header);

            fb.switch_to_block(exit);
            fb.seal_block(exit);
            let result = fb.block_params(exit)[0];
            fb.ins().return_(&[result]);

            fb.finalize(self.module.target_config());
        }
        self.finish_function(id)?;
        Ok(id)
    }

    /// 編譯函式，然後清空 context 以便下一個函式使用。
    fn finish_function(&mut self, id: FuncId) -> JitResult<()> {
        self.module
            .define_function(id, &mut self.ctx)
            .map_err(|e| format!("編譯失敗: {e:?}"))?;
        self.module.clear_context(&mut self.ctx);
        Ok(())
    }

    /// 把所有待定的函式載入記憶體（重定位、設定權限），之後才能呼叫。
    pub fn finalize(&mut self) -> JitResult<()> {
        self.module
            .finalize_definitions()
            .map_err(|e| e.to_string())
    }

    /// 取得已 finalize 的函式位址。
    pub fn address(&self, id: FuncId) -> *const u8 {
        self.module.get_finalized_function(id)
    }
}
