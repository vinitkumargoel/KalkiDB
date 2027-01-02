//! What pipelines ask the server they run on: the documents for the stages that tell about a collection.
use crate::base::{clock::now_ms, cluster_part::{self, Part}, err::*};
use crate::commands::{admin, cmd::Server};
use crate::pipeline::{env::Host, stages::info::Ask};
use crate::storage::store::{Coll, Db, USES, Way};
use crate::types::bson::*;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;

impl Host for Server {
    fn tell(&self, db: &Db, ns: &str, ask: &Ask) -> Res<Vec<u8>> {
        let (c, host) = (collection(db, ns, ask)?, self.host());
        let mut o = vec![];
        let me = if cluster_part::part() == Part::Shard { self.cluster().shard.name(self).ok() } else { None };
        let me = me.as_deref();
        match (ask, c) {
            (Ask::Coll(want), None) if ns == "local.oplog.rs" && db.log.replicated() => log_stats(db, &host, want, &mut o),
            (Ask::Coll(want), c) => stats(self, db, ns, (&host, me), want, c, &mut o)?,
            (Ask::Indexes, Some(c)) => {
                let start = now_ms() - db.started.elapsed().as_millis() as i64;
                indexes(&c, (&host, me), start, &mut o);
            }
            (Ask::Catalog, Some(c)) => admin::catalog_doc(&c, me, &mut o),
            (Ask::Plans, None) => return err(50933, format!("collection '{ns}' does not exist")),
            _ => {} // plans of a collection that is there were listed before
        }
        Ok(o)
    }
}
/// The collection. Of a view only what needs no documents can be told, and the indexes of what it shows.
fn collection(db: &Db, ns: &str, ask: &Ask) -> Res<Option<Arc<Coll>>> {
    let c = db.any(ns)?;
    match ask {
        _ if !c.as_ref().is_some_and(|c| c.is_view()) => Ok(c),
        Ask::Coll(want) if ["storageStats", "count", "queryExecStats"].iter().all(|k| get(want, k.as_bytes()).is_none()) => Ok(c),
        Ask::Plans => Ok(c),
        Ask::Indexes => {
            let mut c = c;
            while let Some(v) = c.as_ref().and_then(|c| c.options().view.clone()) {
                c = db.any(&format!("{}.{}", ns.split('.').next().unwrap_or(""), v.on))?;
            }
            Ok(c)
        }
        _ => db.coll(ns),
    }
}
fn log_stats(db: &Db, host: &str, want: &[u8], o: &mut Vec<u8>) {
    let d = o.begin();
    o.str("ns", "local.oplog.rs");
    o.str("host", host);
    o.date("localTime", now_ms());
    if get(want, b"storageStats").is_some() {
        let x = o.begin_el(DOC, b"storageStats");
        admin::log_stats(db, admin::scale(opt_doc(want, "storageStats")), o);
        o.end(x);
    }
    if get(want, b"count").is_some() {
        o.int("count", db.log.entries());
    }
    o.end(d);
}
fn stats(srv: &Server, db: &Db, ns: &str, (host, shard): (&str, Option<&str>), want: &[u8], c: Option<Arc<Coll>>, o: &mut Vec<u8>) -> Res<()> {
    let has = |k: &str| get(want, k.as_bytes()).is_some_and(|e| e.t == DOC);
    let listed = ns.ends_with(".system.views") && admin::view_stats(db, ns, 1, &mut vec![])?.is_some();
    if let Some(k) = ["storageStats", "count", "queryExecStats"].iter().find(|k| c.is_none() && !listed && has(k)) {
        return err(NS_NOT_FOUND, format!("Unable to retrieve {k} in $collStats stage :: caused by :: Collection [{ns}] not found."));
    }
    if has("operationStats") {
        return err(PARSE, "BSON field '$collStats.operationStats' is an unknown field.");
    }
    let d = o.begin();
    o.str("ns", ns);
    shard.iter().for_each(|s| o.str("shard", s));
    o.str("host", host);
    o.date("localTime", now_ms());
    if has("latencyStats") {
        let used = c.as_ref().map_or([0; 2 * USES.len() + 1], |c| c.used());
        let x = o.begin_el(DOC, b"latencyStats");
        // the kinds of crate::storage::store::USES
        for (k, kinds, way) in [("commands", &[7, 8, 9][..], Way::Other), ("reads", &[0, 1, 5], Way::Reads), ("writes", &[2, 3, 4, 6], Way::Writes), ("transactions", &[], Way::Other)] {
            let sum = |i: usize| kinds.iter().map(|k| used[2 * k + i]).sum::<u64>() as i64;
            let y = o.begin_el(DOC, k.as_bytes());
            if opt_bool(opt_doc(want, "latencyStats"), "histograms", false) {
                let took = c.as_ref().filter(|_| !kinds.is_empty()).map(|c| c.took(way)).unwrap_or_default();
                let z = o.begin_el(ARRAY, b"histogram");
                for (i, (micros, n)) in took.into_iter().enumerate() {
                    let e = o.begin_el(DOC, &idx(i));
                    o.i64("micros", micros as i64);
                    o.i64("count", n as i64);
                    o.end(e);
                }
                o.end(z);
            }
            o.i64("latency", sum(1));
            o.i64("ops", sum(0));
            o.i64("queryableEncryptionLatencyMicros", 0);
            o.end(y);
        }
        o.end(x);
    }
    if listed {
        let mut all = vec![];
        let a = all.begin();
        let n = admin::view_stats(db, ns, opt_int(opt_doc(want, "storageStats"), "scale", 1), &mut all)?;
        all.end(a);
        if has("storageStats") {
            o.doc("storageStats", &all);
        }
        if has("count") {
            o.int("count", n.unwrap_or(0));
        }
    }
    if let Some(c) = &c {
        if has("storageStats") {
            let mut all = vec![];
            let a = all.begin();
            admin::stats_of(c, admin::scale(opt_doc(want, "storageStats")), &mut all)?;
            all.end(a);
            let x = o.begin_el(DOC, b"storageStats");
            let away = if shard.is_some() { crate::commands::cluster::cluster()?.orphans(srv, ns)? } else { 0 };
            for e in iter(&all).filter(|e| e.key != b"ns") {
                if e.key == b"numOrphanDocs" { o.int("numOrphanDocs", away) } else { o.el(&e) }
            }
            o.end(x);
        }
        if has("count") {
            o.int("count", c.look()?.ids.count as i64);
        }
        if has("queryExecStats") {
            let x = o.begin_el(DOC, b"queryExecStats");
            let y = o.begin_el(DOC, b"collectionScans");
            let n = c.used()[2 * USES.len()] as i64;
            o.i64("total", n);
            o.i64("nonTailable", n);
            o.end(y);
            o.end(x);
        }
    }
    o.end(d);
    Ok(())
}
fn indexes(c: &Coll, (host, shard): (&str, Option<&str>), start: i64, o: &mut Vec<u8>) {
    let d = c.read();
    let mut one = |name: &str, key: &[u8], ops: u64, since: i64, spec: &[u8]| {
        let x = o.begin();
        o.str("name", name);
        o.doc("key", key);
        o.str("host", host);
        let a = o.begin_el(DOC, b"accesses");
        o.i64("ops", ops as i64);
        o.date("since", since);
        o.end(a);
        shard.iter().for_each(|s| o.str("shard", s));
        o.doc("spec", spec);
        o.end(x);
    };
    if !c.series {
        one("_id_", &crate::storage::store::id_key(), d.by_id.as_ref().map_or(0, |i| i.uses.load(Relaxed)), start, &crate::storage::store::id_spec(c.rule));
    }
    for i in d.ready() {
        one(&i.def.name, &i.def.key_doc, i.uses.load(Relaxed), i.since.max(start), &i.def.to_doc()); // (the counts begin anew with the server)
    }
}
