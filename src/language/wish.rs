//! What a change stream's filter asks of one field of the documents that are written, so that a write need not wake the streams it is
//! not for. A chat with thousands of readers, each of whom watches one channel, depends on it.
use crate::language::query::{Cmp, M, P};
use crate::types::bson::*;
use crate::types::collation;

/// Who waits for more values than this looks at every write.
const MOST: usize = 256;

/// One field has to have one of these values.
#[derive(Debug)]
pub struct Wish {
    path: Vec<Box<[u8]>>,
    /// Hashes of the values. Two values with the same one only cost a look in vain.
    keys: Vec<u64>,
    /// Updates may be for it too. They are not looked into: an event has the document as it is later.
    pub updates: bool,
}
/// What a document has in such a field.
pub enum Has {
    /// Hashes of its value, or of an array's items.
    Keys(Vec<u64>),
    /// This needs the filter itself.
    Unknown,
}
fn plain(t: u8) -> bool {
    matches!(t, STR | SYMBOL | I32 | I64 | DOUBLE | DEC | OID | DATE | BOOL | BIN)
}
impl Wish {
    /// `m`: the filter right behind the stream. `looks`: an update's event may have the document.
    pub fn of(m: &M, looks: bool) -> Option<Wish> {
        if collation::current().is_some() {
            return None;
        }
        let (path, keys) = m.conjuncts().iter().find_map(|m| {
            let M::Path(p, test) = m else { return None };
            if p.segs.len() < 2 || &*p.segs[0] != b"fullDocument" || p.numbered() {
                return None;
            }
            let vals = match test {
                P::Cmp(Cmp::Eq, v) => std::slice::from_ref(v),
                P::In(v, r) if r.is_empty() && v.len() <= MOST => &v[..],
                _ => return None,
            };
            vals.iter().all(|v| plain(v.t)).then(|| (p.segs[1..].to_vec(), vals.iter().map(|v| v.el().hash()).collect()))
        })?;
        // does what it asks of the kind of event let an update through?
        let mut event = vec![];
        let d = event.begin();
        event.str("operationType", "update");
        event.end(d);
        let kind = |m: &M| matches!(m, M::Path(p, _) if p.s == "operationType") && !m.matches(&event);
        let updates = looks && !m.conjuncts().iter().any(kind);
        Some(Wish { path, keys, updates })
    }
    pub fn path(&self) -> &[Box<[u8]>] {
        &self.path
    }
    pub fn keys(&self) -> &[u64] {
        &self.keys
    }
}
/// What a document has in a field.
pub fn has(doc: &[u8], path: &[Box<[u8]>]) -> Has {
    let Some((last, before)) = path.split_last() else { return Has::Unknown };
    let mut d = doc;
    for s in before {
        match get(d, s) {
            Some(e) if e.t == DOC => d = e.v,
            Some(e) if e.t == ARRAY => return Has::Unknown,
            _ => return Has::Keys(vec![]),
        }
    }
    // (what is of another kind equals none of the values that are waited for)
    let one = |e: &El| plain(e.t).then(|| e.hash());
    collation::under(None, || match get(d, last) {
        Some(e) if e.t == ARRAY && iter(e.v).nth(MOST).is_some() => Has::Unknown,
        Some(e) if e.t == ARRAY => Has::Keys(iter(e.v).filter_map(|x| one(&x)).collect()),
        e => Has::Keys(e.and_then(|e| one(&e)).into_iter().collect()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::language::query::Path;

    fn doc(f: impl FnOnce(&mut Vec<u8>)) -> Vec<u8> {
        let mut o = vec![];
        let d = o.begin();
        f(&mut o);
        o.end(d);
        o
    }
    fn asks(t: u8, v: &[u8]) -> M {
        M::And(vec![M::Path(Path::new("fullDocument.a.b"), P::Cmp(Cmp::Eq, V::new(t, v)))])
    }
    fn meets(w: &Wish, d: &[u8]) -> bool {
        match has(d, w.path()) {
            Has::Keys(k) => k.iter().any(|k| w.keys().contains(k)),
            Has::Unknown => true,
        }
    }
    #[test]
    fn whatever_the_filter_lets_through_is_wished_for() {
        let w = Wish::of(&asks(I32, &5i32.to_le_bytes()), true).unwrap();
        assert!(w.updates);
        let b = |f: &dyn Fn(&mut Vec<u8>)| {
            doc(|o| {
                let a = o.begin_el(DOC, b"a");
                f(o);
                o.end(a);
            })
        };
        assert!(meets(&w, &b(&|o| o.i32("b", 5))));
        assert!(meets(&w, &b(&|o| o.raw(DOUBLE, b"b", &5f64.to_le_bytes()))));
        assert!(meets(&w, &b(&|o| o.raw(I64, b"b", &5i64.to_le_bytes()))));
        assert!(!meets(&w, &b(&|o| o.i32("b", 6))));
        assert!(!meets(&w, &b(&|o| o.i32("c", 5))));
        assert!(!meets(&w, &doc(|o| o.i32("a", 5))));
        let items = b(&|o| {
            let x = o.begin_el(ARRAY, b"b");
            o.i32("0", 4);
            o.i32("1", 5);
            o.end(x);
        });
        assert!(meets(&w, &items));
        // an array on the way is left to the filter
        let way = doc(|o| {
            let a = o.begin_el(ARRAY, b"a");
            o.i32("0", 1);
            o.end(a);
        });
        assert!(meets(&w, &way));
        assert!(Wish::of(&asks(NULL, &[]), true).is_none());
    }
}
