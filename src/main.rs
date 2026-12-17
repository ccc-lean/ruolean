use ruolean::ir::{decode_decl, DeclKind};
use ruolean::jit::Jit;
use ruolean::module::ModuleData;
use ruolean::olean::Olean;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

fn usage() -> ExitCode {
    eprintln!("用法:");
    eprintln!("  ruolean inspect <檔案.olean>");
    eprintln!("  ruolean ir <檔案.olean> [函式名稱前綴]");
    eprintln!("  ruolean ir-check <目錄>");
    eprintln!("  ruolean jit-demo");
    eprintln!("  ruolean run [--native <dylib>] <olean檔或目錄>... <函式名稱> [自然數參數...]");
    eprintln!("  ruolean exe [--lake <執行檔名>] [--rsp <回應檔>] [--link <連結參數>]... [--lib <目錄>] [<根模組>] [-- ] [程式參數...]");
    eprintln!("                                       執行 Lake 專案的執行檔（根模組的 main；FFI 自動包成 dylib）");
    eprintln!("  ruolean lean <檔案.lean> [-o 輸出.olean]   以 JIT 的 Lean 前端編譯（工具鏈：LEAN_SYSROOT）");
    eprintln!("  ruolean check <olean檔或目錄>... <函式名稱>...");
    ExitCode::from(2)
}

fn main() -> ExitCode {
    ruolean::install_terminate_handler();
    ruolean::prof::start();
    let args: Vec<String> = std::env::args().collect();
    let argv = args.clone();
    if argv.iter().any(|a| a == "--native") {
        // 原生 GUI（Tauri 等）要求在行程的主執行緒上執行，不另開大棧執行緒
        return run(&argv);
    }
    // 遞迴解碼需要較大的棧空間
    let handle = std::thread::Builder::new()
        .stack_size(512 * 1024 * 1024)
        .spawn(move || {
            ruolean::rt::register_main_heap(512 * 1024 * 1024);
            run(&argv)
        })
        .expect("spawn");
    handle.join().unwrap_or(ExitCode::from(1))
}

fn run(args: &[String]) -> ExitCode {
    // 依目標 olean 的 Lean 版本選工具鏈（例如 4.36 編譯的專案用 v4.36.0 的 Init/Std/Lean）
    let target = args.iter().skip(2).filter(|_| args.get(1).is_none_or(|c| c != "lean")).map(Path::new).find(|p| p.extension().is_some_and(|x| x == "olean") || p.is_dir());
    if let Some(t) = target {
        let _ = ruolean::select_toolchain_for(t);
    }
    let result = match args {
        [_, cmd, path] if cmd == "inspect" => inspect(path),
        [_, cmd, path] if cmd == "ir" => print_ir(path, ""),
        [_, cmd, path, prefix] if cmd == "ir" => print_ir(path, prefix),
        [_, cmd, dir] if cmd == "ir-check" => ir_check(Path::new(dir)),
        [_, cmd] if cmd == "jit-demo" => jit_demo(),
        [_, cmd, rest @ ..] if cmd == "run" && rest.len() >= 2 => run_entry(rest),
        [_, cmd, rest @ ..] if cmd == "exe" && !rest.is_empty() => exe_args(rest).and_then(|a| run_entry(&a)),
        [_, cmd, rest @ ..] if cmd == "lean" && !rest.is_empty() => lean_frontend(rest),
        [_, cmd, rest @ ..] if cmd == "check" && rest.len() >= 2 => check_roots(rest),
        [_, cmd, dir] if cmd == "coverage" => coverage(Path::new(dir)),
        [_, cmd, dir] if cmd == "full-check" => full_check(Path::new(dir)),
        _ => return usage(),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            match e.downcast_ref::<UncaughtMain>() {
                Some(UncaughtMain(msg)) => eprintln!("uncaught exception: {msg}"),
                None => eprintln!("錯誤: {e}"),
            }
            ExitCode::from(1)
        }
    }
}

type AnyResult = Result<(), Box<dyn std::error::Error>>;

/// `main : IO _` 以 IO 錯誤結束：與 Lean 編譯出的執行檔相同，印「uncaught exception: <訊息>」、結束碼 1。
#[derive(Debug)]
struct UncaughtMain(String);
impl std::fmt::Display for UncaughtMain {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "uncaught exception: {}", self.0)
    }
}
impl std::error::Error for UncaughtMain {}

/// `samples/LeanDriver.lean`：呼叫 `Lean.Elab.runFrontend` 的驅動程式（同 `lean` 執行檔）。
const LEAN_DRIVER_SRC: &str = include_str!("../samples/LeanDriver.lean");

/// `ruolean lean <與 lean 相同的參數>`：以 JIT 的 Lean 編譯器前端編譯（v1.15–v1.17；v1.26 起命令列同 `lean`，
/// 所以可以當 Lake 的 `lean` 使用，見 `scripts/ruolean-sysroot.sh`）。
/// 工具鏈：`LEAN_SYSROOT`，否則 `LEAN_LIB` 的上兩層（預設為 elan 的 [`ruolean::LEAN_VERSION`]）。
/// 驅動程式第一次使用時以工具鏈的 `lean` 編譯一次，快取在 `~/.cache/ruolean/leandriver/<工具鏈版本>/`
/// （`RUOLEAN_LEAN_DRIVER` 可指定已建置的 `LeanDriver.olean`）。
fn lean_frontend(args: &[String]) -> AnyResult {
    let sysroot = match std::env::var_os("LEAN_SYSROOT") {
        Some(s) => std::path::PathBuf::from(s),
        None => ruolean::default_lean_lib().parent().and_then(Path::parent).ok_or("找不到工具鏈")?.to_path_buf(),
    };
    if !sysroot.join("lib/lean/Init/Prelude.olean").exists() {
        return Err(format!("{} 不是 Lean 工具鏈（設定 LEAN_SYSROOT）", sysroot.display()).into());
    }
    // 當成 Lake 的 `lean` 時，LEAN_SYSROOT 是 bin/lean 換成 ruolean 的包裝目錄（lib 是連結）：
    // 取真正的工具鏈，否則建置驅動程式時會呼叫到自己
    let sysroot = std::fs::canonicalize(sysroot.join("lib/lean"))?
        .parent()
        .and_then(Path::parent)
        .ok_or("找不到工具鏈")?
        .to_path_buf();
    let lib = sysroot.join("lib/lean");
    std::env::set_var("LEAN_SYSROOT", &sysroot);
    std::env::set_var("LEAN_LIB", &lib);
    if std::env::var_os("RUOLEAN_JIT_TOOLCHAIN").is_none() {
        std::env::set_var("RUOLEAN_JIT_TOOLCHAIN", "1");
    }
    // 機器碼快取（v1.19）：預設開啟
    if std::env::var_os("RUOLEAN_CODE_CACHE").is_none() {
        std::env::set_var("RUOLEAN_CODE_CACHE", "1");
    }
    let driver = match std::env::var_os("RUOLEAN_LEAN_DRIVER") {
        Some(d) => std::path::PathBuf::from(d),
        None => build_lean_driver(&sysroot)?,
    };
    let mut run_args = vec![driver.to_string_lossy().into_owned(), "main".into()];
    run_args.extend(args.iter().cloned());
    // Lean 的 shellMain 最後以 `IO.Process.exit` 結束：在行程結束時寫回機器碼快取
    ruolean::codecache::finish_at_exit();
    run_entry(&run_args)
}

/// 以工具鏈的 `lean` 編譯內建的驅動程式（每個工具鏈一次），回傳 `LeanDriver.olean`。
fn build_lean_driver(sysroot: &Path) -> Result<std::path::PathBuf, Box<dyn std::error::Error>> {
    let olean = Olean::open(sysroot.join("lib/lean/Init/Prelude.olean"))?;
    let tag: String = format!("{}-{}", olean.header.lean_version, olean.header.githash)
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' { c } else { '_' })
        .collect();
    let cache = std::env::var_os("XDG_CACHE_HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".cache"));
    let dir = cache.join("ruolean/leandriver").join(tag);
    let out = dir.join("LeanDriver.olean");
    let src = dir.join("LeanDriver.lean");
    if out.exists() && std::fs::read_to_string(&src).is_ok_and(|s| s == LEAN_DRIVER_SRC) {
        return Ok(out);
    }
    std::fs::create_dir_all(&dir)?;
    std::fs::write(&src, LEAN_DRIVER_SRC)?;
    eprintln!("[ruolean] 建置 Lean 前端驅動程式：{}", out.display());
    let st = std::process::Command::new(sysroot.join("bin/lean"))
        .current_dir(&dir)
        .arg("LeanDriver.lean")
        .arg("-o")
        .arg(&out)
        .env("LEAN_PATH", sysroot.join("lib/lean"))
        .status()
        .map_err(|e| format!("執行 {}: {e}", sysroot.join("bin/lean").display()))?;
    if !st.success() {
        let _ = std::fs::remove_file(&out);
        return Err("無法建置 Lean 前端驅動程式".into());
    }
    Ok(out)
}

fn inspect(path: &str) -> AnyResult {
    let olean = Olean::open(path)?;
    let h = &olean.header;
    println!("檔案:      {path} ({} 位元組)", olean.len());
    println!("格式版本:  {}", h.version);
    println!("Lean 版本: {}", h.lean_version);
    println!("git hash:  {}", h.githash);
    let m = ModuleData::parse(&olean)?;
    println!("\nimports ({}):", m.imports.len());
    for imp in &m.imports {
        println!("  {}{}", imp.module, if imp.runtime_only { " (runtime)" } else { "" });
    }
    println!("\n常數: {}", m.const_count);
    println!("\n環境擴充 ({}):", m.entries.len());
    for e in &m.entries {
        println!("  {:<48} {:>6} 筆", e.name.to_string(), e.count);
    }
    Ok(())
}

fn print_ir(path: &str, prefix: &str) -> AnyResult {
    let olean = Olean::open(path)?;
    let m = ModuleData::parse(&olean)?;
    let Some(entries) = m.ir_decl_entries() else {
        println!("此模組沒有 IR 條目");
        return Ok(());
    };
    let mut shown = 0usize;
    for addr in olean.array(entries)? {
        let d = decode_decl(&olean, addr)?;
        if d.name.to_string().starts_with(prefix) {
            print!("{d}");
            println!();
            shown += 1;
        }
    }
    println!("（共顯示 {shown} 個宣告）");
    Ok(())
}

/// 解碼目錄下所有 .olean 的 IR，統計成功與失敗的數量。
fn ir_check(dir: &Path) -> AnyResult {
    let mut files = Vec::new();
    collect_oleans(dir, &mut files)?;
    files.sort();
    let (mut modules, mut decls, mut externs, mut bodies, mut failed) = (0usize, 0usize, 0usize, 0usize, 0usize);
    for path in &files {
        let olean = match Olean::open(path) {
            Ok(o) => o,
            Err(e) => {
                failed += 1;
                eprintln!("無法開啟 {}: {e}", path.display());
                continue;
            }
        };
        let m = match ModuleData::parse(&olean) {
            Ok(m) => m,
            Err(e) => {
                failed += 1;
                eprintln!("無法解析 {}: {e}", path.display());
                continue;
            }
        };
        modules += 1;
        let Some(entries) = m.ir_decl_entries() else { continue };
        for addr in olean.array(entries)? {
            match decode_decl(&olean, addr) {
                Ok(d) => {
                    decls += 1;
                    match d.kind {
                        DeclKind::Extern => externs += 1,
                        DeclKind::Fn(_) => bodies += 1,
                    }
                }
                Err(e) => {
                    failed += 1;
                    eprintln!("解碼失敗 {}: {e}", path.display());
                }
            }
        }
    }
    println!("模組: {modules}（共 {} 個檔案）", files.len());
    println!("IR 宣告: {decls}（有本體 {bodies}，extern {externs}）");
    println!("失敗: {failed}");
    Ok(())
}

fn collect_oleans(dir: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            collect_oleans(&path, out)?;
        } else if path.extension().is_some_and(|e| e == "olean" || e == "ir") {
            // 4.36 模組系統：完整 IR 在 `.ir` 檔（與 `.ir.sig` 組成兩段式檔案）
            out.push(path);
        }
    }
    Ok(())
}

fn jit_demo() -> AnyResult {
    let mut jit = Jit::new()?;
    let add_id = jit.define_add()?;
    let sum_id = jit.define_sum_to()?;
    jit.finalize()?;
    let add: extern "C" fn(i64, i64) -> i64 = unsafe { std::mem::transmute(jit.address(add_id)) };
    let sum_to: extern "C" fn(i64) -> i64 = unsafe { std::mem::transmute(jit.address(sum_id)) };
    println!("add(2, 3)     = {}", add(2, 3));
    println!("sum_to(100)   = {}", sum_to(100));
    Ok(())
}

/// 以 JIT 執行一個函式。用法：run <olean檔或目錄>... <函式> [自然數參數...]
/// 若函式的參數比給定的自然數多一個，最後一個視為 IO 世界狀態（傳入 box(0)）。
/// `ruolean exe` 的參數 → `run_entry` 的參數（v1.34）。給 Lake 用的約定見 README「ruolean exe」。
///
/// - `--lake <名稱>`：從 `.lake/build/bin/<名稱>.trace` 取根模組、`<名稱>.rsp` 取連結參數
///   （執行檔以原生方式連結過一次後才有；給 lake-plus 以外的使用方式）
/// - `--rsp <檔>`：Lake 的連結回應檔；`--link <參數>`：一個連結參數（可重複）
/// - `--lib <目錄>`：模組的建置目錄（預設 `.lake/build/lib/lean`）
/// - 第一個非選項參數是根模組（`--lake` 時省略），其後（或 `--` 之後）都是程式的參數
fn exe_args(args: &[String]) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    // 機器碼快取預設開啟（v1.39）：`lake exe --jit` 會反覆執行同一個程式
    if std::env::var_os("RUOLEAN_CODE_CACHE").is_none() {
        std::env::set_var("RUOLEAN_CODE_CACHE", "1");
    }
    let mut raw_links: Vec<String> = Vec::new();
    let mut lib = PathBuf::from(".lake/build/lib/lean");
    let mut root: Option<String> = None;
    let mut i = 0;
    let need = |i: usize, o: &str| -> Result<String, String> { args.get(i + 1).cloned().ok_or_else(|| format!("{o} 缺少參數")) };
    while i < args.len() {
        match args[i].as_str() {
            "--lake" => {
                let name = need(i, "--lake")?;
                let bin = Path::new(".lake/build/bin");
                let trace = std::fs::read_to_string(bin.join(format!("{name}.trace")))
                    .map_err(|e| format!("{}/{name}.trace: {e}（先以 lake build {name} 原生建置一次，或改用 --rsp/--link 與根模組）", bin.display()))?;
                // 連結步驟的輸入中有「<根模組>:linkInfo」
                let r = trace
                    .split('"')
                    .find_map(|s| s.strip_suffix(":linkInfo"))
                    .ok_or_else(|| format!("{name}.trace 中找不到根模組"))?;
                root = Some(r.to_string());
                if let Ok(t) = std::fs::read_to_string(bin.join(format!("{name}.rsp"))) {
                    raw_links.extend(ruolean::ffi::parse_rsp(&t));
                }
                i += 2;
            }
            "--rsp" => {
                let f = need(i, "--rsp")?;
                raw_links.extend(ruolean::ffi::parse_rsp(&std::fs::read_to_string(&f).map_err(|e| format!("{f}: {e}"))?));
                i += 2;
            }
            "--link" => {
                raw_links.push(need(i, "--link")?);
                i += 2;
            }
            "--lib" => {
                lib = PathBuf::from(need(i, "--lib")?);
                i += 2;
            }
            "--" => {
                i += 1;
                break;
            }
            _ if root.is_none() => {
                root = Some(args[i].clone());
                i += 1;
                if args.get(i).is_some_and(|a| a == "--") {
                    i += 1;
                }
                break;
            }
            _ => break,
        }
    }
    let root = root.ok_or("缺少根模組")?;
    let mut olean = lib.clone();
    for c in root.split('.') {
        olean.push(c);
    }
    olean.set_extension("olean");
    if !olean.exists() {
        return Err(format!("找不到 {}（先 lake build 建出模組）", olean.display()).into());
    }
    let mut out = Vec::new();
    for a in ruolean::ffi::project_link_args(&raw_links) {
        out.push("--ffi-link".to_string());
        out.push(a);
    }
    out.push(olean.to_string_lossy().into_owned());
    out.push("main".to_string());
    out.extend(args[i..].iter().cloned());
    Ok(out)
}

fn run_entry(args: &[String]) -> AnyResult {
    use ruolean::lower::Program;
    use ruolean::name::parse_name;
    use ruolean::rt;
    // --native <dylib>：載入原生函式庫，把缺少的外部函式連到 dlsym 的符號
    let mut natives: Vec<String> = Vec::new();
    let mut rest: Vec<&String> = Vec::new();
    // `ruolean exe` 傳來的專案連結參數（v1.34）：載入程式後依缺少的 extern 建成 dylib
    let mut ffi_links: Vec<String> = Vec::new();
    let mut j = 0;
    while j < args.len() {
        if args[j] == "--native" {
            j += 1;
            natives.push(args.get(j).ok_or("--native 缺少路徑")?.clone());
        } else if args[j] == "--ffi-link" {
            j += 1;
            ffi_links.push(args.get(j).ok_or("--ffi-link 缺少參數")?.clone());
        } else {
            rest.push(&args[j]);
        }
        j += 1;
    }
    let mut libs = ruolean::native::NativeLibs::new();
    for path in &natives {
        libs.load(path).map_err(|e| -> Box<dyn std::error::Error> { e.into() })?;
    }
    let timing = std::env::var_os("RUOLEAN_TIMING").is_some();
    let t0 = std::time::Instant::now();
    let mut prog = Program::new();
    let mut i = 0;
    while i < rest.len() && (rest[i].ends_with(".olean") || Path::new(rest[i]).is_dir()) {
        i += 1;
    }
    // olean 檔自動載入其 import（搜尋 LEAN_PATH、LEAN_LIB 與檔案所在的 lake 建置目錄）
    let files: Vec<&Path> = rest[..i].iter().map(|a| Path::new(a.as_str())).filter(|p| !p.is_dir()).collect();
    let search = ruolean::lower::default_search_path(&files);
    for a in &rest[..i] {
        let p = Path::new(a.as_str());
        if p.is_dir() {
            prog.add_dir(p)?;
        } else {
            prog.add_olean_with_deps(p, &search)?;
        }
    }
    let entry_name = rest.get(i).ok_or("缺少函式名稱")?;
    let entry = parse_name(entry_name);
    let decl = prog.get(&entry).ok_or_else(|| format!("找不到 IR 宣告: {entry_name}"))?;
    let arity = decl.params.len();
    // Lean 的 `main (args : List String) : IO _`：其餘命令列參數以字串清單傳入
    let main_with_args = entry_name.as_str() == "main"
        && arity == 2
        && matches!(decl.params[1].ty, ruolean::ir::IrType::Void)
        && !matches!(decl.params[0].ty, ruolean::ir::IrType::Void);
    let str_args: Vec<String> = if main_with_args { rest[i + 1..].iter().map(|a| a.to_string()).collect() } else { Vec::new() };
    let nat_args: Vec<num_bigint::BigUint> = if main_with_args {
        vec![num_bigint::BigUint::from(0u32)] // 佔位：實際傳字串清單
    } else {
        rest[i + 1..]
            .iter()
            .map(|a| num_bigint::BigUint::parse_bytes(a.as_bytes(), 10).ok_or_else(|| format!("不是自然數: {a}")))
            .collect::<Result<_, _>>()?
    };
    let n_args = nat_args.len() + usize::from(arity == nat_args.len() + 1);
    if arity != n_args {
        return Err(format!("{entry_name} 需要 {arity} 個參數，但給了 {}", nat_args.len()).into());
    }
    // 專案模組的 `initialize`（依 import 順序）與入口一起編譯、在 main 之前執行（同 Lean 編譯出的執行檔）。
    // (宣告, 初始化函式)：初始化函式為 anonymous 時，宣告本身是要執行的 `IO Unit` 動作。
    let inits: Vec<(ruolean::name::Name, ruolean::name::Name)> = prog.project_inits().to_vec();
    let mut roots = vec![entry.clone()];
    roots.extend(inits.iter().map(|(d, _)| d.clone()));
    let mut tph = std::time::Instant::now();
    if !ffi_links.is_empty() {
        let syms: Vec<String> = ruolean::lower::unimplemented_externs(&prog, &roots)
            .iter()
            .map(|m| prog.extern_symbol(&ruolean::name::parse_name(m)))
            .collect();
        if !syms.is_empty() {
            if let Some(proj) = ruolean::ffi::project_dylib(&ffi_links, &syms)? {
                // 共用的執行期先載入（專案 dylib 中 lean.h 的函式由它提供）
                libs.load(&ruolean::ffi::base_runtime()?.to_string_lossy())?;
                libs.load(&proj.to_string_lossy())?;
            }
        }
        ruolean::lower::phase("建置專案的 FFI dylib", &mut tph);
    }
    let still = libs.resolve_missing(&prog, &roots);
    ruolean::lower::phase("解析缺少的 extern", &mut tph);
    // 初始化期間 IO.initializing 為 true（環境擴充、屬性只能在這時登記）
    ruolean::leanmode::defer_end_initialization();
    // ruolean 沒有實作的 extern 若 libleanshared 都有：啟用 Lean 執行期模式（必須在配置任何物件前）
    if ruolean::leanmode::enable_if_needed(&prog, &still)? && timing {
        eprintln!("[timing] 啟用 Lean 執行期模式（libleanshared）");
    }
    ruolean::lower::phase("啟用執行期", &mut tph);
    // IO 入口（最後一個參數是世界）；注意 args 還含 --native 等旗標，不能用它的長度判斷
    let is_io = arity == nat_args.len() + 1;
    let mut call_args: Vec<u64> = if main_with_args {
        let elems: Vec<u64> = str_args.iter().map(|a| unsafe { rt::alloc_string(a) }).collect();
        vec![unsafe { ruolean::ext::build_list(&elems, rt::box_nat(0)) }]
    } else {
        nat_args.into_iter().map(ruolean::ext::nat_obj).collect()
    };
    if arity == call_args.len() + 1 {
        call_args.push(rt::box_nat(0)); // IO 世界狀態
    }
    let t1 = std::time::Instant::now();
    let lenient = std::env::var("RUOLEAN_LENIENT").as_deref() == Ok("1");
    // 惰性編譯（v1.18）：函式第一次被呼叫時才編譯；程式要活到行程結束
    let prog: &'static ruolean::lower::Program = Box::leak(Box::new(prog));
    let compiled = if ruolean::lower::lazy_enabled() {
        ruolean::lower::compile_native_lazy(prog, &roots, libs.symbols(), lenient)?
    } else if lenient {
        ruolean::lower::compile_native_lenient(prog, &roots, libs.symbols())?
    } else {
        ruolean::lower::compile_native(prog, &roots, libs.symbols())?
    };
    for (d, f) in &inits {
        let g = compiled.entry(d).ok_or_else(|| format!("無法取得 {d} 的位址"))?;
        if f.is_anonymous() {
            // `initialize act`：以世界參數執行這個 IO 動作
            let n = prog.get(d).map(|x| x.params.len()).unwrap_or(1);
            let args = vec![rt::box_nat(0); n];
            let r = unsafe { invoke(g, &args) };
            let r = ruolean::rt::finish_io(r, rt::box_nat(0));
            if unsafe { rt::tag_of(r) } == 1 {
                return Err(format!("初始化 {d} 失敗: {}", ruolean::rt::io_error_message(r)).into());
            }
        } else {
            // `initialize x : T ← act`：取值函式會執行 act 並快取
            let _ = unsafe { std::mem::transmute::<*const u8, extern "C" fn() -> u64>(g)() };
        }
        if let Some(msg) = ruolean::rt::take_error() {
            return Err(format!("初始化 {d} 失敗: {msg}").into());
        }
    }
    ruolean::leanmode::end_initialization();
    if timing && !inits.is_empty() {
        eprintln!("[timing] 執行 {} 個模組初始化{}", inits.len(), ruolean::lower::footprint_note());
    }
    let p = compiled.entry(&entry).ok_or("無法取得入口位址")?;
    if timing {
        // RUOLEAN_TIMING=1：啟動時間分解（載入 IR / JIT 編譯）
        eprintln!(
            "[timing] 載入 {} 條宣告 {:?}；編譯 {} 個函式 {:?}（其中惰性編譯了 {} 個）",
            prog.len_hint(),
            t1 - t0,
            compiled.len(),
            t1.elapsed(),
            ruolean::lower::LAZY_COMPILED.load(std::sync::atomic::Ordering::Relaxed)
        );
        let ns = |i: usize| std::time::Duration::from_nanos(ruolean::lower::LAZY_NS[i].load(std::sync::atomic::Ordering::Relaxed));
        eprintln!("[timing]   惰性編譯：降階與程式碼產生 {:?}、finalize {:?}", ns(0), ns(1));
    }
    let t2 = std::time::Instant::now();
    let result = unsafe { invoke(p, &call_args) };
    // 機器碼快取（v1.19）：寫回這次新編譯的函式
    if let Some((hits, fresh)) = ruolean::codecache::finish() {
        if timing {
            eprintln!("[codecache] 從快取載入 {hits} 個函式，新編譯 {fresh} 個");
        }
    }
    if timing {
        let ns = |i: usize| std::time::Duration::from_nanos(ruolean::lower::LAZY_NS[i].load(std::sync::atomic::Ordering::Relaxed));
        eprintln!(
            "[timing] 執行 {entry_name} {:?}（惰性編譯累計 {} 個：{:?} + finalize {:?}；呼叫端等待 {} 次 {:?}）",
            t2.elapsed(),
            ruolean::lower::LAZY_COMPILED.load(std::sync::atomic::Ordering::Relaxed),
            ns(0),
            ns(1),
            ruolean::lower::LAZY_NS[3].load(std::sync::atomic::Ordering::Relaxed),
            ns(2)
        );
        eprintln!("[timing]   其中降階 {:?}", std::time::Duration::from_nanos(ruolean::lower::LAZY_BUILD_NS.load(std::sync::atomic::Ordering::Relaxed)));
        eprintln!("[timing]   內嵌的呼叫 {} 處", ruolean::lower::INLINED.load(std::sync::atomic::Ordering::Relaxed));
    }
    if is_io {
        // IO 入口：執行期錯誤轉成 Lean 的 IO 錯誤結果
        let r = ruolean::rt::finish_io(result, rt::box_nat(0));
        if unsafe { rt::tag_of(r) } == 1 {
            let msg = ruolean::rt::io_error_message(r);
            if entry_name.as_str() == "main" {
                return Err(Box::new(UncaughtMain(msg)));
            }
            return Err(format!("執行失敗: {entry_name}: {msg}").into());
        }
        // 印出 IO 的值（ok 的欄位）；Unit（裝箱的 0）不印
        let v = unsafe { rt::rd(r, 8) };
        if entry_name.as_str() == "main" && rt::is_scalar(v) {
            // `main : IO UInt32` 的回傳值是行程的結束碼（同 Lean 編譯出的執行檔）
            let code = rt::unbox(v) as i32;
            if code != 0 {
                std::process::exit(code);
            }
            return Ok(());
        }
        if v != rt::box_nat(0) {
            println!("{}", describe(v));
        }
        return Ok(());
    }
    match ruolean::rt::take_error() {
        Some(msg) => Err(format!("執行失敗: {entry_name}: {msg}").into()),
        None => {
            println!("{}", describe(result));
            Ok(())
        }
    }
}

/// 以 u64 參數呼叫（參數數量由呼叫端保證）。
unsafe fn invoke(p: *const u8, a: &[u64]) -> u64 {
    let p = p as usize;
    match a.len() {
        0 => std::mem::transmute::<usize, extern "C" fn() -> u64>(p)(),
        1 => std::mem::transmute::<usize, extern "C" fn(u64) -> u64>(p)(a[0]),
        2 => std::mem::transmute::<usize, extern "C" fn(u64, u64) -> u64>(p)(a[0], a[1]),
        3 => std::mem::transmute::<usize, extern "C" fn(u64, u64, u64) -> u64>(p)(a[0], a[1], a[2]),
        _ => {
            eprintln!("參數超過 3 個（CLI 尚不支援）");
            std::process::exit(2)
        }
    }
}

/// 顯示執行結果：裝箱自然數、字串、列表、陣列，或其他物件的標籤。
fn describe(o: u64) -> String {
    use ruolean::rt;
    if rt::is_scalar(o) {
        return rt::unbox(o).to_string();
    }
    unsafe {
        match rt::tag_of(o) {
            t if t == rt::TAG_STRING => format!("\"{}\"", rt::string_of(o)),
            t if t == rt::TAG_MPZ => ruolean::ext::nat_big(o).to_string(),
            t if t == rt::TAG_ARRAY => format!("<陣列 {} 個元素>", rt::rd(o, 8)),
            t if t <= rt::MAX_CTOR_TAG => format!("<建構子 tag={t}, {} 個欄位>", rt::other_of(o)),
            t => format!("<物件 tag={t}>"),
        }
    }
}

/// 只編譯指定的函式，回報是否可以編譯（以及缺少哪些外部函式）。
fn check_roots(args: &[String]) -> AnyResult {
    use ruolean::lower::Program;
    use ruolean::name::parse_name;
    let mut prog = Program::new();
    let mut i = 0;
    while i < args.len() && (args[i].ends_with(".olean") || Path::new(&args[i]).is_dir()) {
        let p = Path::new(&args[i]);
        if p.is_dir() {
            prog.add_dir(p)?;
        } else {
            prog.add_olean(p)?;
        }
        i += 1;
    }
    let roots: Vec<_> = args[i..].iter().map(|n| parse_name(n)).collect();
    if std::env::var("RUOLEAN_EACH").is_ok() {
        for r in &roots {
            eprintln!("EACH {r}");
            ruolean::lower::compile_lenient(&prog, std::slice::from_ref(r))?;
        }
        println!("OK（逐一編譯）");
        return Ok(());
    }
    let r = if std::env::var("RUOLEAN_STRICT").is_ok() {
        ruolean::lower::compile(&prog, &roots)
    } else {
        ruolean::lower::compile_lenient(&prog, &roots)
    };
    match r {
        Ok(_) => println!("OK: {}", args[i..].join(" ")),
        Err(e) => println!("失敗: {e}"),
    }
    Ok(())
}

/// 統計目錄中「有本體的函式」各自缺少哪些外部函式，並列出最常見的缺口。
/// 全函式庫檢查：每個有本體的宣告都做降階與程式碼生成（不執行），並列出沒有實作的 extern。
fn full_check(dir: &Path) -> AnyResult {
    use ruolean::lower::{check_lowering, missing_externs, Program};
    use std::collections::BTreeMap;
    let mut prog = Program::new();
    // 專案的建置目錄（不在工具鏈下）：連同 import 一起載入，只檢查專案自己的宣告
    let project = !ruolean::lower::is_toolchain_dir(dir);
    if project {
        let mut files = Vec::new();
        collect_oleans(dir, &mut files)?;
        // 從 `.olean` 載入（它會自己讀同名的 `.ir`）；兩者都收的話同一個模組會載入兩次
        files.retain(|f| f.extension().is_some_and(|e| e == "olean"));
        files.sort();
        let refs: Vec<&Path> = files.iter().map(|f| f.as_path()).collect();
        let search = ruolean::lower::default_search_path(&refs);
        for f in &files {
            prog.add_olean_with_deps(f, &search)?;
        }
        println!("專案模式：{} 個模組（含依賴共 {} 條宣告）", files.len(), prog.len());
    } else {
        prog.add_dir(dir)?;
    }
    let mut names = prog.names();
    if project {
        names.retain(|n| !prog.is_toolchain(n));
    }
    names.sort_by_key(|n| n.to_string());
    let t0 = std::time::Instant::now();
    let mut errors = Vec::new();
    for chunk in names.chunks(4000) {
        errors.extend(check_lowering(&prog, chunk));
    }
    // 名稱在多個模組重複定義（不同執行檔的 main 模組）造成的錯誤另計
    let dups = prog.duplicates();
    let touches_dup = |n: &ruolean::name::Name| -> bool {
        if dups.contains(n) {
            return true;
        }
        let Some(ruolean::ir::DeclKind::Fn(body)) = prog.get(n).map(|d| &d.kind) else { return false };
        let mut cs = Vec::new();
        ruolean::lower::callees_pub(body, &mut cs);
        cs.iter().any(|c| dups.contains(c))
    };
    let (collide, errors): (Vec<_>, Vec<_>) = errors.into_iter().partition(|(n, _)| touches_dup(n));
    if !dups.is_empty() {
        println!("跨模組重複的名稱: {}（其中 {} 個因此無法一起降階；真正的程式不會同時載入）", dups.len(), collide.len());
    }
    let mut kinds: BTreeMap<String, usize> = BTreeMap::new();
    for (n, e) in &errors {
        // 錯誤訊息去掉函式名前綴後分類
        let k = e.split_once(": ").map(|x| x.1).unwrap_or(e).chars().take(80).collect::<String>();
        *kinds.entry(k).or_insert(0) += 1;
        if std::env::var_os("RUOLEAN_VERBOSE").is_some() {
            eprintln!("{n}: {e}");
        }
    }
    // 專案模式：從專案宣告可達、沒有實作的 extern（含工具鏈的）
    let missing: Vec<ruolean::name::Name> = if project {
        let mut v: Vec<ruolean::name::Name> = ruolean::lower::unimplemented_externs(&prog, &names)
            .into_iter()
            .filter(|m| !m.ends_with("（找不到）"))
            .map(|m| ruolean::name::parse_name(&m))
            .collect();
        v.sort_by_key(|n| n.to_string());
        v.dedup();
        v
    } else {
        missing_externs(&prog)
    };
    println!("宣告: {}；降階失敗: {}（{:?}）", names.len(), errors.len(), t0.elapsed());
    for (k, c) in &kinds {
        println!("  {c:>6}  {k}");
    }
    println!("沒有實作的 extern: {}", missing.len());
    if !missing.is_empty() {
        let via = missing.iter().filter(|m| ruolean::leanmode::symbol(&prog.extern_symbol(m)).is_some()).count();
        println!("  其中 {via} 個在 Lean 執行期模式下由 libleanshared 提供（ruolean run 會自動啟用）");
    }
    if std::env::var_os("RUOLEAN_VERBOSE").is_some() {
        for m in &missing {
            println!("  {m} -> {}", prog.extern_symbol(m));
        }
    }
    let uncovered = missing.iter().filter(|m| ruolean::leanmode::symbol(&prog.extern_symbol(m)).is_none()).count();
    if errors.is_empty() && uncovered == 0 {
        Ok(())
    } else {
        Err("全函式庫檢查未通過".into())
    }
}

fn coverage(dir: &Path) -> AnyResult {
    use ruolean::lower::{unimplemented_externs, Program};
    use ruolean::name::Name;
    use std::collections::HashMap;
    let mut prog = Program::new();
    prog.add_dir(dir)?;
    let mut roots: Vec<Name> = Vec::new();
    let mut by_name: HashMap<String, usize> = HashMap::new();
    let mut total = 0usize;
    let mut ok = 0usize;
    for n in prog.names() {
        let Some(d) = prog.get(&n) else { continue };
        if !matches!(d.kind, DeclKind::Fn(_)) {
            continue;
        }
        let s = n.to_string();
        let core = ["List.", "String.", "Nat.", "Array.", "Char.", "Option.", "Substring", "Int.", "UInt", "Float."];
        if !core.iter().any(|p| s.starts_with(p)) {
            continue;
        }
        if s.contains("_closed") || s.contains("_boxed") || s.contains("_spec") || s.contains("_at_") || s.contains("_lambda") || s.contains("_rarg") || s.contains("_redArg") {
            continue;
        }
        total += 1;
        let miss = unimplemented_externs(&prog, std::slice::from_ref(&n));
        if miss.is_empty() {
            ok += 1;
            if std::env::var("RUOLEAN_LIST_OK").is_ok() {
                println!("OK {n}");
            }
        } else {
            for m in miss {
                *by_name.entry(m).or_insert(0) += 1;
            }
        }
        roots.push(n);
    }
    println!("有本體的（非特化）函式: {total}，外部函式已全部實作: {ok}");
    let mut v: Vec<_> = by_name.into_iter().collect();
    v.sort_by_key(|(_, c)| std::cmp::Reverse(*c));
    println!("最常見的缺口（會阻擋的函式數）:");
    for (name, cnt) in v.iter().take(40) {
        println!("  {cnt:>5}  {name}");
    }
    Ok(())
}

