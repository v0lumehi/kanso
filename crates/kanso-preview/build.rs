fn main() {
    println!("cargo:rerun-if-changed=src/platform_macos.m");
    cc::Build::new()
        .file("src/platform_macos.m")
        .flag("-Wno-deprecated-declarations")
        .flag("-fobjc-arc")
        .compile("kanso_macos_platform");
    println!("cargo:rustc-link-lib=framework=Cocoa");
    println!("cargo:rustc-link-lib=framework=OpenGL");
}
