# Backups, and what to do after a disaster

Times are for a million documents (1 GB, two more indexes) on 4 cores.

## Backups

| | How | Time |
| --- | --- | --- |
| **All the time, on another disk or machine, or in S3** | [`--backupTo`](backups.md#saving-all-the-time), and back with `kalkidb restore --from` to any moment of the last days | by itself, 2 s and the time to copy |
| **One server or a set, with the tools** | `mongodump --oplog --gzip --archive=file`, and back with `mongorestore --gzip --archive=file --oplogReplay` | 5 s, 13 s |
| **While it is in use, all at one moment** | [`createBackup`](backups.md). Start a server on a copy of it | milliseconds, 1 s and the time to copy |

- `--oplog` needs `--replSet`, which works with one member too. Without it a backup made while others write can hold half of what they did at one moment.
- Don't just copy the files of a running server: the copy may not start, or lack documents. `createBackup` makes one that does.
- Restore a backup now and then to see that it works. `mongorestore --dryRun` does not notice a damaged archive.
- For a sharded cluster use [`--backupTo`](backups.md#a-sharded-cluster), which brings all of it back to one moment. Any other backup needs the config servers and all shards from the same time, with the balancer stopped. Config servers that are older than their
  shards do not know where pieces have gone since: documents are then missing from answers or come twice, and nothing warns of it.

## Undoing a mistake

Something was dropped, deleted or overwritten, and the server runs with `--backupTo` or there is a backup from before. `kalkidb restore` brings the data back as it was just before the
mistake: [the steps](backups.md#undoing-a-mistake). It needs `--replSet`.

A member with `secondaryDelaySecs` and priority 0 still has what the others dropped a moment ago, without any of this.

## Damaged files

Every record has a checksum. After a crash, and when a file is not the one it was, the server checks them all before it serves anybody. After a normal stop it
starts at once and checks in the background what nobody has checked for a week, 16 MB of it each second at most. `validate` checks while it runs, and so do the cleaner
and the copy to a new member, so that damage does not spread. The file `reached` in the data folder says how far the log was on the disk, so a start after a crash can tell a last write that was cut short, which nobody was
promised, from a file that is damaged, cut or gone: then it refuses to start, and changes nothing. When the server finds damage, the log or the answer of `validate` names the file.

**In a replica set** the damaged member copies everything from the others by itself ([when](high-availability.md#copying-again-by-itself)). If it could not, stop it, empty its folder and start it.

**With a backup,** restore it.

**With neither,** [`--repairTo`](repair.md) saves what can still be read to a new folder and says what was lost. It does not change the damaged one.

**The files were deleted, but the server still runs:** do not stop it. It goes on answering reads and refuses writes with code 39, unless it is a member of a larger set: then it ends, and copies the data from the others at its next start. `mongodump` still gets everything out.

## The whole machine or set is lost

With `--backupTo`, [restore on a new machine](backups.md#the-machine-is-lost): all but the last seconds comes back. Without it, start a server on the last copy you have.

## Lost members

- **Fewer than half are lost:** nothing to do but start new ones with the same names. They fill themselves, a gigabyte in 3 seconds.
- **Most are lost:** on a survivor, `cfg = rs.conf()`, take the lost ones out of `cfg.members`, then `rs.reconfig(cfg, {force: true})`. Add new ones back one at a
  time. Writes that a majority had confirmed are there only if this survivor had them. First make sure that the
  lost ones are switched off: members that were only cut off choose a primary among themselves, and when they can be reached again, one of the two sides loses what it confirmed. Empty the folders of the lost ones before they come back: what they alone had is not part of the set any more.
- **A backup from before the oplog's start** is of no use for a member: it copies everything again.
- **What a member had to undo** after a failover is in its folder under `rollback/`, as BSON.

## Access

- **The administrator's password is lost:** start the server without `--auth` on an address that nobody else reaches, set a new one with `updateUser`, and start it again with `--auth`.
- **The key file is lost:** give all members a new one and restart them.
- **The certificate has expired:** replace the file and run `db.adminCommand({rotateCertificates: 1})`. No restart is needed.

## A clock that is wrong

A clock that jumps ahead ends the life of every document with an expiry date. Set `ttlMonitorEnabled` to false before you start a server on a machine whose clock you doubt.

The oplog keeps its times for good, so it is slower to believe a clock. When that gets more than a day ahead while the server runs, or is more than a month past the last change at a start,
the log of the server says so, and changes are noted without those days for an hour. Set the clock right within that hour, and nothing of it stays.

The folder also remembers what time it has been while the server ran (the date of the file `lock` in it). A server that starts with a clock that is behind that says so and goes on from there.

In a cluster, a server takes no time from another that is more than a year ahead of its own clock. Keep all clocks right with NTP all the same: until a clock that was ahead is set right, reads and writes that have to follow those of that server can wait or fail.
