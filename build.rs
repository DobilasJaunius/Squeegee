fn main() {
    // the icon and version, made by app/make.ps1
    println!("cargo:rustc-link-arg-bins={}/app/squeegee.res", std::env::var("CARGO_MANIFEST_DIR").unwrap());
    println!("cargo:rerun-if-changed=app/squeegee.res");
}
