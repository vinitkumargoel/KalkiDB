---
title: When something breaks
description: Damaged files, lost members, a lost password, a full disk, and what to do first.
group: Run it
order: 42
---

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

## The disk is full

New documents are refused, while reading and deleting go on. Delete something, or make the disk larger, and writes work again after a few seconds. What usually helps:

- Delete backups made with `createBackup` that you have copied elsewhere. They keep old data on the disk.
- Start with [`--compress`](performance.md#save-disk-space).
- Bring back members of the replica set that are down, or remove them from it. The others keep the log for them.

## Memory is full

Error 146 means that the indexes have reached their limit. [Drop indexes that nobody uses](indexes.md#see-whether-it-is-used), or give the machine more memory.

## Most members are lost

The rest answer reads but take no writes. On a member that is left:

```js
cfg = rs.conf()
cfg.members = cfg.members.filter((m) => m.host == "a.example.com:27017")
rs.reconfig(cfg, { force: true })
```

Then add new members one at a time. Writes that a majority had confirmed are there only if this member had them.

## A lost password

Start the server without `--auth`, on this machine only, and set a new one:

```bash
kalkidb shell admin --eval 'db.changeUserPassword("admin", passwordPrompt())'
```

Then start it again with `--auth`.

## The files were deleted while the server runs

Don't stop it. It goes on answering reads, so `mongodump` still gets everything out.

## Send the log to someone

[`kalkidb logs`](monitoring.md#send-the-log-to-someone) puts everything of a time frame into one file, without values of documents.
