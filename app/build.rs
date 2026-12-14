fn main() {
    println!("cargo:rerun-if-changed=windows.manifest");
    // Removing programs needs administrator rights. Development builds start
    // without them, so that they can be run from an ordinary terminal.
    let level = if std::env::var("PROFILE").as_deref() == Ok("release") {
        "requireAdministrator"
    } else {
        "asInvoker"
    };
    let manifest = include_str!("windows.manifest").replace("{level}", level);
    let windows = tauri_build::WindowsAttributes::new().app_manifest(manifest);
    tauri_build::try_build(tauri_build::Attributes::new().windows_attributes(windows))
        .expect("the build script failed");
}
