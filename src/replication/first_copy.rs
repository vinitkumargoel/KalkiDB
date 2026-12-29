//! The copy of everything that a new member begins with.
use crate::base::err::*;
use crate::commands::cmd::Server;
use crate::network::peer::Peer;
use crate::replication::again::start_over;
use crate::replication::member::{get_stamp, order};
use crate::replication::pull::{BATCH, Source};
use crate::replication::records::{HEAD, get_recs, recs_of};
use crate::replication::repl::Repl;
use crate::storage::log::{NOTE, PUT, Stamp};
use crate::types::bson::*;
use std::sync::Arc;
use std::sync::atomic::Ordering::*;
use std::time::{Duration, Instant};

/// How long a first copy goes on before it gets the log as well, if it has not got so many bytes before.
pub(super) const LOG_EVERY: Duration = Duration::from_secs(1);
/// How long a first copy waits for a source that does not answer, at least and at most. The source keeps the log for it a little longer.
pub(super) const PATIENT: (Duration, Duration) = (Duration::from_secs(15), Duration::from_secs(540));

impl Repl {
    /// Copies everything: the documents as they are met, and the log from where that began. Whatever changed in between, the
    /// newest record of each document wins when the files are read, which is what happens in the end.
    pub(super) fn first_copy(&self, srv: &Arc<Server>, src: &Source, p: &mut Peer) -> Res<()> {
        let db = &srv.db;
        let set = |n: i64| -> Res<()> {
            let mut st = self.lock();
            self.update(&mut st, |k| k.copying = n)?;
            Ok(())
        };
        if !db.log.empty() || !db.catalog()?.colls.is_empty() {
            // data from before this server was a member, or half a copy
            set(if self.lock().kept.copying == 2 { 2 } else { 1 })?;
            start_over(srv, "making way for a copy of the set's data");
        }
        set(2)?;
        let ask = |p: &mut Peer, id: i64, from: i64| {
            let b = doc(|o| {
                o.i64("_copyData", id);
                o.i64("from", from);
                o.i64("id", src.id);
                o.str("$db", "admin");
            });
            p.call_while(&b, Duration::from_secs(60), &|| !srv.quit.load(Acquire))
        };
        eprintln!("replication: copying everything from {}", src.host);
        let began = Instant::now();
        let source = process_of(p)?;
        // A broken connection is no reason to begin again: the source keeps what this member needs next, for as long as it runs.
        let back = |p: &mut Peer, e: Err| -> Res<()> {
            if e.code != HOST_UNREACHABLE || srv.quit.load(Acquire) {
                return Err(e);
            }
            let since = Instant::now();
            eprintln!("replication: the first copy waits for {}: {}", src.host, e.msg);
            // no longer than the copy has taken so far, as another member may be there to begin again with
            let most = began.elapsed().clamp(PATIENT.0, PATIENT.1);
            while since.elapsed() < most && !srv.quit.load(Acquire) {
                std::thread::sleep(Duration::from_millis(200));
                let Ok(mut new) = Peer::dial(&src.host, Duration::from_secs(5)) else { continue };
                match process_of(&mut new) {
                    Ok(id) if id == source => {
                        *p = new;
                        eprintln!("replication: the first copy goes on after {} s", since.elapsed().as_secs());
                        return Ok(());
                    }
                    Ok(_) => return err(INTERNAL_ERROR, "it has started again meanwhile"), // and may have undone changes
                    Err(_) => {}
                }
            }
            Err(e)
        };
        let d = ask(p, 0, 0)?;
        let begin = get_stamp(&d, "at");
        let cat = opt_doc(&d, "catalog");
        db.log.begin_after(begin)?;
        db.import(cat, begin.ts)?;
        for part in crate::storage::txn::in_parts(opt_doc(&d, "sessions")) {
            db.log.keep(NOTE, 0, 0, &part)?;
        }
        let (mut upto, mut after, mut skip) = (begin, begin, 0);
        let mut half: Vec<u8> = vec![];
        // the log goes along, so that the other's does not move on too far
        let mut drain = |p: &mut Peer, upto: &Stamp| -> Res<()> {
            loop {
                let d = loop {
                    match self.ask_for(srv, None, src.id, p, &after, skip, Duration::ZERO) {
                        Ok(d) => break d,
                        Err(e) => back(p, e)?,
                    }
                };
                match opt_str(&d, "verdict") {
                    Some("again") => continue,
                    Some(v) => return err(INTERNAL_ERROR, format!("the log moved on meanwhile ({v})")),
                    None => {}
                }
                let b = recs_of(&d)?;
                half.extend_from_slice(b);
                let recs = get_recs(&half)?;
                let whole = recs.iter().rposition(|r| !r.part).map_or(0, |i| i + 1);
                let mut i = 0;
                while i < whole {
                    let n = recs[i..].iter().position(|r| !r.part).unwrap() + 1;
                    db.log.copy_all(&recs[i..i + n])?;
                    i += n;
                }
                if whole > 0 {
                    after = recs[whole - 1].stamp().unwrap();
                }
                skip = recs.len() - whole;
                let bytes = recs[..whole].iter().map(|r| HEAD + r.data.len() + r.tail.len()).sum::<usize>();
                drop(recs);
                half.drain(..bytes);
                if order(&after) >= order(upto) {
                    return Ok(());
                }
                if b.is_empty() {
                    std::thread::sleep(Duration::from_millis(5)); // the end of a transaction is being written
                }
            }
        };
        let mut n = 0;
        // the log comes now and then, as after each of many small collections it would take as long as they do
        let (mut drained, mut fresh) = (Instant::now(), 0);
        let r = (|| {
            for e in get(cat, b"colls").iter().flat_map(|a| a.items()) {
                let (id, mut from) = (opt_int(e.v, "id", 0), -1);
                loop {
                    // Never ask for this ahead, while records of the log are on their way or not yet written. Of a document's records
                    // the last one in the files wins, so a copy from before a change, written behind it, undoes the change, and
                    // nothing notices: a version that sent its requests ahead lost data in this way.
                    let d = loop {
                        match ask(p, id, from) {
                            Ok(d) => break d,
                            Err(e) => back(p, e)?,
                        }
                    };
                    for r in get_recs(recs_of(&d)?)? {
                        db.log.keep(PUT, r.coll, r.rid, r.data)?;
                        n += 1;
                    }
                    upto = get_stamp(&d, "last");
                    fresh += d.len();
                    if fresh >= BATCH || drained.elapsed() >= LOG_EVERY {
                        drain(p, &upto)?;
                        (drained, fresh) = (Instant::now(), 0);
                    }
                    from = opt_int(&d, "next", -1);
                    if from < 0 {
                        break;
                    }
                }
            }
            drain(p, &upto)
        })();
        if let Err(e) = r {
            start_over(srv, &format!("the first copy from {} failed: {}", src.host, e.msg));
        }
        db.log.sync();
        {
            let mut st = self.lock();
            self.update(&mut st, |k| (k.copying, k.copied, k.led) = (0, Some(upto.ts), false))?;
        }
        start_over(srv, &format!("copied {n} documents"))
    }
}
/// Which process answers there? It is another one after a restart.
pub(super) fn process_of(p: &mut Peer) -> Res<[u8; 12]> {
    let d = p.call(
        &doc(|o| {
            o.i32("_isSelf", 1);
            o.str("$db", "admin");
        }),
        Duration::from_secs(5),
    )?;
    get(&d, b"id").and_then(|e| e.v.try_into().ok()).map_or_else(|| err(INTERNAL_ERROR, "it does not say which process it is"), Ok)
}
