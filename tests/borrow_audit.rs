//! v1.17：稽核 ruolean 自己的 extern 實作與 IR 宣告是否一致。
//!
//! 讀 `src/*.rs` 中 `"宣告名稱" => 函式 as …` 的登記表與各函式的參數，對照工具鏈 IR 中該宣告的參數：
//! - 參數個數要相同（不同就是呼叫慣例錯誤）；
//! - IR 標成借用（`@&`）的物件參數，實作不可以 `rt_dec` 它（v1.15 的 `Array.get!Internal` 就是這種錯誤，
//!   會提早釋放呼叫端仍在使用的物件）。
//!
//! 工具鏈不存在時略過。

use ruolean::ir::{DeclKind, IrType};
use ruolean::lower::Program;
use ruolean::name::parse_name;
use std::path::Path;

/// `"名稱" => 函式`（只取宣告名稱，也就是含 `.` 的 Lean 名稱；`lean_*` 等 C 符號依 lean.h，不在這裡檢查）。
fn table(src: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in src.lines() {
        let t = line.trim();
        let Some(rest) = t.strip_prefix('"') else { continue };
        let Some(q) = rest.find('"') else { continue };
        let name = &rest[..q];
        let Some(after) = rest[q + 1..].trim_start().strip_prefix("=>") else { continue };
        let f: String = after.trim_start().chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
        let tail = after.trim_start()[f.len()..].trim_start();
        if name.contains('.') && !name.starts_with("lean_") && !f.is_empty() && tail.starts_with("as ") {
            out.push((name.to_string(), f));
        }
    }
    out
}

/// 函式的參數名稱與本體（以大括號配對取出）。
fn function<'a>(src: &'a str, f: &str) -> Option<(Vec<String>, &'a str)> {
    let mut from = 0;
    while let Some(i) = src[from..].find(&format!("fn {f}(")) {
        let start = from + i;
        from = start + 1;
        // 必須是完整的名稱（前面是空白）
        if start > 0 && !src.as_bytes()[start - 1].is_ascii_whitespace() {
            continue;
        }
        let open = start + 3 + f.len();
        let close = open + src[open..].find(')')?;
        let params = src[open + 1..close]
            .split(',')
            .map(|p| p.trim())
            .filter(|p| !p.is_empty())
            .map(|p| p.split(':').next().unwrap_or("").trim().trim_start_matches("mut ").to_string())
            .collect();
        let b = close + src[close..].find('{')?;
        let mut depth = 0;
        for (k, c) in src[b..].char_indices() {
            match c {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some((params, &src[b..b + k + 1]));
                    }
                }
                _ => {}
            }
        }
        return None;
    }
    None
}

fn is_obj(t: &IrType) -> bool {
    matches!(t, IrType::Object | IrType::TObject | IrType::Tagged)
}

/// 本體是否把 `p` 交給 `rt_dec`（`rt_dec(p)`、`rt_dec(p, …)`）。
fn decs(body: &str, p: &str) -> bool {
    let mut s = body;
    while let Some(i) = s.find("rt_dec(") {
        let arg: String = s[i + 7..].trim_start().chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
        if arg == p {
            return true;
        }
        s = &s[i + 7..];
    }
    false
}

#[test]
fn extern_impls_respect_ir_borrows() {
    let lib = ruolean::default_lean_lib();
    if !lib.join("Lean.olean").exists() {
        eprintln!("略過：找不到工具鏈 {}", lib.display());
        return;
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut sources = String::new();
    let mut entries = Vec::new();
    for e in std::fs::read_dir(root.join("src")).unwrap() {
        let p = e.unwrap().path();
        if p.extension().is_some_and(|x| x == "rs") {
            let s = std::fs::read_to_string(&p).unwrap();
            entries.extend(table(&s));
            sources.push_str(&s);
            sources.push('\n');
        }
    }
    assert!(entries.len() > 100, "登記表解析失敗（只找到 {} 項）", entries.len());

    let mut prog = Program::new();
    for m in ["Init", "Std", "Lean"] {
        prog.add_olean_with_deps(&lib.join(format!("{m}.olean")), std::slice::from_ref(&lib)).unwrap();
    }
    let (mut checked, mut problems) = (0, Vec::new());
    for (name, f) in &entries {
        let Some(decl) = prog.get(&parse_name(name)) else { continue };
        if !matches!(decl.kind, DeclKind::Extern | DeclKind::Fn(_)) {
            continue;
        }
        let Some((params, body)) = function(&sources, f) else { continue };
        checked += 1;
        if params.len() != decl.params.len() {
            problems.push(format!("{name}（{f}）：IR 有 {} 個參數，實作有 {} 個", decl.params.len(), params.len()));
            continue;
        }
        for (k, (p, ir)) in params.iter().zip(&decl.params).enumerate() {
            if ir.borrow && is_obj(&ir.ty) && decs(body, p) {
                problems.push(format!("{name}（{f}）：第 {} 個參數 `{p}` 是借用的（@&），實作卻釋放它", k + 1));
            }
        }
    }
    eprintln!("稽核了 {checked} 個 extern 實作");
    assert!(checked > 100, "只稽核到 {checked} 個");
    assert!(problems.is_empty(), "extern 實作與 IR 不一致：\n{}", problems.join("\n"));
}
