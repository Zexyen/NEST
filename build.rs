//! Embeds the app icon in nest.exe, so Explorer and the taskbar show it.

fn main() {
    println!("cargo:rerun-if-changed=packaging/nest.ico");
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        winresource::WindowsResource::new().set_icon("packaging/nest.ico").compile().expect("embed packaging/nest.ico");
    }
}
