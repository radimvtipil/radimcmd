fn main() {
    println!("cargo:rerun-if-changed=../../assets/radimcmd.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        if cfg!(unix) && std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("gnu") {
            res.set_windres_path("x86_64-w64-mingw32-windres");
            res.set_ar_path("x86_64-w64-mingw32-ar");
        }
        res.set_icon("../../assets/radimcmd.ico");
        res.set("ProductName", "radimcmd");
        res.set("FileDescription", "radimcmd-tui — Dual-Pane TUI File Manager");
        res.compile().expect("failed to compile Windows icon resource");
    }
}
