fn main() {
    let s = std::fs::read_to_string("../../../src/btree.rs").unwrap();
    let old = "if &t[..t.len() - cut] < k {";
    assert!(s.contains(old));
    // include! takes no comments about the file as a whole
    let s = s.replace(old, "if below(&t[..t.len() - cut], k) {").replace("//!", "//");
    std::fs::write(std::path::Path::new(&std::env::var("OUT_DIR").unwrap()).join("btree.rs"), s).unwrap();
}
