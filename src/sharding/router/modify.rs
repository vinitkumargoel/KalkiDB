//! findAndModify.
use crate::base::err::*;
use crate::base::work;
use crate::sharding::{across, mesh};
use crate::types::bson::*;
use crate::types::collation;
use super::rehome::re_home;
use super::search::{and_this, did_before, found, keep_sort, made_of, seek};
use super::send::{R, have_db, pass_on, repeat};
use super::write::labelled;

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
