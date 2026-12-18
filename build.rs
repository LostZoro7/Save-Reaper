fn main() {
    slint_build::compile("ui/app.slint").unwrap();
    println!("cargo:rerun-if-changed=assets/icon.ico");
    #[cfg(windows)]
    {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/icon.ico");
        res.set("ProductName", "Save Reaper");
        res.set("FileDescription", "Save Reaper");
        if let Err(e) = res.compile() {
            println!("cargo:warning=icon not embedded in the exe: {e}");
        }
    }
}
