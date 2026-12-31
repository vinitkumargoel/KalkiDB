---
title: Replica sets
description: Keep the same data on several servers, so that another takes over when one fails.
group: Run it
order: 43
---

One member is the primary and takes the writes. The others copy it, and elect a new one when it is gone. A set goes on as long as more than half of its members do, so take three on three machines. Two are no safer than one for writes.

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

3. On one of them, run this once. Use names that the members **and** your applications can reach:

   ```js
   rs.initiate({ _id: "rs0", members: [
     { _id: 0, host: "a.example.com:27017" },
     { _id: 1, host: "b.example.com:27017" },
     { _id: 2, host: "c.example.com:27017" },
   ] })
   ```

4. [Make the first user](security.md#make-the-first-user) on the primary. The others copy it.

Connect with all names, and the driver finds the primary by itself:

```text
mongodb://app:…@a.example.com,b.example.com,c.example.com/shop?replicaSet=rs0&authSource=admin
```

Between machines, use TLS as well: `--tlsMode requireTLS` with `--tlsClusterFile` for the members.

## What happens when

| Failure | What the set does |
| --- | --- |
| The primary is stopped or updated | it hands over first. Writes pause for less than 0.1 s |
| Its process crashes | the others elect a new one in about a second |
| Its machine or network is gone | they wait 10 seconds, then elect |
| Its disk hangs or is full | it hands over to another member |
| A member was away | it catches up by itself, or copies everything again |
| Its files are damaged | it copies everything again from the others |
| Most members are gone | the rest answer reads only. [What to do](recovery.md#most-members-are-lost) |

## Change it

```js
rs.status()                                    // who is who, and how far behind
rs.conf()
rs.add("d.example.com:27017")                  // starts empty and copies everything
rs.addArb("e.example.com:27017")               // votes, but keeps no data
rs.remove("d.example.com:27017")
rs.stepDown()                                  // the primary hands over
```

A member's `priority` says how much it wants to be primary; 0 means never. With `secondaryDelaySecs`, a member of priority 0 stays behind on purpose, and still has what the others dropped a moment ago.

## Read and write safely

- **`w: "majority"`** is the default. What it confirms survives the loss of any one of three servers.
- **`w: 1`** is faster, but a failover can undo such a write.
- **Reading from secondaries** (`readPreference=secondaryPreferred`) may give data that is a little old.

## Look after it

- Let the system start a server again when it ends: `Restart=always` in systemd, `restart: unless-stopped` in Docker.
- Watch `rs.status()`, or **Replication** in the dashboard. The server sends no alerts itself.
- Try it: stop the primary at a quiet hour, before a failure does.
- Make [backups](backups.md) as well. A replica set copies mistakes, too.

A MongoDB server can't be a member of a KalkiDB set, nor the other way round.
