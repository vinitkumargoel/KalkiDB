//! The index on _id, which every collection has without being asked, and the error for a key that is taken.
use super::Coll;
use crate::base::err::*;
use crate::storage::index::Def;
use crate::types::bson::*;
use crate::types::collation::Rule;

pub fn id_def_of(c: &Coll) -> Def {
    Def { unique: !c.series, rule: c.rule, ..id_def() }
}
pub(super) fn id_def() -> Def {
    Def { name: "_id_".into(), key: vec![(crate::language::query::Path::new("_id"), false)], key_doc: id_key(), unique: true, ..Default::default() }
}
pub fn id_key() -> Vec<u8> {
    let mut o = Vec::new();
    let d = o.begin();
    o.i32("_id", 1);
    o.end(d);
    o
}
/// The index on _id, as listIndexes shows it.
pub fn id_spec(rule: Rule) -> Vec<u8> {
    let mut o = Vec::new();
    let d = o.begin();
    o.i32("v", 2);
    o.doc("key", &id_key());
    o.str("name", "_id_");
    if let Some(c) = rule {
        o.doc("collation", &c.to_doc());
    }
    o.end(d);
    o
}
/// Is it that key, whatever kind of number it has?
pub fn is_id_key(key: &[u8]) -> bool {
    El { t: DOC, key: b"", v: key }.same(&El { t: DOC, key: b"", v: &id_key() })
}
/// The error for a key that is taken, in index i or that of the _id.
pub fn duplicate(ns: &str, i: Option<&Def>, doc: &[u8], key: &[u8]) -> Err {
    i.map_or_else(|| dup(ns, &id_def(), doc, b""), |i| dup(ns, i, doc, key))
}
/// `key` is the one that clashes. A key another index would have made is no use, so the fields as they are do as well.
pub(super) fn dup(ns: &str, i: &Def, doc: &[u8], key: &[u8]) -> Err {
    let kv = i.values_of(doc, key).unwrap_or_else(|| {
        let mut kv = Vec::new();
        let a = kv.begin();
        for (p, _) in &i.key {
            let v = get_path(doc, p.s.as_bytes()).unwrap_or(El { t: NULL, key: b"", v: b"" });
            kv.raw(v.t, p.s.as_bytes(), v.v);
        }
        kv.end(a);
        kv
    });
    let json = |v: &[u8]| crate::types::show::json(&El { t: DOC, key: b"", v });
    let mut extra = Vec::new();
    extra.doc("keyPattern", &i.key_doc);
    let Some(rule) = i.rule else {
        extra.doc("keyValue", &kv);
        return Err { code: DUP, msg: format!("E11000 duplicate key error collection: {ns} index: {} dup key: {}", i.name, json(&kv)), extra };
    };
    // the strings are shown by their sort keys
    let (mut said, mut hexed, mut which) = (vec![], vec![], vec![]);
    let (a, b, c) = (said.begin(), hexed.begin(), which.begin());
    for (n, e) in iter(&kv).enumerate() {
        let hex = e.as_str().map(|s| {
            let mut k = vec![];
            rule.key(s, &mut k);
            crate::base::hash::hex(&k)
        });
        which.bool(&n.to_string(), hex.is_some());
        match hex {
            Some(h) => {
                said.str(crate::types::bson::key_str(e.key).unwrap_or(""), &format!("CollationKey(0x{h})"));
                hexed.str(crate::types::bson::key_str(e.key).unwrap_or(""), &h);
            }
            None => {
                said.el(&e);
                hexed.el(&e);
            }
        }
    }
    said.end(a);
    hexed.end(b);
    which.end(c);
    extra.doc("keyValue", &hexed);
    extra.raw(ARRAY, b"hexEncoded", &which);
    extra.doc("collation", &rule.to_doc());
    let msg = format!("E11000 duplicate key error collection: {ns} index: {} collation: {} dup key: {}", i.name, json(&rule.to_doc()), json(&said));
    Err { code: DUP, msg, extra }
}
