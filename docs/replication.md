# Transactions and replication: how they work

Everything here exists only with `--replSet`, as in MongoDB. A single server without it takes one branch per write for it
and no memory.

## The log is the oplog

The data files are one append-only log, and every write already puts the new document there. Members of a replica set need the
same information again, so it is not written twice: a record carries a short trailer behind its document that says when and by
what it was written. `local.oplog.rs` is a view that turns these records into MongoDB's oplog entries.

- **Trailer:** optime (8 bytes: seconds, counter), term, wall time, kind of operation, and when present the session, transaction
  number, statement number, the changes an update made, and a pre-image. A document knows its own length, so readers of
  documents never see the trailer.
- **Optimes** are given out while the end of the log is locked, so the order of the log is the order of optimes and a reader never
  meets a gap.
- **Records without a trailer** are copies the cleaner moved. They are not in the oplog.
- **Catalog changes** are records too: MongoDB's command for the oplog, and the catalog entry it led to for other members.
- **Size:** the cleaner leaves the newest `--oplogSize` megabytes of segments alone. That is the oplog.

## Transactions

- A transaction reads as of one optime, the snapshot. Its own writes stay in memory, in an overlay per collection.
- While a snapshot is open, each write also notes which record it replaced and when (`Data::past`). Old versions are still in the log,
  so this costs a few bytes, and it is dropped when the last snapshot that needs it closes.
- A read inside a snapshot uses the ordinary plan for records that have not changed since, then looks at the changed ones one by one.
- A record a transaction has written is claimed. Another transaction that wants it, or that finds it changed since its snapshot, fails at once
  with `WriteConflict`; a write outside any transaction waits until the claim is gone. Keys of unique indexes are claimed as well.
- So commit cannot fail on data. It locks the collections in the order of their ids and appends all records in one go.
  Each segment header says whether it starts inside such a group, so recovery can tell a group that was cut short and drops it whole.

## Change streams and the readable oplog

- `local.oplog.rs` is not stored. A read of it walks the log and writes each record or group as the entry MongoDB would show.
- A change stream walks the same log up to the commit point. A resume token holds the optime and the place within its transaction, so it stays
  good across restarts and on other members, for as long as the log goes back.
- An update records which paths its operators wrote to, so that `updateDescription` names them as MongoDB does.
- A reader that waits costs nothing until a write arrives: its connection sleeps, and the write that makes something safe rings it.
- Record numbers in capped collections only go up (and begin again at 0 after 4 billion), so a tailable cursor's place is the last number it saw.

## Replication

- One member is primary. The others ask it (or each other) for records after their own last optime, and append them with the same collection and record
  numbers. Elections follow Raft with MongoDB's additions: terms, priorities, votes, dry runs, step-down, catch-up.
- A record is **committed** once a majority of voting members has it on disk and it, or a later one, was written in the current term.
- **Rollback:** a member whose newest records were never committed cuts its log at the last common optime and reads it again
  as at a start. For that, a cleaned segment is deleted only once the copies made from it are committed, and older catalogs are kept as long.
  What was cut is saved under `rollback/`, as MongoDB does.
- **First sync:** the new member copies every document while writes go on, then the log since the copy began. Records say which version of which record
  they are, so applying some twice does no harm.

## What must always hold

1. A write answered with `w: "majority"` is on every later primary.
2. A member never votes twice in a term, and never forgets a vote (on disk before the answer).
3. The log of a member is a prefix of the primary's log up to its last common optime, in the same order.
4. A transaction is visible as a whole or not at all: to snapshots, to secondaries, after a crash and after a rollback.
5. A segment is deleted only if no snapshot, no uncommitted copy and no first sync still needs it.

## Not the same as MongoDB

- Each document of an insert or a delete of many has its own entry and `clusterTime`. MongoDB puts them into one `applyOps` entry.
- An index is one `createIndexes` entry, without the `startIndexBuild` and `commitIndexBuild` around it.
- Members talk to each other in their own way. A set cannot mix `mongod` and sandpiperdb.
