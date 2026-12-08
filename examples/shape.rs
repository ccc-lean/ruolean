use ruolean::module::ModuleData;
use ruolean::olean::{Obj, Olean};

fn main() {
    let path = std::env::args().nth(1).expect("usage: shape <olean> [index]");
    let idx: usize = std::env::args().nth(2).map(|s| s.parse().unwrap()).unwrap_or(1);
    let olean = Olean::open(&path).expect("open");
    let m = ModuleData::parse(&olean).expect("parse module");
    let entries = m.ir_decl_entries().expect("no IR ext");
    let arr = olean.array(entries).expect("array");
    let addr = arr[idx];
    println!("--- 條目 {idx} @ 0x{addr:x}");
    dump(&olean, addr, 0);
}

fn dump(o: &Olean, addr: u64, depth: usize) {
    if depth > 6 {
        println!("{}…", "  ".repeat(depth + 1));
        return;
    }
    let pad = "  ".repeat(depth + 1);
    match o.obj(addr) {
        Ok(Obj::Ctor { tag, fields, scalars }) => {
            println!("{pad}ctor tag={tag} 欄位={} 純量={}", fields.len(), scalars.len());
            for (i, f) in fields.iter().enumerate() {
                match o.obj(*f) {
                    Ok(Obj::Ctor { .. }) | Ok(Obj::Array(_)) | Ok(Obj::Mpz { .. }) => {
                        println!("{pad}欄位 {i} @0x{f:x}:");
                        dump(o, *f, depth + 1);
                    }
                    Ok(Obj::Scalar(v)) => println!("{pad}欄位 {i} = 純量 {v}"),
                    Ok(Obj::Str(s)) => println!("{pad}欄位 {i} = 字串 {s:?}"),
                    Ok(other) => println!("{pad}欄位 {i} = {other:?}"),
                    Err(e) => println!("{pad}欄位 {i} = 錯誤 {e}"),
                }
            }
        }
        Ok(Obj::Array(a)) => {
            println!("{pad}陣列 {} 個", a.len());
            for (i, f) in a.iter().take(4).enumerate() {
                dump(o, *f, depth + 1);
            }
        }
        Ok(Obj::Mpz { limbs }) => println!("{pad}mpz {limbs:?}"),
        Ok(other) => println!("{pad}{other:?}"),
        Err(e) => println!("{pad}錯誤 {e}"),
    }
}
