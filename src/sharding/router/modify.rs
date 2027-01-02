//! findAndModify.
use crate::base::err::*;
use crate::base::work;
use crate::language::project::Proj;
use crate::sharding::route::{Route, Table};
use crate::sharding::{across, mesh};
use crate::types::bson::*;
use crate::types::collation;
use super::rehome::re_home;
use super::search::{and_this, did_before, found, keep_sort, keeps_key, made_of, missed, seek};
use super::send::{R, have_db, pass_on, repeat};
use super::write::labelled;

impl<'a> R<'a, '_> {
    pub(super) fn modify(&mut self, o: &mut Vec<u8>) -> Res<()> {
        let ns = self.cx.ns()?;
        if opt_bool(self.cx.body, "upsert", false) {
            have_db(self.m, &ns)?;
        }
        let retry = get(self.cx.body, b"txnNumber").is_some() && !self.in_txn();
        let d = repeat(self.m, &[&ns], retry, || self.modify_once(&ns)).or_else(|e| if e.code == WOULD_CHANGE_OWNING_SHARD { self.modify_away(&ns, retry, &e) } else { Err(e) });
        pass_on(&d.map_err(|e| if mesh::lost(e.code) { labelled(e, retry) } else { e })?, o);
        Ok(())
    }
    /// Has the shard do it that has the document, as far as this router knows.
    fn modify_once(&self, ns: &str) -> Res<Vec<u8>> {
        let b = self.cx.body;
        let up = opt_bool(b, "upsert", false);
        let r = if up { self.made(ns)? } else { self.route(ns)? };
        let m = self.filter(b, &r)?;
        if r.home.is_none() {
            return Ok(nothing_there(opt_bool(b, "remove", false)));
        }
        let Some(t) = r.sharded() else { return self.one(r.seat(), self.body(&r, &[], |_| ()), false) };
        let to: Vec<String> = t.aim(&m).iter().map(|s| s.to_string()).collect();
        if to.len() == 1 && (!up || keeps_key(t, &m, get(b, b"update"))) {
            return self.one(&to[0], self.body(&r, &[], |_| ()), false);
        }
        self.modify_found(ns, &r, t, &to)
    }
    /// Looks for the document on these shards, and has it modified where it is.
    fn modify_found(&self, ns: &str, r: &Route, t: &Table, to: &[String]) -> Res<Vec<u8>> {
        let b = self.cx.body;
        let q = opt_doc(b, "query");
        let (search, mut early) = (|| seek(self.cx, self.m, r, ns, to, q, b), None);
        if let Some(at) = did_before(self.cx, self.m, &t.owners(), self.cx.stmt(0), || early = Some(search()))? {
            drop(early);
            return self.one(&at, self.body(r, &[], |_| ()), false);
        }
        loop {
            work::look()?;
            let Some((at, d)) = found(to, b, early.take().unwrap_or_else(search))? else {
                if missed(self.cx, self.m, r, ns, to, q, b)? {
                    continue;
                }
                return if opt_bool(b, "upsert", false) { self.modify_new(r, t) } else { self.modify_none(r, &to[0]) };
            };
            let body = self.body(r, if keep_sort() { &["query", "upsert"] } else { &["query", "upsert", "sort"] }, |o| o.doc("query", &and_this(q, &t.key, &d)));
            let a = self.one(&at, body, false)?;
            if opt_int(opt_doc(&a, "lastErrorObject"), "n", 0) > 0 {
                return Ok(a);
            }
        }
    }
    /// No shard has such a document. One says so in the usual words, but where several were asked, a remove speaks of updates too.
    fn modify_none(&self, r: &Route, at: &str) -> Res<Vec<u8>> {
        let a = self.one(at, self.body(r, &[], |_| ()), false)?;
        let last = opt_doc(&a, "lastErrorObject");
        if opt_int(last, "n", 1) > 0 || get(last, b"updatedExisting").is_some() {
            return Ok(a);
        }
        Ok(doc(|o| {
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
        }))
    }
    /// Makes the document on the shard that it belongs to.
    fn modify_new(&self, r: &Route, t: &Table) -> Res<Vec<u8>> {
        let new = made_of(self.cx, self.cx.body, None)?;
        let at = t.at(&t.key.of(&new)?).shard.to_string();
        let id = get(&new, b"_id").unwrap();
        // by its _id, so that it is this document that the shard makes
        let whole = doc(|o| o.raw(id.t, b"_id", id.v));
        let body = self.body(r, &["query", "sort", "update", "arrayFilters", "collation", "hint"], |o| {
            o.doc("query", &whole);
            o.doc("update", &new);
            if r.rule().is_some() {
                o.doc("collation", &collation::spelled(None));
            }
        });
        self.one(&at, body, false)
    }
    /// The document gets a shard key of another shard, and goes there. `e` has it before and after.
    fn modify_away(&mut self, ns: &str, retry: bool, e: &Err) -> Res<Vec<u8>> {
        let b = self.cx.body;
        let d = re_home(self.cx, self.m, ns, retry.then(|| self.cx.stmt(0)), "findAndModify", EMPTY, e)?;
        if !across::on() {
            return Ok(d);
        }
        let proj = match get(b, b"fields") {
            Some(p) if p.t == DOC && !is_empty(p.v) => Some(Proj::parse(p.v, true)?),
            _ => None,
        };
        let m = self.filter(b, &*self.route(ns)?)?;
        let images = doc(|o| {
            let x = doc(|o| o.extend_from_slice(&e.extra));
            o.doc("pre", opt_doc(&x, "preImage"));
            o.doc("post", opt_doc(&x, "postImage"));
        });
        let mut a = vec![];
        let at = a.begin();
        self.cx.put_modified(&images, opt_bool(b, "new", false), &proj, &m, &mut a)?;
        a.end(at);
        Ok(a)
    }
}
/// The answer where not even the database is there.
fn nothing_there(remove: bool) -> Vec<u8> {
    doc(|o| {
        let l = o.begin_el(DOC, b"lastErrorObject");
        o.i32("n", 0);
        if !remove {
            o.bool("updatedExisting", false);
        }
        o.end(l);
        o.raw(NULL, b"value", b"");
    })
}
