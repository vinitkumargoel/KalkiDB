//! Writes for one document whose shard is not known from the filter: the shards look for it first.
use crate::base::err::*;
use crate::base::work;
use crate::commands::cmd::{self, Cx};
use crate::language::sort_key::sort_key;
use crate::language::expr;
use crate::language::query::M;
use crate::language::update::Update;
use crate::sharding::mesh::{self, Mesh};
use crate::sharding::route::{Key, Route, Table};
use crate::types::bson::*;
use crate::types::collation;
use super::send::{Asked, answers, start};
use super::write::{Act, Outcome, put_how};
use super::LONG;

/// A filter that also names one document.
pub(super) fn and_this(q: &[u8], key: &Key, d: &[u8]) -> Vec<u8> {
    doc(|o| {
        let a = o.begin_el(ARRAY, b"$and");
        o.doc("0", q);
        let x = o.begin_el(DOC, b"1");
        if let Some(id) = get(d, b"_id") {
            o.el(&id);
        }
        for ((p, _), e) in key.fields.iter().zip(key.values(d).unwrap_or_default()) {
            if p.s != "_id" {
                let y = o.begin_el(DOC, p.s.as_bytes());
                o.raw(if e.t == MISSING { NULL } else { e.t }, b"$eq", e.v);
                o.end(y);
            }
        }
        o.end(x);
        o.end(a);
    })
}
/// Does the shard need the sort as well to find that document again? A collation may take its _id for that of another one.
pub(super) fn keep_sort() -> bool {
    collation::current().is_some()
}
/// Has a shard carried out this statement before? Then it is asked again. `meanwhile` runs while the shards think about it.
pub(super) fn did_before(cx: &Cx, m: &Mesh, shards: &[&str], stmt: i32, meanwhile: impl FnOnce()) -> Res<Option<String>> {
    if get(cx.body, b"txnNumber").is_none() || get(cx.body, b"autocommit").is_some() {
        return Ok(None);
    }
    let b = doc(|o| {
        o.i32("_carriedOut", stmt);
        for k in ["lsid", "txnNumber"] {
            if let Some(e) = get(cx.body, k.as_bytes()) {
                o.el(&El { key: if k == "lsid" { b"session" } else { b"number" }, ..e });
            }
        }
        m.put_common(o, "admin");
    });
    let sent: Asked = shards.iter().map(|s| start(m, s, &b, &[], false)).collect();
    // a shard that cannot be reached is not waited for twice
    if sent.iter().all(Res::is_ok) {
        meanwhile();
    }
    for (s, r) in shards.iter().zip(answers(sent)) {
        if opt_bool(&r.and_then(mesh::good)?, "yes", false) {
            return Ok(Some(s.to_string()));
        }
    }
    Ok(None)
}
/// Asks the shards for the document that a statement for one of them is about.
pub(super) fn seek(cx: &Cx, m: &Mesh, r: &Route, ns: &str, shards: &[String], q: &[u8], how: &[u8]) -> Asked {
    seek_at(cx, m, r, ns, shards, q, how, None)
}
/// Is there really no such document? One that goes from one shard to another while they are asked may be missed on both, but not when all of them
/// tell what there was at the same moment. An error where nobody can tell: "there is none" would be a guess, and an upsert would make a second one.
pub(super) fn missed(cx: &Cx, m: &Mesh, r: &Route, ns: &str, shards: &[String], q: &[u8], how: &[u8]) -> Res<bool> {
    let mut tries = 0;
    loop {
        let now = m.clock().now();
        if shards.len() < 2 || now == 0 || get(cx.body, b"autocommit").is_some() {
            return Ok(false);
        }
        match found(shards, how, seek_at(cx, m, r, ns, shards, q, how, Some(now))) {
            // (a shard can't tell of that moment, but any newer one will do as well)
            Err(e) if matches!(e.code, SNAPSHOT_TOO_OLD | SNAPSHOT_UNAVAILABLE) && tries < 20 => {
                work::look()?;
                crate::base::waits::pause(std::time::Duration::from_millis(tries));
                tries += 1;
            }
            r => return Ok(r?.is_some()),
        }
    }
}
#[allow(clippy::too_many_arguments)]
fn seek_at(cx: &Cx, m: &Mesh, r: &Route, ns: &str, shards: &[String], q: &[u8], how: &[u8], at: Option<u64>) -> Asked {
    let (db, coll) = ns.split_once('.').unwrap();
    let b = doc(|o| {
        o.str("find", coll);
        o.doc("filter", q);
        o.i32("limit", 1);
        for e in iter(how).filter(|e| matches!(e.key, b"sort" | b"collation" | b"hint")) {
            o.el(&e);
        }
        for e in iter(cx.body).filter(|e| matches!(e.key, b"let" | b"lsid" | b"comment") || get(cx.body, b"autocommit").is_some() && matches!(e.key, b"txnNumber" | b"autocommit" | b"startTransaction" | b"readConcern")) {
            o.el(&e);
        }
        if let Some(t) = at {
            let c = o.begin_el(DOC, b"readConcern");
            o.str("level", "snapshot");
            o.raw(TS, b"atClusterTime", &t.to_le_bytes());
            o.end(c);
        }
        r.stamp(o);
        m.put_common(o, db);
    });
    shards.iter().map(|s| start(m, s, &b, &[], false)).collect()
}
/// The first of the documents they found, and its shard. None: there is none.
pub(super) fn found(shards: &[String], how: &[u8], sent: Asked) -> Res<Option<(String, Vec<u8>)>> {
    let sort = cmd::sort(how, "sort")?;
    let mut best: Option<(Vec<u8>, String, Vec<u8>)> = None;
    for (s, d) in shards.iter().zip(answers(sent)) {
        let d = mesh::good(d?)?;
        if let Some(x) = mesh::batch(&d).next() {
            let mut k = vec![];
            sort_key(x, &sort, &mut k)?;
            if best.as_ref().is_none_or(|b| k < b.0) {
                best = Some((k, s.clone(), x.to_vec()));
            }
        }
    }
    Ok(best.map(|b| (b.1, b.2)))
}
/// An update or delete of one document whose shard is not known from its filter.
#[allow(clippy::too_many_arguments)]
pub(super) fn one_of(cx: &Cx, m: &Mesh, ns: &str, act: Act, s: &[u8], i: usize, r: &Route, shards: &[String], out: &mut Outcome) -> Res<()> {
    let t = r.sharded().unwrap();
    let (db, coll) = ns.split_once('.').unwrap();
    let send = |to: &str, name: &str, list: &str, stmt: &[u8]| {
        let b = doc(|o| {
            o.str(name, coll);
            put_how(cx, name, o);
            if get(cx.body, b"txnNumber").is_some() {
                o.raw(ARRAY, b"stmtIds", &V::array([V::i32(cx.stmt(i))]).b);
            }
            r.stamp(o);
            m.put_common(o, db);
        });
        let d = start(m, to, &b, &[(list, stmt)], false)?.answer(LONG).and_then(mesh::good)?;
        match get(&d, b"writeErrors").and_then(|a| a.items().next()) {
            Some(e) => Err(mesh::stmt_error(&e)),
            None => Ok(d),
        }
    };
    let mut take = |d: &[u8]| {
        out.count(d);
        if let Some(e) = get(d, b"upserted").and_then(|a| a.items().next()).and_then(|e| get(e.v, b"_id")) {
            out.made.push((i, V::new(e.t, e.v)));
        }
    };
    let (name, list) = act.names();
    let q = opt_doc(s, "q");
    // the statements behind it have been read already
    collation::set(cmd::collation(name, s)?.unwrap_or(r.rule()));
    let (search, mut early) = (|| seek(cx, m, r, ns, shards, q, s), None);
    if let Some(at) = did_before(cx, m, &t.owners(), cx.stmt(i), || early = Some(search()))? {
        drop(early);
        take(&send(&at, name, list, s)?);
        return Ok(());
    }
    let up = act == Act::Update && opt_bool(s, "upsert", false);
    let new = if up { cmd::supplied(cx, s, b"c")? } else { None };
    loop {
        work::look()?;
        let Some((at, d)) = found(shards, s, early.take().unwrap_or_else(search))? else {
            if missed(cx, m, r, ns, shards, q, s)? {
                continue;
            }
            if !up {
                return Ok(());
            }
            // the document that comes of it says where it goes
            let new = made_of(cx, s, new.as_ref())?;
            let at = t.at(&t.key.of(&new)?).shard.to_string();
            let d = send(&at, "insert", "documents", &new)?;
            if opt_int(&d, "n", 0) == 1 {
                let id = get(&new, b"_id").unwrap();
                out.n += 1;
                out.made.push((i, V::new(id.t, id.v)));
                out.waited(&d);
            }
            return Ok(());
        };
        let this = doc(|o| {
            o.doc("q", &and_this(q, &t.key, &d));
            iter(s).filter(|e| !matches!(e.key, b"q" | b"upsert") && (e.key != b"sort" || keep_sort()) && !(up && e.key == b"upsertSupplied")).for_each(|e| o.el(&e));
        });
        let d = send(&at, name, list, &this)?;
        if opt_int(&d, "n", 0) > 0 {
            take(&d);
            return Ok(());
        }
        // someone else changed it first
    }
}
/// Does what an upsert makes have the shard key that its filter names, one value for each field? Otherwise only the document itself says
/// where it belongs, and whether it can be stored at all.
pub(super) fn keeps_key(t: &Table, m: &M, u: Option<El>) -> bool {
    let Some(u) = u.filter(|u| t.pinned(m) && u.t == DOC) else { return false };
    if !crate::language::query::is_ops(&u) {
        return t.key.ranges(m).as_deref().and_then(|r| r.first()).is_some_and(|r| t.key.of(u.v).is_ok_and(|k| k == r.0));
    }
    let meets = |a: &str, b: &str| a == b || a.strip_prefix(b).is_some_and(|r| r.starts_with('.')) || b.strip_prefix(a).is_some_and(|r| r.starts_with('.'));
    let is_key = |f: &str| t.key.fields.iter().any(|(p, _)| meets(f, &p.s));
    !u.items().any(|op| op.items().any(|f| is_key(&String::from_utf8_lossy(f.key)) || op.key == b"$rename" && f.as_str().is_some_and(is_key)))
}
/// The document that an upsert makes, of the one that came along if there is one.
pub(super) fn made_of(cx: &Cx, s: &[u8], new: Option<&Update>) -> Res<Vec<u8>> {
    let own: Vec<_> = get(s, b"c").iter().flat_map(|c| c.items()).map(|e| String::from_utf8_lossy(e.key).into_owned()).collect();
    let mut u = expr::giving(own.iter().map(|n| &n[..]), || crate::pipeline::update::read(&get(s, b"u").or_else(|| get(s, b"update")).unwrap_or(El::MISSING), get(s, b"arrayFilters")))?;
    let mut vars = cx.vars(cx.body)?;
    for e in get(s, b"c").iter().flat_map(|c| c.items()) {
        vars.push((crate::types::bson::key_str(e.key)?.to_string(), V::new(e.t, e.v)));
    }
    u.bind(&vars);
    let q = get(s, b"q").or_else(|| get(s, b"query"));
    let mut f = cx.filter(q)?;
    f.bind(&vars);
    new.unwrap_or(&u).upsert(&f, &crate::language::query::given(q)?)
}
