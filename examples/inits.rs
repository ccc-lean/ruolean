//! 列出 olean 的 `initialize` 項目：cargo run --example inits -- <olean>
fn main() {
    let p = std::env::args().nth(1).expect("olean");
    let o = ruolean::olean::Olean::open(&p).expect("open");
    for (d, f) in ruolean::module::init_entries(&o).expect("entries") {
        println!("{d} <- {f}");
    }
}
