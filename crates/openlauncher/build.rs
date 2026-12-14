fn main() {
    #[cfg(windows)]
    {
        let ico = std::path::Path::new("../../assets/openlauncher.ico");
        if ico.exists() {
            println!("cargo:rerun-if-changed=../../assets/openlauncher.ico");
            let mut res = winresource::WindowsResource::new();
            res.set_icon("../../assets/openlauncher.ico");
            res.set("ProductName", "OpenLauncher - Open CAFD Map");
            res.set("FileDescription", "OpenLauncher (Open CAFD Map)");
            let _ = res.compile();
        }
    }
}
