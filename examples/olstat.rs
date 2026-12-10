//! 比較兩個 .olean 的物件圖：各種物件的數量、重複的字串（共享程度），以及根物件各欄位、
//! 擴充項目陣列各元素的結構雜湊（找出內容不同的部分）：cargo run --example olstat -- a.olean b.olean
use ruolean::olean::{Obj, Olean};
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};

fn stats(o: &Olean) -> (HashMap<String, usize>, usize) {
    let mut seen = HashSet::new();
    let mut stack = vec![o.root_addr()];
    let mut kinds: HashMap<String, usize> = HashMap::new();
    let mut strs: HashMap<String, usize> = HashMap::new();
    while let Some(v) = stack.pop() {
        if v & 1 == 1 || !seen.insert(v) {
            continue;
        }
        let Ok(ob) = o.obj(v) else { continue };
        let k = match ob {
            Obj::Ctor { tag, fields, .. } => {
                stack.extend(fields);
                format!("ctor{tag}")
            }
            Obj::Array(fs) => {
                stack.extend(fs);
                "array".into()
            }
            Obj::Str(s) => {
                *strs.entry(s.to_string()).or_default() += 1;
                "string".into()
            }
            Obj::Mpz { .. } => "mpz".into(),
            Obj::Other { tag } => format!("other{tag}"),
            Obj::Scalar(_) => continue,
        };
        *kinds.entry(k).or_default() += 1;
    }
    let dup = strs.values().filter(|&&n| n > 1).map(|n| n - 1).sum();
    (kinds, dup)
}

fn shash(o: &Olean, v: u64, memo: &mut HashMap<u64, u64>) -> u64 {
    if v & 1 == 1 {
        return v;
    }
    if let Some(h) = memo.get(&v) {
        return *h;
    }
    let mut st = std::collections::hash_map::DefaultHasher::new();
    match o.obj(v) {
        Ok(Obj::Ctor { tag, fields, scalars }) => {
            tag.hash(&mut st);
            scalars.hash(&mut st);
            for f in fields {
                shash(o, f, memo).hash(&mut st);
            }
        }
        Ok(Obj::Array(fs)) => {
            "a".hash(&mut st);
            for f in fs {
                shash(o, f, memo).hash(&mut st);
            }
        }
        Ok(Obj::Str(s)) => s.hash(&mut st),
        Ok(Obj::Mpz { limbs }) => limbs.hash(&mut st),
        Ok(Obj::Other { tag }) => tag.hash(&mut st),
        _ => 0.hash(&mut st),
    }
    let h = st.finish();
    memo.insert(v, h);
    h
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let (x, y) = (Olean::open(&a[0]).unwrap(), Olean::open(&a[1]).unwrap());
    let ((kx, dx), (ky, dy)) = (stats(&x), stats(&y));
    let mut keys: Vec<&String> = kx.keys().chain(ky.keys()).collect::<HashSet<_>>().into_iter().collect();
    keys.sort();
    for k in keys {
        let (p, q) = (kx.get(k).copied().unwrap_or(0), ky.get(k).copied().unwrap_or(0));
        if p != q {
            println!("{k}: {p} vs {q}");
        }
    }
    println!("重複字串: {dx} vs {dy}");
    let (mut mx, mut my) = (HashMap::new(), HashMap::new());
    let (Obj::Ctor { fields: rx, .. }, Obj::Ctor { fields: ry, .. }) = (x.obj(x.root_addr()).unwrap(), y.obj(y.root_addr()).unwrap()) else { return };
    for (i, (p, q)) in rx.iter().zip(&ry).enumerate() {
        if shash(&x, *p, &mut mx) != shash(&y, *q, &mut my) {
            println!("根欄位 {i} 內容不同");
            if let (Ok(Obj::Array(ex)), Ok(Obj::Array(ey))) = (x.obj(*p), y.obj(*q)) {
                for (j, (e1, e2)) in ex.iter().zip(&ey).enumerate() {
                    if shash(&x, *e1, &mut mx) != shash(&y, *e2, &mut my) {
                        let name = x.field(*e1, 0).ok().and_then(|n| ruolean::name::read_name(&x, n).ok()).map(|n| n.to_string());
                        println!("  元素 {j} 不同 {name:?}");
                        if j == 0 {
                            first_diff(&x, &y, *e1, *e2, String::new(), &mut mx, &mut my);
                        }
                    }
                }
            }
        }
    }
}

/// 平行走訪，印出第一個內容不同的節點（路徑、兩邊的種類與純量資料）。
fn first_diff(x: &Olean, y: &Olean, a: u64, b: u64, path: String, mx: &mut HashMap<u64, u64>, my: &mut HashMap<u64, u64>) -> bool {
    if shash(x, a, mx) == shash(y, b, my) {
        return false;
    }
    match (x.obj(a), y.obj(b)) {
        (Ok(Obj::Ctor { tag: t1, fields: f1, scalars: s1 }), Ok(Obj::Ctor { tag: t2, fields: f2, scalars: s2 })) if t1 == t2 && f1.len() == f2.len() => {
            for (i, (p, q)) in f1.iter().zip(&f2).enumerate() {
                if first_diff(x, y, *p, *q, format!("{path}/{t1}.{i}"), mx, my) {
                    return true;
                }
            }
            println!("    {path}: ctor{t1} 純量 {s1:02x?} vs {s2:02x?}");
            true
        }
        (Ok(Obj::Array(f1)), Ok(Obj::Array(f2))) if f1.len() == f2.len() => {
            for (i, (p, q)) in f1.iter().zip(&f2).enumerate() {
                if first_diff(x, y, *p, *q, format!("{path}[{i}]"), mx, my) {
                    return true;
                }
            }
            false
        }
        (p, q) => {
            println!("    {path}: {p:?} vs {q:?}");
            true
        }
    }
}
