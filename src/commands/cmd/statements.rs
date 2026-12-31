//! The statements of a write: their numbers in a retryable write, which of them are done, and how the reply says so.
use crate::base::work;
use crate::base::err::*;
use crate::commands::cmd::args::by_id;
use crate::commands::cmd::context::{Cx, Docs};
use crate::commands::cmd::writes::{WriteErrors, statement};
use crate::commands::session::W;
use crate::engine::exec;
use crate::language::project::Proj;
use crate::language::query::M;
use crate::sharding::shard;
use crate::storage::{oplog, txn};
use crate::types::show;
use crate::types::bson::*;
use std::collections::HashSet;
/// From so many statements on, and from so many documents to insert, a list moves to the pool while others share its network
/// thread. Fewer are done in about the time that the way there and back takes. The long ones always move.
pub const LIST: usize = 100;
pub const LONG_LIST: usize = 1000;
impl<'a> Cx<'a> {
    /// The answer of a write whose first statement a fail point stopped.
    pub(super) fn halted(&mut self, code: i32, o: &mut Vec<u8>) -> Res<()> {
        let msg = "Failing write due to failpoint. The write must not be reflected.";
        if self.name.eq_ignore_ascii_case("findAndModify") {
            return err(code, msg);
        }
        self.write.failed = true;
        o.i32("n", 0);
        o.raw(ARRAY, b"writeErrors", &V::array([V::new(DOC, &doc(|o| {
            o.i32("index", 0);
            o.i32("code", code);
            o.str("errmsg", msg);
        }))]).b);
        Ok(())
    }
    /// The number of a statement in its retryable write.
    pub fn stmt(&self, i: usize) -> i32 {
        match get(self.body, b"stmtIds") {
            Some(a) if a.t == ARRAY => self.write.stmts.get_or_init(|| iter(a.v).map(|e| e.as_i64().map(|n| n as i32)).collect()).get(i).copied().flatten().unwrap_or(i as i32),
            _ => opt_int(self.body, "stmtId", 0) as i32 + i as i32,
        }
    }
    /// Has this statement been carried out by an earlier copy of the command? Otherwise what it writes will bear its number.
    pub(super) fn done(&mut self, i: usize) -> Option<txn::Done> {
        let h = self.held.as_ref()?;
        let n = self.stmt(i);
        let d = h.done(n);
        if d.is_some() { self.write.retried.push(n) } else { oplog::statement(n, 0) }
        d
    }
    /// The same for a statement that moved a document to another shard.
    pub(super) fn moved_on(&mut self, i: usize) -> Res<Option<Vec<u8>>> {
        if self.held.as_ref().is_none_or(|h| h.in_txn()) {
            return Ok(None);
        }
        let n = self.stmt(i);
        let d = shard::moved_on(self, n)?;
        if d.is_some() {
            self.write.retried.push(n);
        }
        Ok(d)
    }
    /// The answer to a findAndModify that changed `d.pre` into `d.post`.
    pub fn put_modified(&self, d: &[u8], new: bool, proj: &Option<Proj>, m: &M, o: &mut Vec<u8>) -> Res<()> {
        let l = o.begin_el(DOC, b"lastErrorObject");
        o.i32("n", 1);
        o.bool("updatedExisting", true);
        o.end(l);
        o.raw(DOC, b"value", &[]);
        exec::emit(opt_doc(d, if new { "post" } else { "pre" }), proj, m, o)
    }
    pub(super) fn did(&mut self, i: usize) {
        if self.held.is_some() {
            let n = self.stmt(i);
            self.held.as_mut().unwrap().did(n);
        }
    }
    /// How an answer to a write begins.
    pub(super) fn put_n(&mut self, n: i64, errs: WriteErrors, o: &mut Vec<u8>) {
        o.int("n", if self.silent() { 0 } else { n });
        self.put_last(o);
        errs.finish(self, o);
        self.put_retried(o);
    }
    /// The same for bulkWrite, after its own counts.
    pub fn end_write(&mut self, failed: bool, o: &mut Vec<u8>) {
        self.write.failed |= failed;
        self.put_last(o);
        self.put_retried(o);
    }
    pub(super) fn put_last(&self, o: &mut Vec<u8>) {
        if self.held.as_ref().is_none_or(|h| !h.in_txn())
            && !self.silent()
            && let Some(r) = &self.srv.repl
        {
            r.put_last(self.srv, o);
        }
    }
    pub(super) fn put_retried(&self, o: &mut Vec<u8>) {
        if !self.write.retried.is_empty() {
            o.raw(ARRAY, b"retriedStmtIds", &V::array(self.write.retried.iter().map(|n| V::i32(*n))).b);
        }
    }
    /// The client does not want to know how it went.
    pub fn silent(&self) -> bool {
        self.write.concern.as_ref().is_some_and(|c| c.w == W::N(0) && !c.j)
    }
    /// Does a write stop at the first statement that fails?
    pub fn ordered(&self) -> bool {
        self.in_txn() || opt_bool(self.body, "ordered", true)
    }
    /// The numbers of a retryable write's statements have to be as many as those.
    pub fn check_stmts(&self, n: usize) -> Res<()> {
        let Some(ids) = get(self.body, b"stmtIds").filter(|a| a.t == ARRAY) else { return Ok(()) };
        if get(self.body, b"stmtId").is_some_and(|e| !e.is_nullish()) {
            return err(INVALID_OPTIONS, "May not specify both stmtId and stmtIds in write command.");
        }
        if let Some(i) = ids.items().filter_map(|e| e.as_i64()).find(|i| *i < -1) {
            return err(INVALID_OPTIONS, format!("Statement id must be non-negative. Got {i}"));
        }
        let mut seen = HashSet::new();
        // -1 stands for none
        if let Some(twice) = ids.items().filter_map(|e| e.as_i64()).find(|&i| i != -1 && !seen.insert(i)) {
            return err(INVALID_OPTIONS, format!("Statement ids must be unique within a write command. Found duplicate statement id {twice}"));
        }
        let k = ids.items().count();
        if k != n {
            return err(INVALID_LENGTH, format!("Number of statement ids must match the number of batch entries. Got {k} statement ids but {n} operations. Statement ids: {}", show::json(&ids)));
        }
        Ok(())
    }
    /// The statements of an update or delete. After the first change a command has to stay on its thread, so a list
    /// that may take long moves to the pool before it starts.
    pub(super) fn many(&mut self, name: &str) -> Res<Docs<'a>> {
        let (mut d, n) = self.docs(name)?;
        work::listed(n, LIST, LONG_LIST)?;
        self.check_stmts(n)?;
        // all of them before the first one changes anything
        d.try_for_each(|s| statement(self.name, s))?;
        let (d, _) = self.docs(name)?;
        if n > 1 && !self.docs(name)?.0.all(|s| by_id(opt_doc(s, "q"))) {
            self.run.heavy()?;
        }
        Ok(d)
    }
}
