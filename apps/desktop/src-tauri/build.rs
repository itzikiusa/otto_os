fn main() {
    println!("cargo:rerun-if-changed=src/native/appkit.m");
    println!("cargo:rerun-if-changed=src/native/download.m");
    cc::Build::new()
        .file("src/native/appkit.m")
        .file("src/native/download.m")
        .flag("-fobjc-arc")
        .compile("otto_appkit");
    println!("cargo:rustc-link-lib=framework=AppKit");
    println!("cargo:rustc-link-lib=framework=WebKit");
    println!("cargo:rustc-link-lib=framework=UserNotifications");
}
