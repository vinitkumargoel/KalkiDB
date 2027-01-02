//! applyOps: runs the entries of a replication log, which mongorestore uses to give collections back their UUIDs.
use crate::commands::table::{self, Command, Need, OnSecondary, row, WRITES};
use crate::types::bson::*;
use crate::commands::cmd::buckets::{kept::{self, To}, unknown};
use crate::commands::cmd::{Cx, fit, ready};
use crate::commands::users;
use crate::storage::admit::How;
use crate::base::err::*;
use crate::types::show::json;
use crate::language::query::M;
use crate::commands::rights::On;
use crate::storage::store::{Coll, NEXT_UUID, valid_db};
use crate::language::update::{Update, id_first};
use std::sync::Arc;

pub const COMMANDS: &[Command] = &[
    row("applyOps", apply_ops, Need::Cluster("applyOps")).pooled().with(WRITES).secondary(OnSecondary::Refuses),
];

const OPS: [&str; 6] = ["i", "u", "d", "c", "n", "xi"];
/// Fields that an entry may have.
const FIELDS: &[&str] = &[
    "op", "ns", "o", "o2", "ui", "ts", "t", "v", "h", "wall", "b", "_id", "tid", "rid", "sizeMetadata", "versionContext", "lsid", "txnNumber", "stmtId", "prevOpTime", "preImageOpTime", "postImageOpTime", "needsRetryImage",
    "fromMigrate", "destinedRecipient", "donorOpTime", "donorApplyOpsIndex", "checkExistenceForDiffInsert", "isTimeseries",
];
/// Commands that the log can hold, and those of them that this command runs.
const LOGGED: &[&str] = &[
    "create", "drop", "dropDatabase", "dropIndexes", "collMod", "renameCollection", "applyOps", "createIndexes", "startIndexBuild", "commitIndexBuild", "abortIndexBuild", "commitTransaction", "abortTransaction",
    "createDatabaseMetadata", "dropDatabaseMetadata", "importCollection",
];

fn apply_ops(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let b = cx.body;
    let failed = |code, why: String| err(code, format!("Failed to parse applyOps command: {} :: caused by :: {why}", json(&El { t: DOC, key: b"", v: b })));
    fn get<'a>(b: &'a [u8], k: &[u8]) -> Option<El<'a>> {
        crate::types::bson::get(b, k).filter(|e| !e.is_nullish())
    }
    for (k, t) in [("preCondition", ARRAY), ("partialTxn", BOOL), ("prepare", BOOL)] {
        if let Some(e) = get(b, k.as_bytes()).filter(|e| e.t != t) {
            return failed(TYPE, format!("BSON field 'applyOps.{k}' is the wrong type '{}', expected type '{}'", type_name(e.t), type_name(t)));
        }
    }
    if get(b, b"preCondition").is_some() {
        return failed(6711600, "applyOps command no longer supports the 'preCondition' option".into());
    }
    if let Some(e) = get(b, b"alwaysUpsert").filter(|e| e.t != BOOL) {
        return failed(TYPE, format!("BSON field 'applyOps.alwaysUpsert' is the wrong type '{}', expected type 'bool'", type_name(e.t)));
    }
    if opt_bool(b, "alwaysUpsert", false) {
        return failed(6711601, "applyOps command no longer supports the 'alwaysUpsert' option".into());
    }
    if let Some(e) = get(b, b"count") {
        return if e.is_num() { err(31240, "applyOps command can't have 'count' field.") } else { failed(TYPE, format!("BSON field 'applyOps.count' is the wrong type '{}', expected types '[decimal, int, long, double]'", type_name(e.t))) };
    }
    if get(b, b"partialTxn").is_some() {
        return err(31056, "applyOps command can't have 'partialTxn' field.");
    }
    if get(b, b"prepare").is_some() {
        return bad("applyOps command can't have 'prepare' field");
    }
    if let Some(m) = opt_str(b, "oplogApplicationMode").filter(|m| !matches!(*m, "InitialSync" | "UnstableRecovering" | "StableRecovering" | "Secondary" | "ApplyOps")) {
        return err(PARSE, format!("Could not parse oplogApplicationMode :: caused by :: Invalid oplog application mode provided: {m}"));
    }
    let arg = cx.arg;
    check(&arg)?;
    if arg.items().next().is_none() {
        cx.need(On::All, "anyAction")?;
    }
    arg.items().try_for_each(|e| permit(cx, e.v))?;
    let mut done = vec![];
    let r = run(cx, &arg, &mut done);
    let n = done.len() as i64;
    let mut x = vec![];
    x.int("applied", n);
    let a = x.begin_el(ARRAY, b"results");
    done.iter().enumerate().for_each(|(i, ok)| x.raw(BOOL, &idx(i), &[*ok as u8]));
    x.end(a);
    match r {
        Err(e) if done.contains(&false) && e.code != UNAUTHORIZED && e.extra.is_empty() => Err(Err { extra: x, ..e }),
        Err(e) => Err(e),
        Ok(()) => {
            o.extend_from_slice(&x);
            Ok(())
        }
    }
}
/// What must hold of all entries before the first one runs.
fn check(list: &El) -> Res<()> {
    if list.t != ARRAY {
        return err(TYPE, format!("Wrong type for \"applyOps\". Expected a array, got a {}.", type_name(list.t)));
    }
    for (i, e) in list.items().enumerate() {
        if e.t != DOC {
            return err(TYPE, format!("Wrong type for \"{i}\". Expected a object, got a {}.", type_name(e.t)));
        }
        let Some(op) = opt_str(e.v, "op") else {
            let got = get(e.v, b"op").map_or("missing", |e| type_name(e.t));
            return if got == "missing" { err(NO_SUCH_KEY, "Wrong type for \"\". Expected a string, got a missing.") } else { err(TYPE, format!("Wrong type for \"op\". Expected a string, got a {got}.")) };
        };
        if op.is_empty() {
            return err(ILLEGAL_OPERATION, format!("\"op\" field value cannot be empty: {i}"));
        }
        match opt_str(e.v, "ns") {
            None if get(e.v, b"ns").is_some() => return err(ILLEGAL_OPERATION, format!("\"ns\" field is not a string: {i}")),
            Some(n) if op != "n" && !n.is_empty() && !n.contains('.') => return err(INVALID_NAMESPACE, format!("invalid ns: {n}")),
            None => return err(ILLEGAL_OPERATION, format!("op does not contain required \"ns\" field: {i}")),
            Some("") if op != "n" => return err(ILLEGAL_OPERATION, format!("\"ns\" field value cannot be empty when op type is not 'n': {i}")),
            _ => {}
        }
        if op == "c" {
            let o = get(e.v, b"o").and_then(|o| o.items().next());
            let name = o.map_or(String::new(), |c| String::from_utf8_lossy(c.key).into_owned());
            if !LOGGED.contains(&&name[..]) {
                return bad(format!("Enumeration value '{name}' for field 'commandString' is not a valid value."));
            }
            if let Some(o) = o.filter(|_| name == "applyOps") {
                check(&o)?;
            }
        }
    }
    Ok(())
}
/// Asks for the rights that an entry takes. The commands inside others ask for theirs when they run.
fn permit(cx: &mut Cx, e: &[u8]) -> Res<()> {
    let op = opt_str(e, "op").unwrap_or("");
    if op == "n" {
        return cx.need(On::Cluster, "appendOplogNote");
    }
    if get(e, b"ui").is_some() {
        cx.need(On::Cluster, "useUUID")?;
        cx.need(On::Cluster, "forceUUID")?;
    }
    let (db, name) = opt_str(e, "ns").and_then(|n| n.split_once('.')).unwrap_or(("", ""));
    let acts = match op {
        "i" => &["insert"][..],
        "d" => &["remove"],
        "c" => &[],
        // whatever else there is changes documents
        _ => &["update", "insert"],
    };
    acts.iter().try_for_each(|a| cx.need(On::Ns(db, name), a))
}
/// Runs the entries in order, up to the first that can't be run, noting for each whether it went well. What finds nothing to
/// change only makes the whole fail at its end.
fn run(cx: &mut Cx, list: &El, done: &mut Vec<bool>) -> Res<()> {
    let mut trouble = Ok(());
    for e in list.items() {
        if opt_str(e.v, "op") == Some("n") {
            continue;
        }
        cx.run.tick(0)?;
        let r = loop {
            match one(cx, e.v) {
                Err(e) if e.code == MOVED => {} // look the collection up again
                r => break r,
            }
        };
        done.push(r.is_ok());
        match r {
            Err(e) if e.code == UNKNOWN_ERROR => trouble = Err(e),
            r => r?,
        }
    }
    trouble
}
fn one(cx: &mut Cx, e: &[u8]) -> Res<()> {
    let (op, ns) = (opt_str(e, "op").unwrap_or(""), opt_str(e, "ns").unwrap_or(""));
    if let Some(x) = iter(e).find(|x| !FIELDS.iter().any(|f| f.as_bytes() == x.key)) {
        return err(IDL_UNKNOWN_FIELD, format!("BSON field 'OplogEntryBase.{}' is an unknown field.", String::from_utf8_lossy(x.key)));
    }
    if !OPS.contains(&op) {
        return bad(format!("Enumeration value '{op}' for field 'OplogEntryBase.op' is not a valid value."));
    }
    if op != "c" && !(valid_db(ns.split('.').next().unwrap_or("")) && ns.split_once('.').is_some_and(|n| !n.1.is_empty() && !n.1.starts_with('.') && !n.1.contains('\0'))) {
        return err(INVALID_NAMESPACE, format!("invalid ns: {}", ns.strip_suffix('.').unwrap_or(ns)));
    }
    let doc = match get(e, b"o") {
        None => return err(IDL_FAILED_TO_PARSE, "BSON field 'OplogEntryBase.o' is missing but a required field"),
        Some(o) if o.t != DOC => return err(TYPE, format!("BSON field 'OplogEntryBase.o' is the wrong type '{}', expected type 'object'", type_name(o.t))),
        Some(o) => o.v,
    };
    let ui = match get(e, b"ui") {
        None => None,
        Some(u) => match u.v.get(5..).map(<[u8; 16]>::try_from) {
            Some(Ok(id)) if u.t == BIN && u.v[4] == 4 => Some(id),
            _ => return err(TYPE, "BSON field 'OplogEntryBase.ui' must be a UUID"),
        },
    };
    let db = ns.split_once('.').map_or(ns, |n| n.0);
    if op == "c" {
        return structure(cx, db, doc, ui);
    }
    if let Some(r) = people(cx, op, ns, doc, e) {
        return r;
    }
    let trouble = || err(UNKNOWN_ERROR, "applyOps had one or more errors applying ops");
    let c = match ui {
        Some(id) => with_uuid(cx, &id)?,
        None => cx.srv.db.coll(ns)?,
    };
    let c = match c {
        Some(c) => c,
        None if op == "d" => return Ok(()),
        None if ui.is_some() => return trouble(),
        None => return err(NS_NOT_FOUND, format!("cannot apply insert or update operation on a non-existent namespace {ns}: {}", json(&El { t: DOC, key: b"", v: e }))),
    };
    if c.series && let Some(r) = bucket(cx, &c, op, doc, e) {
        return r;
    }
    let (what, holder) = match op {
        "i" => ("insert", doc),
        "d" => ("delete", doc),
        _ => ("update", opt_doc(e, "o2")),
    };
    let Some(id) = get(holder, b"_id") else {
        let mut x = vec![];
        let d = x.begin();
        let y = x.begin_el(DOC, b"oplogEntry");
        iter(e).for_each(|e| x.el(&e));
        for (k, t) in [("ts", TS), ("wall", DATE)] {
            if get(e, k.as_bytes()).is_none() {
                x.raw(t, k.as_bytes(), &[0; 8]);
            }
        }
        x.end(y);
        x.end(d);
        return err(NO_SUCH_KEY, format!("Failed to apply {what} due to missing _id: {}", json(&El { t: DOC, key: b"", v: &x })));
    };
    cx.run.free(&c.ns)?;
    let log = &cx.srv.db.log;
    let unchecked = opt_bool(cx.body, "bypassDocumentValidation", false);
    let mut d = c.change()?;
    if c.is_dropped() {
        return err(MOVED, "");
    }
    let rid = d.find_id(log, &id);
    let (how, mut buf) = (How { any_id: c.series, ..How::AS_IS }, vec![]);
    let r = match (op, rid) {
        ("i", _) if fit(&c, doc, None, unchecked).is_err() => return trouble(),
        ("i", None) => ready(doc, how, &mut buf).and_then(|x| d.insert(log, &c, x)).map(|_| ()),
        ("i", Some(rid)) => ready(doc, how, &mut buf).and_then(|x| d.replace(log, &c, rid, x)),
        ("d", Some(rid)) => d.remove(log, &c, rid),
        ("d", None) => Ok(()),
        // `b` asks for an upsert
        (_, None) if opt_bool(e, "b", false) => {
            let old = if get(doc, b"_id").is_some() { EMPTY.to_vec() } else { crate::types::bson::doc(|o| o.el(&id)) };
            let new = changed(&old, doc)?;
            fit(&c, &new, None, unchecked)?;
            ready(&new, how, &mut buf).and_then(|x| d.insert(log, &c, x)).map(|_| ())
        }
        (_, None) => return trouble(),
        (_, Some(rid)) => {
            d.sound(log, rid)?;
            let new = changed(d.doc(log, rid).unwrap(), doc)?;
            // (what `o2` names it by may be merely equal to what it has)
            if get(&new, b"_id").is_some_and(|x| if d.loose { !d.leads_to(&x, rid) } else { d.find_id(log, &x) != Some(rid) }) {
                return err(ID_MISMATCH, "in Collection::updateDocument _id mismatch");
            }
            fit(&c, &new, d.doc(log, rid), unchecked)?;
            crate::storage::oplog::given(get(doc, b"diff").is_some());
            let r = ready(&new, how, &mut buf).and_then(|x| d.replace(log, &c, rid, x));
            crate::storage::oplog::given(false);
            r
        }
    };
    if matches!(&r, Err(e) if e.code == WAIT) {
        // an open transaction changed it: try again when that has ended
        drop(d);
        cx.srv.db.wait()?;
        return err(MOVED, "");
    }
    r?;
    cx.run.writes.changes += 1;
    Ok(())
}
/// An entry for a user or a role, which the catalog has and no collection. None: it is for something else. By its name, whatever UUID the
/// collection has where it comes from: who is taken out there may not stay here.
fn people(cx: &mut Cx, op: &str, ns: &str, doc: &[u8], e: &[u8]) -> Option<Res<()>> {
    let name = ns.strip_prefix("admin.").filter(|n| matches!(*n, "system.users" | "system.roles"))?;
    Some(person(cx, op, name, doc, e))
}
fn person(cx: &mut Cx, op: &str, name: &str, doc: &[u8], e: &[u8]) -> Res<()> {
    let holder = if op == "u" { opt_doc(e, "o2") } else { doc };
    let Some(id) = get(holder, b"_id") else { return err(NO_SUCH_KEY, "Failed to apply an entry for a user or a role due to missing _id") };
    let all = cx.within("admin", "find", El::MISSING, EMPTY, |x| users::system(x, name))?.unwrap_or_default();
    let mut old = None;
    crate::pipeline::docs::each_doc(&all, |_, d| if get(d, b"_id").is_some_and(|x| (x.t, x.v) == (id.t, id.v)) { old = Some(d.to_vec()) });
    let new = match (op, &old) {
        ("d", None) => return Ok(()),
        ("d", _) => None,
        ("i", _) => Some(doc.to_vec()),
        (_, Some(old)) => Some(changed(old, doc)?),
        (_, None) if opt_bool(e, "b", false) && get(doc, b"_id").is_some() => Some(doc.to_vec()),
        (_, None) => return err(UNKNOWN_ERROR, "applyOps had one or more errors applying ops"),
    };
    let q = crate::types::bson::doc(|o| o.el(&El { key: b"_id", ..id }));
    let (command, list, one) = match (&new, old.is_some()) {
        (None, _) => ("delete", "deletes", crate::types::bson::doc(|o| {
            o.doc("q", &q);
            o.i32("limit", 1);
        })),
        (Some(new), true) => ("update", "updates", crate::types::bson::doc(|o| {
            o.doc("q", &q);
            o.doc("u", new);
        })),
        (Some(new), false) => ("insert", "documents", new.clone()),
    };
    let body = crate::types::bson::doc(|o| {
        o.str(command, name);
        o.raw(ARRAY, list.as_bytes(), &V::array([V::own(DOC, one)]).b);
        o.str("$db", "admin");
    });
    let arg = iter(&body).next().unwrap();
    cx.within("admin", command, arg, &body, |x| users::write(x, &mut vec![]).unwrap_or(Ok(())))?;
    cx.run.writes.changes += 1;
    Ok(())
}
/// An entry for a bucket, in which MongoDB keeps many readings of a time series. None: it is for a reading, as this server writes them.
fn bucket(cx: &mut Cx, c: &Arc<Coll>, op: &str, doc: &[u8], e: &[u8]) -> Option<Res<()>> {
    let series = c.options().series.clone()?;
    let id = get(if op == "u" { opt_doc(e, "o2") } else { doc }, b"_id").filter(|i| i.t == OID)?;
    let whole = op != "d" && kept::is_bucket(&series, doc);
    // (a log that was copied may have lost the word for it)
    let meant = whole || op != "i" && (opt_bool(e, "isTimeseries", false) || match kept::find(cx, c, &id) {
        Ok(b) => b.is_some(),
        Err(e) => return Some(Err(e)),
    });
    if !meant {
        return None;
    }
    let change = |cx: &mut Cx, old: Option<&[u8]>| match (op, old) {
        _ if whole => Ok(To::New(doc.to_vec())),
        ("d", Some(_)) => Ok(To::Gone),
        ("d", None) if kept::unknown(cx, c)? => Ok(To::Same),
        (_, Some(old)) => changed(old, doc).map(To::New),
        // it came late, for what is deleted here already
        ("u", None) if kept::is_over(c, &id) => Ok(To::Same),
        _ => err(UNKNOWN_ERROR, unknown(c)),
    };
    let done = cx.run.free(&c.ns).and_then(|_| kept::change(cx, c, &id, !whole, change));
    cx.run.writes.changes += done.is_ok() as u64;
    Some(done)
}
fn with_uuid(cx: &mut Cx, id: &[u8; 16]) -> Res<Option<Arc<Coll>>> {
    let c = cx.srv.db.catalog()?.colls.values().find(|c| c.uuid == *id).cloned();
    // (the rights that were asked for are those on the name in the entry, which may be another one)
    c.iter().try_for_each(|c| cx.untouched(&c.ns))?;
    Ok(c)
}

/// The document after an update entry: a difference, update operators, or the whole new document.
fn changed(old: &[u8], u: &[u8]) -> Res<Vec<u8>> {
    if get(u, b"$v").is_some_and(|v| v.as_i64() == Some(2)) {
        let mut o = vec![];
        let d = o.begin();
        differ(old, opt_doc(u, "diff"), &mut o, &mut { MAX_DOC })?;
        o.end(d);
        // a pipeline that dropped the _id is logged like that, and the document keeps it all the same
        return Ok(id_first(o, old).0);
    }
    let mut x = vec![];
    let d = x.begin();
    iter(u).filter(|e| e.key != b"$v").for_each(|e| x.el(&e));
    x.end(d);
    match iter(&x).next() {
        None => return Ok(old.to_vec()),
        // only a document with an _id takes the place of another
        Some(e) if !e.key.starts_with(b"$") && get(&x, b"_id").is_none() => {
            return err(PARSE, format!("Unknown modifier: {}. Expected a valid update modifier or pipeline-style update specified as an array", key_str(e.key)?));
        }
        _ => {}
    }
    Ok(Update::parse(&El { t: DOC, key: b"", v: &x }, None)?.apply(old, &M::True, false)?.0)
}
/// Writes the fields of `old` as a difference changes them: d takes fields away, u changes them, i adds them at the end, and s
/// followed by a name goes into a field. b changes binary data from some byte on, as MongoDB does with the buckets of time series. `room`: how many bytes the arrays in it may still grow by.
fn differ(old: &[u8], diff: &[u8], o: &mut Vec<u8>, room: &mut usize) -> Res<()> {
    let part = |k: &str| opt_doc(diff, k);
    let (gone, new, set) = (part("d"), part("i"), part("u"));
    for e in iter(old) {
        if get(gone, e.key).is_some() || get(new, e.key).is_some() {
            continue;
        }
        let sub = iter(diff).find(|s| s.key.len() > 1 && s.key[0] == b's' && s.key[1..] == *e.key);
        match (get(set, e.key), sub) {
            (Some(v), _) => o.el(&v),
            (None, Some(s)) if e.t == ARRAY && opt_bool(s.v, "a", false) => {
                let x = o.begin_el(ARRAY, e.key);
                differ_items(&e, s.v, o, room)?;
                o.end(x);
            }
            (None, Some(s)) if e.t == DOC => {
                let x = o.begin_el(DOC, e.key);
                differ(e.v, s.v, o, room)?;
                o.end(x);
            }
            _ => match get(part("b"), e.key).filter(|_| e.t == BIN) {
                Some(b) => o.raw(BIN, e.key, &patched(e.v, b.v, room)?),
                None => o.el(&e),
            },
        }
    }
    iter(set).filter(|e| get(old, e.key).is_none()).chain(iter(new)).for_each(|e| o.el(&e));
    Ok(())
}
/// Binary data with other bytes from a place on, {o: where, d: bytes}. Where there is less before that, zeros take the place of what is not
/// known: a log that is gone through again can begin with changes to what was longer, and a later one says what is right.
fn patched(old: &[u8], by: &[u8], room: &mut usize) -> Res<Vec<u8>> {
    let (at, new) = (opt_int(by, "o", 0), get(by, b"d").filter(|d| d.t == BIN && d.v.len() >= 5));
    let (Some(new), Ok(at)) = (new, usize::try_from(at)) else { return err(PARSE, "a difference in binary data has no place or no bytes") };
    let (sub, mut b) = (old[4], old[5..].to_vec());
    let Some(left) = room.checked_sub(at.saturating_sub(b.len())) else { return err(BSON_OBJECT_TOO_LARGE, format!("Resulting document after update is larger than {MAX_DOC}")) };
    *room = left;
    b.resize(at, 0);
    b.extend_from_slice(&new.v[5..]);
    Ok(binary(sub, &b))
}
/// The same for an array: l is its new length, and u or s with a number change one item.
fn differ_items(old: &El, diff: &[u8], o: &mut Vec<u8>, room: &mut usize) -> Res<()> {
    // Makes it longer, up to what fits in a document: each null takes its type, its number and a zero byte.
    fn grow(items: &mut Vec<V>, n: usize, room: &mut usize) -> Res<()> {
        let size: usize = (items.len()..n).map(|i| 3 + i.checked_ilog10().unwrap_or(0) as usize).sum();
        let Some(left) = room.checked_sub(size) else { return err(BSON_OBJECT_TOO_LARGE, format!("Resulting document after update is larger than {MAX_DOC}")) };
        *room = left;
        items.resize(n, V::null());
        Ok(())
    }
    let mut items: Vec<V> = old.items().map(V::of).collect();
    for e in iter(diff) {
        // neither l, u nor s begins a key whose first character takes several bytes
        let Some((kind, at)) = key_str(e.key)?.split_at_checked(e.key.len().min(1)) else { continue };
        if kind == "l" {
            let n = e.as_i64().unwrap_or(0).clamp(0, 1 << 24) as usize;
            items.truncate(n);
            grow(&mut items, n, room)?;
            continue;
        }
        let Ok(at) = at.parse::<usize>() else { continue };
        if at >= 1 << 24 {
            return err(4770514, "array index in a difference is too large");
        }
        if at >= items.len() {
            grow(&mut items, at + 1, room)?;
        }
        if kind == "u" {
            items[at] = V::of(e);
        } else if kind == "s" {
            let mut x = vec![];
            let d = x.begin();
            if items[at].t == ARRAY {
                differ_items(&items[at].el(), e.v, &mut x, room)?;
            } else {
                differ(if items[at].t == DOC { &items[at].b } else { EMPTY }, e.v, &mut x, room)?;
            }
            x.end(d);
            items[at] = V::own(if items[at].t == ARRAY { ARRAY } else { DOC }, x);
        }
    }
    items.iter().enumerate().for_each(|(i, v)| o.raw(v.t, &idx(i), &v.b));
    Ok(())
}

/// Runs a command from the log.
fn structure(cx: &mut Cx, db: &str, doc: &[u8], ui: Option<[u8; 16]>) -> Res<()> {
    let Some(first) = iter(doc).next() else { return Ok(()) };
    let name = key_str(first.key)?;
    match name {
        "applyOps" => {
            first.items().try_for_each(|e| permit(cx, e.v))?;
            return run(cx, &first, &mut vec![]);
        }
        "createIndexes" | "startIndexBuild" | "commitIndexBuild" | "abortIndexBuild" => return err(COMMAND_NOT_SUPPORTED, format!("The {name} operation is not supported in applyOps mode")),
        "commitTransaction" | "abortTransaction" => return err(if name == "commitTransaction" { 50987 } else { 50972 }, format!("{name} is only used internally by secondaries.")),
        "importCollection" => return err(IDL_FAILED_TO_PARSE, "BSON field 'importCollectionOplogEntry.catalogEntry' is missing but a required field"),
        "createDatabaseMetadata" | "dropDatabaseMetadata" => return Ok(()),
        _ => {}
    }
    let mut target = first.as_str().unwrap_or("").to_string();
    if let ("create", Some(id)) = (name, &ui) {
        cx.need(On::Ns(db, &target), "createCollection")?;
        if settle(cx, &format!("{db}.{target}"), id)? {
            return Ok(());
        }
    } else if let Some(id) = &ui {
        // the entry's collection, whatever it is called by now
        let Some(c) = with_uuid(cx, id)? else { return Ok(()) };
        target = if name == "renameCollection" { c.ns.clone() } else { c.ns.split_once('.').map_or("", |n| n.1).into() };
    }
    let mut body = vec![];
    let d = body.begin();
    for (i, e) in iter(doc).enumerate() {
        match name {
            _ if i == 0 && first.t == STR => body.str(name, &target),
            "create" if e.key == b"temp" => {}
            // (how MongoDB orders the buckets of a time series)
            "create" if e.key == b"clusteredIndex" && get(doc, b"timeseries").is_some() => {}
            "renameCollection" if e.key == b"dropTarget" => body.bool("dropTarget", e.truthy()),
            _ => body.el(&e),
        }
    }
    if name == "collMod" && get(doc, b"dryRun").is_some_and(|e| e.truthy()) {
        return err(INVALID_OPTIONS, "dry run mode is not applicable to oplog application or applyOps");
    }
    let on = if name == "renameCollection" { "admin" } else { db };
    body.str("$db", on);
    body.end(d);
    let Some(command) = table::find(name) else { return Ok(()) };
    let arg = iter(&body).next().unwrap();
    let mut reply = vec![];
    let r = cx.within(on, name, arg, &body, |x| {
        x.allowed(command.need())?;
        NEXT_UUID.set(ui.filter(|_| name == "create"));
        let r = (command.run)(x, &mut reply);
        NEXT_UUID.set(None);
        r
    });
    match r {
        Err(e) if e.code == NS_NOT_FOUND => Ok(()), // it is gone already
        r => r,
    }
}
/// Makes room for a collection with this UUID. True: it is there, under its name.
fn settle(cx: &mut Cx, ns: &str, id: &[u8; 16]) -> Res<bool> {
    let srv = cx.srv;
    let db = &srv.db;
    let there = db.coll(ns)?;
    if there.as_ref().is_some_and(|c| c.uuid == *id) {
        return Ok(true);
    }
    if there.is_some() {
        // another one has the name: it goes on under a temporary one, as in MongoDB
        let tag = crate::base::hash::hex(&random_bytes::<3>());
        db.rename(ns, &format!("{}.tmp{tag}.create", ns.split('.').next().unwrap()), false)?;
    }
    match with_uuid(cx, id)? {
        Some(c) => db.rename(&c.ns, ns, false).map(|_| true),
        None => Ok(false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_difference_key_of_several_bytes_is_passed_over() {
        let doc = |f: &dyn Fn(&mut Vec<u8>)| crate::types::bson::doc(f);
        let old = doc(&|o| o.raw(ARRAY, b"arr", &doc(&|a| a.i32("0", 1))));
        let diff = doc(&|o| {
            o.doc(
                "sarr",
                &doc(&|s| {
                    s.bool("a", true);
                    s.i32("\u{e9}", 1);
                }),
            )
        });
        let mut new = vec![];
        let d = new.begin();
        differ(&old, &diff, &mut new, &mut { MAX_DOC }).unwrap();
        new.end(d);
        assert_eq!(new, old);
    }

    /// Numbers that look random and are the same in every run.
    struct Dice(u64);
    impl Dice {
        fn roll(&mut self, n: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 20) as usize % n
        }
        fn pick<T: Copy>(&mut self, all: &[T]) -> T {
            all[self.roll(all.len())]
        }
        /// A value with others in it, up to so deep.
        fn value(&mut self, o: &mut Vec<u8>, key: &str, deep: usize) {
            match self.roll(if deep == 0 { 4 } else { 9 }) {
                0 => o.raw(NULL, key.as_bytes(), &[]),
                1 => o.f64(key, self.pick(&[f64::NAN, 1.0, 2.5])),
                2 | 3 => o.i32(key, self.roll(4) as i32),
                4..7 => o.raw(ARRAY, key.as_bytes(), &self.list(deep - 1)),
                _ => o.doc(key, &self.fields(deep - 1, &["x", "y", "z"])),
            }
        }
        fn fields(&mut self, deep: usize, names: &[&str]) -> Vec<u8> {
            crate::types::bson::doc(|o| names.iter().for_each(|k| if self.roll(4) > 0 { self.value(o, k, deep) }))
        }
        fn list(&mut self, deep: usize) -> Vec<u8> {
            let n = self.roll(4);
            crate::types::bson::doc(|o| (0..n).for_each(|i| self.value(o, &i.to_string(), deep)))
        }
        /// One operator with one or two paths, or two such operators.
        fn update(&mut self) -> Vec<u8> {
            const PATHS: &[&str] = &["a", "b", "c", "n", "a.0", "a.x", "a.1.y", "b.x.y", "b.$[]", "b.$[].x", "a.$[i]", "c.$[i].x", "c.$[].$[i]", "a.x.0", "b.4", "n.x.z"];
            let mut ops = vec!["$set", "$unset", "$inc", "$mul", "$min", "$max", "$push", "$addToSet", "$pull", "$pop", "$rename"];
            crate::types::bson::doc(|o| {
                for _ in 0..1 + self.roll(2) {
                    let op = ops.swap_remove(self.roll(ops.len()));
                    let paths = crate::types::bson::doc(|o| {
                        let first = self.roll(PATHS.len());
                        for p in [first, first + 1 + self.roll(PATHS.len() - 1)].iter().take(1 + self.roll(2)).map(|i| PATHS[i % PATHS.len()]) {
                            match op {
                                "$pop" => o.i32(p, self.pick(&[1, -1])),
                                "$rename" => o.str(p, self.pick(&["n", "z", "b", "y.k"])),
                                "$inc" | "$mul" => o.i32(p, self.roll(3) as i32),
                                "$push" | "$addToSet" => {
                                    let each = self.list(1);
                                    let more = crate::types::bson::doc(|o| {
                                        o.raw(ARRAY, b"$each", &each);
                                        for (k, v) in [("$slice", self.roll(7) as i32 - 3), ("$position", self.roll(5) as i32), ("$sort", 1)] {
                                            if op == "$push" && self.roll(3) == 0 {
                                                o.i32(k, v);
                                            }
                                        }
                                    });
                                    o.doc(p, &more)
                                }
                                _ => self.value(o, p, 1),
                            }
                        }
                    });
                    o.doc(op, &paths);
                }
            })
        }
    }
    /// What an update tells the log must lead from the old document to the new one, and may not be nothing if something was changed.
    #[test]
    fn what_updates_tell_leads_to_the_new_document() {
        use crate::language::update::told::Told;
        let mut r = Dice(0x9E37_79B9_7F4A_7C15);
        let filters = crate::types::bson::doc(|o| o.doc("0", &crate::types::bson::doc(|o| o.doc("i", &crate::types::bson::doc(|o| o.i32("$ne", 1))))));
        let (mut told, mut same) = (0, 0);
        for _ in 0..120_000 {
            let old = r.fields(3, &["_id", "a", "b", "c", "n"]);
            let u = r.update();
            let named = u.windows(4).any(|w| w == b"$[i]");
            let el = |v| El { t: DOC, key: b"", v };
            let Ok(update) = Update::parse(&el(&u), named.then_some(El { t: ARRAY, key: b"", v: &filters })) else { continue };
            let Ok(x) = update.change(&old, &M::True, true) else { continue };
            let what = || format!("{} by {} gives {}", json(&el(&old)), json(&el(&u)), json(&el(&x.doc)));
            assert_eq!(update.apply(&old, &M::True, false).unwrap(), (x.doc.clone(), x.wrote), "{}", what());
            if x.doc == old && !x.wrote {
                continue;
            }
            let Told::Diff(diff) = &x.told else { panic!("nothing told: {}", what()) };
            assert!(!is_empty(diff), "told as nothing: {}", what());
            let again = changed(&old, &crate::types::bson::doc(|o| {
                o.i32("$v", 2);
                o.doc("diff", diff);
            }))
            .unwrap();
            assert_eq!(json(&el(&again)), json(&el(&x.doc)), "{} and {}", what(), json(&el(diff)));
            told += 1;
            same += (x.doc == old) as usize;
        }
        assert!(told > 10_000 && same > 50, "{told} {same}");
    }
}
