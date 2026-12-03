fn main() {
    // Keep these paths relative so Cargo sees edits after moving the checkout.
    println!("cargo:rerun-if-changed=../r4/ui");
    println!("cargo:rerun-if-changed=../r4/assets");
    let config = slint_build::CompilerConfiguration::new()
        .with_edition((1, 19))
        .with_library_paths(std::collections::HashMap::from([(
            "mascot-frames".into(), "mascot-frames.slint".into(),
        )]))
        .embed_resources(slint_build::EmbedResourcesKind::EmbedFiles);
    slint_build::compile_with_config("../r4/ui/app.slint", config)
        .expect("compile the Fractal window for preview");
}
