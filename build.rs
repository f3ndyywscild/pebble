fn main() {
    let config = slint_build::CompilerConfiguration::new().with_style("fluent-dark".into());
    slint_build::compile_with_config("ui/main.slint", config).expect("failed to compile the UI");
    println!("cargo:rerun-if-changed=assets/pebble.ico");
    winresource::WindowsResource::new()
        .set_icon("assets/pebble.ico")
        .compile()
        .expect("failed to add the program icon");
}
