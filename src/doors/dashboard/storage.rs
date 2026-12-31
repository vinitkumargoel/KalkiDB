//! How file storage is doing, for the page "Buckets": what the command filesStatus doesn't say, since it is about this member alone.
use super::stored::may_read;
use crate::base::err::*;
use crate::commands::cmd::{Server, Session};
use crate::commands::rights::On;
use crate::doors::files::{Files, UPLOADS};
use crate::doors::run;
use crate::replication::files::{Member, lacking};
use crate::types::bson::*;
use std::sync::Arc;

/// `body.do` says what. `by`: the name of the user.
pub(super) fn manage(srv: &Arc<Server>, sess: &mut Session, _by: &str, body: &[u8], o: &mut Vec<u8>) -> Res<()> {
    may_read(srv, sess, body)?;
    match opt_str(body, "do").unwrap_or("") {
        "health" => {
            if let Some((left, disk)) = srv.db.blobs.left() {
                o.i64("left", left as i64);
                o.i64("disk", disk as i64);
            }
            put_members(srv, o);
            // (where a backup goes, and what is wrong with it, only for whoever may see it on the page Server)
            let all = run::with_rights(srv, sess, body, "admin", |cx| Ok(cx.may(&On::Cluster, "serverStatus")))?;
            put_backup(srv, all, o);
            put_oldest(srv, o)
        }
        _ => bad("The page asks for something that this server doesn't know."),
    }
}
/// What each member of the set still lacks, and which one takes uploads.
fn put_members(srv: &Server, o: &mut Vec<u8>) {
    let Some(r) = &srv.repl else { return };
    o.bool("primary", r.primary());
    let one = |m: &Member| {
        doc(|o| {
            o.str("name", &m.host);
            o.bool("self", m.is_self);
            if let Some((n, looking)) = m.lacks {
                o.i64("missing", n);
                o.bool("looking", looking);
            }
        })
    };
    o.raw(ARRAY, b"members", &V::array(lacking(srv).iter().map(|m| V::own(DOC, one(m)))).b);
}
/// How far --backupTo is. Files go before the changes that name them, so all files up to `savedUpTo` are there.
fn put_backup(srv: &Server, all: bool, o: &mut Vec<u8>) {
    let Some(s) = srv.saving.get() else { return };
    let shown = s.shown();
    let open = |k: &[u8]| all || matches!(k, b"state" | b"savedUpTo" | b"secondsBehind");
    o.doc("backup", &doc(|o| iter(&shown).filter(|e| open(e.key)).for_each(|e| o.el(&e))));
}
/// The upload in parts that was begun first and has not ended.
fn put_oldest(srv: &Arc<Server>, o: &mut Vec<u8>) -> Res<()> {
    let r = Files::new(srv).ask(|o| {
        o.str("find", UPLOADS);
        // (their ids begin with the time)
        o.doc("sort", &doc(|o| o.i32("_id", 1)));
        o.i32("limit", 1);
        o.bool("singleBatch", true);
    })?;
    let first = get(opt_doc(&r, "cursor"), b"firstBatch").and_then(|b| b.items().next().map(|d| d.v.to_vec()));
    if let Some(u) = first {
        o.doc(
            "oldest",
            &doc(|o| {
                o.str("bucket", opt_str(&u, "b").unwrap_or(""));
                o.str("key", opt_str(&u, "k").unwrap_or(""));
                o.date("at", get(&u, b"at").filter(|e| e.t == DATE).map_or(0, |e| e.millis()));
            }),
        );
    }
    Ok(())
}
