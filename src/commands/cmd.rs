//! From a message to its reply: taking it apart (wire), running the command (dispatch), and the commands that read and write
//! documents. Those that administer are in the other files of this folder.
mod access;
mod admit;
mod aggregate;
mod args;
pub mod buckets;
mod connection;
mod context;
mod count;
mod cursors;
mod dispatch;
mod find;
mod insert;
mod instance;
mod modify;
mod reply;
mod statements;
mod wire;
mod writes;

use crate::base::err::*;
use crate::commands::{bulk, explain};
use crate::commands::table::{AtRouter, Command, ENDS_TXN, ENDS_WITH_CLIENT, IN_TXN, NO_DISK, BUCKETS, Need, OnSecondary, Op, QUIET, RAW, READS, RETRYABLE, STABLE, Sort, URGENT, UUID, UUID_FIRST, WRITES, row};
pub use aggregate::{exact_out, may_modify, may_run, may_upsert, open_agg, reads};
pub use args::{by_id, collate, collation, generic, hint, known, natural, sort};
pub use connection::Session;
pub use statements::{LIST, LONG_LIST};
pub use wire::MAX_STRANGER;
pub use context::{Cx, MAX_WRITES, shown};
pub use cursors::{Kind, end_idle, open_cursor};
pub use dispatch::Outcome;
pub use insert::{insert_all, no_series_in_txn};
pub use crate::storage::admit::{fit, ready};
pub use find::{find_query, projection};
pub use instance::{OpInfo, Server, Who};
pub use reply::write_error;
pub use wire::{EXHAUST, MORE_TO_COME, handle, large, name_of, only_reads, pack};
pub use writes::{Names, delete_one, explained, may_write, modification, no_order, starts_over, statement, supplied, update_one};
#[cfg(feature = "embed")]
pub use wire::{direct, sent};
use aggregate::aggregate;
use cursors::{get_more, kill_cursors};
use find::{count, distinct, find};
use insert::insert;
use modify::find_and_modify;
use writes::{delete, update};

/// Reading and writing documents. The other lists are in the modules that administer.
pub const COMMANDS: &[Command] = &[
    row("find", find, Need::Ns("find"))
        .options(&[
            "filter", "limit", "singleBatch", "batchSize", "projection", "sort", "skip", "hint", "collation", "let", "max", "min", "returnKey",
            "showRecordId", "tailable", "awaitData", "noCursorTimeout", "allowPartialResults", "allowDiskUse", "oplogReplay",
            "includeQueryStatsMetrics", "collectionUUID",
        ])
        .with(READS | IN_TXN | QUIET | NO_DISK | ENDS_WITH_CLIENT | UUID | UUID_FIRST | RAW | BUCKETS | STABLE)
        .secondary(OnSecondary::IfAsked)
        .router(AtRouter::AsksShards)
        .counts(Op::Find, Sort::Read, Some(0)),
    row("insert", insert, Need::Ns("insert"))
        .options(&["documents", "ordered", "bypassDocumentValidation", "bypassEmptyTsReplacement", "stmtIds", "collectionUUID"])
        .with(WRITES | RETRYABLE | IN_TXN | UUID | RAW | BUCKETS | STABLE)
        .secondary(OnSecondary::Refuses)
        .router(AtRouter::AsksShards)
        .counts(Op::Insert, Sort::Write, Some(2)),
    row("update", update, Need::Ns("update"))
        .options(&["updates", "ordered", "bypassDocumentValidation", "bypassEmptyTsReplacement", "stmtIds", "let", "collectionUUID"])
        .with(WRITES | RETRYABLE | IN_TXN | UUID | RAW | STABLE)
        .secondary(OnSecondary::Refuses)
        .router(AtRouter::AsksShards)
        .counts(Op::Update, Sort::Write, Some(3)),
    row("delete", delete, Need::Ns("remove"))
        .options(&["deletes", "ordered", "bypassDocumentValidation", "bypassEmptyTsReplacement", "stmtIds", "let", "collectionUUID"])
        .with(WRITES | RETRYABLE | IN_TXN | UUID | RAW | STABLE)
        .secondary(OnSecondary::Refuses)
        .router(AtRouter::AsksShards)
        .counts(Op::Delete, Sort::Write, Some(4)),
    row("getMore", get_more, Need::Signed)
        .options(&["collection", "batchSize", "includeQueryStatsMetrics", "term", "lastKnownCommittedOpTime"])
        .with(READS | IN_TXN | QUIET | NO_DISK | ENDS_WITH_CLIENT | RAW | BUCKETS | STABLE)
        .router(AtRouter::Runs)
        .counts(Op::GetMore, Sort::Read, Some(1)),
    row("bulkWrite", bulk::bulk_write, Need::Signed)
        .options(&["ops", "nsInfo", "ordered", "errorsOnly", "cursor", "let", "bypassDocumentValidation", "bypassEmptyTsReplacement", "stmtIds"])
        .with(WRITES | RETRYABLE | IN_TXN | RAW | STABLE)
        .secondary(OnSecondary::Refuses)
        .router(AtRouter::Runs)
        .counts(Op::Other, Sort::Write, None),
    row("aggregate", aggregate, Need::Signed)
        .options(&[
            "pipeline", "includeQueryStatsMetrics", "cursor", "allowDiskUse", "hint", "collation", "let", "explain", "bypassDocumentValidation",
            "collectionUUID",
        ])
        .with(WRITES | READS | IN_TXN | QUIET | NO_DISK | ENDS_WITH_CLIENT | UUID | UUID_FIRST | RAW | BUCKETS | STABLE)
        .secondary(OnSecondary::IfAsked)
        .router(AtRouter::AsksShards)
        .counts(Op::Aggregate, Sort::Read, Some(5)),
    row("mapReduce", crate::commands::mapreduce::run, Need::Signed)
        .alias(&["mapreduce"])
        .pooled()
        .options(&["map", "reduce", "out", "query", "sort", "collation", "limit", "finalize", "scope", "jsMode", "verbose", "bypassDocumentValidation"])
        .with(WRITES)
        .secondary(OnSecondary::IfAsked)
        .router(AtRouter::AsksShards)
        .usage(8),
    row("findAndModify", find_and_modify, Need::Ns("find"))
        .alias(&["findandmodify"])
        .options(&[
            "query", "update", "remove", "sort", "new", "fields", "upsert", "arrayFilters", "hint", "collation", "let",
            "bypassDocumentValidation", "bypassEmptyTsReplacement",
        ])
        .with(WRITES | RETRYABLE | IN_TXN | RAW | STABLE)
        .secondary(OnSecondary::Refuses)
        .router(AtRouter::AsksShards)
        .counts(Op::Other, Sort::Write, Some(6)),
    row("count", count, Need::Ns("find"))
        .options(&["query", "includeQueryStatsMetrics", "limit", "skip", "hint", "collation", "fields"])
        .with(READS | QUIET | NO_DISK | ENDS_WITH_CLIENT | RAW | BUCKETS | STABLE)
        .secondary(OnSecondary::IfAsked)
        .router(AtRouter::AsksShards)
        .counts(Op::Other, Sort::Read, Some(5)),
    row("distinct", distinct, Need::Ns("find"))
        .options(&["key", "includeQueryStatsMetrics", "query", "collation", "hint"])
        .with(READS | IN_TXN | QUIET | NO_DISK | ENDS_WITH_CLIENT | RAW | BUCKETS)
        .secondary(OnSecondary::IfAsked)
        .router(AtRouter::AsksShards)
        .counts(Op::Other, Sort::Read, Some(5)),
    row("killCursors", kill_cursors, Need::Signed).options(&["cursors"]).with(IN_TXN | QUIET | RAW | BUCKETS | STABLE).router(AtRouter::Runs).usage(7),
    row("commitTransaction", end_txn, Need::Signed)
        .options(&["txnRetryCounter", "recoveryToken"])
        .with(WRITES | IN_TXN | ENDS_TXN | URGENT | STABLE)
        .secondary(OnSecondary::Refuses)
        .router(AtRouter::AsksShards),
    row("abortTransaction", end_txn, Need::Signed)
        .options(&["txnRetryCounter", "recoveryToken"])
        .with(WRITES | IN_TXN | ENDS_TXN | URGENT | STABLE)
        .secondary(OnSecondary::Refuses)
        .router(AtRouter::AsksShards),
    row("explain", explain::explain, Need::Signed)
        .pooled()
        .options(&["verbosity"])
        .with(READS | ENDS_WITH_CLIENT | RAW | STABLE)
        .secondary(OnSecondary::IfAsked)
        .router(AtRouter::AsksShards)
        .usage(8),
];
fn end_txn(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let Some(h) = &mut cx.held else { return err(ILLEGAL_OPERATION, crate::base::report::no_set("Transaction numbers are only allowed on a replica set member or mongos")) };
    if cx.name == "abortTransaction" { h.rollback() } else { h.commit().map(|_| ()) }
}
