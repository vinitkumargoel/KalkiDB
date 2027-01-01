//! A session in the hands of a running command: taking it, what the command finds and leaves there, and how a transaction ends.
use super::{About, Counts, Done, Key, Kind, MOST_OPEN, Open, Shared, State, Stmts, abort, end_open};
use crate::base::err::*;
use crate::base::hash::uuid_text;
use crate::storage::log::Snap;
use crate::storage::mvcc::{Changes, View};
use crate::storage::oplog::{self, SessionPart};
use crate::storage::store::Db;
use std::any::Any;
use std::sync::Arc;
use std::sync::atomic::Ordering::*;
use std::time::Instant;

/// What a command asks of its session.
pub struct Asked<'a> {
    pub key: Key,
    pub num: i64,
    /// Is it part of a transaction, and not a write that may be sent again?
    pub txn: bool,
    /// The transaction begins, reading this snapshot at this level.
    pub start: Option<(Snap, String)>,
    pub command: &'a str,
    /// The API parameters of a transaction's command.
    pub api: String,
}
/// What a command with a transaction number holds of its session while it runs.
pub struct Held {
    db: Arc<Db>,
    state: Shared,
    /// How the session was before this command.
    was: Option<(i64, bool)>,
    kind: Kind,
    part: SessionPart,
}
impl Drop for Held {
    fn drop(&mut self) {
        // a statement that failed halfway cannot be told from one that did not
        if std::thread::panicking()
            && let Some(o) = self.kind.take_open()
        {
            abort(&self.db, &o);
        }
        // nor can one of a retryable write, which may be in the log already: the number is not to be used again
        if std::thread::panicking() && matches!(self.kind, Kind::Writes(_)) {
            self.kind = Kind::Aborted;
        }
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if std::mem::take(&mut s.doomed)
            && let Some(o) = self.kind.take_open()
        {
            // ending it may wait, and nobody who looks at the session has to wait for that. It stays busy meanwhile
            s.began = None;
            drop(s);
            abort(&self.db, &o);
            s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        }
        s.began = if let Kind::Open(o) = &self.kind { Some(o.started) } else { None };
        if s.began.is_some() {
            let took = s.about.turn.elapsed();
            s.about.active += took;
        }
        s.kind = std::mem::take(&mut self.kind);
        s.used = Instant::now();
        s.busy = false;
        let ended = std::mem::take(&mut s.ended);
        drop(s);
        if ended {
            self.db.sessions.forget_held(self.part.first_chunk().unwrap(), 1);
        }
        self.db.one_ended();
    }
}
impl Held {
    /// Takes the session for a command, once no other has it, and opens the transaction with its first statement.
    pub fn take(db: &Arc<Db>, state: Shared, a: Asked) -> Res<Held> {
        let mut s = loop {
            let s = state.lock().unwrap();
            // one that has promised to commit is about to end
            if !s.busy && !matches!(s.kind, Kind::Prepared(_)) {
                break s;
            }
            drop(s);
            db.wait()?;
        };
        let Asked { key: k, num, txn, start, command, api } = a;
        if num < s.num {
            let writes = matches!(s.kind, Kind::Writes(_) | Kind::None);
            let what = if writes { "retryable write" } else { "transaction" };
            return err(
                TRANSACTION_TOO_OLD,
                if txn {
                    format!(
                        "Cannot start transaction with {{ txnNumber: {num} }} on session {} because a newer {what} with txnNumberAndRetryCounter {{ txnNumber: {}, txnRetryCounter: {} }} has already started on this session.",
                        session_name(&k),
                        s.num,
                        -(writes as i32)
                    )
                } else {
                    format!("Retryable write with txnNumber {num} is prohibited on session {} because a newer {what} with txnNumber {} has already started on this session.", session_name(&k), s.num)
                },
            );
        }
        let part = oplog::session_part(&k, num);
        let held = |s: &mut State, kind: Kind, was| {
            s.busy = true;
            if let Kind::Open(o) = &kind {
                s.began = Some(o.started);
                s.about.turn = Instant::now();
            }
            Held { db: db.clone(), state: state.clone(), was, kind, part }
        };
        if let Some((snap, level)) = start {
            makes(command, &level)?;
            if num == s.num {
                return err(CONFLICTING_OPERATION_IN_PROGRESS, "Only servers in a sharded cluster can start a new transaction at the active transaction number");
            }
            let was = (s.num, matches!(s.kind, Kind::None));
            s = end_open(db, &state, s); // a new transaction ends the one before it
            let most = MOST_OPEN.load(Relaxed);
            let Some(counts) = Counts::one(&db.sessions.open, most) else {
                return err(RESOURCE_EXHAUSTED, format!("There are {most} open transactions, which is as many as maxConcurrentMultiDocumentTransactions allows"));
            };
            (s.num, s.kind) = (num, Kind::None);
            s.about = About::new(&level, &snap);
            let view = View { snap, txn: Some(Arc::new(Changes::new(db.sessions.id()))), told: false };
            db.sessions.started.fetch_add(1, Relaxed);
            return Ok(held(&mut s, Kind::Open(Box::new(Open { view, started: Instant::now(), level, api, keeps: vec![], _counts: Some(counts) })), Some(was)));
        }
        if txn {
            if num > s.num || matches!(s.kind, Kind::None | Kind::Writes(_)) {
                return err(NO_SUCH_TRANSACTION, format!("Given transaction number {num} on session {} using txnRetryCounter 0 does not match any in-progress transactions. The active transaction number is {}", session_name(&k), s.num));
            }
            match &s.kind {
                Kind::Open(o) if api != o.api => {
                    return err(API_MISMATCH_ERROR, format!("API parameter mismatch: {} used params {}, the transaction's first command used {}", command, braced(&api), braced(&o.api)));
                }
                Kind::Open(o) => {
                    if let Err(e) = makes(command, &o.level) {
                        drop(end_open(db, &state, s));
                        return Err(e);
                    }
                }
                Kind::Committed(_) if command == "commitTransaction" => {}
                Kind::Committed(_) => return err(TRANSACTION_COMMITTED, format!("Transaction with {{ txnNumber: {num} }} has been committed.")),
                _ => return err(NO_SUCH_TRANSACTION, format!("Transaction with {{ txnNumber: {num} }} has been aborted.")),
            }
            let kind = std::mem::take(&mut s.kind);
            return Ok(held(&mut s, kind, None));
        }
        // a retryable write
        if num > s.num {
            s = end_open(db, &state, s);
            (s.num, s.kind) = (num, Kind::Writes(Stmts::default()));
        }
        match std::mem::take(&mut s.kind) {
            k @ Kind::Writes(_) => Ok(held(&mut s, k, None)),
            Kind::None => Ok(held(&mut s, Kind::Writes(Stmts::default()), None)),
            k => {
                s.kind = k;
                err(INCOMPLETE_TRANSACTION_HISTORY, "Cannot retry a retryable write that has been converted into a transaction")
            }
        }
    }
    /// What the open transaction reads.
    pub fn view(&self) -> Option<&View> {
        if let Kind::Open(o) = &self.kind { Some(&o.view) } else { None }
    }
    pub fn in_txn(&self) -> bool {
        matches!(self.kind, Kind::Open(_))
    }
    pub fn part(&self) -> &SessionPart {
        &self.part
    }
    /// The transaction keeps these until it ends.
    pub fn keep(&mut self, p: impl Iterator<Item = Box<dyn Any + Send>>) {
        if let Kind::Open(o) = &mut self.kind {
            o.keeps.extend(p);
        }
    }
    /// What this statement did, when it has been carried out before.
    pub fn done(&self, stmt: i32) -> Option<Done> {
        self.kind.find(stmt)
    }
    /// Remembers a statement that has just been carried out.
    pub fn did(&mut self, stmt: i32) {
        let (ts, flags) = oplog::last();
        if let Kind::Writes(v) = &mut self.kind
            && ts != 0
        {
            v.push(Done { stmt, ts, flags });
        }
    }
    /// Ends a command that held its session: `failed` says it returned an error or write errors. Adds labels to the error.
    pub fn leave(mut self, name: &str, failed: Option<i32>, moved: bool) {
        if moved {
            // it starts over elsewhere, so nothing of it may stay
            if let Some((num, none)) = self.was.take()
                && let Kind::Open(o) = std::mem::take(&mut self.kind)
            {
                abort(&self.db, &o);
                self.db.sessions.aborted.fetch_sub(1, Relaxed);
                self.db.sessions.started.fetch_sub(1, Relaxed);
                let mut s = self.state.lock().unwrap();
                s.num = num;
                self.kind = if none { Kind::None } else { Kind::Aborted };
            }
            return;
        }
        if (failed.is_some() || self.in_txn() && self.db.log.replicated() && !self.db.log.can_write()) && name != "commitTransaction" {
            if let Kind::Open(o) = &self.kind {
                abort(&self.db, o);
                self.kind = Kind::Aborted;
            }
        }
    }
    /// commitTransaction. Returns the optime to wait for.
    pub fn commit(&mut self) -> Res<u64> {
        let o = match &self.kind {
            Kind::Committed(ts) => return Ok(*ts), // asked twice
            Kind::Open(o) => o,
            _ => return err(NO_SUCH_TRANSACTION, "Transaction has been aborted."),
        };
        let c = o.view.txn.as_ref().unwrap();
        match c.commit(&self.db, o.view.snap.ts, &self.part, None) {
            Ok(ts) => {
                self.db.sessions.committed.fetch_add(1, Relaxed);
                // one that only read is done when what it read is safe
                let ts = if ts == 0 { o.view.snap.ts } else { ts };
                self.kind = Kind::Committed(ts);
                Ok(ts)
            }
            Err(e) if e.code == OFFLOAD => Err(e),
            Err(e) => {
                abort(&self.db, o);
                self.kind = Kind::Aborted;
                Err(e)
            }
        }
    }
    /// abortTransaction.
    pub fn rollback(&mut self) -> Res<()> {
        match std::mem::replace(&mut self.kind, Kind::Aborted) {
            Kind::Open(o) => abort(&self.db, &o),
            k => {
                self.kind = k;
                return err(NO_SUCH_TRANSACTION, "Transaction has been aborted.");
            }
        }
        Ok(())
    }
}
/// May this command run in a transaction that reads at this level? Collections are made as they are now.
fn makes(command: &str, level: &str) -> Res<()> {
    if matches!(command, "create" | "createIndexes") && matches!(level, "majority" | "snapshot") {
        return err(INVALID_OPTIONS, format!("Command {} does not support this transaction's {{ readConcern: {{ level: \"{level}\", provenance: \"clientSupplied\" }} }} :: caused by :: read concern not supported", command));
    }
    Ok(())
}
/// A session as errors name it: its id, and a hash of its user.
fn session_name(k: &Key) -> String {
    format!("{} - {} -  - ", uuid_text(k), crate::base::base64::base64(&k[16..]))
}
/// API parameters as errors show them.
pub fn braced(api: &str) -> String {
    if api.is_empty() { "{}".into() } else { format!("{{ {api} }}") }
}
