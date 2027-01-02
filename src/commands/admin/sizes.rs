//! What collections, indexes and databases take: collStats and dbStats, and the same numbers for $collStats.
use crate::types::bson::*;
use crate::commands::cmd::Cx;
use crate::base::err::*;
use crate::storage::store::{Coll, Data, Db};
use crate::commands::users;
use super::listing::colls;

/// Bytes on disk: documents with their record headers.
pub(super) fn disk(d: &Data) -> i64 {
    (d.bytes + d.ids.count as u64 * 28) as i64
}
/// Clustered and time series collections are stored by their _id, or not looked up by it: they have no index _id_.
pub(super) fn id_index(d: &Data) -> bool {
    d.clustered.is_none() && !d.loose
}
pub(super) fn index_sizes(d: &Data) -> Vec<(String, i64)> {
    let id = d.ids.mem() + d.by_id.as_ref().map_or(0, |i| i.tree.mem());
    let mut v = vec![];
    if id_index(d) {
        v.push(("_id_".to_string(), if d.ids.count == 0 { 0 } else { id as i64 }));
    }
    v.extend(d.ready().map(|i| (i.def.name.clone(), i.tree.mem() as i64)));
    v
}
fn put_num(o: &mut Vec<u8>, k: &str, n: i64, scale: i64) {
    o.int(k, n / scale.max(1));
}
pub fn stats_of(c: &Coll, scale: i64, o: &mut Vec<u8>) -> Res<()> {
    let d = c.look()?;
    o.str("ns", &c.ns);
    put_num(o, "size", d.bytes as i64, scale);
    if c.options().series.is_some() {
        let t = o.begin_el(DOC, b"timeseries");
        o.str("bucketsNs", &c.ns);
        o.end(t);
    } else {
        o.int("count", d.ids.count as i64);
    }
    if d.ids.count > 0 {
        o.int("avgObjSize", (d.bytes / d.ids.count as u64) as i64);
    }
    o.i32("numOrphanDocs", 0);
    put_num(o, "storageSize", disk(&d), scale);
    o.i32("freeStorageSize", 0);
    o.bool("capped", c.capped.is_some());
    if let Some((s, m)) = c.capped {
        put_num(o, "maxSize", s, scale);
        o.int("max", m);
    }
    let sizes = index_sizes(&d);
    let total: i64 = sizes.iter().map(|x| x.1).sum();
    // MongoDB counts the clustered index, which has no size of its own, except in time series
    o.int("nindexes", sizes.len() as i64 + (d.clustered.is_some() && !d.loose) as i64);
    o.raw(ARRAY, b"indexBuilds", &V::array(d.idx.iter().filter(|i| !i.done()).map(|i| V::str(&i.def.name))).b);
    put_num(o, "totalIndexSize", total, scale);
    let x = o.begin_el(DOC, b"indexSizes");
    sizes.iter().for_each(|(n, s)| put_num(o, n, *s, scale));
    o.end(x);
    put_num(o, "totalSize", total + disk(&d), scale);
    o.int("scaleFactor", scale);
    Ok(())
}
/// The size of the oplog, which is the log that the data itself is in.
pub fn log_stats(db: &Db, scale: i64, o: &mut Vec<u8>) {
    let ((used, _), n) = (db.log.usage(&[]), db.log.entries());
    o.int("size", used as i64 / scale);
    o.int("count", n);
    o.int("avgObjSize", used as i64 / n.max(1));
    o.i32("numOrphanDocs", 0);
    o.int("storageSize", used as i64 / scale);
    o.i32("freeStorageSize", 0);
    o.bool("capped", true);
    o.i32("max", 0);
    o.int("maxSize", db.oplog_size() as i64 / scale);
    o.i32("nindexes", 0);
    o.doc("indexDetails", EMPTY);
    o.raw(ARRAY, b"indexBuilds", EMPTY);
    o.i32("totalIndexSize", 0);
    o.doc("indexSizes", EMPTY);
    o.int("totalSize", used as i64 / scale);
    o.int("scaleFactor", scale);
}
/// The same for system.views, whose documents come from the catalog. Their number, or None where there are no views.
pub fn view_stats(db: &Db, ns: &str, scale: i64, o: &mut Vec<u8>) -> Res<Option<i64>> {
    let Some(of) = ns.strip_suffix(".system.views") else { return Ok(None) };
    let all = users::views(&*db.catalog()?, of);
    let (n, size) = (all.len() as i64, all.iter().map(|d| d.len() as i64).sum::<i64>());
    if n == 0 {
        return Ok(None);
    }
    put_num(o, "size", size, scale);
    o.int("count", n);
    o.int("avgObjSize", size / n);
    o.i32("numOrphanDocs", 0);
    put_num(o, "storageSize", size, scale);
    o.i32("freeStorageSize", 0);
    o.bool("capped", false);
    o.i32("nindexes", 1);
    o.raw(ARRAY, b"indexBuilds", EMPTY);
    o.i32("totalIndexSize", 0);
    let x = o.begin_el(DOC, b"indexSizes");
    o.i32("_id_", 0);
    o.end(x);
    put_num(o, "totalSize", size, scale);
    o.int("scaleFactor", scale);
    Ok(Some(n))
}
/// What sizes are divided by.
pub fn scale(d: &[u8]) -> i64 {
    get(d, b"scale").filter(El::is_num).map_or(1, |s| s.whole().min(i32::MAX as i64))
}
pub(super) fn coll_stats(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let ns = cx.ns()?;
    cx.fields(&[("scale", "n")])?;
    let scale = get(cx.body, b"scale").filter(|s| !s.is_nullish()).map_or(1, |s| s.as_f64().min(if cx.name == "collStats" { i32::MAX as f64 } else { f64::MAX }) as i64);
    if scale < 1 {
        return bad(format!("BSON field 'scale' value must be >= 1, actual value '{scale}'"));
    }
    match cx.srv.db.coll(&ns)? {
        Some(c) if crate::base::cluster_part::part() == crate::base::cluster_part::Part::Shard => {
            let away = crate::commands::cluster::cluster()?.orphans(cx.srv, &ns)?;
            let mut all = vec![];
            let d = all.begin();
            stats_of(&c, scale, &mut all)?;
            all.end(d);
            iter(&all).for_each(|e| if e.key == b"numOrphanDocs" { o.int("numOrphanDocs", away) } else { o.el(&e) });
        }
        Some(c) => stats_of(&c, scale, o)?,
        None if ns == "local.oplog.rs" && cx.srv.db.log.replicated() => {
            o.str("ns", &ns);
            log_stats(&cx.srv.db, scale, o);
        }
        None => {
            o.str("ns", &ns);
            if view_stats(&cx.srv.db, &ns, scale, o)?.is_some() {
                return Ok(());
            }
            for k in ["size", "count", "numOrphanDocs", "storageSize", "totalSize", "nindexes", "totalIndexSize"] {
                o.i32(k, 0);
            }
            o.doc("indexDetails", EMPTY);
            o.doc("indexSizes", EMPTY);
            o.int("scaleFactor", scale);
        }
    }
    Ok(())
}
pub(super) fn db_stats(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    cx.fields(&[("scale", "n"), ("freeStorage", "f")])?;
    let scale = get(cx.body, b"scale").filter(|s| !s.is_nullish()).map_or(1, |s| s.as_f64() as i64);
    if !(1..=1 << 50).contains(&scale) {
        return bad("Scale factor must be greater than zero and less than or equal to 2^50");
    }
    let free = opt_bool(cx.body, "freeStorage", false);
    let size = |n: i64| n as f64 / scale as f64;
    let (mut n, mut objs, mut data, mut store, mut idxs, mut isize) = (0, 0, 0, 0, 0, 0);
    let views = users::views(&*cx.srv.db.catalog()?, cx.db);
    objs += views.len() as i64;
    data += views.iter().map(|v| v.len() as i64).sum::<i64>();
    for c in colls(&cx.srv.db, cx.db)?.into_iter().filter(|c| !c.is_view()) {
        let d = c.look()?;
        n += 1;
        objs += d.ids.count as i64;
        data += d.bytes as i64;
        store += disk(&d);
        let s = index_sizes(&d);
        idxs += s.len() as i64;
        isize += s.iter().map(|x| x.1).sum::<i64>();
    }
    o.str("db", cx.db);
    o.i64("collections", n);
    o.i64("views", views.len() as i64);
    o.i64("objects", objs);
    o.f64("avgObjSize", if objs > 0 { data as f64 / objs as f64 } else { 0.0 });
    o.f64("dataSize", size(data));
    o.f64("storageSize", size(store));
    if free {
        o.f64("freeStorageSize", 0.0);
    }
    o.i64("indexes", idxs);
    o.f64("indexSize", size(isize));
    if free {
        o.f64("indexFreeStorageSize", 0.0);
    }
    o.f64("totalSize", size(store + isize));
    if free {
        o.f64("totalFreeStorageSize", 0.0);
    }
    o.i64("scaleFactor", scale);
    // a database that is not there takes none of the disk
    let (used, total) = if n == 0 { (0, 0) } else { cx.srv.db.disk_space() };
    o.f64("fsUsedSize", size(used as i64));
    o.f64("fsTotalSize", size(total as i64));
    Ok(())
}
