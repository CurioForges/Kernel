fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    // Keep --init runnable before the WinFsp runtime is installed.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let arch = match std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
            Ok("x86_64") => "x64",
            Ok("aarch64") => "a64",
            _ => "x86",
        };
        println!("cargo:rustc-link-arg=/DELAYLOAD:winfsp-{arch}.dll");
    }
}
