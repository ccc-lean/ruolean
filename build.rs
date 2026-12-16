//! 把 `lean.h` 的 `static inline` 函式編進 ruolean（leanrt）。
//!
//! Lean 執行期的許多 `@[extern]`（Int8/UInt 運算、Float 轉換、ByteArray、字串位置……）
//! 就是 lean.h 裡的 inline 函式。這裡自動為每個 inline 的 `lean_*` 函式產生一個匯出的包裝
//! `ruolean_inl_<名稱>` 與查詢表，JIT 依 `@[extern "…"]` 的 C 符號名找到它們——語意與 Lean
//! 完全相同，不必逐一手寫。
//!
//! inline 函式會呼叫 Lean 執行期的匯出函式（`lean_alloc_small_object_core`、`lean_nat_big_add` …）：
//! ruolean 以 Rust 提供已實作的部分（`src/leanrt.rs`，強符號）；其餘由這裡產生弱符號的 stub，
//! 被呼叫時回報「未實作」的執行期錯誤。
//!
//! 找不到 lean.h（`LEAN_INCLUDE` 或 elan 的 v4.37.0 工具鏈）時不產生，leanrt 表為空。
use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::path::PathBuf;
use std::process::Command;

struct Proto {
    ret: String,
    params: String,
}

/// 解析「`<修飾> <回傳型別> <名稱>(<參數>)`」，名稱須以 `lean_` 開頭。
fn parse_proto(text: &str) -> Option<(String, Proto)> {
    let open = text.find('(')?;
    let close = text.rfind(')')?;
    let head = &text[..open];
    let name = head.split_whitespace().last()?.trim_start_matches('*').to_string();
    if !name.starts_with("lean_") {
        return None;
    }
    let skip = ["static", "inline", "LEAN_EXPORT", "LEAN_ALWAYS_INLINE", "LEAN_NORETURN", "LEAN_ATTR_MALLOC", "extern"];
    let mut ret: Vec<&str> = head.split_whitespace().filter(|t| !skip.contains(t)).collect();
    ret.pop(); // 名稱
    let mut ret = ret.join(" ");
    // `lean_object * lean_x(` → 星號可能黏在名稱上
    let stars = head.split_whitespace().last()?.chars().take_while(|c| *c == '*').count();
    ret.push_str(&"*".repeat(stars));
    Some((name, Proto { ret, params: text[open + 1..close].trim().to_string() }))
}

/// 參數清單中的參數名（`void` → 空）。
fn param_names(params: &str) -> Option<Vec<String>> {
    if params.is_empty() || params == "void" {
        return Some(Vec::new());
    }
    params
        .split(',')
        .map(|p| {
            let p = p.trim();
            if p.contains('(') || p.contains("...") {
                return None; // 函式指標或可變參數：不包裝
            }
            let last = p.split(|c: char| c.is_whitespace() || c == '*').rfind(|s| !s.is_empty())?;
            Some(last.to_string())
        })
        .collect()
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=LEAN_INCLUDE");
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    terminate_handler(&out);
    let home = env::var("HOME").unwrap_or_default();
    let include = env::var("LEAN_INCLUDE")
        .unwrap_or_else(|_| format!("{home}/.elan/toolchains/leanprover--lean4---v4.37.0/include"));
    let header = PathBuf::from(&include).join("lean/lean.h");
    let Ok(text) = std::fs::read_to_string(&header) else {
        println!("cargo:warning=找不到 {}，leanrt（lean.h inline 函式）停用", header.display());
        std::fs::write(out.join("leanrt_enabled.rs"), "pub const ENABLED: bool = false;\n").unwrap();
        return;
    };
    println!("cargo:rerun-if-changed={}", header.display());

    // 1. 收集 inline 定義與匯出宣告
    let mut inlines: BTreeMap<String, Proto> = BTreeMap::new();
    let mut exports: BTreeMap<String, (Proto, bool)> = BTreeMap::new();
    let lines: Vec<&str> = text.lines().collect();
    let mut i = 0;
    // 前置處理條件：在 64 位元目標上為假的區塊（沒有 128 位元整數、32 位元指標、Emscripten）不收集
    let false_on_64 = |c: &str| {
        c.contains("!defined(__SIZEOF_INT128__)") || c.contains("UINTPTR_MAX == UINT32_MAX") || c.contains("LEAN_EMSCRIPTEN")
    };
    let mut conds: Vec<bool> = Vec::new(); // 每層 #if 的「目前分支是否被跳過」（只對已知條件為真，其餘當作不跳過）
    let mut known: Vec<bool> = Vec::new();
    while i < lines.len() {
        let l = lines[i].trim_start();
        if let Some(c) = l.strip_prefix("#if") {
            let k = false_on_64(c) && !c.starts_with("ndef ");
            known.push(k);
            conds.push(k);
            i += 1;
            continue;
        } else if l.starts_with("#else") || l.starts_with("#elif") {
            if let (Some(c), Some(true)) = (conds.last_mut(), known.last()) {
                *c = !*c;
            }
            i += 1;
            continue;
        } else if l.starts_with("#endif") {
            conds.pop();
            known.pop();
            i += 1;
            continue;
        }
        if conds.iter().any(|&c| c) {
            i += 1;
            continue;
        }
        if l.starts_with("static inline") && l.contains('(') && l.contains('{') {
            let sig = &l[..l.rfind('{').unwrap()];
            if let Some((n, p)) = parse_proto(sig) {
                if param_names(&p.params).is_some() {
                    inlines.insert(n, p);
                }
            }
        } else if l.starts_with("LEAN_EXPORT") && l.contains('(') {
            // 宣告可能跨多行，接到分號為止
            let mut decl = l.to_string();
            while !decl.contains(';') && i + 1 < lines.len() {
                i += 1;
                decl.push(' ');
                decl.push_str(lines[i].trim());
            }
            if let Some(semi) = decl.find(';') {
                let noret = decl.contains("LEAN_NORETURN");
                if let Some((n, p)) = parse_proto(&decl[..semi]) {
                    exports.insert(n, (p, noret));
                }
            }
        }
        i += 1;
    }

    // 2. 包裝與查詢表
    let mut c = String::from("#include <lean/lean.h>\n\n");
    let mut table = String::from("const struct { const char* name; void* fn; } ruolean_inl_table[] = {\n");
    let mut count = 0;
    for (n, p) in &inlines {
        let names = param_names(&p.params).unwrap().join(", ");
        let call = format!("{n}({names})");
        let body = if p.ret == "void" { format!("{call};") } else { format!("return {call};") };
        c.push_str(&format!("{} ruolean_inl_{n}({}) {{ {body} }}\n", p.ret, p.params));
        table.push_str(&format!("  {{\"{n}\", (void*)ruolean_inl_{n}}},\n"));
        count += 1;
    }
    table.push_str("};\n");
    c.push_str(&table);
    c.push_str(&format!("const unsigned long ruolean_inl_count = {count};\n"));
    let src = out.join("leanrt_inline.c");
    std::fs::write(&src, &c).unwrap();
    let obj = out.join("leanrt_inline.o");
    cc(&include, &src, &obj);

    // 3. 被參照但未定義的 Lean 執行期函式 → 弱符號 stub
    let nm = Command::new("nm").args(["-u", "-P"]).arg(&obj).output().expect("執行 nm");
    let macos = env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos");
    let undefined: BTreeSet<String> = String::from_utf8_lossy(&nm.stdout)
        .lines()
        .filter_map(|l| l.split_whitespace().next())
        .map(|s| if macos { s.trim_start_matches('_').to_string() } else { s.to_string() })
        .filter(|s| s.starts_with("lean_"))
        .collect();
    let mut stubs = String::from("#include <lean/lean.h>\n#include <stdlib.h>\nvoid ruolean_c_missing(const char* name);\n\n");
    let mut missing_list = Vec::new();
    for n in &undefined {
        let Some((p, noret)) = exports.get(n) else {
            // 例如 lean_notify_assert（只在 assert 巨集中宣告）：由 leanrt.rs 提供
            continue;
        };
        let ret = if p.ret == "void" || *noret { String::new() } else { format!(" return ({})0;", p.ret) };
        let tail = if *noret { " abort();" } else { "" };
        stubs.push_str(&format!(
            "__attribute__((weak)) {} {n}({}) {{ ruolean_c_missing(\"{n}\");{ret}{tail} }}\n",
            if *noret { "void" } else { &p.ret },
            p.params
        ));
        missing_list.push(n.clone());
    }
    let ssrc = out.join("leanrt_stubs.c");
    std::fs::write(&ssrc, &stubs).unwrap();
    let sobj = out.join("leanrt_stubs.o");
    cc(&include, &ssrc, &sobj);

    let lib = out.join("libleanrt_c.a");
    let _ = std::fs::remove_file(&lib);
    let st = Command::new("ar").arg("crs").arg(&lib).arg(&obj).arg(&sobj).status().expect("執行 ar");
    assert!(st.success());
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static:+whole-archive=leanrt_c");
    println!("cargo:rustc-link-lib=m");
    std::fs::write(
        out.join("leanrt_enabled.rs"),
        format!(
            "pub const ENABLED: bool = true;\n/// lean.h inline 函式參照、但 ruolean 可能尚未實作的執行期函式（弱符號 stub）。\npub const WEAK_STUBS: &[&str] = &{missing_list:?};\n"
        ),
    )
    .unwrap();
}

/// `src/terminate.cpp`：沒被接住的 C++ 例外（libleanshared 丟出的）印出訊息後以結束碼 1 結束。
fn terminate_handler(out: &std::path::Path) {
    println!("cargo:rerun-if-changed=src/terminate.cpp");
    let obj = out.join("terminate.o");
    let mut cmd = Command::new("c++");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        cmd.arg("-mmacosx-version-min=11.0");
    }
    let st = cmd.args(["-O2", "-fPIC", "-std=c++17", "-c", "src/terminate.cpp", "-o"]).arg(&obj).status().expect("執行 c++");
    assert!(st.success(), "編譯 src/terminate.cpp 失敗");
    let lib = out.join("libruolean_terminate.a");
    let _ = std::fs::remove_file(&lib);
    assert!(Command::new("ar").arg("crs").arg(&lib).arg(&obj).status().expect("執行 ar").success());
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=ruolean_terminate");
    let cxx = if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") { "c++" } else { "stdc++" };
    println!("cargo:rustc-link-lib={cxx}");
}

fn cc(include: &str, src: &PathBuf, obj: &PathBuf) {
    let mut cmd = Command::new("cc");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        cmd.arg("-mmacosx-version-min=11.0"); // 與 Rust 的部署目標一致
    }
    let st = cmd
        .args(["-O2", "-fPIC", "-w", "-c", "-I", include])
        .arg(src)
        .arg("-o")
        .arg(obj)
        .status()
        .expect("執行 cc");
    assert!(st.success(), "編譯 {} 失敗", src.display());
}
