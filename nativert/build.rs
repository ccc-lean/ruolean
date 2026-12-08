use std::env;

fn main() {
    let native = env::var("LEANGUI_NATIVE_DIR")
        .unwrap_or_else(|_| "/Users/Shared/ccc/lean/leangui/native".into());
    println!("cargo:rustc-link-search=native={native}/target/release");
    println!("cargo:rustc-link-lib=static=leangui_native");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rustc-link-arg=-Wl,-syslibroot,/Library/Developer/CommandLineTools/SDKs/MacOSX.sdk");
        println!("cargo:rustc-link-arg=-Wl,-syslibroot,/Applications/Xcode.app/Contents/Developer/Platforms/MacOSX.platform/Developer/SDKs/MacOSX.sdk");
        for f in ["WebKit", "AppKit", "Foundation", "CoreFoundation", "Security", "Carbon"] {
            println!("cargo:rustc-link-arg=-framework");
            println!("cargo:rustc-link-arg={f}");
        }
        println!("cargo:rustc-link-arg=-liconv");
        println!("cargo:rustc-link-arg=-lobjc");
        println!("cargo:rustc-link-arg=-lc++");
    } else {
        // Linux：WebKitGTK 與 GTK（同 lakefile.lean 的連結參數）
        for l in [
            "webkit2gtk-4.1", "gtk-3", "gdk-3", "z", "pangocairo-1.0", "pango-1.0",
            "harfbuzz", "atk-1.0", "cairo-gobject", "cairo", "gdk_pixbuf-2.0",
            "soup-3.0", "gmodule-2.0", "glib-2.0", "gio-2.0", "javascriptcoregtk-4.1",
            "gobject-2.0", "dl", "m",
        ] {
            println!("cargo:rustc-link-lib=dylib={l}");
        }
    }
}
