//! Places that are kept in a document for fields that a stage has taken away, or that had no value, until a later stage sets them: MongoDB's
//! documents remember them, so the field comes back where it was. `Proj` writes them, only where a later one of the same pipeline
//! takes them all out again, and everything that reads a document in between passes them by.
use super::*;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

/// Was one ever made? Few pipelines do, and without any no document has to be looked through.
static MADE: AtomicBool = AtomicBool::new(false);

/// Keeps a place for the field.
pub fn keep(o: &mut Vec<u8>, key: &[u8]) {
    MADE.store(true, Relaxed);
    o.raw(HOLE, key, &[]);
}
/// Is the field there, or a place for it?
pub fn placed(doc: &[u8], key: &[u8]) -> bool {
    let mut it = iter(doc);
    std::iter::from_fn(|| it.next_or_hole()).any(|e| e.key == key)
}
/// Takes all of them out of the document that begins at `from`.
pub fn fill(o: &mut Vec<u8>, from: usize) {
    if MADE.load(Relaxed) && any(&o[from..]) {
        let d = o.split_off(from);
        copy(&d, o);
    }
}
/// The document without them, for what looks at its bytes.
pub fn without(d: &[u8]) -> std::borrow::Cow<'_, [u8]> {
    if !MADE.load(Relaxed) || !any(d) {
        return d.into();
    }
    let mut o = Vec::with_capacity(d.len());
    copy(d, &mut o);
    o.into()
}
fn any(d: &[u8]) -> bool {
    let mut it = iter(d);
    std::iter::from_fn(|| it.next_or_hole()).any(|e| e.t == HOLE || matches!(e.t, DOC | ARRAY) && any(e.v))
}
fn copy(d: &[u8], o: &mut Vec<u8>) {
    let a = o.begin();
    for e in iter(d) {
        if matches!(e.t, DOC | ARRAY) {
            o.raw(e.t, e.key, &[]);
            copy(e.v, o);
        } else {
            o.el(&e);
        }
    }
    o.end(a);
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn readers_pass_them_by() {
        let mut d = vec![];
        let a = d.begin();
        keep(&mut d, b"a");
        d.i32("b", 1);
        d.doc("c", &doc(|o| {
            o.i32("x", 2);
            keep(o, b"y");
        }));
        keep(&mut d, b"a name of more than eight bytes");
        d.i32("d", 4);
        d.end(a);
        let want = doc(|o| {
            o.i32("b", 1);
            o.doc("c", &doc(|o| o.i32("x", 2)));
            o.i32("d", 4);
        });
        assert!(get(&d, b"a").is_none() && placed(&d, b"a") && !placed(&d, b"e"));
        assert_eq!(get(&d, b"d").map(|e| e.v), Some(&[4, 0, 0, 0][..]));
        assert_eq!(iter(&d).map(|e| e.key).collect::<Vec<_>>(), [&b"b"[..], b"c", b"d"]);
        assert_eq!(without(&d)[..], want[..]);
        // none is taken from a client or a file
        assert!(validate(&d).is_err() && validate(&want).is_ok());
        let mut o = vec![7];
        o.extend(&d);
        fill(&mut o, 1);
        assert_eq!(o[1..], want[..]);
    }
}
