//! The tools that read collections.
use super::pipelines::{arrange, guard, prepared};
use super::{Call, answer, json, json_list, quoted_data, stage};
use crate::base::err::*;
use crate::doors::agents::agent::overlap;
use crate::types::bson::*;

/// Documents that are looked at to tell which fields a collection has.
const SAMPLE: i32 = 200;
const MAX_FIELDS: usize = 200;

pub(super) fn list_collections(c: &mut Call) -> Res<String> {
    const MOST: usize = 1000;
    let mut dbs: Vec<&str> = c.agent.access.iter().map(|a| &a.db[..]).collect();
    dbs.sort_unstable();
    dbs.dedup();
    let mut o = vec![];
    for db in dbs {
        let r = c.command(db, |o| {
            o.i32("listCollections", 1);
            o.bool("nameOnly", true);
            o.bool("authorizedCollections", true);
            o.doc("cursor", &doc(|o| o.i64("batchSize", 100_000)));
        })?;
        let mut all: Vec<_> = get_path(&r, b"cursor.firstBatch").iter().flat_map(|b| b.items()).filter_map(|e| Some((opt_str(e.v, "name")?.to_string(), opt_str(e.v, "type")?.to_string()))).collect();
        all.sort();
        for (name, kind) in all {
            let Ok(hide) = c.reads(db, &name) else { continue };
            o.push(doc(|o| {
                o.str("database", db);
                o.str("collection", &name);
                if kind != "collection" {
                    o.str("type", &kind);
                }
                if let Some(n) = c.size(db, &name) {
                    o.int("documents", n as i64);
                }
                if !hide.is_empty() {
                    o.bool("someFieldsAreHidden", true);
                }
            }));
        }
    }
    let (all, mut size) = (o.len(), 0);
    // (in JSON it takes a little more)
    let fits = o.iter().take(MOST).take_while(|d| {
        size += json(d).map_or(0, |j| j.len() + 2);
        size <= c.agent.bytes()
    });
    let fits = fits.count();
    o.truncate(fits);
    c.docs = o.len();
    let list = json_list(&o)?;
    let head = if all > fits { format!("The first {fits} of {all} collections.") } else { format!("{all} collection{}.", if all == 1 { "" } else { "s" }) };
    Ok(quoted_data(&head, &list, ""))
}
/// What is known of the fields: for each path, how often it had which type.
#[derive(Default)]
struct Fields(Vec<(String, Vec<(&'static str, usize)>)>);
impl Fields {
    fn add(&mut self, path: &str, d: &[u8], deep: usize) {
        for e in iter(d) {
            let name = format!("{path}{}", String::from_utf8_lossy(e.key));
            let t = type_name(e.t);
            let i = match self.0.iter().position(|f| f.0 == name) {
                Some(i) => i,
                None if self.0.len() < MAX_FIELDS => {
                    self.0.push((name.clone(), vec![]));
                    self.0.len() - 1
                }
                None => continue,
            };
            match self.0[i].1.iter_mut().find(|x| x.0 == t) {
                Some(x) => x.1 += 1,
                None => self.0[i].1.push((t, 1)),
            }
            if deep == 0 {
                continue;
            }
            match e.t {
                DOC => self.add(&format!("{name}."), e.v, deep - 1),
                ARRAY => e.items().filter(|x| x.t == DOC).take(3).for_each(|x| self.add(&format!("{name}."), x.v, deep - 1)),
                _ => {}
            }
        }
    }
}
pub(super) fn describe(c: &mut Call) -> Res<String> {
    let (db, coll, hide) = c.collection()?;
    let Some(found) = c.srv.db.any(&format!("{db}.{coll}"))? else { return err(NS_NOT_FOUND, format!("There is no collection {db}.{coll}")) };
    let view = found.is_view();
    drop(found);
    let seen = |path: &str| !hide.iter().any(|h| overlap(h, path));
    let mut o = vec![];
    let at = o.begin();
    o.str("collection", &format!("{db}.{coll}"));
    o.str("type", if view { "view" } else { "collection" });
    if !view {
        let s = c.command(&db, |o| o.str("collStats", &coll))?;
        for (from, to) in [("count", "documents"), ("size", "bytes"), ("avgObjSize", "bytesPerDocument"), ("storageSize", "bytesOnDisk"), ("totalIndexSize", "bytesOfIndexes")] {
            if let Some(e) = get(&s, from.as_bytes()) {
                o.raw(e.t, to.as_bytes(), e.v);
            }
        }
        let r = c.command(&db, |o| {
            o.str("listIndexes", &coll);
            o.doc("cursor", &doc(|o| o.i32("batchSize", 1000)));
        })?;
        let mut all = vec![];
        let mut size = 0;
        for i in get_path(&r, b"cursor.firstBatch").iter().flat_map(|b| b.items()) {
            size += i.v.len() * 2;
            if size > c.agent.bytes() / 2 {
                break;
            }
            // an index would tell the names of hidden fields
            if !iter(opt_doc(i.v, "key")).all(|k| seen(&String::from_utf8_lossy(k.key)) && (hide.is_empty() || !k.key.starts_with(b"_fts") && !k.key.contains(&b'$'))) {
                continue;
            }
            all.push(V::own(
                DOC,
                doc(|o| {
                    for e in iter(i.v).filter(|e| matches!(e.key, b"name" | b"key" | b"unique" | b"sparse" | b"expireAfterSeconds" | b"hidden")) {
                        o.el(&e);
                    }
                    if get(i.v, b"partialFilterExpression").is_some() {
                        o.bool("partial", true);
                    }
                }),
            ));
        }
        o.raw(ARRAY, b"indexes", &V::array(all).b);
    }
    // a view may have to work out all of it for a sample
    let some = if view { doc(|o| o.i32("$limit", SAMPLE)) } else { stage("$sample", DOC, &doc(|o| o.i32("size", SAMPLE))) };
    let docs = c.documents(&db, Some(&coll), &arrange(&hide, if view { vec![] } else { vec![some.clone()] }).into_iter().chain(view.then_some(some)).collect::<Vec<_>>(), SAMPLE as i64 + 1)?;
    let mut f = Fields::default();
    docs.iter().for_each(|d| f.add("", d, 4));
    o.int("documentsLookedAt", docs.len() as i64);
    let list = o.begin_el(DOC, b"fields");
    let mut cut = false;
    for (name, types) in &f.0 {
        // (beside the quotes and such that JSON adds)
        cut = json(&doc(|x| x.str(&name.replace('\0', ""), ""))).map_or(0, |j| j.len()) + o.len() + o.len() / 8 > c.agent.bytes();
        if cut {
            break;
        }
        let n: usize = types.iter().map(|t| t.1).sum();
        let types = types.iter().map(|t| t.0).collect::<Vec<_>>().join(" or ");
        let some = !name.contains('.') && n < docs.len();
        o.str(&name.replace('\0', ""), &if some { format!("{types}, in {}% of them", (100 * n / docs.len()).max(1)) } else { types });
    }
    o.end(list);
    if cut {
        o.str("more", "There are more fields than fit into an answer.");
    }
    if !hide.is_empty() {
        o.str("note", "Some fields are hidden from you. They are not listed here, and you can't get them.");
    }
    o.end(at);
    Ok(quoted_data("What is known of this collection.", &json(&o)?, ""))
}
pub(super) fn find(c: &mut Call) -> Res<String> {
    let most = c.whole("limit")?.filter(|n| *n > 0).unwrap_or(i64::MAX).min(c.agent.docs());
    let (db, coll, stages) = prepared(c, most + 1)?;
    guard(c, &db, &coll, &stages)?;
    let docs = c.documents(&db, Some(&coll), &stages, most + 2)?;
    answer(c, &docs, most)
}
pub(super) fn aggregate(c: &mut Call) -> Res<String> {
    if c.arg("pipeline").is_none() {
        return bad("pipeline is needed");
    }
    find(c)
}
