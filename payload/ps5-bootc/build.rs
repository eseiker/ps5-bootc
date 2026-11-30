// PS5_BOOTC_LOADER: the ps5-linux-loader.elf to build in. Without it the
// payload downloads the loader when it starts Linux.
fn main() {
    println!("cargo:rerun-if-env-changed=PS5_BOOTC_LOADER");
    let out = std::path::Path::new(&std::env::var("OUT_DIR").unwrap()).join("ps5-linux-loader.elf");
    let elf = std::env::var_os("PS5_BOOTC_LOADER").map(|p| {
        println!("cargo:rerun-if-changed={}", p.to_string_lossy());
        std::fs::read(&p).expect("PS5_BOOTC_LOADER")
    });
    std::fs::write(out, elf.unwrap_or_default()).unwrap();
}
