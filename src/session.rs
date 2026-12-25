//! What a command may say about sessions, read concerns and write concerns, and the commands that end sessions.
use crate::bson::*;
use crate::cmd::Cx;
use crate::err::*;
use crate::store::Db;
use crate::txn::{self, Key};

/// Checks a session's id. `at` is how an error calls it.
pub fn check_id(e: &El, at: &str) -> Res<()> {
    if e.t != DOC {
        return err(TYPE, format!("BSON field '{at}' is the wrong type '{}', expected type 'object'", type_name(e.t)));
    }
    let mut id = None;
    for x in iter(e.v) {
        match x.key {
            b"id" => id = Some(x),
            b"uid" | b"txnNumber" | b"txnUUID" => {}
            k => return err(40415, format!("BSON field '{at}.{}' is an unknown field.", String::from_utf8_lossy(k))),
        }
    }
    let Some(id) = id else { return err(40414, format!("BSON field '{at}.id' is missing but a required field")) };
    if id.t != BIN {
        return err(TYPE, format!("BSON field '{at}.id' is the wrong type '{}', expected type 'binData'", type_name(id.t)));
    }
    if id.v.len() != 21 || id.v[4] != 4 {
        return err(207, "uuid must be a 16-byte binary field with UUID (4) subtype");
    }
    Ok(())
}

// ---- write concerns ----

#[derive(Clone, PartialEq)]
pub enum W {
    N(i64),
    /// "majority", or one the set's configuration defines.
    Mode(String),
    /// On how many values of each tag.
    Tags(Vec<(String, i64)>),
}
#[derive(Clone)]
pub struct Concern {
    pub w: W,
    pub j: bool,
    /// Milliseconds to wait; 0: for ever.
    pub most: i64,
    /// The command says nothing about `w`.
    pub implicit: bool,
}
impl Concern {
    pub fn parse(e: &El, cmd: &str) -> Res<Concern> {
        let mut c = Concern { w: W::Mode("majority".into()), j: false, most: 0, implicit: true };
        if e.t != DOC {
            return err(TYPE, format!("BSON field '{cmd}.writeConcern' is the wrong type '{}', expected type 'object'", type_name(e.t)));
        }
        let flag = |x: &El| {
            if x.t == BOOL || x.is_num() {
                return Ok(x.truthy());
            }
            err(TYPE, format!("BSON field 'WriteConcernOptions.{}' is the wrong type '{}', expected types '[long, decimal, double, bool, int]'", String::from_utf8_lossy(x.key), type_name(x.t)))
        };
        let mut fsync = false;
        for x in iter(e.v) {
            match x.key {
                b"w" => {
                    c.implicit = false;
                    c.w = match x.t {
                        _ if x.is_num() => match x.as_f64() as i64 {
                            n if (0..=50).contains(&n) => W::N(n),
                            n => return err(PARSE, format!("w has to be a non-negative number and not greater than 50; found: {n}")),
                        },
                        STR => W::Mode(x.as_str().unwrap_or("?").into()),
                        NULL => W::Mode(String::new()),
                        DOC => W::Tags(
                            x.items()
                                .map(|t| match t.as_i64() {
                                    Some(n) => Ok((String::from_utf8_lossy(t.key).into_owned(), n)),
                                    None => err(PARSE, format!("tags must be a single level document with only number values; found: {}", type_name(t.t))),
                                })
                                .collect::<Res<_>>()?,
                        ),
                        t => return err(PARSE, format!("w has to be a number, string, or object; found: {}", type_name(t))),
                    }
                }
                b"j" => c.j = flag(&x)?,
                b"fsync" => fsync = flag(&x)?,
                b"wtimeout" => c.most = x.as_i64().unwrap_or(0).clamp(-1, i32::MAX as i64),
                b"provenance" => {
                    if !matches!(x.as_str(), Some("clientSupplied" | "implicitDefault" | "customDefault" | "getLastErrorDefaults" | "internalWriteDefault")) {
                        return bad(format!("Enumeration value '{}' for field 'WriteConcernOptions.provenance' is not a valid value.", x.as_str().unwrap_or("?")));
                    }
                }
                b"getLastError" | b"wOpTime" | b"wElectionId" => {}
                k => return err(40415, format!("BSON field 'WriteConcernOptions.{}' is an unknown field.", String::from_utf8_lossy(k))),
            }
        }
        if fsync && c.j {
            return err(PARSE, "fsync and j options cannot be used together");
        }
        c.j |= fsync;
        Ok(c)
    }
    pub fn majority(&self) -> bool {
        matches!(&self.w, W::Mode(m) if m == "majority")
    }
    /// For a server that is alone.
    pub fn alone(&self) -> Res<()> {
        match &self.w {
            W::N(n) if *n > 1 => bad("cannot use 'w' > 1 when a host is not replicated"),
            W::Mode(m) if m != "majority" => bad(format!("cannot use non-majority 'w' mode \"{m}\" when a host is not a member of a replica set")),
            _ => Ok(()),
        }
    }
    /// Adds the error that waiting for this concern ended with.
    pub fn put_error(&self, e: &Err, o: &mut Vec<u8>) {
        let d = o.begin_el(DOC, b"writeConcernError");
        o.i32("code", e.code);
        o.str("codeName", code_name(e.code));
        o.str("errmsg", &e.msg);
        let i = o.begin_el(DOC, b"errInfo");
        if e.code == 64 {
            o.bool("wtimeout", true);
        }
        let w = o.begin_el(DOC, b"writeConcern");
        match &self.w {
            W::N(n) => o.int("w", *n),
            W::Mode(m) => o.str("w", m),
            W::Tags(t) => {
                let x = o.begin_el(DOC, b"w");
                t.iter().for_each(|(k, n)| o.i64(k, *n));
                o.end(x);
            }
        }
        if self.j {
            o.bool("j", true);
        }
        o.int("wtimeout", self.most);
        o.str("provenance", if self.implicit { "implicitDefault" } else { "clientSupplied" });
        o.end(w);
        o.end(i);
        o.end(d);
    }
}

// ---- read concerns ----

/// Checks a readConcern as far as that needs nothing but the command.
pub fn read_concern(cx: &Cx, e: &El) -> Res<()> {
    if e.t != DOC {
        return err(TYPE, format!("BSON field '{}.readConcern' is the wrong type '{}', expected type 'object'", cx.name, type_name(e.t)));
    }
    let time = |x: &El, name: &str| {
        if x.t != TS {
            return err(TYPE, format!("\"{name}\" had the wrong type. Expected 17, found {}", type_name(x.t)));
        }
        if x.v == [0; 8] { err(72, format!("{name} cannot be a null timestamp")) } else { Ok(()) }
    };
    let (mut level, mut at, mut after) = ("", false, false);
    for x in iter(e.v) {
        match x.key {
            b"level" => {
                let Some(l) = x.as_str() else { return err(TYPE, format!("BSON field 'readConcern.level' is the wrong type '{}', expected type 'string'", type_name(x.t))) };
                if !matches!(l, "local" | "available" | "majority" | "linearizable" | "snapshot") {
                    return bad(format!("Enumeration value '{l}' for field 'readConcern.level' is not a valid value."));
                }
                level = l;
            }
            b"afterClusterTime" => {
                time(&x, "afterClusterTime")?;
                after = true;
            }
            b"atClusterTime" => {
                time(&x, "atClusterTime")?;
                at = true;
            }
            b"afterOpTime" | b"provenance" | b"waitLastStableRecoveryTimestamp" => {}
            k => return err(40415, format!("BSON field 'readConcern.{}' is an unknown field.", String::from_utf8_lossy(k))),
        }
    }
    if after && matches!(level, "linearizable" | "available") {
        return err(72, "afterClusterTime field can be set only if level is equal to majority, local, or snapshot");
    }
    if at && level != "snapshot" {
        return err(72, "atClusterTime field can be set only if level is equal to snapshot");
    }
    if at && after {
        return err(
            72,
            "Specifying a timestamp for readConcern snapshot in a causally consistent session is not allowed. See https://docs.mongodb.com/manual/core/read-isolation-consistency-recency/#causal-consistency",
        );
    }
    let set = cx.srv.repl.is_some();
    if !set && matches!(level, "snapshot" | "linearizable") {
        return err(123, format!("node needs to be a replica set member to use readConcern: {level}"));
    }
    if !set && (at || after) {
        return err(72, format!("Cannot specify {} readConcern without replication enabled", if at { "atClusterTime" } else { "afterClusterTime" }));
    }
    let reads = matches!(cx.name, "find" | "aggregate" | "distinct" | "count" | "getMore" | "dbHash" | "explain" | "mapReduce" | "listCollections" | "listIndexes");
    if !reads && !matches!(level, "" | "local") && get(cx.body, b"autocommit").is_none() {
        return err(72, format!("Command {} does not support {{ readConcern: {{ level: \"{level}\", provenance: \"clientSupplied\" }} }} :: caused by :: read concern not supported", cx.name));
    }
    Ok(())
}

// ---- commands ----

/// The list of sessions a command names, checked.
fn named<'a>(cx: &Cx<'a>, of: &str) -> Res<Vec<El<'a>>> {
    let first = of.split('.').next().unwrap();
    if cx.arg.t != ARRAY {
        return err(TYPE, format!("BSON field '{first}.{}' is the wrong type '{}', expected type 'array'", cx.name, type_name(cx.arg.t)));
    }
    let all: Vec<El> = cx.arg.items().collect();
    if let Some(x) = all.iter().find(|x| x.t != DOC) {
        return err(TYPE, format!("BSON field '{of}.{}' is the wrong type '{}', expected type 'object'", String::from_utf8_lossy(x.key), type_name(x.t)));
    }
    Ok(all)
}
/// A session's id as cursors remember it.
fn raw_id<'a>(s: &El<'a>) -> &'a [u8] {
    get(s.v, b"id").map_or(&[], |i| i.v)
}
/// Stops what sessions are doing: running commands, cursors, transactions.
fn stop(cx: &Cx, cursor: &dyn Fn(&[(String, String)], &[u8]) -> bool, open: &dyn Fn(&Key) -> bool) {
    for op in cx.srv.ops.lock().unwrap().values() {
        if op.conn != cx.sess.id && get(opt_doc(&op.command, "lsid"), b"id").is_some_and(|i| cursor(&op.users, i.v)) {
            op.killed.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }
    cx.srv.cursors.lock().unwrap().retain(|_, c| !c.session.as_ref().is_some_and(|s| cursor(&c.owner, s)));
    cx.srv.db.sessions.kill(&cx.srv.db, Some(open));
}
/// endSessions and killSessions. Users reach only their own.
pub fn end(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let of = if cx.name == "endSessions" { "endSessions.endSessionsFromClient" } else { "KillSessionsCmd.killSessions" };
    let all = named(cx, of)?;
    let mut keys = vec![];
    for s in &all {
        check_id(s, of)?;
        keys.push(txn::key(cx, s.v)?);
    }
    if all.is_empty() {
        return Ok(());
    }
    let me = cx.sess.users.clone();
    stop(cx, &|who, id| *who == me[..] && all.iter().any(|s| raw_id(s) == id), &|k| keys.contains(k));
    if cx.name == "endSessions" {
        let db: &Db = &cx.srv.db;
        keys.iter().for_each(|k| db.sessions.forget(db, k));
    }
    Ok(())
}
pub fn refresh(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let of = "refreshSessions.refreshSessionsFromClient";
    named(cx, of)?.iter().try_for_each(|s| check_id(s, of))
}
/// killAllSessions, for some users or everybody, and killAllSessionsByPattern.
pub fn end_all(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let pattern = cx.name == "killAllSessionsByPattern";
    let of = if pattern { "KillAllSessionsByPatternCmd.killAllSessionsByPattern" } else { "KillAllSessionsCmd.killAllSessions" };
    let all = named(cx, of)?;
    // whose sessions, and which one of theirs
    let mut who: Vec<(Vec<u8>, Option<Vec<u8>>)> = vec![];
    for s in &all {
        let known: &[&[u8]] = if pattern { &[b"lsid", b"uid", b"users", b"roles"] } else { &[b"user", b"db"] };
        if let Some(x) = iter(s.v).find(|x| !known.contains(&x.key)) {
            return err(40415, format!("BSON field '{of}.{}' is an unknown field.", String::from_utf8_lossy(x.key)));
        }
        if !pattern {
            for k in ["user", "db"] {
                if opt_str(s.v, k).is_none() {
                    return err(40414, format!("BSON field '{of}.{k}' is missing but a required field"));
                }
            }
            who.push((txn::user(opt_str(s.v, "user").unwrap(), opt_str(s.v, "db").unwrap()), None));
        } else if let Some(l) = get(s.v, b"lsid") {
            check_id(&l, &format!("{of}.lsid"))?;
            let Some(u) = get(l.v, b"uid").filter(|u| u.t == BIN && u.v.len() == 37) else { return err(40414, format!("BSON field '{of}.lsid.uid' is missing but a required field")) };
            who.push((u.v[5..].to_vec(), Some(raw_id(&l).to_vec())));
        } else if let Some(u) = get(s.v, b"uid").filter(|u| u.t == BIN && u.v.len() == 37) {
            who.push((u.v[5..].to_vec(), None));
        }
        // the users and roles of a pattern say in whose name to kill, not what
    }
    if who.is_empty() && !(all.is_empty() || pattern) {
        return Ok(());
    }
    let hit = |uid: &[u8], id: &[u8]| who.is_empty() || who.iter().any(|(u, i)| *u == uid && i.as_ref().is_none_or(|i| i[5..] == *id));
    stop(cx, &|users, id| hit(&txn::user_of(users), &id[5.min(id.len())..]), &|k| hit(&k[16..], &k[..16]));
    Ok(())
}
