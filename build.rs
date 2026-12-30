//! Tells the program which source it was made from. Saved indexes (src/storage/saved.rs) are only good for a program that would make the
//! same keys, and nothing short of all the source decides that: the data files compiled into it too, such as src/types/collation.bin.
use std::path::{Path, PathBuf};

/// `not`: the dashboard's pages, the log files, the command line's side and the test of the layers, which no key depends on.
/// With them, each change to a page would have every index built again.
fn files(dir: &Path, not: &[PathBuf], all: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            if !not.contains(&p) {
                files(&p, not, all);
            }
        } else if !not.contains(&p) {
            all.push(p);
        }
    }
}
fn main() {
    // the library and the package for Rust are made from the same source, further up
    let here = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let src = here.ancestors().map(|d| d.join("src")).find(|s| s.join("storage/store.rs").exists()).expect("the source of the database");
    println!("cargo:rerun-if-changed={}", src.display());
    let mut all = vec![];
    files(&src, &["doors/web", "terminal", "commands/diary", "commands/diary.rs", "base/sys/terminal.rs", "layers", "layers.rs"].map(|f| src.join(f)), &mut all);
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
    println!("cargo:rustc-env=KALKIDB_SOURCE={h}");
    // releases are named 0.171, and Cargo wants three numbers
    let version = std::env::var("CARGO_PKG_VERSION").unwrap();
    println!("cargo:rustc-env=KALKIDB_VERSION={}", version.strip_suffix(".0").unwrap_or(&version));
    // for --version. The scripts that make packages and images name the commit; nothing else does, as each commit would build all anew
    println!("cargo:rerun-if-env-changed=KALKIDB_COMMIT");
    let commit = std::env::var("KALKIDB_COMMIT").ok().filter(|c| !c.is_empty());
    println!("cargo:rustc-env=KALKIDB_BUILD={}", commit.map_or(format!("source {:08x}", h >> 32), |c| format!("commit {c}")));
}
