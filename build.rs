fn main() {
    println!("cargo:rustc-link-arg=-Tesp32p4_v13.x");
    println!("cargo:rustc-link-arg=-Tapp_desc.x");
    println!("cargo:rerun-if-changed=esp32p4_v13.x");
    println!("cargo:rerun-if-changed=app_desc.x");
}
