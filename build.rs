fn main() {
    println!("cargo:rerun-if-changed=app.manifest");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let config = slint_build::CompilerConfiguration::new().with_style("fluent".into());
    slint_build::compile_with_config("ui/main.slint", config).expect("the interface");
    let mut r = winresource::WindowsResource::new();
    r.set_icon("Assets/icon.ico").set_manifest_file("app.manifest").set("ProductName", "Taketwo").set("FileDescription", "Taketwo");
    r.compile().expect("the icon and manifest");
}
