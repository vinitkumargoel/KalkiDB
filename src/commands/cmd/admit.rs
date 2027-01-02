//! What a command has to get past before it runs: its options, the session it belongs to, and the version of the data that it reads.
use crate::commands::transactions;
use crate::base::{clock, report, waits, work};
use crate::base::cluster_part::{self, Part};
use crate::base::err::*;
use crate::commands::{auth, check, params, proof, seen, state, status};
use crate::commands::cmd::args::{names, not_stable, stable, takes, unknown};
use crate::commands::cmd::context::{Cx, is_change_stream};
use crate::commands::rights::On;
use crate::commands::session::{self, Concern};
use crate::commands::table::{READS, STABLE};
use crate::language::expr;
use crate::replication::repl;
use crate::sharding::router;
use crate::storage::{oplog, txn};
use crate::storage::mvcc::View;
use crate::types::bson::*;
use std::sync::Arc;
use std::sync::atomic::Ordering::*;
use std::time::Duration;
impl<'a> Cx<'a> {
    /// Takes over the newest cluster time that the client knows of, if it can't be made up.
    pub fn hears(&self) -> Res<()> {
        if let Some(d) = get(self.body, b"$clusterTime").filter(|e| e.t == DOC)
            && let Some(t) = get(d.v, b"clusterTime").filter(|e| e.t == TS).map(|e| rd64(e.v))
            && t > if router::on() { self.srv.cluster().clock().now() } else { self.srv.db.log.clock() }
        {
            // up to the time that the next write would get it moves nothing
            if (t >> 32) as i64 > clock::for_log((self.srv.db.log.clock() >> 32) as i64 * 1000) / 1000 && !proof::holds(d.v, t) && !self.may(&On::Cluster, "advanceClusterTime") {
                if self.sess.users.is_empty() {
                    return Ok(());
                }
                return err(KEY_NOT_FOUND, format!("Cache Reader No keys found for HMAC that is valid for time: {{ ts: Timestamp({}, {}) }} with id: {}", t >> 32, t as u32, opt_int(opt_doc(d.v, "signature"), "keyId", 0)));
            }
            // a time far ahead would leave no room for optimes
            if clock::too_far(t) {
                return err(CLUSTER_TIME_FAILS_RATE_LIMITER, format!("New $clusterTime, {}, is too far from this node's wall clock time, {}.", t >> 32, clock::now_ms() / 1000));
            }
            if router::on() { self.srv.cluster().clock().hear(t) } else { self.srv.db.log.advance(t) }
        }
        Ok(())
    }
    /// What only members of a replica set look at: the session, cluster times, and which version to read.
    pub(super) fn member(&mut self) -> Res<()> {
        self.hears()?;
        let log = &self.srv.db.log;
        oplog::begin(None);
        self.held = transactions::enter(self)?;
        if let Some(h) = &self.held {
            oplog::begin(Some(*h.part()));
            if h.in_txn() {
                transactions::fits(self)?;
            }
        }
        repl::readable(self)?;
        let rc = opt_doc(self.body, "readConcern");
        if self.name == "getMore" {
            // a cursor goes on as it began
            return if get(rc, b"afterClusterTime").is_some() && self.held.is_none() { err(INVALID_OPTIONS, "afterClusterTime is not allowed for this command") } else { Ok(()) };
        }
        let usual = if state::has_read_default() && self.held.is_none() && self.command.has(READS) && opt_str(rc, "level").is_none() { state::read_default() } else { "" };
        if self.held.is_none() && (!is_empty(rc) || !usual.is_empty()) {
            let level = opt_str(rc, "level").unwrap_or(usual);
            let after = get(rc, b"afterClusterTime").filter(|e| e.t == TS).map_or(0, |e| rd64(e.v));
            // what one member alone holds counts as a majority's once it is on the disk
            let shared = self.srv.repl.is_some();
            if level == "linearizable" && !log.can_write() {
                return err(NOT_PRIMARY, "cannot satisfy linearizable read concern on non-primary node");
            }
            if level == "linearizable" {
                // a transaction may be there already on another shard, where somebody has seen it
                self.srv.db.sessions.promises.decided(&self.srv.db, log.last().ts)?;
            }
            if shared && level == "majority" && !is_change_stream(self.body) {
                if after > log.last().ts && log.can_write() {
                    txn::reach(&self.srv.db.log, after, "afterClusterTime")?;
                }
                return self.common_view(after, false);
            }
            if let Some(t) = get(rc, b"afterClusterTime").filter(|e| e.t == TS).map(|e| rd64(e.v))
            {
                if t > log.ts.load(Acquire) {
                    if !log.can_write() {
                        crate::sharding::shard::go_on(self, t)?;
                        waits::sleeps(waits::Why::Members);
                        return self.await_others();
                    }
                    txn::reach(&self.srv.db.log, t, "afterClusterTime")?;
                }
                self.srv.db.sessions.promises.decided(&self.srv.db, t)?;
            }
            if opt_str(rc, "level") == Some("snapshot") {
                if !matches!(self.name, "find" | "aggregate" | "distinct") {
                    return err(INVALID_OPTIONS, format!("{} command does not support read concern snapshot outside of a transaction", self.name));
                }
                let (at, _) = transactions::snapshot_of(self)?;
                if shared && at.is_none() {
                    return self.common_view(after, true);
                }
                if let Some(t) = at.filter(|_| shared) {
                    if t > log.last().ts && !log.can_write() {
                        crate::sharding::shard::go_on(self, t)?;
                    }
                    self.is_common(t)?;
                }
                let snap = txn::snapshot(&self.srv.db, at)?;
                self.keep(&snap);
                self.run.view = Some(View { snap, txn: None, told: true });
            }
        }
        Ok(())
    }
    /// Later commands may ask for the same moment again, also at another member.
    pub fn keep(&self, snap: &crate::storage::log::Snap) {
        if self.srv.db.window.keep(snap, &self.srv.db.dir)
            && let Some(r) = self.srv.repl.as_ref().filter(|r| r.several())
        {
            r.beat_soon();
        }
    }
    /// Waits until a majority of the members has everything up to `t`. A primary that has been cut off may hold older writes that
    /// are undone later.
    pub(super) fn is_common(&mut self, t: u64) -> Res<()> {
        let db = &self.srv.db;
        if let Some(r) = self.srv.repl.as_ref().filter(|r| !r.several()) {
            r.commit(self.srv);
        }
        if db.committed() >= t {
            return Ok(());
        }
        db.log.ask_sync(db.log.written());
        self.await_others()
    }
    /// The command starts over when there is news from the other members, until its time is up.
    pub(super) fn await_others(&mut self) -> Res<()> {
        Err(self.later(Duration::from_secs(3600)).unwrap_or_else(|| fault(TIMEOUT, "operation exceeded time limit")))
    }
    /// Reads what a majority of the members has, once that includes `after`.
    pub(super) fn common_view(&mut self, mut after: u64, told: bool) -> Res<()> {
        let db = &self.srv.db;
        if let Some(r) = &self.srv.repl {
            if !r.several() {
                r.commit(self.srv);
            } else if told {
                if !db.window.used() {
                    self.run.heavy()?; // it waits for the others
                    if db.window.opens(&db.log, &db.dir) {
                        r.all_remember(self.srv);
                    }
                }
                after = after.max(db.window.start());
            }
        }
        let safe = db.committed();
        if safe >= after
            && safe > 0
            && let Some(snap) = db.log.snapshot(Some(safe))
        {
            db.sessions.promises.decided(db, snap.ts)?;
            if told {
                self.keep(&snap);
            }
            self.run.view = Some(View { snap, txn: None, told });
            return Ok(());
        }
        db.log.ask_sync(db.log.written());
        if after > db.log.last().ts && !db.log.can_write() {
            crate::sharding::shard::go_on(self, after)?;
        }
        waits::sleeps(waits::Why::Members);
        self.await_others()
    }
    /// Must clients name a version of the API, and has this one not? Other members of a cluster need not.
    pub(super) fn versioned(&self) -> Res<()> {
        let own = self.name.starts_with('_') || self.name.starts_with("replSet") || matches!(cluster_part::part(), Part::Shard | Part::Config);
        if params::NEEDS_API.load(Relaxed) && !own && get(self.body, b"apiVersion").is_none() {
            return err(498870, "The apiVersion parameter is required, please configure your MongoClient's API version");
        }
        Ok(())
    }
    /// Refuses what only servers may say to each other, also inside a command to explain. A router has none to hear it from, and would
    /// pass it on in its own name.
    fn keeps_to_clients(&mut self) -> Res<()> {
        let member = matches!(cluster_part::part(), Part::Shard | Part::Config) && (self.own_server() || self.sess.acts);
        crate::language::acc_parse::among_servers(member);
        let inner = if self.name == "explain" && self.arg.t == DOC { self.arg.v } else { EMPTY };
        if !member && let Some(e) = iter(self.body).skip(1).chain(iter(inner)).find(|e| check::of_members(e.key)) {
            return unknown(self.name, e.key);
        }
        if let Some(r) = get(self.body, b"_roles").filter(|r| r.t == ARRAY) {
            // the router's user, for whom a member asks
            expr::set_roles(Some(Arc::new(V::own(ARRAY, r.v.to_vec()))));
        }
        Ok(())
    }
    /// Refuses options that would change results if they were passed over.
    pub(super) fn common(&mut self) -> Res<()> {
        self.keeps_to_clients()?;
        names(self.command, self.body)?;
        if let Some((k, _)) = self.seqs.iter().find(|s| !takes(self.command, s.0.as_bytes())) {
            return unknown(self.name, k.as_bytes());
        }
        check::once(self.name, self.body)?;
        expr::set_given(vec![]);
        let strict = self.command.has(STABLE) && get(self.body, b"apiStrict").is_some_and(|x| x.truthy());
        work::set_strict(strict);
        for e in iter(self.body) {
            if strict {
                stable(self.name, &e)?;
            }
            check::option(self.command, &e, self.body)?;
            match e.key {
                b"let" => expr::set_given(e.items().map(|e| String::from_utf8_lossy(e.key).into_owned()).collect()),
                b"apiVersion" | b"apiStrict" | b"apiDeprecationErrors" if e.t == NULL => {}
                b"readConcern" => {
                    session::read_concern(self, &e)?;
                    self.asks.concern = status::read_level(e.v);
                }
                b"lsid" => {
                    session::check_own(self, &e)?;
                    if let Some(i) = get(e.v, b"id").filter(|_| e.t == DOC) {
                        seen::session(self, &i.v[5..]);
                    }
                }
                b"$clusterTime" => session::cluster_time(self.name, &e)?,
                b"apiVersion" if e.as_str() != Some("1") => return err(API_VERSION_ERROR, "API version must be \"1\""),
                b"apiStrict" | b"apiDeprecationErrors" if get(self.body, b"apiVersion").is_none() => return err(4886600, "Provided apiStrict and/or apiDeprecationErrors without passing apiVersion"),
                b"apiStrict" if e.truthy() && (!self.command.has(STABLE) || self.arg.key != self.name.as_bytes()) => return Err(not_stable(self.command, &String::from_utf8_lossy(self.arg.key))),
                b"txnNumber" | b"autocommit" | b"startTransaction" if e.is_nullish() => {}
                b"txnNumber" if e.t != I64 => return err(TYPE, format!("BSON field '{}.txnNumber' is the wrong type '{}', expected type 'long'", self.name, type_name(e.t))),
                b"autocommit" | b"startTransaction" if e.t != BOOL => return err(TYPE, format!("BSON field '{}.{}' is the wrong type '{}', expected type 'bool'", self.name, String::from_utf8_lossy(e.key), type_name(e.t))),
                b"autocommit" if !self.has("txnNumber") => return err(INVALID_OPTIONS, "'autocommit' field requires a transaction number to also be specified"),
                b"startTransaction" if !self.has("autocommit") => return err(INVALID_OPTIONS, "'startTransaction' field requires 'autocommit' field to also be specified"),
                b"txnNumber" | b"autocommit" | b"startTransaction" if !self.srv.db.log.replicated() && !router::on() && !self.sess.ids.iter().any(auth::is_member) => return err(ILLEGAL_OPERATION, report::no_set("Transaction numbers are only allowed on a replica set member or mongos")),
                b"apiVersion" => self.asks.api = true,
                b"autocommit" => self.asks.txn |= 1,
                b"startTransaction" => self.asks.txn |= 2,
                // (those that write to another collection than the one they name look into it by themselves)
                b"bypassDocumentValidation" if e.truthy() && !matches!(self.name, "bulkWrite" | "aggregate" | "mapReduce") => {
                    let c = self.arg.as_str().unwrap_or("");
                    self.need(On::Ns(self.db, c), "bypassDocumentValidation")?;
                }
                b"writeConcern" => {
                    let c = Concern::parse(&e, self.name)?;
                    // (a pipeline may have one even if it only reads)
                    if !e.is_nullish() && (!self.writes() && self.name != "aggregate" || self.name == "setClusterParameter") {
                        return err(INVALID_OPTIONS, "Command does not support writeConcern");
                    }
                    if self.srv.repl.is_none() && !router::on() {
                        c.alone()?;
                    }
                    self.write.concern = Some(c);
                }
                _ => {}
            }
        }
        Ok(())
    }
}
