---
title: Replica sets
description: "Set up a replica set of three servers, so documents and S3 files are on several machines and another takes over in a failure."
seo: "Set up a replica set with failover | KalkiDB"
group: Run it
order: 43
---

A replica set is several servers, called members, that hold the same data: documents and stored files. One member is the primary and takes the writes. The others (secondaries) copy it, and elect a new primary when it is gone. A set goes on as long as more than half of its members do, so take three on three machines. Two are no safer than one for writes.

A set of a single member makes sense too: [transactions](transactions.md), [change streams](change-streams.md) and going back to any moment with [`--backupTo`](backups.md) need one.

## Set one up

1. Make a key file, the same for all members, by which they know each other. It turns on `--auth`:

   ```bash
   openssl rand -base64 756 > kalkidb.key
   chmod 400 kalkidb.key
   ```

2. Start each member on its own machine:

   ```bash
   kalkidb --dbpath /data --replSet rs0 --keyFile kalkidb.key --bind_ip 0.0.0.0
   ```

3. Open a shell on one of them (`kalkidb shell`) and run this once. It answers `ok: 1`. Use names that the members **and** your applications can reach:

   ```js
   rs.initiate({ _id: "rs0", members: [
     { _id: 0, host: "a.example.com:27017" },
     { _id: 1, host: "b.example.com:27017" },
     { _id: 2, host: "c.example.com:27017" },
   ] })
   ```

4. [Make the first user](security.md#make-the-first-user) on the primary. The others copy it.

Check that it worked: after a few seconds, `rs.status()` (signed in) lists one member as `PRIMARY` and the others as `SECONDARY`.

Connect with all names, and the driver finds the primary by itself:

```text
mongodb://app:…@a.example.com,b.example.com,c.example.com/shop?replicaSet=rs0&authSource=admin
```

Between machines, use TLS as well: `--tlsMode requireTLS` with `--tlsClusterFile` for the members.

## What happens when a member fails

| Failure | What the set does |
| --- | --- |
| The primary is stopped or updated | it hands over first. Writes pause for less than 0.1 s |
| Its process crashes | the others elect a new one in about a second |
| Its machine or network is gone | they wait 10 seconds, then elect |
| Its disk hangs or is full | it hands over to another member |
| A member was away | it catches up by itself, or copies everything again |
| Its files are damaged | it copies everything again from the others |
| Most members are gone | the rest answer reads only. [What to do](recovery.md#most-members-are-lost) |

## Add, remove and check members

```js
rs.status()                                    // who is who, and how far behind
rs.conf()
rs.add("d.example.com:27017")                  // starts empty and copies everything
rs.addArb("e.example.com:27017")               // votes, but keeps no data
rs.remove("d.example.com:27017")
rs.stepDown()                                  // the primary hands over
```

A member's `priority` says how much it wants to be primary; 0 means never. With `secondaryDelaySecs`, a member of priority 0 stays behind on purpose, and still has what the others dropped a moment ago.

A member that was away is caught up from the log of changes, which keeps `--oplogSize` megabytes (990 by default), and up to 8 GB more for a member that is away, while the disks have room. One that was away longer, or whose files are damaged, copies everything again by itself. `--setParameter resyncAutomatically=false` turns that off.

`settings.electionTimeoutMillis` in `rs.conf()` changes how long the others wait for a silent machine (10 seconds).

## Read and write safely

- **`w: "majority"`** is the default. What it confirms survives the loss of any one of three servers.
- **`w: 1`** is faster, but a failover can undo such a write. Undone writes are saved under `rollback/` in the data directory.
- **`j: true`** waits for the disk, for writes that must survive a power cut.
- **Reading from secondaries** (`readPreference=secondaryPreferred`) may give data that is a little old.

## Replicate stored files (S3)

Start **every** member with `--s3`, for example `--s3 0.0.0.0:31017`. An upload is answered when most members have the file on disk.

- **Send uploads to the primary.** The others refuse them with the status 503 and name it. They answer downloads, perhaps a little behind.
- **S3 programs don't find the primary by themselves,** unlike database drivers. After a failover, point their uploads at the new one, or let a proxy in front do it.
- **A new member** copies the database first, then the files. `rs.status().files` shows how many it still lacks.
- **A member cut off from the primary** refuses S3 requests with 503 after about half a minute, so that it never serves what was closed or deleted meanwhile.

## Look after the set

- Let the system start a server again when it ends: `Restart=always` in systemd, `restart: unless-stopped` in Docker.
- Watch `rs.status()`, or **Replication** in the dashboard. The server sends no alerts itself.
- Try it: stop the primary at a quiet hour, before a failure does.
- Make [backups](backups.md) as well. A replica set copies mistakes, too.

## Arbiters and two sites

An arbiter votes but keeps no data. It lets a set of two data members elect a primary, but with one of them down, writes that ask for a majority wait. With two sites, a set can't tell a lost site from a cut line, so put a third member or an arbiter in a third place.

A MongoDB server can't be a member of a KalkiDB set, nor the other way round.

Next: [back up](backups.md) the set, and [watch it](monitoring.md).
