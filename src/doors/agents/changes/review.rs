//! What the dashboard shows of the trail, and what a person decides there about changes that wait.
use super::make::{Change, make};
use super::trail::{MAX_DOC, array, boot, days, list, rows, set, text, tidy};
use crate::base::clock::now_ms;
use crate::base::err::*;
use crate::commands::cmd::{Cx, Server, Session};
use crate::commands::rights::On;
use crate::commands::trail::{CHANGES, WRITES};
use crate::doors::agents::tools::short;
use crate::doors::agents::{Agent, Mode};
use crate::doors::run;
use crate::types::bson::*;

/// The right that the user who approves a change needs for it.
fn right(act: &str) -> &'static str {
    match act {
        "insert" => "insert",
        "update" => "update",
        "delete" => "remove",
        "create collection" => "createCollection",
        "create index" => "createIndex",
        "drop index" => "dropIndex",
        _ => "dropCollection",
    }
}
/// What the page wants to know of the trail, or decides. `by`: who has signed in.
pub fn manage(srv: &Server, sess: &mut Session, by: &str, body: &[u8], o: &mut Vec<u8>) -> Res<()> {
    tidy(srv)?;
    match opt_str(body, "do").unwrap_or("") {
        "writes" => put_writes(srv, sess, body, o),
        "write" => put_write(srv, sess, body, o),
        "approve" => decide(srv, sess, by, body, true, o),
        "refuse" => decide(srv, sess, by, body, false, o),
        _ => bad("The page asks for something that this server doesn't know."),
    }
}
fn by_id(id: &str) -> Vec<u8> {
    doc(|o| o.str("_id", id))
}
/// May this user read the collection that a change is about?
fn reads(cx: &Cx, d: &[u8]) -> bool {
    match (opt_str(d, "db"), opt_str(d, "coll")) {
        (Some(db), Some(coll)) => cx.may(&On::Ns(db, coll), "find"),
        _ => true,
    }
}
fn without(d: &[u8], keys: &[&[u8]]) -> Vec<u8> {
    doc(|o| iter(d).filter(|e| !keys.contains(&e.key)).for_each(|e| o.el(&e)))
}
/// The latest changes, without their documents.
fn put_writes(srv: &Server, sess: &mut Session, body: &[u8], o: &mut Vec<u8>) -> Res<()> {
    let q = doc(|o| {
        for k in ["agent", "state"] {
            if let Some(v) = opt_str(body, k) {
                o.str(k, v);
            }
        }
    });
    // what was asked for may be long, and is shown one by one
    let all = list(srv, WRITES, &q, &["run", "boot", "asked", "sample"], &doc(|o| o.i32("at", -1)), 0, opt_int(body, "most", 100).clamp(1, 1000))?;
    // (why one failed is told by the database, and can hold parts of documents)
    let sees = run::with_rights(srv, sess, body, "admin", |cx| Ok(all.iter().map(|d| reads(cx, d)).collect::<Vec<_>>()))?;
    let all = all.into_iter().zip(sees).map(|(d, sees)| if sees || opt_str(&d, "state") == Some("refused") { d } else { without(&d, &[b"why"]) });
    o.raw(ARRAY, b"writes", &array(all));
    o.int("days", days());
    Ok(())
}
/// One change with the documents that it is about.
fn put_write(srv: &Server, sess: &mut Session, body: &[u8], o: &mut Vec<u8>) -> Res<()> {
    let id = opt_str(body, "write").unwrap_or("");
    let all = list(srv, WRITES, &by_id(id), &["run", "boot"], EMPTY, 0, 1)?;
    let Some(d) = all.first() else { return bad("The trail has no such change.") };
    // whoever may not read the collection doesn't get to read it here
    if !run::with_rights(srv, sess, body, "admin", |cx| Ok(reads(cx, d)))? {
        o.doc("write", &without(d, &[b"asked", b"sample", b"why"]));
        o.bool("closed", true);
        return Ok(());
    }
    o.doc("write", d);
    put_documents(srv, id, opt_int(body, "skip", 0).max(0), o)
}
/// Up to 20 of its documents, as they were before and after.
fn put_documents(srv: &Server, id: &str, skip: i64, o: &mut Vec<u8>) -> Res<()> {
    // as JSON, so that nothing gets lost on the way to a person
    let all = list(srv, CHANGES, &rows(id, |_| {}), &[], &doc(|o| o.i32("n", 1)), skip, 21)?;
    let (mut some, mut size) = (vec![], 0);
    for d in all.iter().take(20) {
        size += d.len();
        if size > MAX_DOC && !some.is_empty() {
            break;
        }
        some.push(doc(|o| {
            for k in ["before", "after"] {
                if let Some(x) = get(d, k.as_bytes()) {
                    o.str(k, &text(x.v));
                }
            }
        }));
    }
    o.bool("more", all.len() > some.len());
    o.raw(ARRAY, b"changes", &array(some));
    Ok(())
}
/// Approves a change and makes it, or refuses it.
fn decide(srv: &Server, sess: &mut Session, by: &str, body: &[u8], yes: bool, o: &mut Vec<u8>) -> Res<()> {
    let id = opt_str(body, "write").unwrap_or("");
    let all = list(srv, WRITES, &by_id(id), &["sample"], EMPTY, 0, 1)?;
    let Some(d) = all.first() else { return bad("The trail has no such change.") };
    may_decide(srv, sess, body, d, yes)?;
    // of several who decide at the same moment, one finds it waiting
    let still = doc(|o| {
        o.str("_id", id);
        o.str("state", "waiting");
    });
    let now = now_ms();
    let mark = |o: &mut Vec<u8>, begun: bool| {
        o.str("_id", id);
        o.str("state", "running");
        o.bool("begun", begun);
        o.str("boot", boot());
        o.date("decided", now);
    };
    let n = set(srv, WRITES, &still, |o| {
        o.str("state", if yes { "running" } else { "refused" });
        o.str("boot", boot());
        o.str("by", by);
        o.date("decided", now);
        o.date("began", now);
        if yes {
            o.bool("begun", false);
        }
        if let Some(why) = opt_str(body, "why").filter(|w| !yes && !w.trim().is_empty()) {
            o.str("why", &short(why.trim(), 500));
        }
    });
    // (not sure to stay: nothing is made then, and it waits again. Where this member is not primary any more, tidy() does that at the next one)
    let again = |mark: &dyn Fn(&mut Vec<u8>)| _ = set(srv, WRITES, &doc(|o| mark(o)), |o| o.str("state", "waiting"));
    let n = n.inspect_err(|_| again(&|o| if yes { mark(o, false) } else { o.str("_id", "") }))?;
    if n != 1 {
        return bad("Somebody has decided about this already, or it has expired.");
    }
    if !yes {
        return Ok(());
    }
    // from here on something may be changed
    match set(srv, WRITES, &doc(|o| mark(o, false)), |o| o.bool("begun", true)) {
        Ok(1) => {}
        Ok(_) => return bad("It took too long to store the decision, so nothing was changed. Look whether the change still waits, and decide again."),
        Err(e) => {
            again(&|o| mark(o, true));
            return Err(e);
        }
    }
    let of = |k: &str| opt_str(d, k).unwrap_or("");
    let run = get(d, b"run").filter(|r| r.t == BIN).map_or(EMPTY, |r| &r.v[5..]);
    // (the agent is there, or nobody could have approved this)
    let step = std::time::Duration::from_secs(Agent::with_id(&*srv.db.catalog()?, of("agent")).map_or(10, |a| a.seconds()) as u64);
    let (made, ended) = make(srv, sess, &Change { id, db: of("db"), coll: of("coll"), act: of("act"), run, until: None, step });
    o.i64("done", made.done);
    o.i64("skipped", made.skipped);
    match made.trouble(ended) {
        Some(e) => bad(format!("It was approved, but failed. {}", e.msg)),
        None => Ok(()),
    }
}
/// Refuses who may not decide about this change, and to approve what the agent may not do any more.
fn may_decide(srv: &Server, sess: &mut Session, body: &[u8], d: &[u8], yes: bool) -> Res<()> {
    let of = |k: &str| opt_str(d, k).unwrap_or("").to_string();
    let (db, coll, act) = (of("db"), of("coll"), of("act"));
    if yes {
        let a = Agent::with_id(&*srv.db.catalog()?, &of("agent"))?;
        if a.key.stopped || a.key.expired() {
            return bad("This agent has been stopped or its key has expired, so its changes can't be approved.");
        }
        if opt_str(d, "keyMark").is_some_and(|m| m != a.key.mark()) {
            return bad("This was asked for with a key that has been replaced since, perhaps because somebody else had it. Refuse it, and let the agent ask again.");
        }
        if a.may_change(&db, &coll, opt_int(d, "kind", 9) as usize) == Mode::Off {
            return bad("This agent may not do that any more. Change what it may do first.");
        }
    }
    // whoever approves something does it, so they need the right to, besides that to change agents. One of the two will do to refuse.
    let may = run::with_rights(srv, sess, body, "admin", |cx| {
        let (agents, data) = (cx.may(&On::Db("$external"), "changeCustomData"), cx.may(&On::Ns(&db, &coll), right(&act)) && cx.may(&On::Ns(&db, &coll), "find"));
        Ok(if yes { agents && data } else { agents || data })
    })?;
    if !may {
        return err(UNAUTHORIZED, format!("To decide about this, your own user needs the right to change users and to do the same in {db}.{coll}."));
    }
    Ok(())
}
