fn main() {
    println!("cargo:rerun-if-changed=assets/app.res");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let path=std::path::Path::new("assets/app.res").canonicalize().unwrap();
        println!("cargo:rustc-link-arg={}", path.display());
    }
    slint_build::compile_with_config("r4/ui/app.slint", slint_build::CompilerConfiguration::new().with_edition((1, 19))
        .with_library_paths(std::collections::HashMap::from([(
            "mascot-frames".into(), "r4/ui/mascot-frames.slint".into(),
        )]))
        .embed_resources(slint_build::EmbedResourcesKind::EmbedFiles)).unwrap();
}
