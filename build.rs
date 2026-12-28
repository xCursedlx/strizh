fn main() {
    println!("cargo:rerun-if-changed=assets/strizh.rc");
    println!("cargo:rerun-if-changed=assets/icon.ico");
    // Иконка и сведения о версии встраиваются только в Windows-сборку.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_resource::compile("assets/strizh.rc", embed_resource::NONE).manifest_optional().unwrap();
    }
}
