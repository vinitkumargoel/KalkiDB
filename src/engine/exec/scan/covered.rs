//! Documents made of the keys of an index alone.
use crate::engine::plan::{self, Access};
use crate::language::query::M;
use crate::storage::index::{Index, MAX_KEY};
use crate::storage::store::Data;
use crate::types::bson::*;
use crate::types::collation;

/// What a query that an index covers needs of the index's keys, so that the rest of them need not be read.
pub(super) struct Parts {
    /// For each field, up to the last that matters: is it in the documents, and what the filter asks of it.
    fields: Vec<(bool, Vec<Vec<crate::storage::index::bounds::Range>>)>,
    /// These are all that the filter asks.
    pub(super) tested: bool,
    nested: bool,
}
#[derive(PartialEq)]
pub(super) enum Entry {
    /// The filter leaves it out.
    Out,
    In,
    /// It has to be read as a whole.
    Unknown,
}
impl Parts {
    /// For the keys from lo up to hi. `read` are the fields that are read besides the filter's.
    pub(super) fn new(ix: &Index, m: &M, read: &[String], lo: &[u8], hi: &[u8]) -> Option<Parts> {
        if ix.multikey || ix.cut || ix.def.rule.is_some() || collation::current().is_some() || !matches!(ix.def.kind, crate::storage::spec::Kind::Plain) {
            return None;
        }
        let mut need = read.to_vec();
        let tests = plan::tests(ix, m, lo, hi);
        if tests.is_none() && !plan::filter_fields(m, &mut need) {
            return None;
        }
        // the first of the fields inside another decides where that one stands
        let top = |p: &str| p.split('.').next().unwrap_or("").to_string();
        let mut fields: Vec<_> = ix.def.key.iter().map(|(p, _)| (need.iter().any(|n| top(n) == top(&p.s)), vec![])).collect();
        let tested = tests.is_some();
        for (n, r) in tests.into_iter().flatten() {
            fields[n].1.push(r);
        }
        let last = fields.iter().rposition(|(shown, t)| *shown || !t.is_empty()).map_or(0, |n| n + 1);
        fields.truncate(last);
        let nested = fields.iter().zip(&ix.def.key).any(|(f, (p, _))| f.0 && p.segs.len() > 1);
        Some(Parts { fields, tested, nested })
    }
    /// Makes the document of a key, with null for missing fields.
    #[inline]
    pub(super) fn read<'a>(&self, ix: &Index, key: &[u8], doc: &mut dyn FnMut() -> &'a [u8], o: &mut Vec<u8>) -> Entry {
        o.clear();
        let s = o.begin();
        let (mut at, mut whole) = (0, true);
        for (n, ((shown, tests), (path, desc))) in self.fields.iter().zip(&ix.def.key).enumerate() {
            let rest = &key[at..];
            if !tests.iter().all(|t| t.iter().any(|(lo, hi)| rest >= &lo[..] && rest < &hi[..])) {
                return Entry::Out;
            }
            let used = match shown.then(|| value(ix, n, rest, *desc, path.s.as_bytes(), o)).flatten() {
                Some(used) => Some(used),
                None if *shown && ix.readable(n, true).is_some() => return Entry::Unknown,
                None => {
                    whole &= !shown;
                    encoded_len(rest, *desc)
                }
            };
            let Some(used) = used else { return Entry::Unknown };
            at += used;
        }
        if !whole {
            // numbers of several types look alike in keys
            let d = doc();
            o.truncate(s + 4);
            for (_, (path, _)) in self.fields.iter().zip(&ix.def.key).filter(|x| x.0.0) {
                let mut e = El { t: DOC, key: b"", v: d };
                for name in path.segs.iter() {
                    e = if e.t == DOC { get(e.v, name).unwrap_or(El::MISSING) } else { El::MISSING };
                    if e.t == ARRAY {
                        return Entry::Unknown;
                    }
                }
                if e.t == MISSING { o.raw(NULL, path.s.as_bytes(), &[]) } else { o.raw(e.t, path.s.as_bytes(), e.v) }
            }
        }
        o.end(s);
        if self.nested {
            nest(s, o);
        }
        Entry::In
    }
}
/// The fields of a key that a filter reads.
pub(super) struct KeyTest<'a> {
    pub(super) m: &'a M,
    /// For each field, up to the last of them.
    fields: Vec<bool>,
    nested: bool,
}
impl KeyTest<'_> {
    /// None: an array or a long key has come since the plan was made, so that a key tells less.
    pub(super) fn new<'a>(ix: &Index, m: &'a M) -> Option<KeyTest<'a>> {
        let mut need = vec![];
        plan::filter_fields(m, &mut need);
        let mut fields: Vec<bool> = ix.def.key.iter().map(|(p, _)| need.contains(&p.s)).collect();
        fields.truncate(fields.iter().rposition(|f| *f)? + 1);
        let fits = !ix.cut && fields.iter().enumerate().all(|(n, f)| !f || ix.single(n));
        fits.then(|| KeyTest { m, nested: fields.iter().zip(&ix.def.key).any(|(f, (p, _))| *f && p.segs.len() > 1), fields })
    }
    /// Is this the key of a document that can't match? The filter is one that takes null and a missing field for the same.
    #[inline]
    pub(super) fn rules_out(&self, ix: &Index, key: &[u8], o: &mut Vec<u8>) -> bool {
        o.clear();
        let s = o.begin();
        let mut at = 0;
        for (n, (wanted, (path, desc))) in self.fields.iter().zip(&ix.def.key).enumerate() {
            let rest = &key[at..];
            let used = if *wanted { value(ix, n, rest, *desc, path.s.as_bytes(), o) } else { encoded_len(rest, *desc) };
            let Some(used) = used else { return false };
            at += used;
        }
        o.end(s);
        if self.nested {
            nest(s, o);
        }
        !self.m.matches(o)
    }
}
/// Puts the values of a document whose names are paths where those lead.
fn nest(s: usize, o: &mut Vec<u8>) {
    let flat = o.split_off(s);
    let paths: Vec<(Vec<&[u8]>, El)> = iter(&flat).map(|e| (e.key.split(|b| *b == b'.').collect(), e)).collect();
    gather(&paths, 0, o);
}
/// What a covered query shows of a document that it had to read in an older version: the same as of the others.
pub(in crate::engine::exec) fn like_key<'a>(d: &Data, access: &[Access], nulls: bool, doc: &'a [u8]) -> std::borrow::Cow<'a, [u8]> {
    let ix = access.iter().find_map(|a| match a {
        Access::Index { name, covered: true, .. } if nulls => d.idx.iter().find(|i| i.def.name == *name && matches!(i.def.kind, crate::storage::spec::Kind::Plain)),
        _ => None,
    });
    // not from_key(): the index may have forgotten or never known of what type or value an old version's numbers were
    let mut o = vec![];
    if let Some(ix) = ix
        && !ix.def.sparse
        && ix.def.partial.is_none()
        && from_fields(ix, doc, &mut o)
    {
        return o.into();
    }
    o.clear();
    if let Some(ix) = ix
        && let Ok(k) = ix.keys(doc)
        && let [key] = &k.v[..]
        && !k.multikey
        && from_doc(ix, key, doc, &mut o)
    {
        return o.into();
    }
    doc.into()
}
/// Appends the value of field `n`, whose part of a key `rest` begins with, and says how long that part is. None: the key can't tell it.
#[inline]
fn value(ix: &Index, n: usize, rest: &[u8], desc: bool, name: &[u8], o: &mut Vec<u8>) -> Option<usize> {
    if let Some((num, _)) = ix.readable(n, true) {
        return decode(rest, desc, num, name, o);
    }
    if !ix.mixed(n) {
        return None;
    }
    // of several types of numbers only one has fractions
    let from = o.len();
    let used = decode(rest, desc, DOUBLE, name, o)?;
    if o[from] == DOUBLE && f64::from_le_bytes(o[o.len() - 8..].try_into().unwrap()).fract() == 0.0 {
        o.truncate(from);
        return None;
    }
    Some(used)
}
/// The document that a key makes up, where missing fields are null and paths are put back into documents. Its fields are in
/// the order of the index, as in MongoDB. The key has to be one that the index holds.
pub(super) fn from_key<'a>(ix: &Index, key: &[u8], doc: &mut dyn FnMut() -> &'a [u8], o: &mut Vec<u8>) -> bool {
    // it ends in a hash then
    if ix.cut && key.len() >= MAX_KEY {
        return from_doc(ix, key, doc(), o);
    }
    let s = o.begin();
    let (mut at, mut nested) = (0, false);
    for (n, (path, desc)) in ix.def.key.iter().enumerate() {
        nested |= path.segs.len() > 1;
        match value(ix, n, &key[at..], *desc, path.s.as_bytes(), o) {
            Some(used) => at += used,
            None => {
                // not all values can be had from keys
                o.truncate(s);
                return from_doc(ix, key, doc(), o);
            }
        }
    }
    o.end(s);
    if nested {
        nest(s, o);
    }
    true
}
/// The same with the values of the document's fields, without its key. False if there are arrays on the way.
fn from_fields(ix: &Index, doc: &[u8], o: &mut Vec<u8>) -> bool {
    let s = o.begin();
    let mut nested = false;
    for (path, _) in &ix.def.key {
        nested |= path.segs.len() > 1;
        let mut e = El { t: DOC, key: b"", v: doc };
        for name in path.segs.iter() {
            e = if e.t == DOC { get(e.v, name).unwrap_or(El::MISSING) } else { El::MISSING };
            if e.t == ARRAY {
                return false;
            }
        }
        if e.t == MISSING { o.raw(NULL, path.s.as_bytes(), &[]) } else { o.raw(e.t, path.s.as_bytes(), e.v) }
    }
    o.end(s);
    if nested {
        nest(s, o);
    }
    true
}
/// The same with the values of the document that has this key.
fn from_doc(ix: &Index, key: &[u8], doc: &[u8], o: &mut Vec<u8>) -> bool {
    let Some(v) = ix.def.values_of(doc, key) else { return false };
    let s = o.begin();
    for (e, (path, _)) in iter(&v).zip(&ix.def.key) {
        if e.t == MISSING { o.raw(NULL, path.s.as_bytes(), &[]) } else { o.raw(e.t, path.s.as_bytes(), e.v) }
    }
    o.end(s);
    if ix.def.key.iter().any(|(p, _)| p.segs.len() > 1) {
        nest(s, o);
    }
    true
}
/// A document of the values at these paths, of which the first `depth` names are the same.
fn gather(paths: &[(Vec<&[u8]>, El)], depth: usize, o: &mut Vec<u8>) {
    let d = o.begin();
    for (n, (p, e)) in paths.iter().enumerate() {
        if paths[..n].iter().any(|(q, _)| q[depth] == p[depth]) {
            continue;
        }
        if p.len() == depth + 1 {
            o.raw(e.t, p[depth], e.v);
        } else {
            let sub: Vec<_> = paths[n..].iter().filter(|(q, _)| q[depth] == p[depth] && q.len() > depth + 1).cloned().collect();
            let mut inner = vec![];
            gather(&sub, depth + 1, &mut inner);
            o.raw(DOC, p[depth], &inner);
        }
    }
    o.end(d);
}
