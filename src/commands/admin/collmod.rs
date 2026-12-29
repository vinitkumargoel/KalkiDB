//! collMod: changes of options, limits and indexes of a collection.
use crate::base::clock::now_ms;
use crate::types::bson::*;
use crate::commands::cmd::Cx;
use crate::base::err::*;
use crate::engine::exec::check_live;
use crate::types::show::json;
use crate::storage::oplog;
use crate::storage::options::{self, Check, Options, invalid};
use crate::storage::store::{Coll, is_id_key};
use crate::commands::users;
use std::sync::atomic::Ordering::*;
use super::index_rules::{clashes, find_index};
use super::views::check_view;

/// What a collection's options were, as the oplog has it.
fn old_options(c: &Coll) -> Vec<u8> {
    doc(|o| {
        let d = o.begin_el(DOC, b"collectionOptions_old");
        oplog::uuid(o, "uuid", &c.uuid);
        c.options().put(o);
        o.end(d);
    })
}
/// collMod's cappedSize and cappedMax, once they are found right.
struct Limits {
    size: Option<i64>,
    max: Option<i64>,
    /// Both as they will be.
    new: (i64, i64),
}
fn limits(cx: &Cx, c: &Coll) -> Res<Option<Limits>> {
    let [size, max] = ["cappedSize", "cappedMax"].map(|k| get(cx.body, k.as_bytes()).filter(|e| e.is_num()).map(|e| e.whole()));
    if size.or(max).is_none() {
        return Ok(None);
    }
    if let Some(m) = max.filter(|m| *m >= 1 << 31) {
        return bad(format!("BSON field 'cappedMax' value must be < 2147483648, actual value '{m}'"));
    }
    if let Some(s) = size.filter(|s| !(1..=1 << 50).contains(s)) {
        return bad(if s < 1 { format!("BSON field 'cappedSize' value must be >= 1, actual value '{s}'") } else { format!("BSON field 'cappedSize' value must be <= 1125899906842624, actual value '{s}'") });
    }
    if c.series {
        return Ok(None); // MongoDB takes it and does nothing with it
    }
    let Some((s, m)) = c.capped else { return err(INVALID_OPTIONS, "Collection must be capped.") };
    Ok(Some(Limits { size, max, new: (size.unwrap_or(s), max.map_or(m, |m| if m <= 0 { i32::MAX as i64 } else { m })) }))
}
pub(super) fn coll_mod(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    if cx.srv.auth && get(cx.body, b"viewOn").is_some() != get(cx.body, b"pipeline").is_some() {
        return err(INVALID_OPTIONS, "Must specify both 'viewOn' and 'pipeline' when modifying a view and auth is enabled");
    }
    users::may_show(cx, cx.arg.as_str().unwrap_or(""))?;
    let (ns, b) = (cx.ns()?, cx.body);
    let c = cx.srv.db.any(&ns)?;
    if get(b, b"validator").is_some_and(|e| e.t == DOC && !is_empty(e.v)) {
        options::no_check(&ns, c.as_ref().map(|c| &c.uuid))?;
    }
    if ns == "local.oplog.rs" && c.is_none() && cx.srv.db.log.replicated() {
        if ["cappedSize", "cappedMax"].iter().any(|k| get(b, k.as_bytes()).is_some_and(|e| e.is_num())) {
            return err(INVALID_OPTIONS, "Cannot resize the oplog using this command. Use the 'replSetResizeOplog' command instead.");
        }
        return Ok(()); // its options are not kept
    }
    let Some(c) = c else { return err(NS_NOT_FOUND, format!("namespace does not exist: {ns}")) };
    let have = c.options();
    let kind = have.kind();
    for e in iter(b).skip(1).filter(|e| e.t != NULL || e.key == b"expireAfterSeconds") {
        let k = String::from_utf8_lossy(e.key);
        match &k[..] {
            "viewOn" | "pipeline" if kind != "view" => return invalid(format!("option only supported on a view: {k}")),
            "timeseries" if kind != "timeseries" => return invalid(format!("option only supported on a time-series collection: {k}")),
            "index" | "validator" | "validationLevel" | "validationAction" | "expireAfterSeconds" | "changeStreamPreAndPostImages" | "cappedSize" | "cappedMax" if kind == "view" => {
                return invalid(format!("option not supported on a view: {k}"));
            }
            "validator" | "validationLevel" | "validationAction" | "changeStreamPreAndPostImages" if kind == "timeseries" => return invalid(format!("option not supported on a time-series collection: {k}")),
            "expireAfterSeconds" if e.t != STR && !e.is_num() => return err(TYPE, format!("BSON field 'collMod.expireAfterSeconds' is the wrong type '{}', expected types '[string, long]'", type_name(e.t))),
            "expireAfterSeconds" if kind == "collection" && have.clustered.is_none() => return invalid("'expireAfterSeconds' option is only supported on collections clustered by _id"),
            _ => {}
        }
    }
    cx.fields(&[("index", "o"), ("dryRun", "f"), ("cappedSize", "n"), ("cappedMax", "n")])?;
    let dry = opt_bool(b, "dryRun", false);
    if dry {
        let index = opt_doc(b, "index");
        if is_empty(index) {
            return err(INVALID_OPTIONS, "dry run mode requires an valid index modification.");
        }
        if !opt_bool(index, "unique", false) {
            return err(INVALID_OPTIONS, "dry run mode requires an index modification with unique: true.");
        }
        let one = |d: &[u8], known: &[&[u8]]| iter(d).skip(1).all(|e| known.contains(&e.key) || crate::commands::cmd::generic(e.key) || e.t == NULL);
        if !one(b, &[b"index", b"dryRun"]) || iter(index).any(|e| !matches!(e.key, b"name" | b"keyPattern" | b"unique") && e.t != NULL) {
            return err(INVALID_OPTIONS, "unique: true cannot be combined with any other modification in dry run mode.");
        }
    }
    const OPTIONS: [&str; 8] = ["validator", "validationLevel", "validationAction", "changeStreamPreAndPostImages", "timeseries", "expireAfterSeconds", "viewOn", "pipeline"];
    // everything that can be refused comes before the first change
    let new = OPTIONS.iter().any(|k| get(b, k.as_bytes()).is_some_and(|e| e.t != NULL)).then(|| changed(cx, &ns, &c)).transpose()?;
    let limits = if c.is_view() { None } else { limits(cx, &c)? };
    let index = match get(b, b"index").filter(|i| i.t == DOC && !c.is_view()) {
        Some(i) => index_change(cx, &c, &i)?,
        None => None,
    };
    if dry {
        return Ok(());
    }
    drop(cx.srv.db.take(&c)?); // what open transactions have written followed the old options
    let mut old = old_options(&c);
    if let Some((_, did)) = &index {
        old.truncate(old.len() - 1);
        let x = old.begin_el(DOC, b"indexOptions_old");
        for e in iter(did).filter(|e| e.key.ends_with(b"_old")) {
            old.raw(e.t, e.key.strip_suffix(b"_old").unwrap(), e.v);
        }
        old.end(x);
        old.end(0);
    }
    oplog::altered(&c, "collMod", old, |o| {
        if let Some(l) = &limits {
            l.size.inspect(|s| o.i64("cappedSize", *s));
            l.max.inspect(|m| o.i64("cappedMax", *m));
        }
        if let Some((name, did)) = &index {
            let d = o.begin_el(DOC, b"index");
            o.str("name", name);
            for e in iter(did) {
                e.key.strip_suffix(b"_new").inspect(|k| o.raw(e.t, k, e.v));
            }
            o.end(d);
        }
        OPTIONS.iter().filter_map(|k| get(b, k.as_bytes())).filter(|e| e.t != NULL).for_each(|e| o.el(&e));
    });
    let mut c = c;
    let options = new.is_some();
    if let Some(new) = new {
        cx.srv.db.alter(&c, |o| {
            *o = new;
            Ok(())
        })?;
        c.altered.store(cx.srv.db.log.last().ts, Release);
    }
    if let Some(l) = &limits {
        cx.srv.db.limit(&c, l.new, true)?;
        let Some(now) = cx.srv.db.coll(&c.ns)? else { return Ok(()) };
        c = now;
    }
    if let Some((name, did)) = &index {
        change_index(cx, &c, name, did)?;
        o.extend_from_slice(&did[4..did.len() - 1]);
    } else if !options && limits.is_none() {
        // change streams tell of it all the same
        if cx.srv.db.log.replicated() || !cx.srv.db.has_filed(&c) {
            cx.srv.db.save(&cx.srv.db.change_catalog())?;
        }
    }
    Ok(())
}
/// The options that collMod leaves a collection with.
fn changed(cx: &mut Cx, ns: &str, c: &Coll) -> Res<Options> {
    const C: &str = "collMod";
    let (b, have) = (cx.body, c.options());
    let opt = |k: &str| get(b, k.as_bytes()).filter(|e| e.t != NULL);
    let mut new = (*have).clone();
    if let Some(e) = opt("validator") {
        if e.t != DOC {
            return options::wrong(C, "validator", &e, "object");
        }
        new.check = Check::parse(e.v, c.rule).map_err(|e| Err { msg: format!("Parsing of collection validator failed :: caused by :: {}", e.msg), ..e })?;
    }
    if let Some(e) = opt("validationLevel") {
        new.level = Some(options::level(C, &e)?);
    }
    if let Some(e) = opt("validationAction") {
        new.action = Some(options::action(C, &e)?);
    }
    if ["validator", "validationLevel", "validationAction"].iter().any(|k| opt(k).is_some()) {
        new.level.get_or_insert(options::Level::Strict);
        new.action.get_or_insert(options::Action::Error);
        new.veiled().map_err(|e| e.inside(if opt("validator").is_some() { "Parsing of collection validator failed" } else { "Failed to set validation options :: caused by :: Parsing of collection validator failed" }))?;
    }
    if let Some(e) = opt("changeStreamPreAndPostImages") {
        new.images = options::images(C, &e, &c.ns)?;
    }
    if let Some(e) = opt("expireAfterSeconds") {
        new.expire = options::expiry(&e, "clusteredIndex::expireAfterSeconds")?;
        new.expire.map_or(Ok(()), options::recent)?;
    }
    if let Some(e) = opt("timeseries") {
        if e.t != DOC {
            return options::wrong(C, "timeseries", &e, "object");
        }
        new.series = Some(have.series.as_ref().unwrap().change(e.v)?);
    }
    if let Some(v) = &mut new.view {
        if let Some(e) = opt("viewOn") {
            v.on = options::view_on(C, &e)?;
            if v.on.starts_with("system.buckets.") {
                return err(INVALID_NAMESPACE, format!("Cannot modify view '{ns}' to point to an internal system.buckets collection"));
            }
        }
        v.pipeline = opt("pipeline").map_or(Ok(EMPTY.to_vec()), |e| options::pipeline(C, &e, &ns))?;
        check_view(cx, &ns, v, c.rule)?;
    }
    Ok(new)
}
/// Which index collMod changes and how: the old and the new values, as the command tells them. None: it leaves them all as they are.
fn index_change(cx: &mut Cx, c: &Coll, i: &El) -> Res<Option<(String, Vec<u8>)>> {
    for e in iter(i.v) {
        match e.key {
            _ if e.t == NULL && matches!(e.key, b"name" | b"keyPattern" | b"hidden" | b"unique" | b"prepareUnique" | b"forceNonUnique" | b"expireAfterSeconds") => {}
            b"name" if e.t != STR => return options::wrong("collMod.index", "name", &e, "string"),
            b"keyPattern" if e.t != DOC => return options::wrong("collMod.index", "keyPattern", &e, "object"),
            b"name" | b"keyPattern" => {}
            b"hidden" | b"unique" | b"prepareUnique" | b"forceNonUnique" | b"expireAfterSeconds" if e.is_num() || e.t == BOOL && e.key != b"expireAfterSeconds" => {}
            k @ (b"hidden" | b"unique" | b"prepareUnique" | b"forceNonUnique" | b"expireAfterSeconds") => {
                return err(TYPE, format!("BSON field 'collMod.index.{}' is the wrong type '{}', expected types '[long, int, bool, double, decimal]'", String::from_utf8_lossy(k), type_name(e.t)));
            }
            k => return crate::base::err::unknown_field(&format!("collMod.index.{}", String::from_utf8_lossy(k))),
        }
    }
    let d = cx.srv.db.take(c)?;
    check_live(c)?;
    let part = |k: &str| get(i.v, k.as_bytes()).filter(|e| e.t != NULL);
    if c.series && part("expireAfterSeconds").is_some() {
        return err(INVALID_OPTIONS, "TTL indexes are not supported for time-series collections. Please refer to the documentation and use the top-level 'expireAfterSeconds' option instead");
    }
    let by = match (part("name"), part("keyPattern")) {
        (Some(n), None) => n,
        (None, Some(k)) => k,
        (Some(_), _) => return err(INVALID_OPTIONS, "Cannot specify both key pattern and name."),
        _ => return err(INVALID_OPTIONS, "Must specify either index name or key pattern."),
    };
    let changes = ["expireAfterSeconds", "hidden", "unique", "prepareUnique", "forceNonUnique"];
    if !changes.iter().any(|k| part(k).is_some()) {
        return err(INVALID_OPTIONS, "no expireAfterSeconds, hidden, unique, or prepareUnique field");
    }
    if by.as_str() == Some("_id_") || !c.series && by.t == DOC && is_id_key(by.v) {
        if c.options().clustered.is_some() {
            if part("hidden").is_some() {
                return err(6011800, "The 'hidden' option is not supported for a clusteredIndex");
            }
            return err(INDEX_NOT_FOUND, format!("cannot find index {} for ns {}", if by.t == DOC { json(&by) } else { "_id_".into() }, c.ns));
        }
        if part("expireAfterSeconds").is_some() {
            return err(INVALID_OPTIONS, "the _id field does not support TTL indexes");
        }
        return if part("hidden").is_some() { bad("can't hide _id index") } else { Ok(None) };
    }
    let alike: Vec<String> = d.idx.iter().filter(|x| by.t == DOC && x.def.keyed(by.v)).map(|x| json(&El { t: DOC, key: b"", v: &x.def.to_doc() })).collect();
    if alike.len() > 1 {
        return err(AMBIGUOUS_INDEX_KEY_PATTERN, format!("index keyPattern {} matches {} indexes, must use index name. Conflicting indexes:{}", json(&by), alike.len(), alike.join(", ")));
    }
    let Some(n) = find_index(&d, &by) else {
        return err(INDEX_NOT_FOUND, format!("cannot find index {} for ns {}", if by.t == DOC { json(&by) } else { by.as_str().unwrap_or("").into() }, c.ns));
    };
    let ix = d.idx.iter().find(|i| i.def.name == n).unwrap();
    // everything that can be refused comes before the first change
    if c.series && part("prepareUnique").is_some() {
        return err(INVALID_OPTIONS, "cannot set 'prepareUnique' for indexes of a time-series collection.");
    }
    if let (crate::storage::spec::Kind::Wild(_), Some(k)) = (&ix.def.kind, ["unique", "expireAfterSeconds"].iter().find(|k| part(k).is_some())) {
        return err(CANNOT_CREATE_INDEX, format!("Index type 'wildcard' does not support the '{k}' option"));
    }
    let ttl = part("expireAfterSeconds").map(|t| t.whole());
    if ttl.is_some_and(|t| t < 0) {
        return err(INVALID_OPTIONS, "TTL index 'expireAfterSeconds' option cannot be less than 0");
    }
    if part("prepareUnique").is_some_and(|p| p.truthy() && !ix.def.prepare) && ["expireAfterSeconds", "hidden", "unique"].iter().any(|k| part(k).is_some()) && !part("unique").is_some_and(|u| u.truthy()) {
        return err(INVALID_OPTIONS, "prepareUnique cannot be combined with any other modification.");
    }
    if part("forceNonUnique").is_some() {
        if part("unique").is_some() {
            return err(INVALID_OPTIONS, "collMod does not support 'unique' and 'forceNonUnique' options at the same time");
        }
        if !part("forceNonUnique").unwrap().truthy() {
            return bad("'forceNonUnique: false' is not supported");
        }
    }
    if let Some(u) = part("unique") {
        if !u.truthy() {
            return bad("Cannot make index non-unique");
        }
        if !ix.def.unique && !ix.def.prepare {
            return err(INVALID_OPTIONS, "Cannot make index unique with 'prepareUnique=false'. Run collMod to set it first.");
        }
        if !ix.def.unique {
            clashes(&cx.srv.db.log, &d, &n)?;
        }
    }
    if ttl.is_some() && ix.def.key.len() > 1 {
        return err(INVALID_OPTIONS, "TTL indexes are single-field indexes, compound indexes do not support TTL");
    }
    let did = doc(|o| {
        if let Some(t) = ttl {
            ix.def.ttl.inspect(|old| o.i64("expireAfterSeconds_old", *old));
            o.i64("expireAfterSeconds_new", t.min(i32::MAX as i64));
        }
        let mut switch = |k: &str, now: bool| {
            if let Some(new) = part(k).map(|e| e.truthy()).filter(|n| *n != now) {
                o.bool(&format!("{k}_old"), now);
                o.bool(&format!("{k}_new"), new);
            }
        };
        switch("hidden", ix.def.hidden);
        if !ix.def.unique && part("forceNonUnique").is_none() {
            switch("prepareUnique", ix.def.prepare);
        }
        if opt_bool(i.v, "unique", false) && !ix.def.unique {
            o.bool("unique_new", true);
        }
        if opt_bool(i.v, "forceNonUnique", false) && ix.def.unique {
            o.bool("forceNonUnique_new", true);
        }
    });
    Ok((!is_empty(&did)).then_some((n, did)))
}
fn change_index(cx: &Cx, c: &Coll, name: &str, did: &[u8]) -> Res<()> {
    let mut d = cx.srv.db.take(c)?;
    let was;
    {
        check_live(c)?;
        let Some(ix) = d.idx.iter_mut().find(|i| i.def.name == name) else { return err(INDEX_NOT_FOUND, format!("cannot find index {name} for ns {}", c.ns)) };
        was = (ix.def.ttl, ix.def.hidden, ix.def.prepare, ix.def.unique);
        for e in iter(did) {
            match e.key {
                b"expireAfterSeconds_new" => ix.def.ttl = Some(e.whole()),
                b"hidden_new" => {
                    ix.def.hidden = e.truthy();
                    // what is told of its use begins anew
                    ix.uses.store(0, Relaxed);
                    ix.since = now_ms();
                }
                b"prepareUnique_new" => ix.def.prepare = e.truthy(),
                b"unique_new" => (ix.def.unique, ix.def.prepare) = (true, false),
                b"forceNonUnique_new" => ix.def.unique = false,
                _ => {}
            }
        }
        c.note(&d);
    }
    let cat = cx.srv.db.change_catalog();
    if let Err(e) = cx.srv.db.save(&cat) {
        d.idx.iter_mut().filter(|i| i.def.name == name).for_each(|i| (i.def.ttl, i.def.hidden, i.def.prepare, i.def.unique) = was);
        c.note(&d);
        return Err(e);
    }
    drop(d);
    c.altered.store(cx.srv.db.log.last().ts, Release);
    Ok(())
}
