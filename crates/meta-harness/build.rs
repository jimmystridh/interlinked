fn main() {
    println!("cargo:rerun-if-changed=native.m");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        cc::Build::new()
            .file("native.m")
            .flag("-fobjc-arc")
            .flag("-fblocks")
            .flag("-mmacosx-version-min=13.0")
            .compile("meta_harness_native");
        for framework in [
            "AppKit",
            "Foundation",
            "AVFoundation",
            "Speech",
            "UserNotifications",
            "Security",
        ] {
            println!("cargo:rustc-link-lib=framework={framework}");
        }
    }
}
