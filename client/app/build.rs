//! Intègre le manifeste, les métadonnées et l'icône (Hector Buddy, dessinée par
//! `tests/icon.rs`) à l'exécutable Windows.

fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    println!("cargo:rerun-if-changed=assets/hectorllm.manifest");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let mut res = winresource::WindowsResource::new();
    if std::path::Path::new("assets/icon.ico").is_file() {
        res.set_icon("assets/icon.ico");
    }
    res.set_manifest_file("assets/hectorllm.manifest");
    res.set("FileDescription", "HectorLLM");
    res.set("ProductName", "HectorLLM");
    // Sans ressources, l'application fonctionne ; on prévient sans bloquer la compilation.
    if let Err(e) = res.compile() {
        println!("cargo:warning=Ressources Windows non intégrées : {e}");
    }
}
