---
title: When something breaks
description: "Server down? What to do first after a crash, damaged files, a full disk, lost replica set members or a forgotten password."
seo: "Recover a broken database server | KalkiDB"
group: Run it
order: 42
---

Don't delete or move the data directory, and don't delete anything in the backup. To see why a server stopped or won't start, collect its log (this works while it is down):

```bash
kalkidb logs --dbpath /data --last 2h
```

It writes a file `kalkidb-logs-….log` and shows what is in it. Then find your case:

| What happened | Do this |
| --- | --- |
| The server crashed or was killed | start it again. Nothing that was confirmed is lost |
| The power failed | the same. The last 100 ms of writes without `j: true` can be missing |
| The machine is gone | [restore the backup](backups.md#the-machine-is-lost) on a new one |
| Someone deleted the wrong thing | [go back to the moment before](backups.md#undo-a-mistake) |
| It says that a file is damaged | [see below](#damaged-files) |
| The disk is full | [see below](#the-disk-is-full) |
| Most members of a set are gone | [see below](#most-members-are-lost) |
| Nobody knows the password | [see below](#a-lost-password) |
| A stored file is damaged, missing or deleted by mistake | [see below](#stored-files-s3) |
| The key file is lost | give all members a new one and restart them |
| The certificate has expired | replace the file and run `db.adminCommand({ rotateCertificates: 1 })`, with no restart |

## Damaged files

Every record has a checksum. When the server finds damage, it names the file and doesn't start again, because going on could lose more. In this order:

1. **Another member of the replica set has the data:** members copy it by themselves. If one can't, stop it, empty its directory and start it.
2. **You have a backup:** restore it.
3. **Neither:** save what can be read.

```bash
kalkidb --dbpath ./data --repairTo ./repaired
kalkidb --dbpath ./repaired
```

The damaged directory is only read, never changed. Stop the server first. The new one must be empty and needs about as much room as the documents. The repair lists what it couldn't save, on the screen and in `repair.txt`.

| Ends with | |
| --- | --- |
| 0 | nothing was lost |
| 2 | something was lost, or has to be checked |
| 1 | the repair itself failed |

If the catalog is damaged, make your users again, and look at the settings of your buckets.

What the report may say:

| It says | What it means |
| --- | --- |
| the document is damaged and was not saved | no intact version is left, unless you had deleted it later |
| an older version was saved | you have the document as it was before its last change |
| it was deleted, but the document is back | delete it again |
| a second document with this `_id` was left out | an older one came back, and a newer one has its `_id` |
| the index does not fit, and was left out | mostly a unique index: fix the duplicate and create it again |
| the bucket may have older settings | it is private and deletes nothing until you check its settings |

The repaired copy belongs to no replica set. To make a set of it, start it with `--replSet` and a new name.

## The disk is full

New documents are refused, and file uploads get the status 507, while reading and deleting go on. Check with `df -h`. Delete something, or make the disk larger, and writes work again after a few seconds. What usually helps:

- Delete backups made with `createBackup` that you have copied elsewhere. They keep old data on the disk.
- Delete stored files that you don't need, and old versions of them: each version takes its whole room.
- Start with [`--compress`](performance.md#save-disk-space).
- Bring back members of the replica set that are down, or remove them from it. The others keep the log for them.

## Stored files (S3)

`db.serverStatus().files.damaged` says how much is damaged now, and `db.adminCommand({ filesStatus: 1 })` which files.

- **In a replica set** damaged content is fetched again from another member within seconds. There is nothing to do.
- **If no member has the file whole,** the log names it. Store it again, or [restore the backup](backups.md#the-machine-is-lost) into another directory, start a server there with `--auth --s3` on other ports, and copy the file with `aws s3 cp`.
- **A file deleted or replaced by mistake:** in a bucket that keeps [versions](file-buckets.md), it is still there. Otherwise restore to [the moment before](backups.md#undo-a-mistake) and copy it back the same way.

## Error 146: indexes fill the memory

New documents are refused because the indexes have reached their limit. [Drop indexes that nobody uses](indexes.md#see-whether-it-is-used), or give the machine more memory.

## Most members are lost

More than half of the set is gone, so the rest answer reads but take no writes. First try to bring the machines back. If they are gone for good, open a shell on a member that is left (`kalkidb shell -u admin -p`) and list only the members that still run:

```js
cfg = rs.conf()
cfg.members = cfg.members.filter((m) => m.host == "a.example.com:27017")
rs.reconfig(cfg, { force: true })
```

It answers `ok: 1`, and within seconds `rs.status()` shows a `PRIMARY`. Then add new members one at a time, with `rs.add("d.example.com:27017")`, waiting for each to be `SECONDARY`. Writes that a majority had confirmed are there only if this member had them.

## Writes undone after a failover

A primary that was cut off can hold writes that no majority confirmed. When it rejoins, they are undone and saved as BSON under `rollback/` in its data directory. Read them with `bsondump`, and write back what you need. `w: "majority"`, the default, avoids this.

## A clock that is wrong

A clock that jumps ahead ends the life of every document with an expiry date. If you doubt a machine's clock, start the server with `--setParameter ttlMonitorEnabled=false`, fix the clock, and restart it as usual.

## A lost password

**A single server:** stop it, and start it again without `--auth` and without what needs it: `--keyFile`, `--s3`, `--http`, `--mcp` and the `KALKIDB_ROOT_…` variables. Leave out `--bind_ip` too, so that only this machine can reach it. Then set a new password:

```bash
kalkidb shell admin --eval 'db.changeUserPassword("admin", passwordPrompt())'
```

It answers `{ ok: 1 }`. Stop the server and start it with its usual options.

**A replica set:** nothing needs to stop. Whoever can read the key file can sign in as the members do, with the user `__system`. On the primary's machine:

```bash
(umask 077; tr -d ' \t\r\n' < kalkidb.key > system.pw)
kalkidb shell admin -u __system --passwordFile system.pw --authenticationDatabase local \
  --eval 'db.changeUserPassword("admin", passwordPrompt())'
rm system.pw
```

## The data files were deleted while the server runs

Don't stop it. It goes on answering reads, so `mongodump` still gets all documents out, and `aws s3 sync` the stored files if `--s3` is on. (A member of a larger set ends by itself and copies the data from the others at its next start.)

## Send the log to someone

[`kalkidb logs`](monitoring.md#send-the-log-to-someone) puts everything of a time frame into one file, without values of documents. When all is well again, set up [backups](backups.md) and [monitoring](monitoring.md), if they weren't there.
