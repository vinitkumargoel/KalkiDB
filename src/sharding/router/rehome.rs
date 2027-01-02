//! Documents that a write gives a shard key of another shard.
use crate::base::err::*;
use crate::base::work;
use crate::commands::cmd::Cx;
use crate::commands::table::Handler;
use crate::sharding::across;
use crate::sharding::mesh::{self, Mesh};
use crate::sharding::shard::put_majority;
use crate::storage::txn;
use crate::types::bson::*;
use super::send::{again, route, start};
use super::{LONG, run};
use std::time::{Duration, Instant};

/// Gives a document that an update moves out of its shard its new place. In a transaction, that removes it on one shard and
/// adds it on the other. A retryable write, whose statement has the number `stmt`, gets a transaction of its own. Gives that one's answer.
pub(super) fn re_home(cx: &mut Cx, m: &Mesh, ns: &str, stmt: Option<i32>, name: &str, s: &[u8], e: &Err) -> Res<Vec<u8>> {
    let e = doc(|o| o.extend_from_slice(&e.extra));
    let (pre, post) = (opt_doc(&e, "preImage"), opt_doc(&e, "postImage"));
    let (db, coll) = ns.split_once('.').unwrap();
    if across::on() {
        let r = route(m, ns)?;
        let Some(t) = r.sharded() else { return err(STALE_CONFIG, format!("the routing information for {ns} is out of date")) };
        let send = |to: &str, name: &str, list: &str, d: &[u8], more: &dyn Fn(&mut Vec<u8>)| {
            let b = doc(|o| {
                o.str(name, coll);
                iter(cx.body).filter(|e| matches!(e.key, b"lsid" | b"txnNumber" | b"autocommit" | b"startTransaction" | b"comment" | b"bypassDocumentValidation")).for_each(|e| o.el(&e));
                more(o);
                r.stamp(o);
                m.put_common(o, db);
            });
            let d = start(m, to, &b, &[(list, d)], false)?.answer(LONG).and_then(mesh::good)?;
            mesh::no_write_error(d.clone()).map(|_| d)
        };
        let gone = doc(|o| {
            o.doc("q", &t.key.names(pre));
            o.i32("limit", 1);
        });
        let d = send(&t.at(&t.key.of(pre)?).shard, "delete", "deletes", &gone, &|o| {
            if let Some(f) = get(cx.body, b"_for").filter(|f| f.t == DOC) {
                let x = o.begin_el(DOC, b"_moved");
                iter(f.v).for_each(|e| o.el(&e));
                o.doc("pre", pre);
                o.doc("post", post);
                o.end(x);
            }
        })?;
        if opt_int(&d, "n", 0) != 1 {
            return err(WRITE_CONFLICT, "the document was changed by somebody else while it moved to another shard");
        }
        let to = &t.at(&t.key.of(post)?).shard;
        if let Err(e) = send(to, "insert", "documents", post, &|_| ()) {
            if e.code != DUP {
                return Err(e);
            }
            // it may have been there before, and what it left behind is in the way
            let id = get(post, b"_id").unwrap_or(El::MISSING);
            let clear = doc(|o| {
                o.str("_clear", ns);
                o.raw(ARRAY, b"ids", &V::array([V::new(id.t, id.v)]).b);
                o.str("$db", "admin");
            });
            let r = m.set(to)?.ask(&clear, mesh::PATIENCE);
            if let Err(away) = &r
                && mesh::lost(away.code)
            {
                // (nobody knows whether such a document is there or only what was left behind)
                return Err(away.clone());
            }
            if r.is_ok_and(|d| opt_bool(&d, "yes", false)) {
                return err(WRITE_CONFLICT, "what the document had left on its new shard was in the way. Please retry the transaction.");
            }
            return Err(e.inside("Failed to update document's shard key value"));
        }
        across::note_homed();
        return Ok(vec![]);
    }
    let Some(stmt) = stmt else { return err(ILLEGAL_OPERATION, "Must run update to shard key field in a multi-statement transaction or with retryWrites: true.") };
    let (mut turn, end) = (0, Instant::now() + mesh::PATIENCE);
    loop {
        turn += 1;
        match own_txn(cx, db, name, coll, s, stmt) {
            // whoever sent the write knows of no transaction, so it is begun again here
            Err(e) if Instant::now() < end && across::transient(e.code) && !mesh::lost(e.code) => {
                work::look()?;
                if again(e.code) {
                    // the shard that it is to go to may have given that chunk away
                    m.forget(ns);
                }
                crate::base::waits::pause(Duration::from_millis((turn * 3).min(50)));
            }
            r => return r,
        }
    }
}
/// Runs a statement of a retryable write in a transaction of the router's own.
pub(super) fn own_txn(cx: &mut Cx, db: &str, name: &str, coll: &str, s: &[u8], stmt: i32) -> Res<Vec<u8>> {
    let id = new_uuid();
    let put_session = |o: &mut Vec<u8>| {
        let l = o.begin_el(DOC, b"lsid");
        o.bin("id", 4, &id);
        o.end(l);
        o.i64("txnNumber", 1);
        o.bool("autocommit", false);
    };
    let b = doc(|o| {
        o.str(name, coll);
        if name == "update" {
            o.raw(ARRAY, b"updates", &V::array([V::new(DOC, s)]).b);
        }
        for e in iter(cx.body).skip(1) {
            let how = matches!(e.key, b"let" | b"comment" | b"bypassDocumentValidation");
            let own = !matches!(e.key, b"lsid" | b"txnNumber" | b"writeConcern" | b"readConcern" | b"stmtId" | b"stmtIds" | b"maxTimeMS") && !e.key.starts_with(b"$");
            if how || own && name != "update" {
                o.el(&e);
            }
        }
        put_session(o);
        o.bool("startTransaction", true);
        let f = o.begin_el(DOC, b"_for");
        for k in ["lsid", "txnNumber"] {
            if let Some(e) = get(cx.body, k.as_bytes()) {
                o.el(&e);
            }
        }
        o.i32("stmt", stmt);
        o.end(f);
        o.str("$db", db);
    });
    let never: Handler = |cx, _| err(COMMAND_NOT_FOUND, format!("{} cannot run here", cx.name));
    let mut out = vec![];
    let at = out.begin();
    let arg = iter(&b).next().unwrap();
    let r = cx.within(db, name, arg, &b, |x| run(x, never, &mut out));
    out.end(at);
    let r = r.and_then(|_| mesh::no_write_error(out.clone()));
    let homed = cx.srv.cluster().txns.homed(&txn::key(&cx.sess.users, opt_doc(&b, "lsid"))?);
    let end = |cx: &mut Cx, name: &str| {
        let b = doc(|o| {
            o.i32(name, 1);
            put_session(o);
            if name == "commitTransaction" {
                match get(cx.body, b"writeConcern") {
                    Some(w) => o.el(&w),
                    None => put_majority(o),
                }
            }
            o.str("$db", "admin");
        });
        let arg = iter(&b).next().unwrap();
        cx.within("admin", name, arg, &b, |x| run(x, never, &mut vec![]))
    };
    if r.is_err() || !homed {
        let _ = end(cx, "abortTransaction");
        r?;
        // it is no longer the document that it was
        return err(STALE_CONFIG, "the document has changed");
    }
    end(cx, "commitTransaction")?;
    Ok(out)
}
