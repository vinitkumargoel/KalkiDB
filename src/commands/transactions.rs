//! What a command may say about the transaction or the retryable write it belongs to, and which errors have a client try again.
use crate::base::err::*;
use crate::base::work;
use crate::commands::cmd::Cx;
use crate::commands::params;
use crate::storage::log::Snap;
use crate::storage::txn::{self, Asked, Held, Key};
use crate::types::bson::*;

/// What a command says of its session: that and the user, the number, whether it is a transaction's, and whether that begins.
pub fn asked(cx: &Cx) -> Res<Option<(Key, i64, bool, bool)>> {
    let b = cx.body;
    let given = |k: &str| get(b, k.as_bytes()).filter(|e| !e.is_nullish());
    let num = given("txnNumber");
    let (auto, start) = (given("autocommit"), opt_bool(b, "startTransaction", false));
    if !start && given("startTransaction").is_some() {
        return err(INVALID_OPTIONS, "Specifying startTransaction=false is not allowed.");
    }
    let ends = cx.command.ends_txn();
    let Some(num) = num else {
        if auto.is_some() {
            return err(INVALID_OPTIONS, "'autocommit' field requires a transaction number to also be specified");
        }
        if ends {
            return err(COMMAND_FAILED, format!("{} must be run within a transaction", cx.name));
        }
        if start {
            return err(INVALID_OPTIONS, "'startTransaction' field requires a transaction number to also be specified");
        }
        return Ok(None);
    };
    let Some(lsid) = get(b, b"lsid").filter(|e| e.t == DOC) else { return err(INVALID_OPTIONS, "Transaction number requires a session ID to also be specified") };
    let Some(num) = num.as_i64().filter(|_| num.t == I64) else { return err(TYPE, format!("BSON field 'OperationSessionInfo.txnNumber' is the wrong type '{}', expected type 'long'", type_name(num.t))) };
    if num < 0 {
        return err(INVALID_OPTIONS, "Transaction number cannot be negative");
    }
    if auto.is_some_and(|a| a.truthy()) {
        return err(INVALID_OPTIONS, "Specifying autocommit=true is not allowed.");
    }
    let txn = auto.is_some();
    if start && !txn {
        return err(INVALID_OPTIONS, "'autocommit' field must be false when 'startTransaction' is true"); // it was left out
    }
    if txn {
        allowed(cx, start)?;
    } else if !cx.command.is_retryable() {
        return if cx.command.uses_session() { err(NOT_A_RETRYABLE_WRITE_COMMAND, format!("txnNumber may only be provided for multi-document transactions and retryable write commands. autocommit:false was not provided, and {} is not a retryable write command.", cx.name)) } else { err(50889, "It is illegal to provide a txnNumber for this command") };
    }
    Ok(Some((txn::key(&cx.sess.users, lsid.v)?, num, txn, start)))
}
/// How many sessions with writes or transactions there may be: what `maxSessions` says, but on a small machine no more than fit into a
/// 32nd of its memory.
pub fn most_sessions() -> usize {
    /// What one takes.
    const EACH: usize = 300;
    (params::int("maxSessions").max(1) as usize).min(work::machine() as usize / 32 / EACH)
}
/// Takes the session of a command that has a transaction number, and opens the transaction with its first statement.
pub fn enter(cx: &mut Cx) -> Res<Option<Held>> {
    let Some((key, num, txn, start)) = asked(cx)? else { return Ok(None) };
    // (a server in no set has transactions for what it does itself alone: see Cx::common)
    if cx.srv.db.log.replicated() && !cx.srv.db.log.can_write() {
        return err(NOT_PRIMARY, "not primary");
    }
    // (what goes on with a transaction that nobody has begun finds none, and leaves nothing behind)
    let begins = start || !txn;
    if begins && cx.srv.db.sessions.full(&key, most_sessions) {
        return err(TOO_MANY_LOGICAL_SESSIONS, format!("Unable to add session into the cache because the number of active sessions is too high: there are {} (maxSessions)", most_sessions()));
    }
    let state = if begins { cx.srv.db.sessions.get(&key) } else { cx.srv.db.sessions.known(&key) };
    if start && work::brief() {
        return err(OFFLOAD, ""); // it waits for other commands to end
    }
    let start = if start { Some(at_start(cx)?) } else { None };
    let api = if txn { cx.api() } else { String::new() };
    let held = Held::take(&cx.srv.db, state, Asked { key, num, txn, start, command: cx.name, api })?;
    if let Some(v) = held.view() {
        cx.run.view = Some(v.clone());
    }
    Ok(Some(held))
}
/// Refuses what cannot run inside a transaction, though its command can. The transaction does not survive that.
pub fn fits(cx: &Cx) -> Res<()> {
    let b = cx.body;
    if let Some(n) = cx.arg.as_str().filter(|n| n.starts_with("system.")) {
        let ns = format!("{}.{n}", cx.db);
        match cx.name {
            "create" if n == "system.js" => return err(OPERATION_NOT_SUPPORTED_IN_TRANSACTION, format!("Cannot create system collection {ns} within a transaction.")),
            "createIndexes" => return err(OPERATION_NOT_SUPPORTED_IN_TRANSACTION, format!("Cannot write to system collection {ns} within a transaction.")),
            "insert" | "update" | "delete" | "findAndModify" => return err(50791, format!("Cannot write to system collection {ns} within a transaction.")),
            _ => {}
        }
    }
    if cx.name == "find" && opt_bool(b, "tailable", false) {
        return err(INVALID_OPTIONS, "It is illegal to open a tailable cursor in a transaction");
    }
    for s in get(b, b"pipeline").iter().flat_map(|p| p.items()).filter_map(|s| s.items().next()) {
        match s.key {
            b"$out" | b"$merge" => return err(OPERATION_NOT_SUPPORTED_IN_TRANSACTION, format!("{} cannot be used in a transaction", String::from_utf8_lossy(s.key))),
            b"$changeStream" | b"$currentOp" | b"$listLocalSessions" | b"$listSessions" | b"$planCacheStats" => {
                return err(OPERATION_NOT_SUPPORTED_IN_TRANSACTION, format!("Operation not permitted in transaction :: caused by :: Aggregation stage {} cannot run within a multi-document transaction.", String::from_utf8_lossy(s.key)));
            }
            b"$collStats" | b"$indexStats" | b"$listCatalog" | b"$unionWith" => {
                return err(OPERATION_NOT_SUPPORTED_IN_TRANSACTION, format!("Stage not supported inside of a multi-document transaction: {}", String::from_utf8_lossy(s.key)));
            }
            _ => {}
        }
    }
    Ok(())
}
/// The checks a statement of a transaction has to pass whatever the state of its session.
fn allowed(cx: &Cx, start: bool) -> Res<()> {
    let b = cx.body;
    let no = |m: String| err(OPERATION_NOT_SUPPORTED_IN_TRANSACTION, m);
    if matches!(cx.name, "ping" | "hello" | "isMaster") {
        return no("This command is not supported in transactions".into());
    }
    if !cx.command.runs_in_txn() {
        let more = if cx.name == "count" { " Please see http://dochub.mongodb.org/core/transaction-count for a recommended alternative." } else { "" };
        return no(format!("Cannot run '{}' in a multi-document transaction.{more}", cx.name));
    }
    let ends = cx.command.ends_txn();
    if ends && cx.db != "admin" {
        return err(UNAUTHORIZED, format!("{} may only be run against the admin database.", cx.name));
    }
    if !ends {
        if cx.db == "local" || cx.db == "config" && crate::base::cluster_part::part() != crate::base::cluster_part::Part::Config {
            let quote = if cx.db == "local" { "'" } else { "" };
            return no(format!("Cannot run command against the {quote}{}{quote} database in a transaction.", cx.db));
        }
        if let Some(n) = cx.arg.as_str().filter(|n| matches!(*n, "system.views" | "system.profile")) {
            return no(format!("Cannot run command against the '{}.{n}' collection in a transaction.", cx.db));
        }
        if get(b, b"writeConcern").is_some() {
            return err(INVALID_OPTIONS, "writeConcern is not allowed within a multi-statement transaction");
        }
        if start && cx.name == "killCursors" {
            return no(format!("Cannot run {} as the first operation in a multi-document transaction.", cx.name));
        }
    }
    if let Some(l) = opt_str(opt_doc(b, "readConcern"), "level")
        && !matches!(l, "local" | "majority" | "snapshot")
    {
        return err(INVALID_OPTIONS, "The readConcern level must be either 'local' (default), 'majority' or 'snapshot' in order to run in a transaction");
    }
    if start && ends {
        return no(format!("Cannot start a transaction with {}", if cx.name == "commitTransaction" { "a commit" } else { "an abort" }));
    }
    if !start && get(b, b"readConcern").is_some_and(|r| r.t == DOC && !is_empty(r.v)) {
        return err(INVALID_OPTIONS, "Only the first command in a transaction may specify a readConcern");
    }
    Ok(())
}
/// What a new transaction will read, and how it calls that.
fn at_start(cx: &mut Cx) -> Res<(Snap, String)> {
    let (ts, level) = snapshot_of(cx)?;
    if let Some(t) = ts {
        txn::reach(&cx.srv.db.log, t, "atClusterTime")?;
    }
    let snap = txn::snapshot(&cx.srv.db, ts)?;
    if ts.is_some() {
        cx.keep(&snap);
    }
    Ok((snap, level))
}
/// The optime a readConcern asks to read at, and its level.
pub fn snapshot_of(cx: &Cx) -> Res<(Option<u64>, String)> {
    let rc = crate::types::bson::opt_doc(cx.body, "readConcern");
    let level = opt_str(rc, "level").unwrap_or("").to_string();
    let at = get(rc, b"atClusterTime").filter(|e| e.t == TS).map(|e| rd64(e.v));
    if let Some(t) = at {
        // (a member that only copies can't write to get there: its primary is asked to)
        if cx.srv.repl.is_none() || cx.srv.db.log.can_write() { txn::reach(&cx.srv.db.log, t, "atClusterTime")? } else { txn::not_ahead(&cx.srv.db.log, t, "atClusterTime")? }
    }
    Ok((at, level))
}

/// The label that tells a driver to run the whole transaction again.
pub fn transient(code: i32) -> bool {
    matches!(code, WRITE_CONFLICT | NO_SUCH_TRANSACTION | LOCK_TIMEOUT | SNAPSHOT_UNAVAILABLE | PREPARED_TRANSACTION_IN_PROGRESS | MIGRATION_CONFLICT | SNAPSHOT_TOO_OLD | STALE_CONFIG | STALE_EPOCH) || retriable(code) && code != INTERNAL_TRANSACTION_NOT_SUPPORTED
}
/// Errors of a moment, after which the same may well succeed.
pub fn retriable(code: i32) -> bool {
    matches!(
        code,
        HOST_UNREACHABLE | HOST_NOT_FOUND | NETWORK_TIMEOUT | SHUTDOWN_IN_PROGRESS | READ_CONCERN_MAJORITY_NOT_AVAILABLE_YET | STEPPED_DOWN | EXCEEDED_TIME_LIMIT
            | CONNECTION_POOL_EXPIRED | INTERNAL_TRANSACTION_NOT_SUPPORTED | CONNECTION_ERROR | RESOURCE_EXHAUSTED
            | MIGRATION_BLOCKING_OPERATION_COORDINATOR_CLEANING_UP | POOLED_CONNECTION_ACQUISITION_EXCEEDED_TIME_LIMIT | UPDATES_STILL_PENDING
            | INTERRUPTED_DUE_TO_RESHARDING_CRITICAL_SECTION | INGRESS_REQUEST_RATE_LIMIT_EXCEEDED | INTERRUPTED_DUE_TO_ADD_SHARD
            | INTERRUPTED_DUE_TO_TIMESERIES_UPGRADE_DOWNGRADE | PRIMARY_ONLY_SERVICE_INITIALIZING | NODE_IN_STEP_DOWN_PERIOD | 512 | QUERY_MEMORY_LIMIT_EXCEEDED
            | SOCKET_EXCEPTION | NOT_PRIMARY | INTERRUPTED_AT_SHUTDOWN | INTERRUPTED_DUE_TO_REPL_STATE_CHANGE | NOT_PRIMARY_NO_SECONDARY_OK | NOT_READY
            | BACKUP_CURSOR_OPEN_CONFLICT_WITH_CHECKPOINT | RETRIABLE_REMOTE_COMMAND_FAILURE | INTERRUPTED_DUE_TO_FCV_CHANGE
    )
}
/// The server had too much to do.
pub fn overloaded(code: i32) -> bool {
    matches!(
        code,
        ADMISSION_QUEUE_OVERFLOW | RATE_LIMIT_EXCEEDED | POOLED_CONNECTION_ACQUISITION_REJECTED | INGRESS_REQUEST_RATE_LIMIT_EXCEEDED
            | INTERRUPTED_DUE_TO_OVERLOAD | SEARCH_REQUEST_REJECTED_DUE_TO_OVERLOAD | 512 | QUERY_MEMORY_LIMIT_EXCEEDED | SEARCH_REQUEST_CANCELED_DUE_TO_OVERLOAD
    )
}
