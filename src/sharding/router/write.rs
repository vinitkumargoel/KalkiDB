//! Writes, each statement sent to the shards whose documents it is about.
use crate::commands::table::{Handler};
use super::*;

// ---- writing ----

#[derive(Clone, Copy, PartialEq)]
pub enum Act {
    Insert,
    Update,
    Delete,
}
impl Act {
    pub(super) fn names(self) -> (&'static str, &'static str) {
        match self {
            Act::Insert => ("insert", "documents"),
            Act::Update => ("update", "updates"),
            Act::Delete => ("delete", "deletes"),
        }
    }
}
/// What became of the statements of a write.
#[derive(Default)]
pub struct Outcome {
    pub n: i64,
    pub modified: i64,
    pub made: Vec<(usize, V<'static>)>,
    pub errors: Vec<(usize, Err)>,
    pub concern: Option<Vec<u8>>,
    retried: Vec<i32>,
}
/// Where a statement has to go.
pub(super) enum Goal {
    One(String),
    /// Documents on all of these.
    Each(Vec<String>),
    /// One document that may be on any of them.
    Search(Vec<String>),
    Fail(Err),
}
pub(super) fn goal(t: &Table, act: Act, s: &[u8], m: impl Fn(&[u8]) -> Res<M>) -> Goal {
    let find = || -> Res<Goal> {
        if act == Act::Insert {
            return Ok(Goal::One(t.at(&t.key.of(s)?).shard.to_string()));
        }
        let m = m(s)?;
        let many = if act == Act::Update { opt_bool(s, "multi", false) } else { opt_int(s, "limit", 0) != 1 };
        let to: Vec<String> = t.aim(&m).iter().map(|s| s.to_string()).collect();
        let up = act == Act::Update && opt_bool(s, "upsert", false);
        if up && many && !t.pinned(&m) {
            return err(SHARD_KEY_NOT_FOUND, "An upsert on a sharded collection must contain the shard key and have the simple collation when {multi: true}");
        }
        Ok(if to.len() == 1 && (!up || t.pinned(&m)) {
            Goal::One(to.into_iter().next().unwrap())
        } else if many {
            Goal::Each(to)
        } else {
            Goal::Search(to)
        })
    };
    find().unwrap_or_else(Goal::Fail)
}
impl<'a> R<'a, '_> {
    pub(super) fn write_command(&mut self, o: &mut Vec<u8>) -> Res<()> {
        let ns = self.cx.ns()?;
        let act = match self.cx.name {
            "insert" => Act::Insert,
            "update" => Act::Update,
            _ => Act::Delete,
        };
        let (docs, n) = self.cx.docs(act.names().1)?;
        self.cx.check_stmts(n)?;
        let mut all = vec![];
        for d in docs {
            if act != Act::Insert {
                crate::commands::cmd::statement(self.cx.name, d)?;
            }
            all.push(d);
        }
        let mut r = write(self.cx, &ns, act, &all, 0, false)?;
        // a shard that went away has ended the transaction, not only this statement: drivers begin again when the command says so
        if self.in_txn() {
            if let Some(i) = r.errors.iter().position(|e| crate::sharding::across::transient(e.1.code)) {
                return Err(r.errors.swap_remove(i).1);
            }
        }
        self.cx.tally.parts = n as u64;
        self.cx.tally.did = match act {
            Act::Insert => [r.n, 0, 0],
            Act::Update => [r.made.len() as i64, r.n - r.made.len() as i64, 0],
            Act::Delete => [0, 0, r.n],
        };
        let quiet = self.cx.silent();
        if act == Act::Update {
            o.int("nModified", if quiet { 0 } else { r.modified });
        }
        o.int("n", if quiet { 0 } else { r.n });
        if !r.made.is_empty() && !quiet {
            let a = o.begin_el(ARRAY, b"upserted");
            for (i, (at, id)) in r.made.iter().enumerate() {
                let d = o.begin_el(DOC, &idx(i));
                o.i32("index", *at as i32);
                o.raw(id.t, b"_id", &id.b);
                o.end(d);
            }
            o.end(a);
        }
        self.cx.write.failed |= !r.errors.is_empty();
        if let Some((_, e)) = r.errors.first() {
            crate::commands::diary::met(e, r.errors.len());
        }
        if !r.errors.is_empty() && !quiet {
            let a = o.begin_el(ARRAY, b"writeErrors");
            for (i, (at, e)) in r.errors.iter().enumerate() {
                let d = o.begin_el(DOC, &idx(i));
                o.i32("index", *at as i32);
                o.i32("code", e.code);
                o.extend_from_slice(&e.extra);
                o.str("errmsg", &e.msg);
                o.end(d);
            }
            o.end(a);
        }
        self.finish(&r, o);
        Ok(())
    }
    pub(super) fn finish(&self, r: &Outcome, o: &mut Vec<u8>) {
        if let Some(c) = &r.concern {
            o.doc("writeConcernError", c);
        }
        if !r.retried.is_empty() {
            o.raw(ARRAY, b"retriedStmtIds", &V::array(r.retried.iter().map(|n| V::i32(*n))).b);
        }
    }
}
/// Fields of a write command that say how all of its statements are carried out.
pub(super) fn put_how(cx: &Cx, name: &str, o: &mut Vec<u8>) {
    for e in iter(cx.body) {
        // an insert, which a bulkWrite or an upsert can lead to, has no variables
        if e.key == b"let" && name != "insert" || matches!(e.key, b"bypassDocumentValidation" | b"bypassEmptyTsReplacement" | b"writeConcern" | b"lsid" | b"txnNumber" | b"autocommit" | b"startTransaction" | b"comment" | b"readConcern") {
            o.el(&e);
        }
    }
    mesh::put_left(o);
}
/// Makes sure that a database has its place before something is written to it.
pub(super) fn have_db(m: &Mesh, ns: &str) -> Res<()> {
    if route(m, ns)?.home.is_some() {
        return Ok(());
    }
    let db = ns.split('.').next().unwrap();
    m.config()?
        .ask(
            &doc(|o| {
                o.str("_createDatabase", db);
                put_majority(o);
                o.str("$db", "admin");
            }),
            mesh::PATIENCE,
        )
        .map(|_| ())
}
/// Carries out statements, of which the first is number `from` in its command. `each`: none of them is for many documents, and
/// what fails as a whole fails for each of them, so that what else was done still counts.
pub fn write(cx: &mut Cx, ns: &str, act: Act, all: &[&[u8]], from: usize, each: bool) -> Res<Outcome> {
    let m = cx.srv.mesh.as_ref().unwrap();
    let each = each && !across::on(); // a transaction ends with it instead
    let ordered = cx.ordered();
    let mut out = Outcome::default();
    let mut todo: std::collections::VecDeque<(usize, std::borrow::Cow<[u8]>)> = Default::default();
    for (i, d) in all.iter().enumerate() {
        let mut buf = vec![];
        if act == Act::Insert && get(d, b"_id").is_none() {
            let r = cmd::ready(d, false, &mut buf);
            match r {
                Ok(_) => {}
                Err(e) => {
                    out.errors.push((from + i, e));
                    if ordered {
                        break;
                    }
                    continue;
                }
            }
            todo.push_back((i, buf.into()));
        } else {
            todo.push_back((i, (*d).into()));
        }
    }
    let makes = act == Act::Insert || all.iter().any(|s| opt_bool(s, "upsert", false));
    if makes && !each {
        have_db(m, ns)?;
    }
    let retry = get(cx.body, b"txnNumber").is_some() && get(cx.body, b"autocommit").is_none();
    let filter = |cx: &Cx, r: &Route, s: &[u8]| -> Res<M> {
        collation::set(cmd::collation(act.names().0, s)?.unwrap_or(r.rule()));
        let mut f = cx.filter(get(s, b"q"))?;
        if f.has_expr() {
            f.bind(&cx.vars(cx.body)?);
        }
        Ok(f)
    };
    let end = Instant::now() + mesh::PATIENCE;
    // which shards have done a statement for many documents already
    let mut done: std::collections::HashMap<usize, Vec<String>> = Default::default();
    while !todo.is_empty() {
        work::look()?;
        let r = route(m, ns).and_then(|r| match r.home {
            None if makes && Instant::now() > end => err(NS_NOT_FOUND, format!("the database of {ns} is dropped again and again")),
            None if makes => have_db(m, ns).map(|_| r), // it was dropped since this command began
            _ => Ok(r),
        });
        let r = match r {
            Err(e) if each && !cmd::ends_all(&e) => {
                out.errors.extend(todo.iter().take(if ordered { 1 } else { usize::MAX }).map(|t| (from + t.0, e.clone())));
                break;
            }
            r => r?,
        };
        if r.home.is_none() {
            if !makes {
                break; // there is nothing to change
            }
            continue;
        }
        let aim = |s: &[u8]| match r.sharded() {
            None => Goal::One(r.seat().into()),
            Some(t) => goal(t, act, s, |s| filter(cx, &r, s)),
        };
        let mut lots: Vec<(String, Vec<usize>)> = vec![];
        let mut searches = vec![];
        let mut gone = vec![];
        let mut put = |s: String, k: usize| match lots.iter_mut().find(|l| l.0 == s) {
            Some(l) => l.1.push(k),
            None => lots.push((s, vec![k])),
        };
        let mut last: Option<String> = None;
        let mut size = 0;
        for (k, (i, d)) in todo.iter().enumerate() {
            // a client may fill its message to the last byte, and what is added here must fit as well: the rest goes next time
            size += d.len();
            if k > 0 && size > MOST {
                break;
            }
            let g = aim(d);
            if ordered {
                // what goes to one shard goes there together, up to the first that does not
                match (&last, &g) {
                    (None, Goal::One(s)) => last = Some(s.clone()),
                    (Some(a), Goal::One(b)) if a == b => {}
                    (None, _) => {}
                    _ => break,
                }
            }
            match g {
                Goal::One(s) => put(s, k),
                Goal::Each(v) => {
                    let had = done.get(i);
                    let left: Vec<String> = v.into_iter().filter(|s| !had.is_some_and(|h| h.contains(s))).collect();
                    if left.is_empty() {
                        gone.push(k);
                    }
                    left.into_iter().for_each(|s| put(s, k));
                }
                Goal::Search(v) => searches.push((k, v)),
                Goal::Fail(e) => {
                    out.errors.push((from + i, e));
                    gone.push(k);
                }
            }
            if ordered && last.is_none() {
                break;
            }
        }
        // each shard gets its lot
        let mut sent = vec![];
        for (s, ks) in &lots {
            let docs: Vec<u8> = ks.iter().flat_map(|&k| todo[k].1.iter().copied()).collect();
            let body = doc(|o| {
                o.str(act.names().0, ns.split_once('.').map_or("", |x| x.1));
                o.bool("ordered", ordered);
                put_how(cx, act.names().0, o);
                if get(cx.body, b"txnNumber").is_some() {
                    o.raw(ARRAY, b"stmtIds", &V::array(ks.iter().map(|&k| V::i32(cx.stmt(from + todo[k].0)))).b);
                }
                r.stamp(o);
                put_common(o, ns.split('.').next().unwrap());
            });
            sent.push(start(m, s, &body, &[(act.names().1, &docs)], false));
        }
        let mut stale = false;
        for ((s, ks), r) in lots.iter().zip(sent) {
            let d = match r.and_then(|r| r.answer(LONG)).and_then(mesh::good) {
                Err(e) if again(e.code) && Instant::now() < end => {
                    stale = true;
                    continue;
                }
                Err(e) if retry && (mesh::lost(e.code) || mesh::deposed(e.code)) && Instant::now() < end => {
                    stale = true;
                    continue;
                }
                // a transaction is over when a shard is gone, whichever statement met it: the client has to be told so
                Err(e) if mesh::lost(e.code) && (across::on() || !each && sent_nothing(&lots, &out)) => return Err(labelled(e, retry)),
                Err(e) if mesh::lost(e.code) || each && !cmd::ends_all(&e) => {
                    for &k in ks {
                        out.errors.push((from + todo[k].0, e.clone()));
                        gone.push(k);
                        if ordered {
                            break;
                        }
                    }
                    continue;
                }
                Err(e) => return Err(e),
                Ok(d) => d,
            };
            out.n += opt_int(&d, "n", 0);
            out.modified += opt_int(&d, "nModified", 0);
            for e in get(&d, b"upserted").iter().flat_map(|a| a.items()) {
                let id = get(e.v, b"_id").unwrap_or(El::MISSING);
                out.made.push((from + todo[ks[opt_int(e.v, "index", 0) as usize]].0, V::new(id.t, id.v)));
            }
            let mut first = None;
            for e in get(&d, b"writeErrors").iter().flat_map(|a| a.items()) {
                let at = opt_int(e.v, "index", 0) as usize;
                first.get_or_insert(at);
                out.errors.push((from + todo[ks[at]].0, shard::stmt_error(&e)));
            }
            if let Some(c) = get(&d, b"writeConcernError").filter(|c| c.t == DOC) {
                out.concern.get_or_insert(c.v.to_vec());
            }
            out.retried.extend(get(&d, b"retriedStmtIds").iter().flat_map(|a| a.items()).filter_map(|e| e.as_i64()).map(|n| n as i32));
            for (j, &k) in ks.iter().enumerate() {
                if ordered && first.is_some_and(|f| j > f) {
                    break;
                }
                done.entry(todo[k].0).or_default().push(s.clone());
                gone.push(k);
            }
        }
        for (k, shards) in searches {
            let (i, d) = &todo[k];
            match one_of(cx, m, ns, act, d, from + i, &r, &shards, &mut out) {
                Ok(()) => gone.push(k),
                Err(e) if again(e.code) && Instant::now() < end => stale = true,
                Err(e) if retry && (mesh::lost(e.code) || mesh::deposed(e.code)) && Instant::now() < end => stale = true,
                Err(e) if cmd::ends_all(&e) || !each && (mesh::lost(e.code) || across::on() && across::transient(e.code)) => return Err(labelled(e, retry)),
                Err(e) => {
                    out.errors.push((from + i, e));
                    gone.push(k);
                }
            }
        }
        while let Some(p) = out.errors.iter().position(|e| e.1.code == WOULD_CHANGE_OWNING_SHARD) {
            let (at, e) = out.errors.remove(p);
            if all.len() > 1 {
                out.errors.push((at, Err { code: INVALID_OPTIONS, msg: e.msg, extra: vec![] }));
                continue;
            }
            match re_home(cx, m, ns, retry.then(|| cx.stmt(at)), act.names().0, all[0], &e) {
                Ok(_) => (out.n, out.modified) = (1, 1),
                Err(e) if again(e.code) && !across::on() && Instant::now() < end => {
                    stale = true;
                    gone.clear();
                    done.clear();
                }
                Err(e) if cmd::ends_all(&e) || mesh::lost(e.code) || across::on() && across::transient(e.code) => return Err(labelled(e, retry)),
                Err(e) => out.errors.push((at, e)),
            }
        }
        let many = |d: &[u8]| act != Act::Insert && if act == Act::Update { opt_bool(d, "multi", false) } else { opt_int(d, "limit", 0) != 1 };
        if stale {
            m.forget(ns);
            if across::on() && todo.iter().any(|(i, d)| many(d) && done.contains_key(i)) {
                // what has moved to a shard that is done would be skipped, and that shard cannot tell it from what it has changed
                return err(crate::base::err::WRITE_CONFLICT, format!("{ns} moved between shards during the statement. Please retry the transaction."));
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        gone.sort_unstable();
        gone.dedup();
        // unless something has to be sent again, those that are done are the first ones
        if !stale && gone.last().is_none_or(|k| k + 1 == gone.len()) {
            todo.drain(..gone.len());
            if ordered && !out.errors.is_empty() {
                break;
            }
            continue;
        }
        // a statement for many documents stays until every shard it is for has done it
        let r = if each { r } else { route(m, ns)? };
        let open: Vec<bool> = (0..todo.len())
            .map(|k| {
                if gone.binary_search(&k).is_err() {
                    return true;
                }
                let (i, d) = &todo[k];
                stale
                    && many(d)
                    && r.sharded().is_some_and(|t| if let Goal::Each(v) = goal(t, act, d, |s| filter(cx, &r, s)) { v.iter().any(|s| !done.get(i).is_some_and(|h| h.contains(s))) } else { false })
                    && !out.errors.iter().any(|e| e.0 == from + i)
            })
            .collect();
        let mut it = open.iter();
        todo.retain(|_| *it.next().unwrap());
        if ordered && !out.errors.is_empty() {
            break;
        }
    }
    out.errors.sort_by_key(|e| e.0);
    for mut same in std::mem::take(&mut out.errors).into_iter().fold(vec![], |mut v: Vec<Vec<(usize, Err)>>, e| {
        match v.last_mut() {
            Some(l) if l[0].0 == e.0 => l.push(e),
            _ => v.push(vec![e]),
        }
        v
    }) {
        out.errors.push(if same.iter().all(|e| e.1.code == same[0].1.code) { same.swap_remove(0) } else { together(same) });
    }
    out.made.sort_by_key(|e| e.0);
    Ok(out)
}
/// The errors of several shards about one statement, as one.
pub(super) fn together(all: Vec<(usize, Err)>) -> (usize, Err) {
    let why: Vec<V> = all
        .iter()
        .map(|(i, e)| {
            V::own(
                DOC,
                doc(|o| {
                    o.i32("index", *i as i32);
                    o.i32("code", e.code);
                    o.str("errmsg", &e.msg);
                    o.extend_from_slice(&e.extra);
                }),
            )
        })
        .collect();
    let mut extra = vec![];
    let i = extra.begin_el(DOC, b"errInfo");
    extra.raw(ARRAY, b"causedBy", &V::array(why).b);
    extra.end(i);
    let msg = all.iter().map(|e| &e.1.msg[..]).collect::<Vec<_>>().join(" :: and :: ");
    (all[0].0, Err { code: MULTIPLE_ERRORS_OCCURRED, msg, extra })
}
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
                put_common(o, db);
            });
            let d = start(m, to, &b, &[(list, d)], false)?.answer(LONG).and_then(mesh::good)?;
            crate::sharding::shard::no_write_error(d.clone()).map(|_| d)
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
        send(&t.at(&t.key.of(post)?).shard, "insert", "documents", post, &|_| ()).map_err(|e| if e.code == DUP { e.inside("Failed to update document's shard key value") } else { e })?;
        HOMED.set(true);
        return Ok(vec![]);
    }
    let Some(stmt) = stmt else { return err(ILLEGAL_OPERATION, "Must run update to shard key field in a multi-statement transaction or with retryWrites: true.") };
    let kept = options();
    let (mut turn, end) = (0, Instant::now() + mesh::PATIENCE);
    let r = loop {
        turn += 1;
        match own_txn(cx, db, name, coll, s, stmt) {
            // whoever sent the write knows of no transaction, so it is begun again here
            Err(e) if Instant::now() < end && across::transient(e.code) && !mesh::lost(e.code) => {
                work::look()?;
                std::thread::sleep(Duration::from_millis((turn * 3).min(50)));
            }
            r => break r,
        }
    };
    set_options(kept);
    r
}
thread_local! {
    /// Did the statement that has just run give a document to another shard?
    static HOMED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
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
    HOMED.set(false);
    let mut out = vec![];
    let at = out.begin();
    let arg = iter(&b).next().unwrap();
    let r = cx.within(db, name, arg, &b, |x| run(x, never, &mut out));
    out.end(at);
    let r = r.and_then(|_| crate::sharding::shard::no_write_error(out.clone()));
    let homed = HOMED.replace(false);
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
pub(super) fn sent_nothing(lots: &[(String, Vec<usize>)], out: &Outcome) -> bool {
    lots.len() == 1 && out.n == 0 && out.errors.is_empty()
}
/// Says that the client may send the command again.
pub(super) fn labelled(mut e: Err, retry: bool) -> Err {
    if retry && get(&doc(|o| o.extend_from_slice(&e.extra)), b"errorLabels").is_none() {
        e.extra.raw(ARRAY, b"errorLabels", &V::array([V::str("RetryableWriteError")]).b);
    }
    e
}
/// A filter that also names one document.
pub(super) fn and_this(q: &[u8], key: &Key, d: &[u8]) -> Vec<u8> {
    doc(|o| {
        let a = o.begin_el(ARRAY, b"$and");
        o.doc("0", q);
        let x = o.begin_el(DOC, b"1");
        if let Some(id) = get(d, b"_id") {
            o.el(&id);
        }
        for ((p, _), e) in key.fields.iter().zip(key.values(d).unwrap_or_default()) {
            if p.s != "_id" {
                let y = o.begin_el(DOC, p.s.as_bytes());
                o.raw(if e.t == MISSING { NULL } else { e.t }, b"$eq", e.v);
                o.end(y);
            }
        }
        o.end(x);
        o.end(a);
    })
}
/// Does the shard need the sort as well to find that document again? A collation may take its _id for that of another one.
pub(super) fn keep_sort() -> bool {
    collation::current().is_some()
}
/// Has a shard carried out this statement before? Then it is asked again. `meanwhile` runs while the shards think about it.
pub(super) fn did_before(cx: &Cx, m: &Mesh, shards: &[&str], stmt: i32, meanwhile: impl FnOnce()) -> Res<Option<String>> {
    if get(cx.body, b"txnNumber").is_none() || get(cx.body, b"autocommit").is_some() {
        return Ok(None);
    }
    let b = doc(|o| {
        o.i32("_carriedOut", stmt);
        for k in ["lsid", "txnNumber"] {
            if let Some(e) = get(cx.body, k.as_bytes()) {
                o.el(&El { key: if k == "lsid" { b"session" } else { b"number" }, ..e });
            }
        }
        put_common(o, "admin");
    });
    let sent: Asked = shards.iter().map(|s| start(m, s, &b, &[], false)).collect();
    // a shard that cannot be reached is not waited for twice
    if sent.iter().all(Res::is_ok) {
        meanwhile();
    }
    for (s, r) in shards.iter().zip(answers(sent)) {
        if opt_bool(&r.and_then(mesh::good)?, "yes", false) {
            return Ok(Some(s.to_string()));
        }
    }
    Ok(None)
}
/// Asks the shards for the document that a statement for one of them is about.
pub(super) fn seek(cx: &Cx, m: &Mesh, r: &Route, ns: &str, shards: &[String], q: &[u8], how: &[u8]) -> Asked {
    let (db, coll) = ns.split_once('.').unwrap();
    let b = doc(|o| {
        o.str("find", coll);
        o.doc("filter", q);
        o.i32("limit", 1);
        for e in iter(how).filter(|e| matches!(e.key, b"sort" | b"collation" | b"hint")) {
            o.el(&e);
        }
        for e in iter(cx.body).filter(|e| matches!(e.key, b"let" | b"lsid" | b"comment") || get(cx.body, b"autocommit").is_some() && matches!(e.key, b"txnNumber" | b"autocommit" | b"startTransaction" | b"readConcern")) {
            o.el(&e);
        }
        r.stamp(o);
        put_common(o, db);
    });
    shards.iter().map(|s| start(m, s, &b, &[], false)).collect()
}
/// The first of the documents they found, and its shard. None: there is none.
pub(super) fn found(shards: &[String], how: &[u8], sent: Asked) -> Res<Option<(String, Vec<u8>)>> {
    let sort = cmd::sort(how, "sort")?;
    let mut best: Option<(Vec<u8>, String, Vec<u8>)> = None;
    for (s, d) in shards.iter().zip(answers(sent)) {
        let d = mesh::good(d?)?;
        if let Some(x) = mesh::batch(&d).next() {
            let mut k = vec![];
            sort_key(x, &sort, &mut k)?;
            if best.as_ref().is_none_or(|b| k < b.0) {
                best = Some((k, s.clone(), x.to_vec()));
            }
        }
    }
    Ok(best.map(|b| (b.1, b.2)))
}
/// An update or delete of one document whose shard is not known from its filter.
#[allow(clippy::too_many_arguments)]
pub(super) fn one_of(cx: &Cx, m: &Mesh, ns: &str, act: Act, s: &[u8], i: usize, r: &Route, shards: &[String], out: &mut Outcome) -> Res<()> {
    let t = r.sharded().unwrap();
    let (db, coll) = ns.split_once('.').unwrap();
    let send = |to: &str, name: &str, list: &str, stmt: &[u8]| {
        let b = doc(|o| {
            o.str(name, coll);
            put_how(cx, name, o);
            if get(cx.body, b"txnNumber").is_some() {
                o.raw(ARRAY, b"stmtIds", &V::array([V::i32(cx.stmt(i))]).b);
            }
            r.stamp(o);
            put_common(o, db);
        });
        let d = start(m, to, &b, &[(list, stmt)], false)?.answer(LONG).and_then(mesh::good)?;
        match get(&d, b"writeErrors").and_then(|a| a.items().next()) {
            Some(e) => Err(shard::stmt_error(&e)),
            None => Ok(d),
        }
    };
    let mut take = |d: &[u8]| {
        out.n += opt_int(d, "n", 0);
        out.modified += opt_int(d, "nModified", 0);
        if let Some(e) = get(d, b"upserted").and_then(|a| a.items().next()).and_then(|e| get(e.v, b"_id")) {
            out.made.push((i, V::new(e.t, e.v)));
        }
        if let Some(c) = get(d, b"writeConcernError").filter(|c| c.t == DOC) {
            out.concern.get_or_insert(c.v.to_vec());
        }
        out.retried.extend(get(d, b"retriedStmtIds").iter().flat_map(|a| a.items()).filter_map(|e| e.as_i64()).map(|n| n as i32));
    };
    let (name, list) = act.names();
    let q = opt_doc(s, "q");
    // the statements behind it have been read already
    collation::set(cmd::collation(name, s)?.unwrap_or(r.rule()));
    let (search, mut early) = (|| seek(cx, m, r, ns, shards, q, s), None);
    if let Some(at) = did_before(cx, m, &t.owners(), cx.stmt(i), || early = Some(search()))? {
        drop(early);
        take(&send(&at, name, list, s)?);
        return Ok(());
    }
    let up = act == Act::Update && opt_bool(s, "upsert", false);
    let new = if up { cmd::supplied(cx, s, b"c")? } else { None };
    loop {
        work::look()?;
        let Some((at, d)) = found(shards, s, early.take().unwrap_or_else(search))? else {
            if !up {
                return Ok(());
            }
            // the document that comes of it says where it goes
            let new = made_of(cx, s, new.as_ref())?;
            let at = t.at(&t.key.of(&new)?).shard.to_string();
            let d = send(&at, "insert", "documents", &new)?;
            if opt_int(&d, "n", 0) == 1 {
                let id = get(&new, b"_id").unwrap();
                out.n += 1;
                out.made.push((i, V::new(id.t, id.v)));
                if let Some(c) = get(&d, b"writeConcernError").filter(|c| c.t == DOC) {
                    out.concern.get_or_insert(c.v.to_vec());
                }
            }
            return Ok(());
        };
        let this = doc(|o| {
            o.doc("q", &and_this(q, &t.key, &d));
            iter(s).filter(|e| !matches!(e.key, b"q" | b"upsert") && (e.key != b"sort" || keep_sort()) && !(up && e.key == b"upsertSupplied")).for_each(|e| o.el(&e));
        });
        let d = send(&at, name, list, &this)?;
        if opt_int(&d, "n", 0) > 0 {
            take(&d);
            return Ok(());
        }
        // someone else changed it first
    }
}
/// The document that an upsert makes, of the one that came along if there is one.
pub(super) fn made_of(cx: &Cx, s: &[u8], new: Option<&Update>) -> Res<Vec<u8>> {
    let own: Vec<_> = get(s, b"c").iter().flat_map(|c| c.items()).map(|e| String::from_utf8_lossy(e.key).into_owned()).collect();
    let mut u = expr::giving(own.iter().map(|n| &n[..]), || crate::pipeline::update::read(&get(s, b"u").or_else(|| get(s, b"update")).unwrap_or(El::MISSING), get(s, b"arrayFilters")))?;
    let mut vars = cx.vars(cx.body)?;
    for e in get(s, b"c").iter().flat_map(|c| c.items()) {
        vars.push((crate::types::bson::key_str(e.key)?.to_string(), V::new(e.t, e.v)));
    }
    u.bind(&vars);
    let mut f = cx.filter(get(s, b"q").or_else(|| get(s, b"query")))?;
    f.bind(&vars);
    new.unwrap_or(&u).upsert(&f)
}
impl<'a> R<'a, '_> {
    pub(super) fn modify(&mut self, o: &mut Vec<u8>) -> Res<()> {
        let ns = self.cx.ns()?;
        let b = self.cx.body;
        let up = opt_bool(b, "upsert", false);
        if up {
            have_db(self.m, &ns)?;
        }
        let retry = get(b, b"txnNumber").is_some() && !self.in_txn();
        let q = opt_doc(b, "query");
        let d = repeat(self.m, &[&ns], retry, || {
            let r = if up { self.made(&ns)? } else { self.route(&ns)? };
            let m = self.filter(b, &r)?;
            if r.home.is_none() {
                return Ok(doc(|o| {
                    let l = o.begin_el(DOC, b"lastErrorObject");
                    o.i32("n", 0);
                    if !opt_bool(b, "remove", false) {
                        o.bool("updatedExisting", false);
                    }
                    o.end(l);
                    o.raw(NULL, b"value", b"");
                }));
            }
            let Some(t) = r.sharded() else { return self.one(r.seat(), self.body(&r, &[], |_| ()), false) };
            let to: Vec<String> = t.aim(&m).iter().map(|s| s.to_string()).collect();
            if to.len() == 1 && (!up || t.pinned(&m)) {
                return self.one(&to[0], self.body(&r, &[], |_| ()), false);
            }
            let (search, mut early) = (|| seek(self.cx, self.m, &r, &ns, &to, q, b), None);
            if let Some(at) = did_before(self.cx, self.m, &t.owners(), self.cx.stmt(0), || early = Some(search()))? {
                drop(early);
                return self.one(&at, self.body(&r, &[], |_| ()), false);
            }
            loop {
                work::look()?;
                let Some((at, d)) = found(&to, b, early.take().unwrap_or_else(search))? else {
                    if !up {
                        // it says so in the usual words, but where several were asked, a remove speaks of updates too
                        let a = self.one(&to[0], self.body(&r, &[], |_| ()), false)?;
                        let last = opt_doc(&a, "lastErrorObject");
                        if opt_int(last, "n", 1) > 0 || get(last, b"updatedExisting").is_some() {
                            return Ok(a);
                        }
                        return Ok(doc(|o| {
                            for e in iter(&a) {
                                if e.key != b"lastErrorObject" {
                                    o.el(&e);
                                    continue;
                                }
                                let l = o.begin_el(DOC, e.key);
                                iter(last).for_each(|x| o.el(&x));
                                o.bool("updatedExisting", false);
                                o.end(l);
                            }
                        }));
                    }
                    let new = made_of(self.cx, b, None)?;
                    let at = t.at(&t.key.of(&new)?).shard.to_string();
                    let id = get(&new, b"_id").unwrap();
                    // by its _id, so that it is this document that the shard makes
                    let whole = doc(|o| o.raw(id.t, b"_id", id.v));
                    return self.one(
                        &at,
                        self.body(&r, &["query", "sort", "update", "arrayFilters", "collation", "hint"], |o| {
                            o.doc("query", &whole);
                            o.doc("update", &new);
                            if r.rule().is_some() {
                                o.doc("collation", &collation::spelled(None));
                            }
                        }),
                        false,
                    );
                };
                let body = self.body(&r, if keep_sort() { &["query", "upsert"] } else { &["query", "upsert", "sort"] }, |o| o.doc("query", &and_this(q, &t.key, &d)));
                let a = self.one(&at, body, false)?;
                if opt_int(opt_doc(&a, "lastErrorObject"), "n", 0) > 0 {
                    return Ok(a);
                }
            }
        })
        .or_else(|e| {
            if e.code != WOULD_CHANGE_OWNING_SHARD {
                return Err(e);
            }
            let d = re_home(self.cx, self.m, &ns, retry.then(|| self.cx.stmt(0)), "findAndModify", EMPTY, &e)?;
            if !across::on() {
                return Ok(d);
            }
            let proj = match get(b, b"fields") {
                Some(p) if p.t == DOC && !is_empty(p.v) => Some(crate::language::project::Proj::parse(p.v, true)?),
                _ => None,
            };
            let m = self.filter(b, &*self.route(&ns)?)?;
            let mut a = vec![];
            let at = a.begin();
            let images = doc(|o| {
                let x = doc(|o| o.extend_from_slice(&e.extra));
                o.doc("pre", opt_doc(&x, "preImage"));
                o.doc("post", opt_doc(&x, "postImage"));
            });
            self.cx.put_modified(&images, opt_bool(b, "new", false), &proj, &m, &mut a)?;
            a.end(at);
            Ok(a)
        })
        .map_err(|e| if mesh::lost(e.code) { labelled(e, retry) } else { e })?;
        pass_on(&d, o);
        Ok(())
    }
}
