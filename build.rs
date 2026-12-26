//! Tells the program which source it was made from. Saved indexes (src/saved.rs) are only good for a program that would make the
//! same keys, and nothing short of all the source decides that.
use std::path::{Path, PathBuf};

fn files(dir: &Path, all: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            files(&p, all);
        } else if p.extension().is_some_and(|x| x == "rs") {
            all.push(p);
        }
    }
}
fn main() {
    // the library and the package for Rust are made from the same source, further up
    let here = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let src = here.ancestors().map(|d| d.join("src")).find(|s| s.join("store.rs").exists()).expect("the source of the database");
    println!("cargo:rerun-if-changed={}", src.display());
    let mut all = vec![];
    files(&src, &mut all);
    all.sort();
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    let mut add = |b: &[u8]| {
        for x in b.iter().chain(&[0]) {
            h = (h ^ *x as u64).wrapping_mul(0x0100_0000_01b3);
        }
    };
    for f in &all {
        add(f.strip_prefix(&src).unwrap().as_os_str().as_encoded_bytes());
        add(&std::fs::read(f).unwrap());
    }
    add(std::env::var("TARGET").unwrap().as_bytes());
    add(&[std::env::var_os("CARGO_FEATURE_GEO_SCAN").is_some() as u8]);
    println!("cargo:rustc-env=SANDPIPERDB_SOURCE={h}");
}
