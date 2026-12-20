use std::{env, path::PathBuf};

fn main() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../target/libuci")
        .join(env::var("TARGET").unwrap());
    let archive = root.join("libuci.a");
    assert!(
        archive.is_file(),
        "Missing {}. Run bash rust/prepare-uci.sh before building.",
        archive.display()
    );
    println!("cargo:rerun-if-changed={}", archive.display());
    println!("cargo:rustc-link-search=native={}", root.display());
    println!("cargo:rustc-link-lib=static=uci");
}
