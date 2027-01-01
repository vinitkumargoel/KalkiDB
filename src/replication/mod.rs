//! Replica sets. What a member knows is one `State` behind one lock, and each thread that runs for as long as the server does has one task:
//!
//! - `look`: takes up configurations, stands for election, and hands over (`election`, `membership`, `handover`, `health`).
//! - `pull`: copies records from another member and makes their changes (`replay`), goes back (`rollback`), or copies everything (`first_copy`, `copied`).
//! - `report`: tells that member how far this one has got. The primary works out what a majority has (`progress`).
//! - `heartbeat`: one thread for each of the others.
//! - `files`: fetches the content of stored files that this member lacks.
//! - `health::watch`: ends the server if its disk hangs.
//!
//! Commands of clients and of other members come in on the server's own threads: `commands`, `status`, `serve`.
use crate::commands::table::{Command, Need, OnSecondary, QUIET, URGENT, WRITES, row};

pub mod files;
mod again;
mod commands;
pub mod config;
mod copied;
mod election;
mod first_copy;
mod handover;
mod health;
mod heartbeat;
mod kept;
mod look;
pub mod member;
mod membership;
mod progress;
pub mod pull;
pub mod records;
pub mod repl;
pub mod replay;
mod report;
pub mod role;
mod rollback;
pub mod serve;
mod state;
mod status;

/// The commands of this folder.
pub const COMMANDS: &[Command] = &[
    row("replSetGetStatus", status::status, Need::Cluster("replSetGetStatus")).with(URGENT),
    row("replSetInitiate", membership::initiate, Need::Cluster("replSetConfigure")).pooled(),
    row("replSetReconfig", membership::reconfig, Need::Cluster("replSetConfigure")).pooled(),
    row("replSetGetConfig", membership::get_config, Need::Cluster("replSetGetConfig")),
    row("replSetStepDown", handover::stepdown, Need::Cluster("replSetStateChange")).pooled(),
    row("replSetStepUp", handover::stepup, Need::Cluster("replSetStateChange")).pooled(),
    row("replSetFreeze", commands::freeze, Need::Cluster("replSetStateChange")),
    row("replSetMaintenance", commands::maintenance, Need::Cluster("replSetStateChange")),
    row("replSetSyncFrom", commands::sync_from, Need::Cluster("replSetStateChange")),
    row("replSetAbortPrimaryCatchUp", commands::abort_catch_up, Need::Cluster("replSetStateChange")),
    row("replSetResizeOplog", commands::resize_oplog, Need::Cluster("replSetResizeOplog")),
    row("replSetGetRBID", commands::rollback_id, Need::Cluster("internal")),
    row("replSetHeartbeat", heartbeat::heartbeat, Need::Cluster("internal")).with(QUIET),
    row("replSetRequestVotes", election::request_votes, Need::Cluster("internal")),
    row("replSetUpdatePosition", progress::update_position, Need::Cluster("internal")).with(QUIET),
    row("_pullRecords", serve::pull, Need::Cluster("internal")).with(QUIET),
    row("_filesTake", files::take, Need::Cluster("internal")).pooled().with(QUIET),
    row("_filesDrop", files::told, Need::Cluster("internal")).with(QUIET),
    row("_filesRead", files::give, Need::Cluster("internal")).pooled().with(QUIET),
    row("_commonRecord", serve::common, Need::Cluster("internal")).pooled(),
    row("_copyData", serve::copy, Need::Cluster("internal")).pooled().with(QUIET),
    row("appendOplogNote", commands::note, Need::Cluster("appendOplogNote")).pooled().with(WRITES).secondary(OnSecondary::Refuses),
    row("_isSelf", commands::is_self, Need::Cluster("internal")),
];
