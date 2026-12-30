//! When each key of the S3 door was used last, for the time after a restart: {_id: the key's id, last}. Not with the key itself, as every
//! change of a user makes all servers look at the rights of everybody anew.
use super::{Files, ask, own, safe};
use crate::base::err::*;
use crate::commands::cmd::Server;
use crate::types::bson::*;
use std::collections::HashMap;

const KEYS: &str = "keys";

impl Files {
    /// The key with this id was used then.
    pub fn used(&mut self, id: &str, at: i64) -> Res<()> {
        let one = doc(|o| {
            o.doc("q", &doc(|o| o.str("_id", id)));
            o.doc("u", &doc(|o| o.doc("$max", &doc(|o| o.date("last", at)))));
            o.bool("upsert", true);
        });
        self.write(|o| {
            o.str("update", KEYS);
            o.raw(ARRAY, b"updates", &V::array([V::own(DOC, one)]).b);
        })
        .map(|_| ())
    }
}
/// All that is known. Nothing if it can't be read: it is only for people to look at.
pub fn uses(srv: &Server) -> HashMap<String, i64> {
    let r = ask(srv, &mut own(srv), |o| {
        o.str("find", KEYS);
        o.i32("batchSize", i32::MAX);
        o.bool("singleBatch", true);
    });
    let one = |d: El| Some((opt_str(d.v, "_id")?.to_string(), get(d.v, b"last").filter(|e| e.t == DATE)?.millis()));
    r.ok().and_then(|r| get(opt_doc(&r, "cursor"), b"firstBatch").map(|b| b.items().filter_map(one).collect())).unwrap_or_default()
}
/// The key was deleted. (If this fails, a line stays that nobody asks for.)
pub fn unused(srv: &Server, id: &str) {
    let one = doc(|o| {
        o.doc("q", &doc(|o| o.str("_id", id)));
        o.i32("limit", 1);
    });
    let _ = ask(srv, &mut own(srv), |o| {
        o.str("delete", KEYS);
        o.raw(ARRAY, b"deletes", &V::array([V::own(DOC, one)]).b);
        safe(o);
    });
}
