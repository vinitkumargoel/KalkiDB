//! Sees to it that the folders of src/ stay layers: a module uses its own folder and those that main.rs names before it.
//! What still goes up stands in layers/exceptions.txt. That list may only get shorter: a line that is not needed any more
//! fails the test as a new use does.
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// The folders, lowest first, as main.rs names them.
const MAIN: &str = include_str!("main.rs");
const EXCEPTIONS: &str = include_str!("layers/exceptions.txt");

fn folders() -> Vec<&'static str> {
    let names = MAIN.lines().filter_map(|l| l.strip_prefix("pub ").unwrap_or(l).strip_prefix("mod ")?.strip_suffix(';'));
    names.filter(|n| *n != "layers").collect()
}
/// The source without comments. (Text in quotes stays: a path in it is a comment for this purpose too, but there is none.)
fn code(path: &Path) -> String {
    let all = std::fs::read_to_string(path).unwrap();
    all.lines().map(|l| l.split("//").next().unwrap()).collect::<Vec<_>>().join("\n")
}
/// The names at the front of a path or of each path in a list in braces: `a::{b, c::d}` gives a::b and a::c.
fn heads(s: &str, depth: usize, front: &str, all: &mut BTreeSet<String>) {
    let s = s.trim_start();
    if let Some(list) = s.strip_prefix('{') {
        let (mut open, mut from) = (0, 0);
        for (i, c) in list.char_indices() {
            match c {
                '{' => open += 1,
                '}' | ',' if open == 0 => {
                    heads(&list[from..i], depth, front, all);
                    from = i + 1;
                    if c == '}' {
                        return;
                    }
                }
                '}' => open -= 1,
                _ => {}
            }
        }
        return;
    }
    let n = s.find(|c: char| !c.is_alphanumeric() && c != '_').unwrap_or(s.len());
    if n == 0 {
        return;
    }
    let name = format!("{front}{}", &s[..n]);
    match s[n..].strip_prefix("::") {
        Some(rest) if depth > 1 => heads(rest, depth - 1, &format!("{name}::"), all),
        _ => _ = all.insert(name),
    }
}
/// Which module uses which, as (folder::module, folder::module).
fn uses(src: &Path) -> BTreeSet<(String, String)> {
    let mut all = BTreeSet::new();
    let mut open: Vec<_> = folders().iter().map(|f| src.join(f)).collect();
    while let Some(dir) = open.pop() {
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                open.push(p);
            } else if p.extension().is_some_and(|x| x == "rs") {
                let at = p.strip_prefix(src).unwrap().with_extension("");
                let who = at.iter().take(2).map(|x| x.to_str().unwrap()).collect::<Vec<_>>().join("::");
                let text = code(&p);
                let mut to = BTreeSet::new();
                text.split("crate::").skip(1).for_each(|s| heads(s, 2, "", &mut to));
                all.extend(to.into_iter().map(|t| (who.clone(), t)));
            }
        }
    }
    all
}
#[test]
fn modules_use_only_lower_layers() {
    let folders = folders();
    let rank = |path: &str| folders.iter().position(|f| path.split("::").next() == Some(f));
    let mut up = BTreeSet::new();
    for (who, what) in uses(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src")) {
        // (what main.rs itself offers is above all)
        if rank(&what).is_none_or(|r| r > rank(&who).unwrap()) {
            up.insert(format!("{who} -> {what}"));
        }
    }
    let known: BTreeSet<String> = EXCEPTIONS.lines().filter(|l| !l.is_empty() && !l.starts_with('#')).map(Into::into).collect();
    let list = |a: &BTreeSet<String>, b: &BTreeSet<String>| a.difference(b).map(|l| format!("\n  {l}")).collect::<String>();
    let (new, gone) = (list(&up, &known), list(&known, &up));
    assert!(new.is_empty(), "These modules use a higher layer. docs/architecture.md says what to do instead:{new}");
    assert!(gone.is_empty(), "These uses are gone. Take their lines out of src/layers/exceptions.txt:{gone}");
}
#[test]
fn exceptions_stand_under_their_folder() {
    let mut under: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    let mut now = "";
    for l in EXCEPTIONS.lines() {
        match l.strip_prefix("## ") {
            Some(f) => now = f,
            None if l.contains(" -> ") => under.entry(now).or_default().push(l),
            None => {}
        }
    }
    for (f, lines) in under {
        assert!(lines.iter().all(|l| l.split("::").next() == Some(f)) && lines.is_sorted(), "the section {f} holds others or is not in order");
    }
}
