//! The member that hands out its records, and everything it has, to others.
use crate::base::err::*;
use crate::commands::cmd::{Cx, Server};
use crate::replication::commands::repl;
use crate::replication::member::{get_stamp, order, put_stamp};
use crate::replication::pull::BATCH;
use crate::replication::records::{Place, place, put_rec, put_recs};
use crate::replication::repl::Repl;
use crate::replication::role::Role;
use crate::storage::log::{PUT, Rec, Stamp};
use crate::types::bson::*;
use std::time::Duration;

/// Where a member that asks again and again will go on: behind this optime and so many records, at this place in the log.
#[derive(Clone, Copy)]
pub struct Mark {
    after: (u32, u64),
    skip: usize,
    at: (u64, u64),
}
/// What another member gets of the log at once.
struct Portion {
    recs: Vec<u8>,
    /// Where it goes on.
    next: Mark,
    /// Why there are none for it from here. None: there are, or will be.
    verdict: Option<&'static str>,
}
/// The records behind this optime and so many more, for the member with this id.
fn portion(srv: &Server, r: &Repl, who: i64, after: &Stamp, skip: usize) -> Res<Portion> {
    let log = &srv.db.log;
    let still = log.reading.read().unwrap();
    let mut out = Portion { recs: vec![], next: Mark { after: order(after), skip, at: (0, 0) }, verdict: None };
    let mark = r.marks.lock().unwrap().get(&who).copied().filter(|m| m.after == order(after) && m.skip == skip);
    if order(&log.last()) < order(after) {
        return Ok(Portion { verdict: Some("behind"), ..out });
    }
    let (mut at, mut pass) = match mark {
        Some(m) => (m.at, 0),
        None => match place(log, after) {
            Place::Here(p) => (p, skip),
            Place::Gone => return Ok(Portion { verdict: Some("gone"), ..out }),
            Place::Differs => return Ok(Portion { verdict: Some("differs"), ..out }),
        },
    };
    let mut broken = None;
    let there = log.walk(&mut at, &mut |off, r| {
        let Some(s) = r.stamp() else { return true }; // copies the cleaner has made
        if pass > 0 {
            pass -= 1;
            return true;
        }
        if out.recs.len() >= BATCH {
            return false;
        }
        if !log.intact(off) {
            broken = Some(off);
            return false;
        }
        put_rec(&mut out.recs, r);
        if r.part {
            out.next.skip += 1;
        } else {
            (out.next.after, out.next.skip) = (order(&s), 0);
        }
        true
    });
    out.next.at = at;
    if let Some(off) = broken.filter(|_| out.recs.is_empty()) {
        drop(still);
        return err(DAMAGED, srv.db.told(off));
    }
    if !there {
        r.marks.lock().unwrap().remove(&who);
        out.verdict = Some("again");
    }
    Ok(out)
}
/// Hands out the records after an optime, and waits for new ones if there are none.
pub fn pull(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let r = repl(cx)?;
    let (srv, b) = (cx.srv, cx.body);
    let log = &srv.db.log;
    let (who, known) = (opt_int(b, "id", -1), opt_int(b, "known", 0) as u64);
    {
        let mut st = r.lock();
        r.same_set(&st, b)?;
        st.see_term(r, srv, opt_int(b, "term", -1));
        if !matches!(st.role, Role::Primary | Role::Secondary | Role::Recovering) || log.last().ts == 0 {
            return err(NOT_READY, format!("this member has nothing to copy: it is in state {}", st.role.name()));
        }
    }
    let Portion { recs, next, verdict } = portion(srv, r, who, &get_stamp(b, "after"), opt_int(b, "skip", 0) as usize)?;
    let safe = srv.db.committed();
    let most = Duration::from_millis(opt_int(b, "wait", 0).max(0) as u64);
    if verdict.is_none() {
        r.marks.lock().unwrap().insert(who, next);
        // (only who has finished its copy waits for more)
        srv.db.copies_on(who, next.at.0, recs.is_empty() && !most.is_zero());
        if recs.is_empty()
            && safe <= known
            && !most.is_zero()
            && let Some(e) = cx.later(most)
        {
            return Err(e);
        }
    }
    let st = r.lock();
    if let Some(v) = verdict {
        o.str("verdict", v);
    }
    put_recs(o, &recs);
    o.i64("safe", safe as i64);
    put_stamp(o, "last", &log.last());
    o.i64("term", st.kept.term);
    if let (true, Some(p), Some(c)) = (st.primary_up(), st.primary, &st.kept.config) {
        o.i64("primaryId", c.members[p].id);
    }
    Ok(())
}
/// The commit point in an answer to `pull` that has nothing else to tell. The member that gets it is still where it was, so its
/// next request would differ in nothing but that.
pub fn only_news(body: &[u8], reply: &[u8]) -> Option<u64> {
    let asked = iter(body).next().is_some_and(|e| e.key == b"_pullRecords") && opt_int(body, "wait", 0) > 0;
    let none = asked && get(reply, b"verdict").is_none() && get(reply, b"recs").is_some_and(|e| e.v.len() == 5);
    let safe = none.then(|| opt_int(reply, "safe", 0) as u64)?;
    (safe > opt_int(body, "known", 0) as u64).then_some(safe)
}
/// Finds the newest of the given records that is here too.
pub fn common(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    repl(cx)?;
    let log = &cx.srv.db.log;
    // oldest first: optime and term
    let list: Vec<(u64, u32)> = get(cx.body, b"at").and_then(|e| e.v.get(5..)).unwrap_or(&[]).chunks_exact(12).map(|b| (rd64(b), rd32(&b[8..]))).collect();
    let Some(first) = list.first() else { return Ok(()) };
    let (_, before) = log.bottom();
    let mut found = list.iter().rev().find(|x| **x == (before.ts, before.term)).copied();
    let _still = log.reading.read().unwrap();
    let mut n = 0;
    let mut at = log.seek(first.0.saturating_sub(1));
    log.walk(&mut at, &mut |_, r| {
        let Some(s) = r.stamp() else { return true };
        while n < list.len() && list[n].0 < s.ts {
            n += 1;
        }
        if n < list.len() && list[n] == (s.ts, s.term) {
            found = found.max(Some(list[n]));
        }
        n < list.len()
    });
    if let Some((ts, term)) = found {
        put_stamp(o, "last", &Stamp { ts, term, wall: 0, flags: 0 });
    }
    Ok(())
}
/// Hands out everything there is, for a new member: first the catalog, then the documents of one collection after the other.
pub fn copy(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let r = repl(cx)?;
    let db = &cx.srv.db;
    let st = r.lock();
    r.same_set(&st, cx.body)?;
    if !st.role.whole() || db.log.last().ts == 0 {
        return err(NOT_READY, "this member has nothing to copy");
    }
    drop(st);
    let Some(id) = cx.arg.as_i64().filter(|n| *n > 0) else {
        let who = opt_int(cx.body, "id", -1);
        if who >= 0 {
            db.copying(who, db.log.here().0);
        }
        let sessions = db.sessions.export(); // before the optime: what they do after it is in the log
        let (cat, at) = db.export()?;
        o.doc("catalog", &cat);
        put_stamp(o, "at", &at);
        o.doc("sessions", &sessions);
        return Ok(());
    };
    let c = db.catalog()?.colls.values().find(|c| c.id as i64 == id).cloned();
    let mut out = vec![];
    let (mut next, mut asof) = (-1, 0);
    if let Some(c) = c {
        let d = c.look()?;
        asof = db.log.last().ts; // nothing changes the collection while it is locked
        let from = opt_int(cx.body, "from", -1);
        let start = if from < 0 { 0 } else { (d.ids.from_start(from as u32) + 1).max(0) as usize };
        for p in start..d.ids.len() {
            let rid = d.ids.at(p as i64);
            let Some(doc) = d.doc(&db.log, rid) else { continue };
            // the copy would get a checksum of its own, and pass for intact
            if let Some(off) = d.ids.off(rid).filter(|o| !db.log.intact(*o)) {
                drop(d);
                return err(DAMAGED, format!("{} Replace or delete it first", db.told(off)));
            }
            put_rec(&mut out, &Rec { kind: PUT, coll: c.id, rid, data: doc, size: 0, tail: &[], part: false });
            if out.len() >= BATCH {
                next = rid as i64;
                break;
            }
        }
    }
    put_recs(o, &out);
    o.i64("next", next);
    o.i64("asof", asof as i64);
    put_stamp(o, "last", &db.log.last());
    Ok(())
}
