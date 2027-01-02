fn main() {
    println!("cargo:rerun-if-changed=native.m");
    println!("cargo:rerun-if-changed=menu.m");
    println!("cargo:rerun-if-changed=updates.m");
    println!("cargo:rerun-if-changed=quick.m");
    println!("cargo:rerun-if-changed=preview.m");
    println!("cargo:rerun-if-changed=browser.m");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        cc::Build::new()
            .file("native.m")
            .file("menu.m")
            .file("updates.m")
            .file("quick.m")
            .file("preview.m")
            .file("browser.m")
            .flag("-fobjc-arc")
            .flag("-fblocks")
            .flag("-mmacosx-version-min=13.0")
            .compile("interlinked_native");
        for framework in [
            "AppKit",
            "Carbon",
            "Foundation",
            "AVFoundation",
            "Speech",
            "UserNotifications",
            "Security",
            "WebKit",
            "PDFKit",
            "ImageIO",
        ] {
            println!("cargo:rustc-link-lib=framework={framework}");
        }
    }
}
