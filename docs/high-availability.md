# Keeping going when a server fails

A replica set keeps the same data on several servers. When one fails, another takes over by itself. This page says how to set one up so that it holds,
what happens in each kind of failure, and what is left for you. [replication.md](replication.md) says how it works inside.

## Setting it up

- **Three servers on three machines,** in three zones of a data centre or cloud if you can. A set goes on as long as more than half of its members do: with three, one
  may fail, with five, two. Two servers are no safer than one for writes, because neither goes on alone.
- **Start each with** `--replSet rs0 --keyFile <file>` and TLS, then run `rs.initiate()` once, on one of them.
- **Name every member in the connection string:** `mongodb://a,b,c/?replicaSet=rs0`. The driver then finds the new primary by itself, and with retryable writes, which
  drivers use unless told otherwise, most programs notice only a pause.
- **Keep `w: "majority"`,** which is the default. What it confirms survives the loss of any one of three servers. Writes with `w: 1` can be undone by a failover.
- **Have the server started again when it ends** (`Restart=always` in systemd, `restart: always` in Docker): it brings itself up to date.
- **Make [backups](backups.md) as well.** A replica set copies mistakes too: what is deleted on one is deleted on all.

## What happens when

Times are for three members at the default settings.

| Failure | What the set does | What you do |
| --- | --- | --- |
| **The server is stopped** or updated | hands over first; writes pause for less than 0.1 s | |
| **The process crashes,** the machine still answers | the others notice that nobody listens there and elect a new primary, in about a second | |
| **The machine or its network is gone** | the others wait for 10 seconds, as the silence may be short, then elect. `settings.electionTimeoutMillis` changes that | replace the machine |
| **The disk stops answering,** without an error | after 10 to 13 seconds without a finished write, of data or of stored files, the primary hands over and cuts its connections, so that clients move on. Until the disk answers it is `RECOVERING`. If the write hangs where nothing goes on without it, the server ends itself instead | look at the disk |
| **The primary's disk is full** | after the election timeout (10 seconds as it is) it hands over to a member that has room. It stays `SECONDARY`, can't apply changes, and after about half a minute refuses S3. With no member that has room it stays primary, takes deletes and refuses other writes | make room |
| **The disk gives errors** | the server ends, and the others go on as after a crash | replace the disk |
| **Half of the network is cut off** | the side with the majority goes on. A primary on the other side steps down; what it had not confirmed is undone and saved under `rollback/` | |
| **Others can't reach the primary,** but it still reaches them | once a majority of the members says so, it hands over, as clients would not reach it either | look at firewalls and at the addresses in `rs.conf()` |
| **A member was away for hours** | the others keep the log it needs, up to 8 GB more than `--oplogSize` and only while their disks have room. It catches up | |
| **It was away for longer than that** | it copies everything again by itself | |
| **A data file is damaged** | the member copies everything again and moves its old files to `before-first-copy-<time>` in its folder. A primary hands over first | delete that folder when you don't need it |
| **The network breaks during a first copy** | the copy goes on where it was, if the connection is back within the time it had taken so far (15 seconds to 9 minutes). Otherwise it begins again | |
| **A new member never comes up** | it counts only once it has the data, so it can't cost the set its majority | |
| **Most members are lost** | the rest answer reads, but take no writes: they can't know what the others confirmed | [recovery.md](recovery.md#lost-members) |

## Changing the members

- **One vote at a time.** Add or remove one member with a vote, or give one a new address, and wait for it before the next. A new address is fine when the same server answers at the old and at the new one.
  When another server is behind it, that one counts once it has the data.
- **A change that would leave nobody who could be primary** is refused, and the answer says why.
- **With an arbiter** among three members, a majority can't confirm writes while one of the two with data is away. So writes that say nothing about it are confirmed by one member. To have it otherwise, say how far
  writes have to get. An arbiter is added to a set that runs only after that: `db.adminCommand({setDefaultRWConcern: 1, defaultWriteConcern: {w: 1}})`, or `w: "majority"`.

## Copying again by itself

A member gives up its own data only when all of this holds: the set has a primary that it can reach and whose files are not damaged, and no reachable member's log can still help.
For damage found while it runs, a majority must be healthy without it, so that writes go on meanwhile.

It deletes its old files only if it has never been primary since its last copy, because then others have everything that is in them. Otherwise it moves them aside. That
needs room for both; without it, the member says so in its log and waits for you. Such folders are never deleted by the server.

`--setParameter resyncAutomatically=false`, or the same with `setParameter` while it runs, turns this off. The member then stays in `RECOVERING`, or does not start, until somebody empties its
folder.

## Watching it

- `rs.status()`, or **Replication** in the [dashboard](dashboard.md), shows each member, its state and how far it is behind.
- **Tell somebody** when a member is not `PRIMARY` or `SECONDARY` for more than some minutes, when one falls behind by more than some seconds, and when a disk is nearly full. The server
  sends no alerts itself.
- **Try it.** Stop the primary at a quiet hour, with your application running, before a failure does it for you.

## Not covered

- **No failover between regions without a majority.** With two sites, the set can't tell a lost site from a cut line. Put a third member, or an arbiter, somewhere else.
- **Many megabytes of files on their way to the disk** get more time: a second for every 8 MB, so that a slow disk is not taken for one that hangs.
- **A disk that hangs only for reads** is not noticed, as long as writes to it finish.
- **While a set updates from an older version,** add no members until all of them run this one: older versions don't know members that do not count yet.
