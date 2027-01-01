//! The definitions of search indexes: one document for each collection in config.searchIndexes, by the collection's UUID. So they stay
//! with a collection that is renamed, go with one that is dropped, and are replicated and backed up like other documents.
use crate::base::err::*;
use crate::base::hash::uuid_text;
use crate::storage::options::Options;
use crate::storage::store::{Coll, Db};
use crate::types::bson::*;
use std::collections::HashSet;

pub const KEPT: &str = "config.searchIndexes";

pub struct Info {
    pub id: String,
    pub name: String,
    pub vector: bool,
    /// As it was given.
    pub definition: Vec<u8>,
}
impl Info {
    /// What `$listSearchIndexes` says of it.
    pub fn shown(&self) -> Vec<u8> {
        doc(|o| {
            o.str("id", &self.id);
            o.str("name", &self.name);
            o.str("type", if self.vector { "vectorSearch" } else { "search" });
            o.str("status", "READY");
            o.bool("queryable", true);
            o.doc("latestDefinition", &self.definition);
        })
    }
}
pub fn list(db: &Db, c: &Coll) -> Res<Vec<Info>> {
    let Some(d) = one(db, &uuid_text(&c.uuid))? else { return Ok(vec![]) };
    let Some(all) = get(&d, b"indexes") else { return Ok(vec![]) };
    Ok(all
        .items()
        .map(|i| Info {
            id: opt_str(i.v, "id").unwrap_or("").into(),
            name: opt_str(i.v, "name").unwrap_or("").into(),
            vector: opt_str(i.v, "type") == Some("vectorSearch"),
            definition: opt_doc(i.v, "definition").to_vec(),
        })
        .collect())
}
pub fn save(db: &Db, c: &Coll, all: &[Info]) -> Res<()> {
    let done = store(db, c, all);
    db.builder.ring();
    done
}
fn store(db: &Db, c: &Coll, all: &[Info]) -> Res<()> {
    let id = uuid_text(&c.uuid);
    if all.is_empty() {
        return keep(db, &id, None);
    }
    let d = doc(|o| {
        o.str("_id", &id);
        o.str("ns", &c.ns);
        let a = o.begin_el(ARRAY, b"indexes");
        for (n, i) in all.iter().enumerate() {
            let x = o.begin_el(DOC, &idx(n));
            o.str("id", &i.id);
            o.str("name", &i.name);
            o.str("type", if i.vector { "vectorSearch" } else { "search" });
            o.doc("definition", &i.definition);
            o.end(x);
        }
        o.end(a);
    });
    keep(db, &id, Some(&d))
}

/// Takes away the definitions whose collection is no longer there. Called after collections have been dropped.
pub fn tidy(db: &Db) -> Res<()> {
    let Some(c) = db.coll(KEPT)? else { return Ok(()) };
    let all: Vec<String> = {
        let d = c.look()?;
        d.ids.all().filter_map(|rid| d.doc(&db.log, rid)).filter_map(|d| opt_str(d, "_id").map(Into::into)).collect()
    };
    if all.is_empty() {
        return Ok(());
    }
    let there: HashSet<String> = db.colls().iter().map(|c| uuid_text(&c.uuid)).collect();
    all.iter().filter(|id| !there.contains(*id)).try_for_each(|id| keep(db, id, None))
}
/// The definitions of all indexes for vectors, with the UUIDs of their collections.
pub fn vectors(db: &Db) -> Res<Vec<([u8; 16], Vec<u8>)>> {
    let Some(c) = db.coll(KEPT)? else { return Ok(vec![]) };
    let d = c.look()?;
    let mut all = vec![];
    for x in (0..d.ids.len()).filter_map(|rid| d.doc(&db.log, rid as u32)) {
        let id: Option<Vec<u8>> = opt_str(x, "_id").map(|s| s.replace('-', "")).and_then(|s| (0..s.len()).step_by(2).map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok()).collect());
        let Some(id) = id.and_then(|b| b.try_into().ok()) else { continue };
        for i in get(x, b"indexes").iter().flat_map(|a| a.items()).filter(|i| opt_str(i.v, "type") == Some("vectorSearch")) {
            all.push((id, opt_doc(i.v, "definition").to_vec()));
        }
    }
    Ok(all)
}
fn one(db: &Db, id: &str) -> Res<Option<Vec<u8>>> {
    let Some(c) = db.coll(KEPT)? else { return Ok(None) };
    let d = c.look()?;
    Ok(d.find_id(&db.log, &V::str(id).el()).and_then(|rid| d.doc(&db.log, rid)).map(<[u8]>::to_vec))
}
/// Stores the document with this _id, or takes it away.
fn keep(db: &Db, id: &str, doc: Option<&[u8]>) -> Res<()> {
    let c = match db.coll(KEPT)? {
        Some(c) => c,
        None if doc.is_none() => return Ok(()),
        None => db.create(KEPT, Options::default())?,
    };
    let mut d = c.change()?;
    let old = d.find_id(&db.log, &V::str(id).el());
    match (old, doc) {
        (Some(rid), Some(doc)) => d.replace(&db.log, &c, rid, doc),
        (Some(rid), None) => d.remove(&db.log, &c, rid),
        (None, Some(doc)) => d.insert(&db.log, &c, doc).map(|_| ()),
        (None, None) => Ok(()),
    }
}
