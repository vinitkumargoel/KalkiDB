# Backups, and what to do after a disaster

Each of these was tried in a test that did the damage first. Times are for a million documents (1 GB, two more indexes) on 4 cores.

## Backups

| | How | Time |
| --- | --- | --- |
| **One server or a set, with the tools** | `mongodump --oplog --gzip --archive=file`, and back with `mongorestore --gzip --archive=file --oplogReplay` | 5 s, 13 s |
| **By copying files** | `db.fsyncLock()`, copy the data folder, `db.fsyncUnlock()`. Start a server on the copy | under 1 s, 1 s |

- `--oplog` needs `--replSet`, which works with one member too. Without it a backup made while others write can hold half of what they did at one moment.
- A copy of the files without the lock may not start, or lack documents.
- Restore a backup now and then to see that it works. `mongorestore --dryRun` does not notice a damaged archive.
- A backup of a sharded cluster needs the config servers and all shards from the same time, with the balancer stopped. Config servers that are older than their
  shards do not know where pieces have gone since: documents are then missing from answers or come twice, and nothing warns of it.

## Undoing a mistake

Something was dropped, deleted or overwritten, and there is a backup from before. This needs `--replSet`, and an oplog that goes back to the backup:

1. Dump the oplog from the time of the backup on: `mongodump -d local -c oplog.rs --query '{"ts": {"$gt": {"$timestamp": {"t": 1767225600, "i": 1}}}}'`.
2. Find the mistake in it, for instance with `bsondump`, and note its `ts`.
3. Restore the backup on another server. Then replay up to the mistake: `mongorestore --oplogReplay --oplogLimit <t>:<i> --oplogFile oplog.rs.bson <empty folder>`.

A member with `secondaryDelaySecs` and priority 0 still has what the others dropped a moment ago, without any of this.

## Damaged files

Every record has a checksum. The server checks them all at a start, `validate` does so while it runs, and so do the cleaner and the copy to a new member, so that
damage does not spread. When it finds some, the log or the answer of `validate` names the file.

**In a replica set,** stop the damaged member, empty its folder and start it. It copies everything from the others.

**With a backup,** restore it.

**With neither,** save a copy of the folder and run `sandpiperdb --dbpath <folder> --repair`. It keeps every document whose record is sound and says what it left
out. The damaged bytes stay beside the data in files that begin with `damaged-`. A lost or damaged `catalog` comes back from its copy, a lost `list` from the
files that are there. Two things to know:

- Where a file is lost with newer changes in it, older versions of its documents come back, and deleted ones too. The server says which files are missing.
- Without both `catalog` and `catalog.copy` nothing says what the data belongs to, and it cannot be repaired.

**The files were deleted, but the server still runs:** do not stop it. `mongodump` still gets everything out.

## Lost members

- **Fewer than half are lost:** nothing to do but start new ones with the same names. They fill themselves, a gigabyte in 3 seconds.
- **Most are lost:** on a survivor, `cfg = rs.conf()`, take the lost ones out of `cfg.members`, then `rs.reconfig(cfg, {force: true})`. Add new ones back one at a
  time. Writes that a majority had confirmed are there only if this survivor had them.
- **A backup from before the oplog's start** is of no use for a member: it says so. Empty its folder instead.
- **What a member had to undo** after a failover is in its folder under `rollback/`, as BSON.

## Access

- **The administrator's password is lost:** start the server without `--auth` on an address that nobody else reaches, set a new one with `updateUser`, and start it again with `--auth`.
- **The key file is lost:** give all members a new one and restart them.
- **The certificate has expired:** replace the file and run `db.adminCommand({rotateCertificates: 1})`. No restart is needed.

## A clock that is wrong

A clock that jumps ahead ends the life of every document with an expiry date. Set `ttlMonitorEnabled` to false before you start a server on a machine whose clock you doubt.
