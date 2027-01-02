# Transactions and replication: how they work

Everything here exists only with `--replSet`, as in MongoDB. A single server without it takes one branch per write for it
and no memory.

## The log is the oplog

The data files are one append-only log, and every write already puts the new document there. Members of a replica set need the
same information again, so it is not written twice: a record carries a short trailer behind its document that says when and by
what it was written. `local.oplog.rs` is a view that turns these records into MongoDB's oplog entries.

- **Trailer:** optime (8 bytes: seconds, counter), term, wall time, kind of operation, and when present the session, transaction
  number, statement number, the changes an update made, and a pre-image or, of a large document, how to take the changes back. A document knows its own length, so readers of
  documents never see the trailer.
- **Optimes** are given out while the end of the log is locked, so the order of the log is the order of optimes and a reader never
  meets a gap.
- **Records without a trailer** are copies the cleaner moved. They are not in the oplog.
- **Catalog changes** are records too: MongoDB's command for the oplog, and the catalog entry it led to for other members. Of a long list of users and roles it has only those that have changed (`people::Change`),
  in segments that say so, as older versions would pass over that.
- **Size:** the cleaner leaves the newest `--oplogSize` megabytes of segments alone. That is the oplog.
  When the disk is nearly full and there is nothing older to clean, the oldest of them go too (`Db::at_worst`), but not what another member has yet to read, nor the last eighth.
  While a new member makes its first copy, the log from where that has got to is kept too, up to 8 GB more. The same goes for members that are down or behind.

## Transactions

- A transaction reads as of one optime, the snapshot. Its own writes stay in memory, in an overlay per collection.
- While a snapshot is open, each write also notes which record it replaced and when (`Data::past`). Old versions are still in the log,
  so this costs a few bytes, and it is dropped when the last snapshot that needs it closes: a few thousand notes at a time, so that
  a long history does not shut the collection while it is forgotten.
- Snapshot reads keep a snapshot open for `minSnapshotHistoryWindowInSeconds`, so that later reads can ask for the same moment. A file lists
  these; a start finds the versions replaced since in the log again. Members tell each other that there are such reads, and then all keep
  snapshots, so a session can go on at the next primary. The first such read in a while waits until the others have heard, and only then chooses its
  time. Without such reads nothing is kept, unless somebody has set `minSnapshotHistoryWindowInSeconds`, at the start or while the server runs: then the past
  is always kept. What only these snapshots need of the log may take twice the size of the oplog, or 2 GB if that is more. Then the older half of them goes, or the files would
  grow by all that is written in 5 minutes, and the next start would read all of it.
- A read inside a snapshot uses the ordinary plan for records that have not changed since, then looks at the changed ones one by one.
- A record a transaction has written is claimed. Another transaction that wants it, or that finds it changed since its snapshot, fails at once
  with `WriteConflict`; a write outside any transaction waits until the claim is gone. Keys of unique indexes are claimed as well.
- So commit cannot fail on data. It locks the collections in the order of their ids and appends all records in one go.
  Each segment header says whether it starts inside such a group, so recovery can tell a group that was cut short and drops it whole.

## Change streams and the readable oplog

- `local.oplog.rs` is not stored. A read of it walks the log and writes each record or group as the entry MongoDB would show.
- A change stream walks the same log up to the commit point. A resume token holds the optime and the place within its transaction, so it stays
  good across restarts and on other members, for as long as the log goes back.
- The operators of an update note what they do while they do it, and the log keeps that, so that `updateDescription` tells it as MongoDB does. Comparing the
  document before and after would miss a write that gives the same value, the items that an array filter took without changing them, and the order of the
  work. Only what a pipeline did is found by comparing, as in MongoDB (`src/language/update/told.rs`).
- A reader that waits costs nothing until a write arrives: its connection sleeps, and the write that makes something safe rings it. New records are read
  once for all change streams (`src/network/news.rs`), and only those look that a record may concern: by its collection or database, by the value of a field that the
  stream's filter asks for (`news/keys.rs`, `src/language/wish.rs`), or all of them after a change of the catalog. The place and the resume token of the others move on when their wait ends. Tailable cursors look when their collection has changed.
- Whoever waits for something else looks after every write: tailable readers of the oplog, and on the servers of a sharded cluster the change streams of routers.
- Record numbers in capped collections only go up (and begin again at 0 after 4 billion), so a tailable cursor's place is the last number it saw.

## Replication

- One member is primary. The others ask it (or each other) for records after their own last optime, and append them with the same collection and record
  numbers. Elections follow Raft with MongoDB's additions: terms, priorities, votes, dry runs, step-down, catch-up.
- A record is **committed** once a majority of voting members has it on disk and it, or a later one, was written in the current term.
- **Rollback:** a member whose newest records were never committed cuts its log at the last common optime and reads it again
  as at a start. For that, a cleaned segment is deleted only once the copies made from it are committed, and older catalogs are kept as long.
  What was cut is saved under `rollback/`, as MongoDB does.
- **First sync:** the new member copies every document while writes go on, then the log since the copy began. Records say which version of which record
  they are, so applying some twice does no harm. It gets the log after every 4 MB of documents or second, and at the end, so that the other
  member need not keep much of it. Copies are asked for one at a time, each when all that came of the log is written: an older copy must not come to lie
  behind a newer record.
  The documents are as they were when the copy ended, so the member can't go back to an earlier place: if the source has to undo changes from
  before that, the member copies everything again by itself.

- **Places** in the log are ordered by term, then optime, as after a failover the clocks need not agree. Each message between members carries the
  sender's term; a primary that hears of a later one steps down before it does anything else.
- A copying member asks for records and the answer waits until there are some (`_pullRecords`), so a write is on its way at once. An answer that only
  tells of a newer commit point leaves the question open if the other member is a millisecond or more away by its heartbeats: the message says that more
  come, as for an exhaust cursor, and the next write finds the question there instead of waiting until it is asked again. Records, an error or the end of
  the wait end it. A member asks anew after each of these, and on a new connection when its source changes. How far
  each member has got travels back the same way, through a chain when members copy from each other. Two such reports may be on their way at a
  time: the one that a write is on disk does not wait for the answer to the one that it has arrived. That answer never tells the commit point: a former
  primary with writes to undo reports before it has heard that its records differ, and would take them for committed.
- **A primary that has ended** is told from a silent one: its machine refuses connections. After half a second of that the others need not wait for
  the election timeout. A member that can still reach the primary refuses its vote in the dry run, so a firewall between two members deposes nobody.
- **A disk that hangs** gives no error. The log notes since when it has been at the same write or flush, and so does the store of files, which may be all that is written to. After the election timeout a primary hands over to
  the member that has got furthest and ends all connections. Nothing that takes the lock on the set's state writes to such a disk: a vote is refused, a
  newer configuration waits. If the disk hangs while the log gets more room or the set's state is saved, those locks are taken already. Then the thread "watch", which takes
  none, ends the process after 10 seconds or the election timeout, whichever is longer, provided that the others can go on. It closes the port first: the process itself stays until the disk answers.
- **A member that is of no use** copies everything again ([when](high-availability.md#copying-again-by-itself)). It says in its heartbeats whether its files are damaged, so that nobody relies on it.
- **A first copy outlives its connection:** both sides are known by a number that each process draws, and as long as the source is the same process, every question can be asked again.
  When it fails all the same, for example because the disk is too small, the member waits before it begins another, twice as long each time and up to five minutes, and then asks
  another member if it can. Until then `rs.status()` has the reason in its `infoMessage`.
- **New members with a vote** are marked `newlyAdded` in the configuration, which `replSetGetConfig` leaves out. The primary takes the mark away, one member at a time, once it sees that they have the data.
- **After a rollback or a first copy** the server starts itself again, in the same process: reading the log from the start is a path that is
  tested by every crash, and nothing in memory can be left over from what was undone.
- A write concern does not hold a thread: the answer is put aside and sent when enough members have the write.
- A majority read looks at a snapshot at the commit point. Only sets with several members keep one.
- **Sign-in:** with `--keyFile`, members sign in to each other by SCRAM-SHA-256 as `__system` in `local`, each proving that it knows the key.
  With `--tlsMode preferTLS` or `requireTLS` they talk over TLS, show `--tlsClusterFile` (or the server's certificate) and check the
  other's against `--tlsCAFile`.
- Whoever ran `replSetInitiate` becomes the first primary.

## Files

- The content of [files](files.md) is not in the log. The log carries a file's card (its name, size and the ids of its content), and the content goes from member to member beside it.
- **The order makes it safe:** the content is on the disks of a majority first, and only then the card is written, with `w: "majority"`. So a card that a majority has never names content that is lost with one member.
- A member that finds a card without its content, after a pause, a first copy or a rollback, fetches it from another one.
- Ids of content are the same on all members, places are not: each packs its volumes as it likes.

## Settings, locks and messages

- **Default read and write concern** (`setDefaultRWConcern`) are a document in `config.settings`, so they replicate like any other. Each member keeps
  a copy in memory and reads it again when something in `config` changed. As long as none is set, a command looks at one flag and no more.
- **`fsync` with `lock`** shuts a gate (`gate.rs`). Network threads turn writing commands away at their start, and these sleep like any command that
  waits. Pool threads and the ones that copy the log, expire documents or clean segments stop where they take a collection to change it. The
  lock is held once every network thread has finished what it was doing and every collection was free once. From then on no file changes.
- **`createBackup`** needs no lock ([backups.md](backups.md)). A new member can start on a backup of another one and catches up from there.
- **`--backupTo`** ([backups.md](backups.md#saving-all-the-time)) reads the log as a member that copies does, but only up to the commit point and what is on this disk (`src/backups/changes.rs`). `restore --from` applies it.
- **`kalkidb restore`** ([backups.md](backups.md#undoing-a-mistake)) opens a copy of one backup as a secondary, and hands it the records from the log of
  a later backup, up to a moment. It only reads that log. The result has no configuration but keeps its term, so that the new set it begins
  goes on with later ones.
- **Compressed messages** (snappy, zstd, zlib) are unpacked, handled like others and answered in the same way. An answer that waits for other
  members goes as it is. Members do not compress what they send each other.
- **`hello` with a `topologyVersion`** waits until the set changes. Every client keeps one waiting, so these are in a list of their own that writes never look at.

## What must always hold

1. A write answered with `w: "majority"` is on every later primary.
2. A member never votes twice in a term, and never forgets a vote (on disk before the answer).
3. The log of a member is a prefix of the primary's log up to its last common optime, in the same order.
4. A transaction is visible as a whole or not at all: to snapshots, to secondaries, after a crash and after a rollback.
5. A segment is deleted only if no snapshot and no uncommitted copy still needs it. For a first sync it is kept as well, but only as long as that
   takes up to 8 GB more than the oplog, the disk has room, and the new member has asked for something in the last ten minutes. After that
   the first sync starts over.

## Not the same as MongoDB

- The history for snapshot reads begins with the first such read, for remembering it costs memory and disk that most servers have no use for. So `atClusterTime` a
  moment ago fails with `SnapshotTooOld` before that. To always keep it, start each member with `--setParameter minSnapshotHistoryWindowInSeconds=300`. A start loses the part before the last drop or rename of a collection.
- Members with `buildIndexes: false` build indexes all the same.
- After a rollback or a first copy, parameters set with `setParameter` while running are back at what the command line says.
- A secondary builds an index when the record of it arrives. For more than 50,000 documents it goes on with the log meanwhile, so that writes that wait for a majority
  don't wait for the build, and until it is done a `hint` for that index fails there. Unique indexes, and other changes of the same collection's catalog entry, still hold the log up.
- An idle set writes nothing: MongoDB notes "periodic noop" every ten seconds.
- An index is one `createIndexes` entry, without the `startIndexBuild` and `commitIndexBuild` around it.
- Members talk to each other in their own way. A set cannot mix `mongod` and kalkidb.
