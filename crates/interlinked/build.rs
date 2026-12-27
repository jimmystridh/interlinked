fn main() {
    println!("cargo:rerun-if-changed=native.m");
    println!("cargo:rerun-if-changed=preview.m");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        cc::Build::new()
            .file("native.m")
            .file("preview.m")
            .flag("-fobjc-arc")
            .flag("-fblocks")
            .flag("-mmacosx-version-min=13.0")
            .compile("interlinked_native");
        for framework in [
            "AppKit",
            "Foundation",
            "AVFoundation",
            "Speech",
            "UserNotifications",
            "Security",
            "WebKit",
        ] {
            println!("cargo:rustc-link-lib=framework={framework}");
        }
    }
}
