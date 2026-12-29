pub mod config;
pub mod member;
pub mod pull;
pub mod repl;
pub mod replay;
use crate::commands::table::{Command, Need, OnSecondary, row, QUIET, URGENT, WRITES};

/// The commands of this folder.
pub const COMMANDS: &[Command] = &[
    row("replSetGetStatus", repl::status, Need::Cluster("replSetGetStatus")).with(URGENT),
    row("replSetInitiate", repl::initiate, Need::Cluster("replSetConfigure")).pooled(),
    row("replSetReconfig", repl::reconfig, Need::Cluster("replSetConfigure")).pooled(),
    row("replSetGetConfig", repl::get_config, Need::Cluster("replSetGetConfig")),
    row("replSetStepDown", repl::stepdown, Need::Cluster("replSetStateChange")).pooled(),
    row("replSetStepUp", repl::stepup, Need::Cluster("replSetStateChange")).pooled(),
    row("replSetFreeze", repl::freeze, Need::Cluster("replSetStateChange")),
    row("replSetMaintenance", repl::maintenance, Need::Cluster("replSetStateChange")),
    row("replSetSyncFrom", repl::sync_from, Need::Cluster("replSetStateChange")),
    row("replSetAbortPrimaryCatchUp", repl::abort_catch_up, Need::Cluster("replSetStateChange")),
    row("replSetResizeOplog", repl::resize_oplog, Need::Cluster("replSetResizeOplog")),
    row("replSetGetRBID", repl::rollback_id, Need::Cluster("internal")),
    row("replSetHeartbeat", member::heartbeat, Need::Cluster("internal")).with(QUIET),
    row("replSetRequestVotes", member::request_votes, Need::Cluster("internal")),
    row("replSetUpdatePosition", member::update_position, Need::Cluster("internal")).with(QUIET),
    row("_pullRecords", pull::pull, Need::Cluster("internal")).with(QUIET),
    row("_commonRecord", pull::common, Need::Cluster("internal")).pooled(),
    row("_copyData", pull::copy, Need::Cluster("internal")).pooled().with(QUIET),
    row("appendOplogNote", repl::note, Need::Cluster("appendOplogNote")).pooled().with(WRITES).secondary(OnSecondary::Refuses),
    row("_isSelf", repl::is_self, Need::None),
];
