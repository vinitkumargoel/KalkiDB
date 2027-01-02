//! Commands that look after collections: checking, measuring, converting and rebuilding them.
use crate::commands::table::{AtRouter, Command, Need, OnSecondary, row, READS, WRITES};
use crate::pipeline::stages::out::Live;
use crate::types::bson::*;
use crate::commands::cmd::Cx;
use crate::base::err::*;
use crate::base::work;
use crate::engine::exec::check_live;
use crate::base::hash::{Md5, hex};
use crate::storage::index::Index;
use crate::storage::options::{Action, Check, Level, Options};
use crate::commands::rights::On;
use crate::storage::log::Log;
use crate::storage::store::{Changing, Coll, Data, valid_ns};
use std::sync::Arc;

pub const COMMANDS: &[Command] = &[
    row("dataSize", data_size, Need::Signed)
        .alias(&["datasize"])
        .pooled()
        .options(&["keyPattern", "min", "max", "estimate", "maxSize", "maxObjects"])
        .router(AtRouter::AsksShards),
    row("reIndex", re_index, Need::Ns("reIndex")).pooled().usage(9),
    row("convertToCapped", convert, Need::Ns("convertToCapped")).pooled().with(WRITES).secondary(OnSecondary::Refuses).router(AtRouter::AsksShards),
    row("cloneCollectionAsCapped", clone, Need::Ns("find")).pooled().with(WRITES).secondary(OnSecondary::Refuses).router(AtRouter::AsksShards),
    row("dbHash", db_hash, Need::Db("dbHash")).alias(&["dbhash"]).pooled().with(READS),
    row("filemd5", file_md5, Need::Signed).pooled(),
    row("validateDBMetadata", metadata, Need::Signed).pooled().options(&["apiParameters", "db", "collection"]),
    row("dbCheck", db_check, Need::Signed).pooled().secondary(OnSecondary::Refuses),
    row("autoCompact", auto_compact, Need::Cluster("compact")).options(&["freeSpaceTargetMB", "runOnce"]),
];
// ---- size of a range ----

fn data_size(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    cx.fields(&[(cx.name, "s!"), ("keyPattern", "o"), ("min", "o"), ("max", "o"), ("estimate", "f"), ("maxSize", "n"), ("maxObjects", "n")])?;
    let ns = cx.arg.as_str().unwrap_or("");
    let (d, c) = ns.split_once('.').unwrap_or((ns, ""));
    if !valid_ns(ns) {
        return err(INVALID_NAMESPACE, format!("Namespace {ns}is not a valid collection name"));
    }
    cx.need(On::Ns(d, c), "find")?;
    let (min, max, guess) = (opt_doc(cx.body, "min"), opt_doc(cx.body, "max"), opt_bool(cx.body, "estimate", false));
    let coll = cx.srv.db.coll(ns)?;
    let (mut size, mut n, mut full) = (0, 0, false);
    if let Some(c) = &coll {
        if is_empty(min) != is_empty(max) {
            return bad(if is_empty(max) { "Max must be set if min is set." } else { "Max must not be set if min is not set." });
        }
        let limits = ["maxSize", "maxObjects"].map(|k| opt_int(cx.body, k, 0));
        let mut one = |len: usize| {
            size += len as i64;
            n += 1;
            full = limits[0] > 0 && size > limits[0] || limits[1] > 0 && n > limits[1];
            !full
        };
        if is_empty(min) && (guess || limits == [0, 0]) {
            let d = c.read();
            (size, n) = (d.bytes as i64, d.ids.count as i64);
        } else if is_empty(min) {
            let d = c.read();
            let _ = d.ids.all().filter_map(|r| d.doc(&cx.srv.db.log, r)).all(|x| one(x.len()));
        } else {
            range(cx, c, min, max, &mut one)?;
        }
    }
    o.i64("size", size);
    o.i64("numObjects", n);
    o.i64("millis", 0);
    if coll.is_some() {
        o.bool("estimate", guess);
    }
    if full {
        o.bool("maxReached", true);
    }
    Ok(())
}
/// Hands over the size of each document between two keys of an index, until told to stop.
fn range(cx: &mut Cx, c: &Coll, min: &[u8], max: &[u8], one: &mut dyn FnMut(usize) -> bool) -> Res<()> {
    let names = |d: &[u8]| iter(d).map(|e| e.key.to_vec()).collect::<Vec<_>>();
    let mut asc = vec![];
    let a = asc.begin();
    names(min).iter().for_each(|k| asc.i32(&String::from_utf8_lossy(k), 1));
    asc.end(a);
    let key = Some(opt_doc(cx.body, "keyPattern")).filter(|k| !is_empty(k)).unwrap_or(&asc);
    for b in [min, max] {
        if !names(key).starts_with(&names(b)) {
            let show = |d| crate::types::show::json(&El { t: DOC, key: b"", v: d });
            return err(12153300, format!("field names of bound {} do not match those of keyPattern {}", show(b), show(key)));
        }
    }
    let db = &cx.srv.db;
    let on_id = names(key) == [b"_id"];
    if on_id {
        c.need_by_id(&db.log, &mut || cx.run.tick(0))?;
    }
    let d = c.read();
    let starts = |i: &Index| iter(&i.def.key_doc).zip(iter(key)).filter(|(a, b)| a.key == b.key && a.cmp(b).is_eq()).count() == iter(key).count();
    let Some(i) = (if on_id { d.by_id.as_deref() } else { d.ready().find(|i| i.def.partial.is_none() && starts(i)) }) else {
        return err(OPERATION_FAILED, "Couldn't find valid index containing key pattern");
    };
    let bound = |b: &[u8]| {
        let mut k = vec![];
        iter(b).zip(&i.def.key).for_each(|(e, (_, desc))| encode_dir(&e, *desc, &mut k));
        k
    };
    let (mut p, end, mut b) = (i.tree.seek(&bound(min)), bound(max), vec![]);
    while i.tree.read(p, &mut b) && b[..b.len() - 4] < end[..] {
        let rid = u32::from_be_bytes(b[b.len() - 4..].try_into().unwrap());
        if !one(d.doc(&db.log, rid).map_or(0, <[u8]>::len)) {
            break;
        }
        p = i.tree.next(p);
    }
    Ok(())
}

// ---- rebuilding and converting ----

/// A collection that must exist, or MongoDB's error for this command.
fn the(cx: &Cx, code: i32, msg: impl Fn(&str) -> String) -> Res<Arc<Coll>> {
    let ns = cx.ns()?;
    cx.srv.db.coll(&ns)?.map_or_else(|| err(code, msg(&ns)), Ok)
}
fn re_index(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    if cx.srv.repl.is_some() {
        return err(ILLEGAL_OPERATION, "reIndex is only allowed on a standalone mongod instance.");
    }
    let c = the(cx, NS_NOT_FOUND, |_| "collection does not exist".into())?;
    if c.series {
        return err(COMMAND_NOT_SUPPORTED, "reIndex is not supported on timeseries collections");
    }
    rebuild(cx, &c)?;
    let d = c.read();
    let all = specs(&c, &d);
    o.i32("nIndexesWas", all.len() as i32);
    o.i32("nIndexes", all.len() as i32);
    o.raw(ARRAY, b"indexes", &V::array(all.into_iter().map(|x| V::own(DOC, x))).b);
    Ok(())
}
/// The indexes of a collection. Clustered and time series ones have none on _id.
fn specs(c: &Coll, d: &Data) -> Vec<Vec<u8>> {
    let own = (d.clustered.is_none() && !d.loose).then(|| crate::storage::store::id_spec(c.rule));
    own.into_iter().chain(d.ready().map(|i| i.def.to_doc())).collect()
}
/// Builds the indexes of a collection again from its documents.
fn rebuild(cx: &mut Cx, c: &Coll) -> Res<()> {
    let log = &cx.srv.db.log;
    let mut d = cx.srv.db.take(c)?;
    check_live(c)?;
    if let Some(i) = d.idx.iter().find(|i| !i.done()) {
        return err(BACKGROUND_OPERATION_IN_PROGRESS_FOR_DATABASE, format!("cannot perform operation: an index build is currently running: {}", i.def.name));
    }
    c.rebuild(log, &mut d, &mut || cx.run.tick(0))?;
    drop(d);
    // what is saved may have the fault that made someone ask for this
    cx.srv.db.unsave(c);
    Ok(())
}
/// The size of a capped collection to be.
fn cap(cx: &Cx) -> Res<i64> {
    match opt_int(cx.body, "size", 0) {
        ..=0 => err(INVALID_OPTIONS, "Capped collection size must be greater than zero"),
        n if n > 1 << 50 => bad("size cannot exceed 1 PB"),
        n => Ok(n),
    }
}
fn convert(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let ns = cx.ns()?;
    let size = cap(cx)?;
    let (db, name) = (&cx.srv.db, cx.arg.as_str().unwrap_or(""));
    if crate::commands::admin::colls(db, cx.db)?.is_empty() {
        return err(NS_NOT_FOUND, format!("database {} not found", cx.db));
    }
    // (MongoDB copies to a collection with this name first, which has to be a valid one)
    let between = format!("{}.tmp00000.convertToCapped.{name}", cx.db);
    if between.len() > 255 {
        return err(INVALID_NAMESPACE, format!("Fully qualified namespace is too long. Namespace: {between} Max: 255"));
    }
    if name.starts_with("system.") {
        return bad(format!("Invalid namespace: {between}"));
    }
    if !valid_ns(&ns) {
        return err(INVALID_NAMESPACE, format!("Invalid collection name: {ns}"));
    }
    let c = the(cx, NS_NOT_FOUND, |n| format!("source collection {n} does not exist"))?;
    check_live(&c)?;
    no_series(&c)?;
    let max = c.capped.map_or(0, |l| l.1);
    cx.run.heavy()?;
    {
        let d = db.take(&c)?;
        check_live(&c)?;
        let keep = newest(&db.log, &d, size, max, &mut || cx.run.tick(0))?;
        if !keep.is_sorted_by_key(|r| d.ids.from_start(*r)) {
            return in_order(cx, &c, d, &keep, (size, max));
        }
    }
    crate::storage::oplog::altered(&c, "convertToCapped", EMPTY.to_vec(), |o| o.int("size", size));
    db.limit(&c, (size, c.capped.map_or(0, |l| l.1)), false)?;
    let Some(c) = db.coll(&ns)? else { return Ok(()) };
    let mut d = c.write();
    check_live(&c)?;
    d.evict(&db.log, &c, false)
}
/// The documents that a capped collection of this size keeps of these: the newest ones, in the order in which they came.
///
/// A new document can get the place of one that was deleted, so the places alone don't tell. What does is when it was inserted, where the
/// log says so, or else the time in its _id. One that says neither, or was replaced since, came no later than the next one that does.
/// Where none says anything, and places were used again since the start, it is where in the log they are.
fn newest(log: &Log, d: &Data, size: i64, max: i64, tick: &mut dyn FnMut() -> Res<()>) -> Res<Vec<u32>> {
    let mut all: Vec<(u64, u32, u32)> = Vec::with_capacity(d.ids.count as usize);
    let mut next = u64::MAX;
    for at in (0..d.ids.len() as i64).rev() {
        if at % 4096 == 0 {
            tick()?;
        }
        let rid = d.ids.at(at);
        let (Some(off), Some(doc)) = (d.ids.off(rid), d.doc(log, rid)) else { continue };
        let stamp = log.rec(off).stamp().filter(|s| s.ts > 0);
        let in_id = || get(doc, b"_id").filter(|e| e.t == OID).map(|e| (u32::from_be_bytes(e.v[..4].try_into().unwrap()) as u64) << 32);
        let came = match stamp {
            Some(s) if s.flags as u8 == crate::storage::oplog::INSERT => Some(s.ts),
            Some(s) => in_id().filter(|t| *t <= s.ts),
            None => in_id(),
        };
        next = came.unwrap_or_else(|| stamp.map_or(next, |s| next.min(s.ts)));
        all.push((next, at as u32, doc.len() as u32));
    }
    if d.ids.reused && all.iter().all(|x| x.0 == u64::MAX) {
        all.iter_mut().for_each(|x| x.0 = d.ids.off(d.ids.at(x.1 as i64)).unwrap_or(0));
    }
    all.sort_unstable();
    // (the newest one always has room)
    let (mut left, mut n) = (size, 0);
    for (_, _, len) in all.iter().rev() {
        left -= *len as i64;
        if n > 0 && (left < 0 || max > 0 && n as i64 >= max) {
            break;
        }
        n += 1;
    }
    Ok(all[all.len() - n..].iter().map(|x| d.ids.at(x.1 as i64)).collect())
}
/// Makes a collection capped whose places are in another order than its documents came in: these go to a new one that takes its place.
fn in_order(cx: &mut Cx, c: &Arc<Coll>, d: Changing, keep: &[u32], capped: (i64, i64)) -> Res<()> {
    let db = &cx.srv.db;
    let mut options = Options::clone(&c.options());
    options.capped = Some(capped);
    let between = Live::new(c.db_name());
    let new = db.create_new(&between.0, options)?;
    let r = (|| {
        let mut n = db.take(&new)?;
        if n.ids.count > 0 || !n.idx.is_empty() {
            return err(CONFLICTING_OPERATION_IN_PROGRESS, format!("{} was changed by somebody else", new.ns));
        }
        for rid in keep {
            cx.run.tick(0)?;
            if let Some(doc) = d.doc(&db.log, *rid) {
                work::intact()?;
                n.insert(&db.log, &new, doc)?;
            }
        }
        db.take_place((&new, &mut n), (c, &d))
    })();
    drop(d);
    if r.is_err() {
        _ = db.drop_coll(&between.0);
    }
    r
}
fn no_series(c: &Coll) -> Res<()> {
    if c.series { err(ILLEGAL_OPERATION, "Cannot convert a timeseries collection to a capped collection") } else { Ok(()) }
}
pub fn may_clone(cx: &mut Cx) -> Res<()> {
    let to = opt_str(cx.body, "toCollection").unwrap_or("");
    ["insert", "createIndex", "convertToCapped"].iter().try_for_each(|a| cx.need(On::Ns(cx.db, to), a))
}
fn clone(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    for (k, e) in [(cx.name, Some(cx.arg)), ("toCollection", get(cx.body, b"toCollection"))] {
        if e.is_none_or(|e| e.t != STR) {
            return err(TYPE, format!("'{k}' must be of type String"));
        }
    }
    let to = opt_str(cx.body, "toCollection").unwrap_or("");
    let from = cx.arg.as_str().unwrap_or("");
    if from.is_empty() || from.contains('$') {
        return err(INVALID_NAMESPACE, format!("Invalid source collection name: {from}"));
    }
    may_clone(cx)?;
    let size = cap(cx)?;
    let new = format!("{}.{to}", cx.db);
    if !valid_ns(&new) {
        return err(INVALID_NAMESPACE, format!("Invalid target collection name: {to}"));
    }
    let db = &cx.srv.db;
    let there = cx.srv.db.catalog()?.colls.values().any(|c| c.db_name() == cx.db);
    let from = the(cx, NS_NOT_FOUND, |n| if there { format!("source collection {n} does not exist") } else { format!("database {} not found", cx.db) })?;
    no_series(&from)?;
    if db.coll(&new)?.is_some() {
        return err(NAMESPACE_EXISTS, format!("cloneCollectionAsCapped failed - destination collection {new} already exists. source collection: {}", from.ns));
    }
    crate::commands::spread::copied(cx.srv, &[(cx.db.into(), from.name().into())], (cx.db, to), true)?;
    // only the newest documents have room in the new collection
    let max = from.capped.map_or(0, |l| l.1);
    let keep = newest(&db.log, &from.read(), size, max, &mut || cx.run.tick(0))?;
    let c = db.create_new(&new, Options { capped: Some((size, max)), ..Options::default() })?;
    let mut keep = &keep[..];
    while !keep.is_empty() {
        cx.run.tick(0)?;
        let mut part: Vec<Vec<u8>> = vec![];
        {
            let d = from.read();
            let mut n = 0;
            while let Some((rid, more)) = keep.split_first().filter(|_| n < 1 << 20) {
                // (some may have gone meanwhile)
                part.extend(d.doc(&db.log, *rid).map(<[u8]>::to_vec));
                n += part.last().map_or(0, |x| x.len() + 24);
                keep = more;
            }
        }
        if let Err(e) = work::intact() {
            // (it holds only some of them)
            db.drop_coll(&new)?;
            return Err(e);
        }
        let mut d = c.write();
        check_live(&c)?;
        for x in &part {
            d.insert(&db.log, &c, x)?;
        }
    }
    Ok(())
}

// ---- checksums ----

fn db_hash(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    if cx.arg.as_str() == Some("") {
        return err(INVALID_NAMESPACE, "Cannot pass empty string for 'dbHash' field");
    }
    let mut only = vec![];
    for e in get(cx.body, b"collections").filter(|c| c.t == ARRAY).iter().flat_map(|c| c.items()) {
        let Some(n) = e.as_str() else { return bad("collections entries have to be strings") };
        only.push(n);
    }
    let db = &cx.srv.db;
    let start = std::time::Instant::now();
    let (mut all, mut list) = (Md5::new(), vec![]);
    for c in crate::commands::admin::colls(db, cx.db)? {
        if !only.is_empty() && !only.contains(&c.name()) || c.name() == "system.profile" || c.is_view() {
            continue;
        }
        let mut m = Md5::new();
        if c.capped.is_none() {
            c.need_by_id(&db.log, &mut || cx.run.tick(0))?;
        }
        let d = c.read();
        let mut add = |rid| {
            d.doc(&db.log, rid).inspect(|x| m.add(x));
            cx.run.tick(1)
        };
        match d.by_id.as_ref().filter(|_| c.capped.is_none()) {
            Some(i) => {
                let mut p = i.tree.seek(&[]);
                while let Some(rid) = i.tree.rid(p) {
                    add(rid)?;
                    p = i.tree.next(p);
                }
            }
            None => d.ids.all().try_for_each(add)?,
        }
        let h = hex(&m.done());
        all.add(h.as_bytes());
        list.push((c.clone(), h));
    }
    o.str("host", &cx.srv.host());
    let x = o.begin_el(DOC, b"collections");
    list.iter().for_each(|(c, h)| o.str(c.name(), h));
    o.end(x);
    o.raw(ARRAY, b"capped", &V::array(list.iter().filter(|(c, _)| c.capped.is_some()).map(|(c, _)| V::str(c.name()))).b);
    let x = o.begin_el(DOC, b"uuids");
    list.iter().for_each(|(c, _)| o.raw(BIN, c.name().as_bytes(), &crate::storage::store::uuid(&c.uuid)));
    o.end(x);
    o.str("md5", &hex(&all.done()));
    o.int("timeMillis", start.elapsed().as_millis() as i64);
    Ok(())
}
/// The checksum of a file that GridFS keeps, over its chunks in order.
fn file_md5(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let root = match get(cx.body, b"root") {
        None => "fs",
        Some(r) if r.t == STR => r.as_str().unwrap_or(""),
        Some(_) => return err(INVALID_NAMESPACE, "'root' must be of type String"),
    };
    let name = format!("{root}.chunks");
    crate::pipeline::parse::named("filemd5", &name, &crate::pipeline::parse::At { db: cx.db, coll: None })?;
    cx.need(On::Ns(cx.db, &name), "find")?;
    let (mut m, mut n) = (Md5::new(), 0);
    if let Some(s) = get(cx.body, b"md5state") {
        if s.t != BIN {
            return err(50847, format!("The element that calls binDataClean() must be type of BinData, but type of {} found.", type_name(s.t)));
        }
        m = Md5::resume(s.v.get(5..).unwrap_or(b"")).map_or_else(|| err(16247, "md5 state not correct size"), Ok)?;
        n = opt_int(cx.body, "startAt", 0);
    }
    let db = &cx.srv.db;
    let ns = format!("{}.{name}", cx.db);
    if let Some(c) = db.coll(&ns)? {
        let d = c.read();
        let fits = |i: &&Index| iter(&i.def.key_doc).map(|e| (e.key, e.as_i64())).take(2).eq([(&b"files_id"[..], Some(1)), (&b"n"[..], Some(1))]) && i.def.partial.is_none();
        let Some(i) = d.ready().find(fits) else {
            return err(NO_QUERY_EXECUTION_PLANS, format!("error enumerating plans for query: ns={ns} planner returned error :: caused by :: No indexed plans available, and running with 'notablescan' 2"));
        };
        let mut from = vec![];
        encode(&cx.arg, &mut from);
        let mut b = vec![];
        let mut p = i.tree.seek(&from);
        while i.tree.read(p, &mut b) && b.starts_with(&from) {
            cx.run.tick(1)?;
            let doc = d.doc(&db.log, u32::from_be_bytes(b[b.len() - 4..].try_into().unwrap())).unwrap_or(EMPTY);
            p = i.tree.next(p);
            let at = opt_int(doc, "n", -1);
            if at < n && opt_int(cx.body, "startAt", 0) > 0 {
                continue; // counted in the state that was handed in
            }
            if at != n {
                return err(10040, "Executor error during filemd5 command :: caused by :: chunks out of order");
            }
            match get(doc, b"data") {
                Some(x) if x.t == BIN => m.add(if x.v[4] == 2 { x.v.get(9..).unwrap_or(&[]) } else { &x.v[5..] }),
                x => {
                    let t = type_name(x.map_or(MISSING, |x| x.t));
                    return err(50849, format!("Executor error during filemd5 command :: caused by :: The element that calls binDataClean() must be type of BinData, but type of {t} found."));
                }
            }
            n += 1;
        }
    }
    if opt_bool(cx.body, "partialOk", false) {
        let s = m.state();
        o.bin("md5state", 0, &s);
    }
    o.int("numChunks", n);
    o.str("md5", &hex(&m.done()));
    Ok(())
}

// ---- checks ----

/// What of a database a client that keeps to the stable API could not use.
fn metadata(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    cx.fields(&[("apiParameters", "o!"), ("db", "s"), ("collection", "s")])?;
    let p = opt_doc(cx.body, "apiParameters");
    let Some(v) = get(p, b"version").filter(|v| v.t != NULL) else { return crate::base::err::missing("validateDBMetadata.apiParameters.version") };
    for e in iter(p).filter(|e| e.t != NULL) {
        let (ok, want) = match e.key {
            b"version" => (e.t == STR, "string"),
            b"strict" | b"deprecationErrors" => (e.t == BOOL, "bool"),
            k => return crate::base::err::unknown_field(&format!("validateDBMetadata.apiParameters.{}", String::from_utf8_lossy(k))),
        };
        if !ok {
            return err(TYPE, format!("BSON field 'validateDBMetadata.apiParameters.{}' is the wrong type '{}', expected type '{want}'", String::from_utf8_lossy(e.key), type_name(e.t)));
        }
    }
    let (db, coll) = (opt_str(cx.body, "db"), opt_str(cx.body, "collection"));
    match db.unwrap_or(cx.db) {
        "" => return err(28539, "need a valid database name"),
        d if d.contains('\0') => return err(INVALID_NAMESPACE, "namespace cannot have embedded null characters"),
        d if d.contains('.') => return err(INVALID_NAMESPACE, format!("'.' is an invalid character in a db name: {d}")),
        d if d.len() > 63 => return err(INVALID_NAMESPACE, format!("db name must be at most 63 characters, found: {}", d.len())),
        d if !crate::storage::store::valid_db(d) => return err(13280, format!("invalid db name: {d}")),
        _ => {}
    }
    match coll {
        Some(c) if c.contains('\0') => return err(INVALID_NAMESPACE, "namespaces cannot have embedded null characters"),
        Some("") => return err(INVALID_NAMESPACE, format!("Namespace {} is not a valid collection name", db.unwrap_or("admin"))),
        Some(c) if c.starts_with('.') => return err(INVALID_NAMESPACE, format!("Collection names cannot start with '.': {c}")),
        _ => {}
    }
    match (db, coll) {
        (Some(d), Some(c)) => cx.need(On::Ns(d, c), "validate")?,
        (Some(d), None) => cx.need(On::Db(d), "validate")?,
        _ => cx.need(On::Db(""), "validate")?,
    }
    let a = o.begin_el(ARRAY, b"apiVersionErrors");
    let mut n = 0;
    let all: Vec<Arc<Coll>> = cx.srv.db.catalog()?.colls.values().filter(|c| db.is_none_or(|d| d == c.db_name()) && coll.is_none_or(|n| n == c.name())).cloned().collect();
    for c in all.iter().filter(|_| v.as_str() == Some("1") && opt_bool(p, "strict", false)) {
        let d = c.read();
        for i in d.ready().filter(|i| i.def.sparse || iter(&i.def.key_doc).any(|e| e.as_str() == Some("text"))) {
            let x = o.begin_el(DOC, &idx(n));
            o.str("ns", &c.ns);
            o.i32("code", 323);
            o.str("codeName", "APIStrictError");
            o.str("errmsg", &format!("The index with name {} is not allowed in API version 1.", i.def.name));
            o.end(x);
            n += 1;
        }
    }
    o.end(a);
    Ok(())
}
/// Compares the documents of collections with their indexes. What it finds goes to the server's log, as MongoDB's goes to
/// its health log.
fn db_check(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    cx.need(On::All, "dbCheck")?;
    if !cx.arg.is_num() && cx.arg.t != STR {
        return err(TYPE, format!("BSON field '.dbCheck' is the wrong type '{}', expected types '[decimal, int, double, long]'", type_name(cx.arg.t)));
    }
    if get(cx.body, b"secondaryIndex").is_some() && opt_str(cx.body, "validateMode") != Some("extraIndexKeysCheck") {
        return err(INVALID_OPTIONS, "When validateMode is set to dataConsistency or dataConsistencyAndMissingIndexKeysCheck, the secondaryIndex parameter cannot be set.");
    }
    let known = ["validateMode", "secondaryIndex", "skipLookupForExtraKeys", "minKey", "maxKey", "start", "end", "maxCount", "maxSize", "maxDocsPerBatch", "maxBatchTimeMillis", "batchWriteConcern", "bsonValidateMode"];
    let one = cx.arg.t == STR;
    for e in iter(cx.body).skip(1).filter(|e| !crate::commands::cmd::generic(e.key)) {
        let k = String::from_utf8_lossy(e.key);
        match &*k {
            "maxCount" | "maxSize" | "maxDocsPerBatch" | "maxBatchTimeMillis" if !e.is_num() => return err(TYPE, format!("BSON field '.{k}' is the wrong type '{}', expected types '[decimal, int, double, long]'", type_name(e.t))),
            "maxDocsPerBatch" | "maxBatchTimeMillis" if e.as_f64() < 1.0 => return bad(format!("BSON field '{k}' value must be >= 1, actual value '{}'", e.as_i64().unwrap_or(0))),
            "validateMode" => match e.as_str() {
                Some("dataConsistency" | "dataConsistencyAndMissingIndexKeysCheck") => {}
                Some("extraIndexKeysCheck") if get(cx.body, b"secondaryIndex").is_none() => return err(INVALID_OPTIONS, "When validateMode is set to extraIndexKeysCheck, the secondaryIndex parameter must be set."),
                Some("extraIndexKeysCheck") => {}
                Some(v) => return bad(format!("Enumeration value '{v}' for field '.validateMode' is not a valid value.")),
                None => return err(TYPE, format!("BSON field '.validateMode' is the wrong type '{}', expected type 'string'", type_name(e.t))),
            },
            k if !known.contains(&k) => return crate::base::err::unknown_field(&format!(".{k}")),
            _ => {}
        }
    }
    let list = if one {
        vec![the(cx, NS_NOT_FOUND, |n| format!("Collection {} not found", n.split_once('.').map_or(n, |x| x.1)))?]
    } else {
        crate::commands::admin::colls(&cx.srv.db, cx.db)?
    };
    if list.is_empty() && cx.db != "admin" {
        return err(NS_NOT_FOUND, format!("Database {} not found", cx.db));
    }
    for c in list {
        cx.run.tick(0)?;
        let (_, errors) = check(cx, &c.read())?;
        errors.iter().for_each(|e| eprintln!("dbCheck: {}: {e}", c.ns));
    }
    Ok(())
}
/// Looks at every document and every key. Returns how many keys each index has, as in `specs`, and what is wrong.
pub fn check(cx: &mut Cx, d: &Data) -> Res<(Vec<usize>, Vec<String>)> {
    let log = &cx.srv.db.log;
    let (mut errors, mut bad) = (vec![], std::collections::HashMap::new());
    for rid in d.ids.all() {
        let Some(doc) = d.doc(log, rid) else { continue };
        cx.run.tick(1)?;
        let hurt = d.ids.off(rid).filter(|o| !log.intact(*o));
        if let Some(off) = hurt {
            cx.srv.db.found_hurt(off);
            bad.insert(rid, doc);
        }
        let ok = hurt.is_none() && validate(doc).is_ok_and(|v| v.len() == doc.len()) && get(doc, b"_id").is_some_and(|id| if d.loose { d.leads_to(&id, rid) } else { d.find_id(log, &id) == Some(rid) });
        if !ok {
            errors.push(format!("record {rid} is damaged or cannot be found by its _id"));
        }
    }
    let mut keys = if d.clustered.is_none() && !d.loose { vec![d.ids.count] } else { vec![] };
    for i in d.ready() {
        // every key an index should have, and no others
        // (which keys a damaged document should have can't be told)
        let (mut n, mut b) = (i.keys_of_hurt(&bad).values().map(Vec::len).sum(), vec![]);
        for rid in d.ids.all().filter(|r| !bad.contains_key(r)) {
            let Some(doc) = d.doc(log, rid) else { continue };
            cx.run.tick(1)?;
            for mut k in i.keys(doc)?.v {
                k.extend_from_slice(&rid.to_be_bytes());
                n += 1;
                if !i.tree.read(i.tree.seek(&k), &mut b) || b != k {
                    errors.push(format!("index {} misses a key of record {rid}", i.def.name));
                }
            }
        }
        if n != i.tree.len {
            errors.push(format!("index {} has {} keys, expected {n}", i.def.name, i.tree.len));
        }
        keys.push(n);
    }
    errors.truncate(100);
    Ok((keys, errors))
}
/// How many documents the collection's validator would refuse now.
fn misfits(cx: &mut Cx, d: &Data, k: &Check) -> Res<i32> {
    let mut n = 0;
    for rid in d.ids.all() {
        let Some(doc) = d.doc(&cx.srv.db.log, rid) else { continue };
        cx.run.tick(1)?;
        n += !k.fits(doc, d.rule)? as i32;
    }
    Ok(n)
}
/// How validate is to look at a collection.
struct Validation {
    /// Only at what the catalog says of it.
    meta: bool,
    repair: bool,
    multikey: bool,
}
impl Validation {
    fn read(cx: &Cx) -> Res<Validation> {
        let [full, meta, background, repair, multikey, fast, bson] = ["full", "metadata", "background", "repair", "fixMultikey", "enforceFastCount", "checkBSONConformance"].map(|k| opt_bool(cx.body, k, false));
        let clash = |what: &str| err(INVALID_OPTIONS, format!("Running the validate command with both {what} is not supported."));
        if background && fast {
            return clash("{ background: true } and { enforceFastCount: true } or { enforceFastSize: true }");
        }
        if bson && repair {
            return clash("{ checkBSONConformance: true } and { repair: true }");
        }
        if background && full {
            return clash("{ background: true } and { full: true }");
        }
        if background && repair {
            return clash("{ background: true } and { repair: true }");
        }
        if meta && (full || repair || multikey || fast || bson || background) {
            return err(INVALID_OPTIONS, "Running the validate command with { metadata: true } is not supported with any other options");
        }
        if background && cx.srv.repl.is_none() {
            return err(COMMAND_NOT_SUPPORTED, "Running the validate command with { background: true } is not supported in standalone mode");
        }
        Ok(Validation { meta, repair, multikey })
    }
}
/// validate: checks a collection and reports.
pub fn validate_coll(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let ns = cx.ns()?;
    let Validation { meta, repair, multikey } = Validation::read(cx)?;
    let none = |cx: &Cx| the(cx, NS_NOT_FOUND, |n| format!("Collection '{n}' does not exist to validate."));
    let c = match cx.srv.db.coll(&ns)? {
        Some(c) => c,
        None => match virtual_docs(cx)? {
            // made from the catalog, so there is nothing that could be broken
            Some((n, uuid, specs)) => {
                let names: Vec<_> = specs.into_iter().map(|s| (opt_str(&s, "name").unwrap_or("").to_string(), s, false)).collect();
                let keys = vec![if meta { 0 } else { n }; names.len()];
                return Checked { ns, meta, keys, names, records: n, uuid, ..Checked::default() }.tell(o);
            }
            None => none(cx)?,
        },
    };
    let mended = if meta { vec![] } else { cx.srv.db.mend_changes(&c)? };
    let (mut keys, mut errors) = if meta { (vec![0; specs(&c, &c.read()).len()], vec![]) } else { check(cx, &c.read())? };
    let broken = !errors.is_empty();
    if repair && broken {
        rebuild(cx, &c)?;
        (keys, errors) = check(cx, &c.read())?;
    }
    let d = c.read();
    let multi = |n: &str| d.ready().any(|i| i.def.name == n && i.multikey);
    let names: Vec<(String, Vec<u8>, bool)> = specs(&c, &d)
        .into_iter()
        .map(|s| {
            let n = opt_str(&s, "name").unwrap_or("").to_string();
            let m = multi(&n);
            (n, s, m)
        })
        .collect();
    let kept = c.options();
    let misfits = match &kept.check {
        Some(k) if !meta && kept.level != Some(Level::Off) => misfits(cx, &d, k)?,
        _ => 0,
    };
    let warning = format!(
        "Detected one or more documents not compliant with the collection's schema with '{}' validation action. Check logs for log id 5363500.",
        kept.action.unwrap_or(Action::Error).name()
    );
    let mended = (!mended.is_empty()).then(|| format!("What the data files had of the last changes to {} documents was damaged. The documents are right in memory and have been written again as a whole, so nothing is lost", mended.len()));
    let warnings = (misfits > 0).then_some(warning).into_iter().chain(mended).chain(cx.srv.db.still_hurt()).collect();
    let mode = if repair { "FixErrors" } else if multikey { "AdjustMultikey" } else { "" };
    Checked { ns, meta, mode, uuid: Some(c.uuid), broken, errors, warnings, misfits, keys, names, records: d.ids.count as usize }.tell(o)
}
/// How many documents there are in a collection that is made from the catalog, its number, and its indexes.
type Virtual = (usize, Option<[u8; 16]>, Vec<Vec<u8>>);
fn virtual_docs(cx: &Cx) -> Res<Option<Virtual>> {
    use crate::commands::users::{system, system_index, system_names};
    let name = cx.arg.as_str().unwrap_or("");
    let cat = cx.srv.db.catalog()?;
    let views = cat.colls.get(&cx.ns()?).filter(|_| name == "system.views");
    if views.is_none() && (name == "oplog.rs" || !system_names(cx, &cat).contains(&name)) {
        return Ok(None);
    }
    let uuid = views.map(|c| c.uuid);
    drop(cat);
    let n = system(cx, name)?.map_or(0, |d| crate::pipeline::docs::docs(&d).count());
    Ok(Some((n, uuid, std::iter::once(crate::storage::store::id_spec(None)).chain(system_index(name)).collect())))
}
/// What validate found.
#[derive(Default)]
struct Checked {
    ns: String,
    meta: bool,
    mode: &'static str,
    uuid: Option<[u8; 16]>,
    broken: bool,
    errors: Vec<String>,
    warnings: Vec<String>,
    misfits: i32,
    /// How many keys each index has, and the indexes: name, specification, and does it have several keys for a document?
    keys: Vec<usize>,
    names: Vec<(String, Vec<u8>, bool)>,
    records: usize,
}
impl Checked {
    fn tell(self, o: &mut Vec<u8>) -> Res<()> {
        let Checked { errors, names, keys, meta, .. } = &self;
        let texts = |o: &mut Vec<u8>, k: &[u8], v: &[String]| o.raw(ARRAY, k, &V::array(v.iter().map(|w| V::str(w))).b);
        o.bool("valid", errors.is_empty());
        o.bool("repaired", self.broken && errors.is_empty());
        o.str("repairMode", if self.mode.is_empty() { "None" } else { self.mode });
        o.str("ns", &self.ns);
        self.uuid.iter().for_each(|u| o.raw(BIN, b"uuid", &crate::storage::store::uuid(u)));
        texts(o, b"warnings", &self.warnings);
        texts(o, b"errors", errors);
        o.raw(ARRAY, b"extraIndexEntries", EMPTY);
        o.raw(ARRAY, b"missingIndexEntries", EMPTY);
        if !meta {
            o.i32("nInvalidDocuments", errors.iter().filter(|e| e.starts_with("record")).count() as i32);
            o.i32("nNonCompliantDocuments", self.misfits);
            o.int("nrecords", self.records as i64);
        }
        o.raw(ARRAY, b"corruptRecords", EMPTY);
        o.i32("nIndexes", names.len() as i32);
        let k = o.begin_el(DOC, b"keysPerIndex");
        names.iter().zip(keys).for_each(|((n, ..), c)| o.int(n, *c as i64));
        o.end(k);
        let k = o.begin_el(DOC, b"indexDetails");
        for (n, s, m) in names {
            let x = o.begin_el(DOC, n.as_bytes());
            o.bool("valid", !errors.iter().any(|e| e.starts_with(&format!("index {n} "))));
            o.doc("spec", if *meta { EMPTY } else { s });
            o.bool("isMultikey", *m);
            o.end(x);
        }
        o.end(k);
        Ok(())
    }
}
/// Space is given back all the time here, so there is nothing to start; what was asked for is remembered.
fn auto_compact(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    cx.fields(&[("autoCompact", "b!"), ("freeSpaceTargetMB", "n"), ("runOnce", "b")])?;
    let target = opt_int(cx.body, "freeSpaceTargetMB", 20);
    if target < 1 {
        return bad(format!("BSON field 'freeSpaceTargetMB' value must be >= 1, actual value '{target}'"));
    }
    if cx.arg.truthy() {
        // WiredTiger reads the size in bytes, and wants at least 1 MB
        let refused = |why: &str| bad(format!("Failed to configure auto compact 22: Invalid argument - {why}"));
        match target.wrapping_mul(1 << 20) {
            ..0 => return refused("Invalid value for key 'free_space_target': expected a int"),
            0 => return refused("Value too small for key 'free_space_target' the minimum is 1048576"),
            _ => {}
        }
    }
    let new = (target, opt_bool(cx.body, "runOnce", false));
    let mut now = cx.srv.compacting.lock().unwrap();
    if !cx.arg.truthy() {
        *now = None;
    } else if now.is_some_and(|n| n != new) {
        return err(ALREADY_INITIALIZED, "Cannot reconfigure background compaction while it's already running.");
    } else {
        *now = Some(new);
    }
    Ok(())
}
