//! collMod: changes of options, limits and indexes of a collection.
use crate::types::bson::*;
use crate::commands::cmd::Cx;
use crate::base::err::*;
use crate::engine::exec::check_live;
use crate::types::show::json;
use crate::storage::index::Def;
use crate::storage::oplog;
use crate::storage::options::{self, Check, Options, invalid};
use crate::storage::store::{Altered, Coll, is_id_key};
use crate::commands::users;
use super::index_rules::{clashes, find_index};
use super::views::{check_view, view_stages};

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
/// For MongoDB, which has to know of buckets whose readings have values of several types in a field. Here it is only shown again.
const MIXED: &str = "timeseriesBucketsMayHaveMixedSchemaData";
/// The options of collMod that change those of the collection.
const OPTIONS: [&str; 9] = [MIXED, "validator", "validationLevel", "validationAction", "changeStreamPreAndPostImages", "timeseries", "expireAfterSeconds", "viewOn", "pipeline"];
/// Refuses options that this kind of collection does not have.
fn fits_kind(b: &[u8], have: &Options) -> Res<()> {
    let kind = have.kind();
    for e in iter(b).skip(1).filter(|e| e.t != NULL || e.key == b"expireAfterSeconds") {
        let k = String::from_utf8_lossy(e.key);
        match &k[..] {
            "viewOn" | "pipeline" if kind != "view" => return invalid(format!("option only supported on a view: {k}")),
            "timeseries" | MIXED if kind != "timeseries" => return invalid(format!("option only supported on a time-series collection: {k}")),
            "index" | "validator" | "validationLevel" | "validationAction" | "expireAfterSeconds" | "changeStreamPreAndPostImages" | "cappedSize" | "cappedMax" if kind == "view" => {
                return invalid(format!("option not supported on a view: {k}"));
            }
            "validator" | "validationLevel" | "validationAction" | "changeStreamPreAndPostImages" if kind == "timeseries" => return invalid(format!("option not supported on a time-series collection: {k}")),
            "expireAfterSeconds" if e.t != STR && !e.is_num() => return err(TYPE, format!("BSON field 'collMod.expireAfterSeconds' is the wrong type '{}', expected types '[string, long]'", type_name(e.t))),
            "expireAfterSeconds" if kind == "collection" && have.clustered.is_none() => return invalid("'expireAfterSeconds' option is only supported on collections clustered by _id"),
            _ => {}
        }
    }
    Ok(())
}
/// A dry run is only for making an index unique.
fn check_dry_run(b: &[u8]) -> Res<()> {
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
    Ok(())
}
/// Tells those who read the oplog of the change.
fn tell(c: &Coll, b: &[u8], limits: Option<&Limits>, index: Option<&IndexChange>) {
    let mut old = old_options(c);
    if let Some(IndexChange { did, .. }) = index {
        old.truncate(old.len() - 1);
        let x = old.begin_el(DOC, b"indexOptions_old");
        for e in iter(did).filter(|e| e.key.ends_with(b"_old")) {
            old.raw(e.t, e.key.strip_suffix(b"_old").unwrap(), e.v);
        }
        old.end(x);
        old.end(0);
    }
    oplog::altered(c, "collMod", old, |o| {
        if let Some(l) = limits {
            l.size.inspect(|s| o.i64("cappedSize", *s));
            l.max.inspect(|m| o.i64("cappedMax", *m));
        }
        if let Some(IndexChange { name, did }) = index {
            let d = o.begin_el(DOC, b"index");
            o.str("name", name);
            for e in iter(did) {
                e.key.strip_suffix(b"_new").inspect(|k| o.raw(e.t, k, e.v));
            }
            o.end(d);
        }
        OPTIONS.iter().filter_map(|k| get(b, k.as_bytes())).filter(|e| e.t != NULL).for_each(|e| o.el(&e));
    });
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
    fits_kind(b, &have)?;
    cx.fields(&[("index", "o"), ("dryRun", "f"), ("cappedSize", "n"), ("cappedMax", "n")])?;
    let dry = opt_bool(b, "dryRun", false);
    if dry {
        check_dry_run(b)?;
    }
    // everything that can be refused comes before the first change
    let _views = c.is_view().then(|| cx.srv.db.views.lock().unwrap_or_else(|e| e.into_inner())); // see check_view
    let new = OPTIONS.iter().any(|k| get(b, k.as_bytes()).is_some_and(|e| e.t != NULL)).then(|| changed(cx, &ns, &c)).transpose()?;
    let limits = if c.is_view() { None } else { limits(cx, &c)? };
    let index = match get(b, b"index").filter(|i| i.t == DOC && !c.is_view()) {
        Some(i) => index_change(cx, &c, &i)?,
        None => None,
    };
    if dry {
        return Ok(());
    }
    // what open transactions have written followed the old options, and nothing may be written by those until the new ones hold
    let d = cx.srv.db.take(&c)?;
    check_live(&c)?;
    tell(&c, b, limits.as_ref(), index.as_ref());
    let options = new.is_some();
    if let Some(new) = new {
        cx.srv.db.alter(&c, |o| hand_over(b, new, o))?;
        c.set_altered(cx.srv.db.log.last().ts);
    }
    drop(d);
    let mut c = c;
    if let Some(l) = &limits {
        cx.srv.db.limit(&c, l.new, true)?;
        let Some(now) = cx.srv.db.coll(&c.ns)? else { return Ok(()) };
        c = now;
    }
    if let Some(IndexChange { name, did }) = &index {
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
    if let Some(e) = opt(MIXED) {
        if e.t != BOOL && !e.is_num() {
            return err(TYPE, format!("BSON field '{C}.{MIXED}' is the wrong type '{}', expected types '[long, int, bool, double, decimal]'", type_name(e.t)));
        }
        let how = format!("app_metadata=({MIXED}={})", e.truthy());
        new.engine = Some(doc(|o| o.doc("wiredTiger", &doc(|o| o.str("configString", &how)))));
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
        v.pipeline = opt("pipeline").map_or(Ok(EMPTY.to_vec()), |e| options::pipeline(C, &e, &ns, view_stages))?;
        check_view(cx, &ns, v, c.rule)?;
    }
    Ok(new)
}
/// Puts what the command changes into the options that the collection has by now: another one may have changed others of them.
fn hand_over(b: &[u8], new: Options, o: &mut Options) -> Res<()> {
    let given = |k: &str| get(b, k.as_bytes()).filter(|e| e.t != NULL);
    let has = |k: &str| given(k).is_some();
    if has("validator") {
        o.check = new.check;
    }
    if has("validationLevel") {
        o.level = new.level;
    }
    if has("validationAction") {
        o.action = new.action;
    }
    if ["validator", "validationLevel", "validationAction"].into_iter().any(has) {
        o.level.get_or_insert(options::Level::Strict);
        o.action.get_or_insert(options::Action::Error);
        o.veiled()?;
    }
    if has("changeStreamPreAndPostImages") {
        o.images = new.images;
    }
    if has("expireAfterSeconds") {
        o.expire = new.expire;
    }
    if has(MIXED) {
        o.engine = new.engine;
    }
    if let (Some(e), Some(s)) = (given("timeseries"), &o.series) {
        o.series = Some(s.change(e.v)?);
    }
    if has("viewOn") || has("pipeline") {
        o.view = new.view;
    }
    Ok(())
}
/// Which index collMod changes and how.
struct IndexChange {
    name: String,
    /// The old and the new values, as the command tells them.
    did: Vec<u8>,
}
/// What collMod's `index` holds, as far as it says something: a field that is null is as good as not there.
#[derive(Clone, Copy)]
struct Wanted<'a>(&'a [u8]);
impl<'a> Wanted<'a> {
    fn read(d: &'a [u8]) -> Res<Wanted<'a>> {
        for e in iter(d) {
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
        Ok(Wanted(d))
    }
    fn get(&self, k: &str) -> Option<El<'a>> {
        get(self.0, k.as_bytes()).filter(|e| e.t != NULL)
    }
    fn has(&self, k: &str) -> bool {
        self.get(k).is_some()
    }
    /// The name or the key of the index that is meant.
    fn which(&self) -> Res<El<'a>> {
        match (self.get("name"), self.get("keyPattern")) {
            (Some(n), None) => Ok(n),
            (None, Some(k)) => Ok(k),
            (Some(_), _) => err(INVALID_OPTIONS, "Cannot specify both key pattern and name."),
            _ => err(INVALID_OPTIONS, "Must specify either index name or key pattern."),
        }
    }
}
/// What collMod is to change about an index. None: it leaves them all as they are.
fn index_change(cx: &mut Cx, c: &Coll, i: &El) -> Res<Option<IndexChange>> {
    let want = Wanted::read(i.v)?;
    let d = cx.srv.db.take(c)?;
    check_live(c)?;
    if c.series && want.has("expireAfterSeconds") {
        return err(INVALID_OPTIONS, "TTL indexes are not supported for time-series collections. Please refer to the documentation and use the top-level 'expireAfterSeconds' option instead");
    }
    let by = want.which()?;
    let changes = ["expireAfterSeconds", "hidden", "unique", "prepareUnique", "forceNonUnique"];
    if !changes.iter().any(|k| want.has(k)) {
        return err(INVALID_OPTIONS, "no expireAfterSeconds, hidden, unique, or prepareUnique field");
    }
    let shown = || if by.t == DOC { json(&by) } else { by.as_str().unwrap_or("").into() };
    if by.as_str() == Some("_id_") || !c.series && by.t == DOC && is_id_key(by.v) {
        if c.options().clustered.is_some() {
            if want.has("hidden") {
                return err(6011800, "The 'hidden' option is not supported for a clusteredIndex");
            }
            return err(INDEX_NOT_FOUND, format!("cannot find index {} for ns {}", shown(), c.ns));
        }
        if want.has("expireAfterSeconds") {
            return err(INVALID_OPTIONS, "the _id field does not support TTL indexes");
        }
        return if want.has("hidden") { bad("can't hide _id index") } else { Ok(None) };
    }
    let alike: Vec<String> = d.idx.iter().filter(|x| by.t == DOC && x.def.keyed(by.v)).map(|x| json(&El { t: DOC, key: b"", v: &x.def.to_doc() })).collect();
    if alike.len() > 1 {
        return err(AMBIGUOUS_INDEX_KEY_PATTERN, format!("index keyPattern {} matches {} indexes, must use index name. Conflicting indexes:{}", json(&by), alike.len(), alike.join(", ")));
    }
    let Some(name) = find_index(&d, &by) else {
        return err(INDEX_NOT_FOUND, format!("cannot find index {} for ns {}", shown(), c.ns));
    };
    let def = &d.idx.iter().find(|i| i.def.name == name).unwrap().def;
    // everything that can be refused comes before the first change
    can_change(want, def, c.series)?;
    if want.has("unique") && !def.unique {
        clashes(&cx.srv.db.log, &d, &name)?;
    }
    if want.has("expireAfterSeconds") && def.key.len() > 1 {
        return err(INVALID_OPTIONS, "TTL indexes are single-field indexes, compound indexes do not support TTL");
    }
    let did = old_and_new(want, def);
    Ok((!is_empty(&did)).then_some(IndexChange { name, did }))
}
/// Refuses changes that this index does not take, whatever is in it.
fn can_change(want: Wanted, def: &Def, series: bool) -> Res<()> {
    if series && want.has("prepareUnique") {
        return err(INVALID_OPTIONS, "cannot set 'prepareUnique' for indexes of a time-series collection.");
    }
    if let (crate::storage::spec::Kind::Wild(_), Some(k)) = (&def.kind, ["unique", "expireAfterSeconds"].iter().find(|k| want.has(k))) {
        return err(CANNOT_CREATE_INDEX, format!("Index type 'wildcard' does not support the '{k}' option"));
    }
    if want.get("expireAfterSeconds").is_some_and(|t| t.whole() < 0) {
        return err(INVALID_OPTIONS, "TTL index 'expireAfterSeconds' option cannot be less than 0");
    }
    let unique = want.get("unique").map(|u| u.truthy());
    if want.get("prepareUnique").is_some_and(|p| p.truthy() && !def.prepare) && ["expireAfterSeconds", "hidden", "unique"].iter().any(|k| want.has(k)) && unique != Some(true) {
        return err(INVALID_OPTIONS, "prepareUnique cannot be combined with any other modification.");
    }
    if let Some(f) = want.get("forceNonUnique") {
        if unique.is_some() {
            return err(INVALID_OPTIONS, "collMod does not support 'unique' and 'forceNonUnique' options at the same time");
        }
        if !f.truthy() {
            return bad("'forceNonUnique: false' is not supported");
        }
    }
    match unique {
        Some(false) => bad("Cannot make index non-unique"),
        Some(true) if !def.unique && !def.prepare => err(INVALID_OPTIONS, "Cannot make index unique with 'prepareUnique=false'. Run collMod to set it first."),
        _ => Ok(()),
    }
}
/// What changes about an index, with what was there before.
fn old_and_new(want: Wanted, def: &Def) -> Vec<u8> {
    doc(|o| {
        if let Some(t) = want.get("expireAfterSeconds").map(|t| t.whole()) {
            def.ttl.inspect(|old| o.i64("expireAfterSeconds_old", *old));
            o.i64("expireAfterSeconds_new", t.min(i32::MAX as i64));
        }
        let mut switch = |k: &str, now: bool| {
            if let Some(new) = want.get(k).map(|e| e.truthy()).filter(|n| *n != now) {
                o.bool(&format!("{k}_old"), now);
                o.bool(&format!("{k}_new"), new);
            }
        };
        switch("hidden", def.hidden);
        if !def.unique && !want.has("forceNonUnique") {
            switch("prepareUnique", def.prepare);
        }
        if opt_bool(want.0, "unique", false) && !def.unique {
            o.bool("unique_new", true);
        }
        if opt_bool(want.0, "forceNonUnique", false) && def.unique {
            o.bool("forceNonUnique_new", true);
        }
    })
}
fn change_index(cx: &Cx, c: &Coll, name: &str, did: &[u8]) -> Res<()> {
    let mut d = cx.srv.db.take(c)?;
    check_live(c)?;
    let truth = |k: &str| get(did, k.as_bytes()).map(|e| e.truthy());
    let mut to = Altered { ttl: get(did, b"expireAfterSeconds_new").map(|e| e.whole()), hidden: truth("hidden_new"), prepare: truth("prepareUnique_new"), unique: None };
    if truth("unique_new").is_some() {
        // nobody can have added equal keys since they were looked for, unless prepareUnique was taken back
        if d.idx.iter().any(|i| i.def.name == name && !i.def.refuses_equals()) {
            clashes(&cx.srv.db.log, &d, name)?;
        }
        (to.unique, to.prepare) = (Some(true), Some(false));
    }
    if truth("forceNonUnique_new").is_some() {
        to.unique = Some(false);
    }
    if !cx.srv.db.alter_index(c, &mut d, name, &to)? {
        return err(INDEX_NOT_FOUND, format!("cannot find index {name} for ns {}", c.ns));
    }
    Ok(())
}
