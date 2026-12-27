fn main() {
    println!("cargo:rerun-if-changed=src/native/appkit.m");
    println!("cargo:rerun-if-changed=src/native/browser.m");
    println!("cargo:rerun-if-changed=src/native/download.m");
    println!("cargo:rerun-if-changed=src/native/screen.h");
    println!("cargo:rerun-if-changed=src/native/screen_host.m");
    println!("cargo:rerun-if-changed=src/native/screen_view.m");
    cc::Build::new()
        .file("src/native/appkit.m")
        .file("src/native/browser.m")
        .file("src/native/download.m")
        .file("src/native/screen_host.m")
        .file("src/native/screen_view.m")
        .flag("-fobjc-arc")
        .compile("otto_appkit");
    println!("cargo:rustc-link-lib=framework=AppKit");
    println!("cargo:rustc-link-lib=framework=WebKit");
    println!("cargo:rustc-link-lib=framework=UserNotifications");
    println!("cargo:rustc-link-lib=framework=CoreServices");
    println!("cargo:rustc-link-lib=framework=Security");
    for name in [
        "ApplicationServices",
        "CoreMedia",
        "CoreVideo",
        "IOKit",
        "LocalAuthentication",
        "Metal",
        "QuartzCore",
        "VideoToolbox",
    ] {
        println!("cargo:rustc-link-lib=framework={name}");
    }
    // Otto starts on macOS 12.0, which does not have this one yet.
    println!("cargo:rustc-link-arg=-Wl,-weak_framework,ScreenCaptureKit");
    link_clang_runtime();
}

/// `@available` for a macOS above the shipped minimum calls into clang's own
/// runtime, which rustc leaves out of the link. A debug build finds the function
/// in Rust's std; the `dist` profile's LTO drops it there, and only that build fails.
fn link_clang_runtime() {
    let out = std::process::Command::new("cc")
        .arg("-print-resource-dir")
        .output()
        .expect("cc -print-resource-dir");
    let dir = String::from_utf8(out.stdout).expect("clang's resource folder");
    let lib = std::path::Path::new(dir.trim()).join("lib/darwin/libclang_rt.osx.a");
    assert!(lib.is_file(), "{} is missing", lib.display());
    println!("cargo:rustc-link-arg={}", lib.display());
}
