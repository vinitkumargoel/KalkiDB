//! Commands about the files: fsync, its lock against writes, and compact.
use crate::types::bson::*;
use crate::commands::cmd::Cx;
use crate::base::err::*;
use crate::storage::gate;
use crate::commands::state;
use std::time::Duration;

pub(super) fn fsync(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    if let Some(e) = get(cx.body, b"lock").filter(|e| !e.is_nullish() && e.t != BOOL && !e.is_num()) {
        return err(TYPE, format!("BSON field 'fsync.lock' is the wrong type '{}', expected types '[int, decimal, double, bool, long]'", type_name(e.t)));
    }
    let most = get(cx.body, b"fsyncLockAcquisitionTimeoutMillis").filter(|e| !e.is_nullish());
    if let Some(e) = most.filter(|e| e.t != I32) {
        return err(TYPE, format!("BSON field 'fsync.fsyncLockAcquisitionTimeoutMillis' is the wrong type '{}', expected type 'int'", type_name(e.t)));
    }
    if !get(cx.body, b"lock").is_some_and(|e| e.truthy()) {
        cx.srv.db.log.sync();
        o.i32("numFiles", 1);
        return Ok(());
    }
    let most = most.and_then(|e| e.as_i64()).unwrap_or(90_000);
    let n = gate::close(&cx.srv.db, (most > 0).then(|| Duration::from_millis(most as u64)))?;
    state::hold(true);
    cx.srv.db.log.sync();
    if n == 1 {
        crate::base::report::say('I', "COMMAND", "fsync: locked against writes");
    }
    o.str("info", "now locked against writes, use db.fsyncUnlock() to unlock");
    o.i64("lockCount", n as i64);
    o.str("seeAlso", "http://dochub.mongodb.org/core/fsynccommand");
    Ok(())
}
pub(super) fn fsync_unlock(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let Some(n) = gate::open() else { return err(ILLEGAL_OPERATION, "fsyncUnlock called when not locked") };
    if n == 0 {
        state::hold(false);
        crate::base::report::say('I', "COMMAND", "fsync: unlocked");
        cx.srv.ring();
    }
    o.str("info", "fsyncUnlock completed");
    o.i64("lockCount", n as i64);
    Ok(())
}
pub(super) fn compact(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    cx.fields(&[("force", "b"), ("dryRun", "b"), ("freeSpaceTargetMB", "n")])?;
    if get(cx.body, b"freeSpaceTargetMB").is_some_and(|t| t.is_num() && t.whole() < 1) {
        return bad(format!("BSON field 'freeSpaceTargetMB' value must be >= 1, actual value '{}'", opt_int(cx.body, "freeSpaceTargetMB", 0)));
    }
    if cx.srv.db.coll(&cx.ns()?)?.is_none() {
        return err(NS_NOT_FOUND, "collection does not exist");
    }
    if opt_bool(cx.body, "dryRun", false) {
        o.int("estimatedBytesFreed", 0);
        return Ok(());
    }
    let before = cx.srv.db.log.usage(&[]).0;
    cx.srv.db.tidy()?;
    o.int("bytesFreed", before.saturating_sub(cx.srv.db.log.usage(&[]).0) as i64);
    Ok(())
}
