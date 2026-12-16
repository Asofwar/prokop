use std::{env, fs, path::PathBuf};

fn main() {
    // Both backends use the same pinned UTS46 ranges, independent of the
    // Unicode version in the toolchain. Their array literals are identical.
    const SOURCE: &str = "../prokop/files/usr/lib/config/domain.uc";
    println!("cargo:rerun-if-changed={SOURCE}");
    let source = fs::read_to_string(SOURCE).expect("read config/domain.uc");
    let ranges = source
        .split_once("const UNICODE_FOLD_RANGES = ")
        .and_then(|(_, tail)| tail.split_once(';'))
        .expect("missing UNICODE_FOLD_RANGES")
        .0;
    assert!(ranges.bytes().all(|c| c.is_ascii_hexdigit()
        || c.is_ascii_whitespace()
        || matches!(c, b'[' | b']' | b'x' | b',' | b'-')));
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    fs::write(
        out.join("fold.rs"),
        format!("const RANGES: &[[i32;4]] = &{ranges};"),
    )
    .unwrap();
}
