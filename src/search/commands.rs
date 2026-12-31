//! createSearchIndexes, updateSearchIndex, dropSearchIndex and listSearchIndexes.
use crate::base::chance::random_u64;
use crate::base::cluster_part::{self, Part};
use crate::base::err::*;
use crate::base::lock::Mutex;
use crate::commands::cmd::Cx;
use crate::search::def::{self, Info, SearchDef, VectorDef};
use crate::types::bson::*;

/// Held while the definitions of a collection are read and written again.
static CHANGE: Mutex<()> = Mutex::new(());
const MOST: usize = 64;

/// A router has no collections, and a shard has only a part of one, so neither could rank the results of a whole.
pub fn here() -> bool {
    cluster_part::part() == Part::None
}
pub fn elsewhere<T>() -> Res<T> {
    err(crate::pipeline::parse::NEEDS_ATLAS, "Search indexes, $search and $vectorSearch are not supported in a sharded cluster")
}
fn check(vector: bool, definition: &[u8]) -> Res<()> {
    if definition.len() > 1 << 16 {
        return bad("A search index definition may be at most 64 KiB");
    }
    if vector { VectorDef::parse(definition).map(|_| ()) } else { SearchDef::parse(definition).map(|_| ()) }
}
pub fn run(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let ns = cx.ns()?;
    let name = cx.name;
    if !here() {
        return elsewhere();
    }
    let db = cx.srv.db.clone();
    let coll = match db.any(&ns)? {
        Some(c) if c.is_view() => return err(COMMAND_NOT_SUPPORTED_ON_VIEW, format!("Namespace {ns} is a view, not a collection")),
        c => c,
    };
    if name == "listSearchIndexes" {
        let (id, wanted) = (opt_str(cx.body, "id"), opt_str(cx.body, "name"));
        let all = match &coll {
            Some(c) => def::list(&db, c)?,
            None => vec![],
        };
        let c = o.begin_el(DOC, b"cursor");
        o.i64("id", 0);
        o.str("ns", &ns);
        let a = o.begin_el(ARRAY, b"firstBatch");
        for (n, i) in all.iter().filter(|i| id.is_none_or(|x| x == i.id) && wanted.is_none_or(|x| x == i.name)).enumerate() {
            o.raw(DOC, &idx(n), &i.shown());
        }
        o.end(a);
        o.end(c);
        return Ok(());
    }
    let Some(coll) = coll else {
        return err(NS_NOT_FOUND, format!("Collection {ns} does not exist"));
    };
    if ns.split_once('.').is_some_and(|x| x.1.starts_with("system.")) || coll.series || crate::storage::store::internal_db(cx.db) {
        return bad(format!("Search indexes can't be created on {ns}"));
    }
    let _one = CHANGE.lock().unwrap();
    let mut all = def::list(&db, &coll)?;
    match name {
        "createSearchIndexes" => {
            let Some(list) = get(cx.body, b"indexes") else { return missing("createSearchIndexes.indexes") };
            if list.t != ARRAY {
                return err(TYPE, format!("BSON field 'createSearchIndexes.indexes' is the wrong type '{}', expected type 'array'", type_name(list.t)));
            }
            let mut made = vec![];
            for i in list.items() {
                if i.t != DOC {
                    return err(TYPE, "Each search index must be a document");
                }
                let Some(definition) = get(i.v, b"definition").filter(|d| d.t == DOC) else { return missing("createSearchIndexes.indexes.definition") };
                let name = match get(i.v, b"name") {
                    Some(n) => n.as_str().filter(|n| !n.is_empty() && n.len() <= 128).map_or_else(|| bad("A search index name must be a string of 1 to 128 bytes"), Ok)?,
                    None => "default",
                };
                let vector = match opt_str(i.v, "type") {
                    None | Some("search") => false,
                    Some("vectorSearch") => true,
                    Some(t) => return bad(format!("Unknown search index type '{t}': expected 'search' or 'vectorSearch'")),
                };
                check(vector, definition.v)?;
                if all.iter().any(|x| x.name == name) {
                    return err(INDEX_ALREADY_EXISTS, format!("A search index named '{name}' already exists on {ns}"));
                }
                if all.len() >= MOST {
                    return bad(format!("A collection may have at most {MOST} search indexes"));
                }
                let id = format!("{:016x}{:08x}", random_u64(), random_u64() as u32);
                made.push((id.clone(), name.to_string()));
                all.push(Info { id, name: name.into(), vector, definition: definition.v.to_vec() });
            }
            def::save(&db, &coll, &all)?;
            let a = o.begin_el(ARRAY, b"indexesCreated");
            for (n, (id, name)) in made.iter().enumerate() {
                let x = o.begin_el(DOC, &idx(n));
                o.str("id", id);
                o.str("name", name);
                o.end(x);
            }
            o.end(a);
            Ok(())
        }
        _ => {
            let (id, wanted) = (opt_str(cx.body, "id"), opt_str(cx.body, "name"));
            if id.is_some() == wanted.is_some() {
                return bad(format!("{name} needs exactly one of 'id' and 'name'"));
            }
            let Some(at) = all.iter().position(|i| id == Some(&i.id) || wanted == Some(&i.name)) else {
                return err(INDEX_NOT_FOUND, format!("No search index '{}' on {ns}", id.or(wanted).unwrap_or("")));
            };
            if name == "dropSearchIndex" {
                all.remove(at);
            } else {
                let Some(d) = get(cx.body, b"definition").filter(|d| d.t == DOC) else { return missing("updateSearchIndex.definition") };
                check(all[at].vector, d.v)?;
                all[at].definition = d.v.to_vec();
            }
            def::save(&db, &coll, &all)
        }
    }
}
fn missing<T>(field: &str) -> Res<T> {
    crate::base::err::missing(field)
}
