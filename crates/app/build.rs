//! Gives DriveCraft.exe its icon, and the name and the version that
//! Explorer and the crash reports of Windows show. Without them, Windows
//! shows a default icon and the version 0.0.0.0.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        windows_resources();
    }
}

fn windows_resources() {
    println!("cargo:rerun-if-changed=assets/DriveCraft.ico");
    let mut res = winresource::WindowsResource::new();
    res.set_icon("assets/DriveCraft.ico")
        .set("ProductName", "DriveCraft")
        .set("FileDescription", "DriveCraft")
        .set("CompanyName", "Fabrizio Balliano")
        .set("LegalCopyright", "MIT or Apache-2.0");
    if let Err(e) = res.compile() {
        panic!("cannot embed the icon and the version of DriveCraft.exe: {e}");
    }
}
