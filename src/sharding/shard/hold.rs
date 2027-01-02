//! What the config servers ask of a shard: to belong to the cluster, and to hold commands back while a place changes.
use crate::base::err::*;
use crate::base::work;
use crate::commands::cmd::Cx;
use crate::commands::state;
use crate::sharding::mesh::Set;
use crate::types::bson::*;
use super::{Block, OWN, SEEN};
use std::time::{Duration, Instant};

pub(super) fn be_shard(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let (Some(name), Some(config)) = (cx.arg.as_str(), opt_str(cx.body, "config")) else { return bad("_beShard needs a name and the config servers") };
    let m = cx.srv.cluster();
    if let Ok(n) = m.shard.name(cx.srv)
        && n != name
    {
        return err(ILLEGAL_OPERATION, format!("this server is the shard {n} already"));
    }
    // once it belongs to a cluster, only the members of that cluster's config servers may be others: with wrong ones it finds nothing any more
    let (set, hosts) = Set::read(config)?;
    if let Some(d) = state::one(&cx.srv.db, OWN, "shardIdentity")?
        && let Ok((was, known)) = Set::read(opt_str(&d, "config").unwrap_or(""))
        && (was != set || !hosts.iter().any(|h| known.contains(h) || m.config().is_ok_and(|c| c.at().split(['/', ',']).any(|k| k == h))))
    {
        return err(ILLEGAL_OPERATION, format!("this server belongs to the cluster of the config servers {was} already"));
    }
    state::keep(
        &cx.srv.db,
        OWN,
        "shardIdentity",
        Some(&doc(|o| {
            o.str("_id", "shardIdentity");
            o.str("shardName", name);
            o.str("config", config);
        })),
    )?;
    m.shard.name(cx.srv).map(|_| ())
}
/// Tells of a change of place that begins. Then holds back the writes to a namespace, and at last its reads, until _unblock.
pub(super) fn block(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let (Some(ns), Some(id)) = (cx.arg.as_str(), opt_str(cx.body, "id")) else { return bad("_block needs a namespace and an id") };
    let Some(term) = cx.srv.db.log.writing() else { return err(NOT_PRIMARY, "not primary") };
    let reads = opt_bool(cx.body, "reads", false);
    let slot = cx.srv.cluster().shard.slot(ns);
    let end = Instant::now() + Duration::from_millis(opt_int(cx.body, "most", 5000) as u64);
    let mut s = slot.st.lock().unwrap();
    if opt_bool(cx.body, "tell", false) {
        (s.told, s.told_in, s.block) = (Some(id.into()), term, None);
        s.news += 1;
        slot.cv.notify_all();
        o.i64("term", cx.srv.repl.as_ref().map_or(0, |r| r.term()));
        return Ok(());
    }
    if s.told.as_deref() != Some(id) || s.told_in != term {
        return err(CONFLICTING_OPERATION_IN_PROGRESS, format!("this server has not been told of the change {id} of {ns}, or it has been given up"));
    }
    if let Some(b) = s.block.as_ref().filter(|b| b.id != id) {
        return err(CONFLICTING_OPERATION_IN_PROGRESS, format!("{ns} is being changed by {}", b.id));
    }
    if reads && s.block.is_none() {
        // it gave up waiting, and writes have gone on
        return err(CONFLICTING_OPERATION_IN_PROGRESS, format!("the change {id} of {ns} has been given up"));
    }
    s.block = Some(Block { id: id.into(), reads, since: Instant::now() });
    let mut over = false;
    while s.writers > 0 {
        if over {
            // another change may have begun meanwhile
            if s.block.as_ref().is_some_and(|b| b.id == id) {
                s.block = None;
                slot.cv.notify_all();
            }
            return err(LOCK_BUSY, format!("writes to {ns} did not end in time"));
        }
        // whoever looks may have to wait for a turn, and every command here needs the lock
        drop(slot.cv.wait_timeout(s, Duration::from_millis(20)).unwrap());
        over = work::look().is_err() || Instant::now() >= end;
        s = slot.st.lock().unwrap();
    }
    drop(s);
    // (writes that ended because this member was replaced go on at the next primary)
    if cx.srv.db.log.writing() != Some(term) {
        return err(NOT_PRIMARY, "not primary any more");
    }
    Ok(())
}
pub(super) fn unblock(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let (Some(ns), Some(id)) = (cx.arg.as_str(), opt_str(cx.body, "id")) else { return bad("_unblock needs a namespace and an id") };
    if let Some(v) = get(cx.body, b"v").and_then(|v| v.as_i64()) {
        state::keep(
            &cx.srv.db,
            SEEN,
            ns,
            Some(&doc(|o| {
                o.str("_id", ns);
                o.i64("v", v);
                get(cx.body, b"e").iter().for_each(|e| o.el(e));
            })),
        )?;
    }
    let shard = &cx.srv.cluster().shard;
    shard.renew(ns);
    let slot = shard.slot(ns);
    let mut s = slot.st.lock().unwrap();
    s.route = None;
    s.news += 1;
    if s.told.as_deref() == Some(id) {
        (s.block, s.told) = (None, None);
    }
    slot.cv.notify_all();
    Ok(())
}

pub(super) fn sharding_state(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let m = cx.srv.cluster();
    let n = m.shard.name(cx.srv);
    o.bool("enabled", n.is_ok());
    if let Ok(n) = n {
        o.str("configServer", &m.config()?.at());
        o.str("shardName", &n);
    }
    Ok(())
}
