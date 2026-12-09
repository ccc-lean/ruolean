//! 列出 olean 的 `@[export]` 項目：cargo run --example exports -- <olean>
fn main() {
    let p = std::env::args().nth(1).expect("olean");
    let o = ruolean::olean::Olean::open(&p).expect("open");
    for (d, s) in ruolean::module::export_entries(&o).expect("entries") {
        println!("{d} -> {s}");
    }
}
