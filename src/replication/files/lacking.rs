//! What each member of the set still lacks of the files, for the dashboard.
use super::Shared;
use crate::commands::cmd::Server;
use crate::types::bson::*;
use std::sync::atomic::Ordering::*;
use std::time::Duration;

/// So long may a member take to say it: somebody looks at a page and waits.
const ANSWER: Duration = Duration::from_secs(2);

pub struct Member {
    pub host: String,
    pub is_self: bool,
    /// How many blobs it lacks, and whether it is still looking for more. None: it can't be reached.
    pub lacks: Option<(i64, bool)>,
}
/// All members that keep files, this one first. None at all: this server is alone.
pub fn lacking(srv: &Server) -> Vec<Member> {
    let Some(r) = srv.repl.as_ref().filter(|r| r.several()) else { return vec![] };
    let (own, others) = {
        let st = r.lock();
        let (Some(c), Some(me)) = (&st.kept.config, st.me) else { return vec![] };
        let limit = st.timeout();
        let others: Vec<(String, bool)> = st.rest().filter(|(_, m, _)| !m.arbiter).map(|(_, m, x)| (m.host.clone(), x.up(limit))).collect();
        ((c.members[me].host.clone(), c.members[me].arbiter), others)
    };
    let mut all = vec![];
    if !own.1 {
        all.push(Member { host: own.0, is_self: true, lacks: Some(said(&doc(|o| r.files.put(o)))) });
    }
    std::thread::scope(|s| {
        let asked: Vec<_> = others.into_iter().map(|(host, up)| (host.clone(), up.then(|| s.spawn(move || ask(&r.files, srv, &host))))).collect();
        all.extend(asked.into_iter().map(|(host, t)| Member { host, is_self: false, lacks: t.and_then(|t| t.join().ok().flatten()) }));
    });
    all
}
fn ask(files: &Shared, srv: &Server, host: &str) -> Option<(i64, bool)> {
    let body = doc(|o| {
        o.i32("replSetGetStatus", 1);
        o.str("$db", "admin");
    });
    files.ask(host, &body, ANSWER, &|| !srv.quit.load(Acquire)).ok().map(|d| said(&d))
}
/// What replSetGetStatus says of files. Nothing: the member has them all.
fn said(status: &[u8]) -> (i64, bool) {
    let f = opt_doc(status, "files");
    (opt_int(f, "missing", 0), opt_bool(f, "looking", false))
}
