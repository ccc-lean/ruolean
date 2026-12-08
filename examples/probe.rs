use ruolean::olean::{Obj, Olean};

fn main() {
    let path = std::env::args().nth(1).expect("usage: probe <olean> [addr]");
    let addr = std::env::args().nth(2);
    let olean = Olean::open(&path).expect("open");
    println!(
        "base = 0x{:x}, root = 0x{:x}, size = {}",
        olean.header.base,
        olean.header.root,
        olean.len()
    );
    let Some(addr) = addr else { return };
    let target = u64::from_str_radix(addr.trim_start_matches("0x"), 16).expect("addr");
    let base = olean.header.base;
    let bytes = olean.bytes();
    let mut n = 0;
    for off in (0..bytes.len() - 8).step_by(8) {
        let v = u64::from_le_bytes(bytes[off..off + 8].try_into().unwrap());
        if v == target {
            n += 1;
            let ref_addr = base + off as u64;
            describe(&olean, ref_addr, &format!("引用 0x{ref_addr:x}"));
            if n > 10 { break; }
        }
    }
    println!("共 {n} 處引用");
}

fn describe(o: &Olean, addr: u64, label: &str) {
    let off = (addr - o.header.base) as usize;
    let cs_sz = u16::from_le_bytes(o.bytes()[off + 4..off + 6].try_into().unwrap());
    let nfields = o.bytes()[off + 6];
    let tag = o.bytes()[off + 7];
    println!("{label}: tag={tag}, 欄位數={nfields}, cs_sz={cs_sz}");
    match o.obj(addr) {
        Ok(Obj::Ctor { fields, .. }) => {
            for (i, f) in fields.iter().enumerate() {
                let kind = match o.obj(*f) {
                    Ok(Obj::Scalar(v)) => format!("純量 {v}"),
                    Ok(Obj::Str(s)) => format!("字串 {s:?}"),
                    Ok(Obj::Ctor { tag, .. }) => format!("ctor tag={tag} @0x{f:x}"),
                    Ok(Obj::Array(a)) => format!("陣列 {} @0x{f:x}", a.len()),
                    Ok(Obj::Mpz { limbs }) => format!("mpz {limbs:?}"),
                    Ok(o) => format!("{o:?}"),
                    Err(e) => format!("錯誤 {e}"),
                };
                println!("  欄位 {i} = 0x{f:x}: {kind}");
            }
        }
        other => println!("  非建構子: {other:?}"),
    }
}
