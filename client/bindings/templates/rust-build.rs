fn main() {
    let path = std::env::var_os("ATELIER_CLIENT")
        .map(std::path::PathBuf::from)
        .expect("ATELIER_CLIENT must identify the matching native library");
    println!(
        "cargo:rustc-link-search=native={}",
        path.parent().unwrap().display()
    );
    let name = if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
        && std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc")
    {
        "atelier_client.dll"
    } else {
        "atelier_client"
    };
    println!("cargo:rustc-link-lib=dylib={name}");
    println!("cargo:rerun-if-env-changed=ATELIER_CLIENT");
}
