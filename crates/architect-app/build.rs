fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/architect-io.ico");

    #[cfg(windows)]
    {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/architect-io.ico");
        res.set("ProductName", "Architect.io");
        res.set(
            "FileDescription",
            "Architect.io — Precision Floor-Plan Drafting Desk",
        );
        res.set("OriginalFilename", "architect-io.exe");
        res.set("InternalName", "architect-io");
        res.compile()
            .expect("Failed to embed Windows executable icon resource");
    }
}
