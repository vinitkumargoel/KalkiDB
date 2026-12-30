//! Which indexes a collection takes: how a specification has to look, and what clashes with the indexes there are.
use crate::types::bson::*;
use crate::base::err::*;
use crate::types::show::json;
use crate::storage::index::Def;
use crate::storage::options::{self, invalid};
use crate::storage::store::{Coll, Data, is_id_key};
use std::sync::Arc;

/// Refuses the kinds of index a time series does not take.
pub(super) fn series_index(d: &Def, t: &options::Series, collated: bool) -> Res<()> {
    if is_id_key(&d.key_doc) && d.name == "_id_" {
        return bad("The index name '_id_' is reserved for the _id index, which must have key pattern {_id: 1}, found key: { control.min._id: 1, control.max._id: 1 }");
    }
    if matches!(d.kind, crate::storage::spec::Kind::Text(_)) {
        return invalid("Text indexes are not supported on time-series collections");
    }
    if d.key.iter().any(|(p, _)| p.s.ends_with("$**") && !t.is_meta(&p.s)) {
        return err(7246201, format!("Error in specification {} :: caused by :: Index Key can contain only one wildcard index field", json(&El { t: DOC, key: b"", v: &d.to_doc() })));
    }
    if d.unique {
        return invalid("Unique indexes are not supported on time-series collections");
    }
    if d.sparse && d.key[0].0.s != t.time && d.key.iter().any(|(p, _)| !t.is_meta(&p.s)) {
        return invalid("Sparse indexes are not supported on time-series measurements");
    }
    if d.partial.is_some() && collated {
        return err(INDEX_OPTIONS_CONFLICT, "On a time-series collection, partialFilterExpression and collation arguments are incompatible");
    }
    let mut f = vec![];
    let on_meta = d.partial.as_ref().is_some_and(|(_, m)| crate::engine::plan::filter_fields(m, &mut f) && f.iter().all(|f| t.is_meta(f)));
    if d.ttl.is_some() && on_meta && d.key[0].0.s != t.time {
        return invalid("TTL indexes on non-time fields are not supported on time-series collections");
    }
    if d.ttl.is_some() && !on_meta {
        return invalid("TTL indexes on time-series collections require a partialFilterExpression on the metaField");
    }
    for e in iter(&d.key_doc).filter(|e| matches!(e.as_str(), Some("hashed" | "2d"))) {
        if !t.is_meta(&String::from_utf8_lossy(e.key)) {
            let k = json(&El { t: DOC, key: b"", v: &d.key_doc });
            return err(
                CANNOT_CREATE_INDEX,
                format!(
                    "BadValue: Invalid index spec for time-series collection: {k}. Indexes on {}: {}",
                    if e.key == t.time.as_bytes() { "the time field must be ascending or descending (numbers only)" } else { "measurement fields must be ascending or descending (numbers only), or '2dsphere'" },
                    crate::language::args::shown_field(&e)
                ),
            );
        }
    }
    Ok(())
}
/// Is there already an index like this one? Some(true): the very same; an error: one that clashes.
pub(super) fn compare(have: &Def, new: &Def) -> Res<bool> {
    let ident = |d: &Def| (d.shape(), d.partial.as_ref().map(|p| crate::commands::explain::normal(&p.0)), d.unique, d.sparse, d.rule.map(|r| r as *const _));
    let words = |d: &Def| {
        let mut o = vec![];
        if let crate::storage::spec::Kind::Text(t) = &d.kind {
            // the version makes no difference here
            let mut all = vec![];
            let at = all.begin();
            t.spec.write(&mut all);
            all.end(at);
            iter(&all).filter(|e| e.key != b"textIndexVersion").for_each(|e| o.el(&e));
        }
        if let crate::storage::spec::Kind::Geo(g) = &d.kind {
            let mut all = vec![];
            let at = all.begin();
            crate::storage::geokeys::write(g, &mut all);
            all.end(at);
            iter(&all).filter(|e| e.key != b"2dsphereIndexVersion").for_each(|e| o.el(&e));
        }
        o
    };
    let (same, opts) = (ident(have) == ident(new), (have.ttl, have.hidden, have.prepare, words(have)) == (new.ttl, new.hidden, new.prepare, words(new)));
    let show = |d: &Def| {
        // these come before the key in MongoDB's messages
        let (doc, mut o) = (d.to_doc(), vec![]);
        let first = |e: &El| matches!(e.key, b"v" | b"unique" | b"hidden");
        let s = o.begin();
        iter(&doc).filter(first).for_each(|e| o.el(&e));
        iter(&doc).filter(|e| !first(e)).for_each(|e| o.el(&e));
        o.end(s);
        json(&El { t: DOC, key: b"", v: &o })
    };
    let both = || format!("Requested index: {}, existing index: {}", show(new), show(have));
    if have.name == new.name {
        if !same {
            return err(
                INDEX_KEY_SPECS_CONFLICT,
                format!("An existing index has the same name as the requested index. When index names are not specified, they are auto generated and can cause conflicts. Please refer to our documentation. {}", both()),
            );
        }
        if !opts {
            return err(INDEX_OPTIONS_CONFLICT, format!("An equivalent index already exists with the same name but different options. {}", both()));
        }
        return Ok(true);
    }
    if same {
        return err(INDEX_OPTIONS_CONFLICT, if opts { format!("Index already exists with a different name: {}", have.name) } else { format!("An equivalent index already exists with a different name and options. {}", both()) });
    }
    if matches!((&have.kind, &new.kind), (crate::storage::spec::Kind::Text(_), crate::storage::spec::Kind::Text(_))) {
        return err(CANNOT_CREATE_INDEX, format!("only one text index per collection allowed, found existing text index \"{}\"", have.name));
    }
    Ok(false)
}
/// Refuses to make an index unique, with the _ids of the documents that share keys, if there are any.
pub(super) fn clashes(log: &crate::storage::log::Log, d: &Data, index: &str) -> Res<()> {
    const MOST: usize = 8 << 20;
    let mut all: Vec<V> = vec![];
    let mut size = 0;
    d.idx.iter().find(|i| i.def.name == index).unwrap().repeats(|rids| {
        let ids: Vec<V> = rids.iter().filter_map(|r| Some(V::of(get(d.doc(log, *r)?, b"_id")?).owned())).collect();
        size += ids.iter().map(|v| v.b.len() + 8).sum::<usize>();
        let mut o = vec![];
        let at = o.begin();
        o.raw(ARRAY, b"ids", &V::array(ids).b);
        o.end(at);
        if size <= MOST {
            all.push(V { t: DOC, b: o.into() });
        }
        Ok(size <= MOST)
    })?;
    if all.is_empty() && size == 0 {
        return Ok(());
    }
    let what = if size > MOST { "Too many conflicting documents were detected. Please resolve them and rerun collMod." } else { "Please resolve conflicting documents before running collMod again." };
    let mut extra = vec![];
    extra.raw(ARRAY, b"violations", &V::array(all).b);
    Err(Err { code: CANNOT_CONVERT_INDEX_TO_UNIQUE, msg: format!("Cannot convert the index to unique. {what}"), extra })
}
/// Looks at the parts of a new index's specification that need no reading of its key.
pub(super) fn well_formed(s: &[u8], lax: bool) -> Res<()> {
    if let Some(e) = iter(s).find(|e| !lax && !INDEX_OPTIONS.contains(&&String::from_utf8_lossy(e.key)[..])) {
        return err(INVALID_INDEX_SPECIFICATION_OPTION, format!("The field '{}' is not valid for an index specification. Specification: {}", String::from_utf8_lossy(e.key), json(&El { t: DOC, key: b"", v: s })));
    }
    for e in iter(s) {
        match e.key {
            b"key" if e.t != DOC => return err(TYPE, format!("The field 'key' must be an object, but got {}", type_name(e.t))),
            b"name" if e.t != STR => return err(TYPE, format!("The field 'name' must be a string, but got {}", type_name(e.t))),
            b"unique" | b"sparse" | b"background" | b"prepareUnique" | b"dropDups" if !e.is_num() && e.t != BOOL => {
                let o = String::from_utf8_lossy(e.key);
                return err(TYPE, format!("The field '{o} has value {o}: {}, which is not convertible to bool", json(&e)));
            }
            _ => {}
        }
    }
    crate::language::text::Spec::typed(s)?;
    let there = |k: &str| if get(s, k.as_bytes()).is_some() { Ok(()) } else { err(PARSE, format!("The '{k}' field is a required property of an index specification")) };
    there("key")?;
    if let Err(e) = there("name") {
        // what is wrong with the key comes first
        return Def::parse(s).map_or_else(|k| Err(if k.code == CANNOT_CREATE_INDEX && !k.msg.ends_with("must all be adjacent") { k } else { e.clone() }), |_| Err(e.clone()));
    }
    if get(s, b"collation").is_some_and(|c| c.t == DOC && is_empty(c.v)) {
        return bad("The field 'collation' cannot be an empty object.");
    }
    Ok(())
}

/// What an index specification may hold. Options for kinds of index there are none of here have no effect in MongoDB either.
const INDEX_OPTIONS: &[&str] = &[
    "key", "name", "unique", "sparse", "partialFilterExpression", "expireAfterSeconds", "hidden", "v", "ns", "background", "storageEngine", "weights", "default_language", "language_override", "textIndexVersion",
    "2dsphereIndexVersion", "bits", "min", "max", "bucketSize", "collation", "wildcardProjection", "prepareUnique", "dropDups", "clustered", "originalSpec", "coarsestIndexedLevel", "finestIndexedLevel",
];
/// Words what went wrong while an index was built. On a collection that the command makes, there is only the reason.
fn unbuilt(c: Option<&Arc<Coll>>, e: Err) -> Err {
    let Some(c) = c else { return e };
    let build = options::shown_uuid(&random_bytes());
    let none = if c.read().bytes == 0 { format!("index build on empty collection failed: {build} :: caused by :: ") } else { String::new() };
    Err { msg: format!("Index build failed: {build}: Collection {} ( {} ) :: caused by :: {none}{}", c.ns, options::shown_uuid(&c.uuid), e.msg), ..e }
}
/// Refuses options that MongoDB looks at last, so that a clash with an index there is comes before them.
pub(super) fn late(c: Option<&Arc<Coll>>, s: &[u8]) -> Res<()> {
    let clash = |n: &Def| c.map_or(Ok(()), |c| c.read().ready().try_for_each(|i| compare(&i.def, n).map(|_| ())));
    let e = match Def::parse(s) {
        Err(e) if e.code == CANNOT_CREATE_INDEX && e.msg.contains("TTL index 'expireAfterSeconds'") => {
            // it is compared as if it were the longest time
            let mut o = vec![];
            let d = o.begin();
            iter(s).for_each(|e| if e.key == b"expireAfterSeconds" { o.i32("expireAfterSeconds", i32::MAX) } else { o.el(&e) });
            o.end(d);
            clash(&Def::parse(&o)?)?;
            e
        }
        Ok(d) => {
            let crate::storage::spec::Kind::Geo(g) = &d.kind else { return Ok(()) };
            let Err(e) = crate::storage::geokeys::check(g, s, opt_doc(s, "key")) else { return Ok(()) };
            clash(&d)?;
            unbuilt(c, e)
        }
        _ => return Ok(()),
    };
    Err(e)
}
/// Which of the new indexes must be built? Refuses those that clash with one there is, or with each other.
pub(super) fn fresh<'d>(c: Option<&Arc<Coll>>, new: &'d [Def]) -> Res<Vec<&'d Def>> {
    let text = |d: &Def| matches!(d.kind, crate::storage::spec::Kind::Text(_));
    let one = |have: &Def, n: &Def| if text(have) && text(n) { err(CANNOT_CREATE_INDEX, format!("only one text index per collection allowed, found existing text index \"{}\"", have.name)) } else { Ok(()) };
    let mut fresh: Vec<&Def> = vec![];
    for n in new.iter().filter(|n| c.is_some_and(|c| c.series) || !is_id_key(&n.key_doc)) {
        if let Some(c) = c {
            let d = c.read();
            if d.ready().map(|i| compare(&i.def, n)).collect::<Res<Vec<bool>>>()?.contains(&true) {
                continue;
            }
            d.ready().try_for_each(|i| one(&i.def, n))?;
        }
        for f in &fresh {
            let same = match compare(f, n) {
                Ok(false) => one(f, n),
                Ok(true) if c.is_some_and(|c| c.read().bytes > 0) => err(OPERATION_FAILED, "Cannot build two identical indexes. Try again without duplicate indexes."),
                Ok(true) => err(INDEX_ALREADY_EXISTS, format!("Identical index already exists: {}", f.name)),
                Err(e) => Err(e),
            };
            same.map_err(|e| unbuilt(c, e))?;
        }
        fresh.push(n);
    }
    Ok(fresh)
}
pub(super) fn find_index(d: &Data, e: &El) -> Option<String> {
    match e.t {
        DOC => d.ready().find(|i| i.def.keyed(e.v)).map(|i| i.def.name.clone()),
        _ => d.ready().find(|i| Some(&i.def.name[..]) == e.as_str()).map(|i| i.def.name.clone()),
    }
}
