# How KalkiDB is tested

Most of these are Python programs and need `pip install pymongo`. The first lines of each say how to run it. Start with these two:

```bash
cargo test
python3 tests/harness/run.py      # every feature, compared with a real MongoDB 9.0.9 that it downloads (Linux on x86-64)
```

| Test | What it does |
| --- | --- |
| `tests/compare.py` | sends the same random commands to KalkiDB and MongoDB and compares the answers |
| `cargo test` | index tree, regular expressions, password hashes, roles, JavaScript, and that no module uses a [higher layer](architecture.md) |
| `tests/cases/js.py` | 887 cases of server-side JavaScript that are run on KalkiDB and MongoDB and compared |
| `tests/crash.py` | kills the server or cuts its power (`powercut.c`), also on a disk that is slow to flush, and checks every confirmed write, and every index that a client was told of |
| `tests/smallchanges.py` | small changes in large documents, beside replacements, deletes and cleaning: every document must be right by `_id`, in a scan and by indexes, also after stops, kills, power cuts and repairs, with `--compress`, and with `ENDS=stop` after normal stops only |
| `tests/smallset.py` | the same changes in a replica set whose members are killed, frozen, emptied and elected: all members, a change stream and snapshots must show the right documents, also after changes that never reached a majority are undone |
| `tests/mixedset.py` | a member of an older version, which doesn't know records of small changes, in a set of newer ones |
| `tests/saved.py` | what a start takes from disk (`*.idx`, `start`) must say what indexes built from the documents say, also with damaged, old and swapped files, a disk that returns other bytes, and backups made under load |
| `tests/embedded/library.c` | the library: opening and closing at any time, forks, two processes on one directory, threads with little room |
| `tests/embedded/failing.c` | the library on a disk that fails: every command gets an answer, other databases go on, and what was confirmed is there after opening again |
| `tests/embedded/bridge.c` | lets the library answer in the place of the server, so that most tests here can run against it: give them `target/bridge` as the server |
| `tests/bugs/` | programs that each show a bug that was fixed: `python3 tests/bugs/run.py <server binary>` (a debug build with `--features tiny-segments`) runs them all. `text_language_switch` needs an ordinary build, and is skipped on the other |
| `packages/*/test*` | the packages for Python (`pytest packages/python`), Node.js (`npm test`) and Rust (`cargo test --workspace`), and the one for HTTP (`npm test`), behind a proxy that loses answers |
| `tests/fuzz.py` | sends damaged messages |
| `tests/distinct.py` | `distinct` answered from an index must give the values of the documents, with writes in between |
| `tests/dropped.py` | a collection is dropped again and again while others change and index it: every command must end |
| `tests/tls.py` | encrypted connections, large messages, slow and broken clients, certificate sign-in, also for the dashboard |
| `tests/stress.py` | many clients changing the same data, then checks the totals |
| `tests/attack.py` | rights, sign-in, damaged messages, commands that never end, crowds of clients, clients that don't read their replies |
| `tests/audit.py` | the serious bugs that an audit of the source found: memory and time that nothing counted, depth, rights, and what sets and clusters lost |
| `tests/limits.py` | what the attempts to break the server found: covered queries that must agree with every plan, documents given twice, commands that never end, neighbours that wait, disk and memory that grow, damaged files and their repair, commands that change nothing but write to the disk |
| `tests/dashboard.mjs` | uses the dashboard in a browser: every screen, both themes, desktop to phone, values that try to become part of the page |
| `tests/security/` | the same attacks on ours and MongoDB, and attacks on the dashboard and on the doors for AI agents and for HTTP ([which there are](../tests/security/README.md)) |
| `tests/image.py` | the Docker image as [docker.md](docker.md) says to run it: sign-in, health, stops, kills, TLS, backups |
| `installer/check.py` | the downloads on other Linux systems, in Docker: installing, the basics, a kill, an update and removing |
| `tests/waits.py` | makes commands wait for each reason there is, and checks that the server names it |
| `tests/stall.py` | the disk stands still for a while (`stall.c`): clients that read must go on, and every confirmed write must be there |
| `tests/disk.py` | full disk, failing system calls (`fail.c`), damaged and missing files, too little memory, a cold start with more data than memory |
| `tests/shrink.py` | compressed data files (`--compress`) on a small disk: every document comes back as it was, also after kills, and a full disk refuses writes and takes them again after deletes |
| `tests/catalog.py` | collections are made, changed, renamed and dropped, and roles given and taken, on a slow disk (`fail.c`): once a client has its answer all others must see the change, transactions must see all of it or nothing, and nobody else may wait for the disk |
| `tests/repair.py` | damages databases in many ways: each repair must open, hold nothing that was never written, and tell what is missing or old |
| `tests/upgrade.py` | another version opens the same data, and then the first one again: documents, indexes, users, the oplog, resume tokens and repeated writes, also after kills, with old backups, and with three members that change one by one. `--kept` does it with the data in `tests/versions/`, which each version has left |
| `tests/lists.py` | lists of 1 to 1,100 changes in one command, by many clients and by one alone: each change must be made once, and counted once in the reply, on whichever thread the list runs and also when the command is repeated |
| `tests/faults.py` | faults that once hid damage, lost confirmed writes or kept a server from starting: damaged records, a catalog or a segment that was not flushed, unreadable pages, memory running out, a first copy that never ended |
| `tests/expire.py` | expired documents (TTL) must go, and only they, while other work, transactions and a shutdown go on |
| `tests/sweep.py` | makes every system call on the database directory fail in turn (`sweep.c`), once and for good, and checks after a restart that what was confirmed is there and what was refused is not |
| `tests/sample.py` | `$sample` must give each document as often as any other (a chi-square test), none twice and as many as asked for: after deletes, in capped collections, time series, views and transactions, and beside writers |
| `tests/geoscan.py` | geo indexes must find what a scan finds, and `$near` the order that distances give |
| `tests/legscan.py` | a few values of an index's first fields, sorted by the next one, with a limit: only the first documents of each value are read, and the answer must be a full sort's, also among equals, in batches, in transactions, beside writers and while the index is dropped and made again |
| `tests/restsort.py` | a sort without a limit begins along the index that gives its order and finds the rest by another one: every document once and in the same order as along the first index alone, also among equals, backwards, in batches, beside writers and when that index is dropped |
| `tests/indexscan.py` | random filters on arrays in arrays: an index must find what a scan finds |
| `tests/textbest.py` | the best results of a `$text` search, of which only those that can be among them are read, must be the first of all its results, and come once each beside writers |
| `tests/sameindex.py` | an index is dropped and made again under the same name, by another field, while others read: they get every document or an error |
| `tests/notscan.py` | the same for `$ne`, `$nin`, `$not` and `$exists` over values of every type and kinds of index |
| `tests/countscan.py` | counts by an index, with `count` and in pipelines, must say what a scan and MongoDB say, also in transactions and while others write |
| `tests/arrayskip.py` | counts by an index on arrays must say what a scan says, and pages far from the start must leave out exactly what the same query gives before them, also in batches, pipelines, transactions and beside writers. With the port of another build it compares every answer with that one's |
| `tests/snapscan.py` | random reads in transactions, of snapshots and with open cursors, while others write: they must find what a simple model holds, and indexes of all kinds, also ones made later, what a scan of the same snapshot finds. Run it with a debug build too (`cargo build`): that one checks at each such read that `Extra::replaced` was told of all keys that changed |
| `tests/builds.py` | builds and drops indexes, and changes and deletes documents in masses, while others read and write: indexes must find what scans find, and nobody may wait for long |
| `tests/indexbuild.py` | indexes of every kind are built by all cores while others insert, change, move and delete documents: each must pass `validate` and find what a scan finds, and a unique one must be refused exactly when two documents have the same value. It gives most with the feature `tiny-segments` |
| `tests/planscan.py` | matches that are few or many, spread out or all at one end of the order asked for: which index is used may change how much is read, never the answer, and `explain` must show that little is read |
| `tests/oddplans.py` | random indexes of every kind over values of every type: whichever plan is tried or given up, the answer and its order must be a scan's, also in transactions, beside writers and for `findAndModify` |
| `tests/skipscan.py` | filters on later fields of an index only: hopping from one value of the first field to the next must find what a scan finds, in the right order, also while others write |
| `tests/chaos/run.py` | replica sets and sharded clusters whose members are killed, cut off, frozen, run out of disk, or have damaged files or a disk that hangs, while transactions and chunk moves go on |
| `tests/chaos/archive.py` | part of the line above, for `--backupTo`: data deleted after kills, members that take over the saving, disks that go away, wrong secrets, damage, and an older state that comes back. Each moment must come back exactly. Give it a build with `tiny-segments`: `python3 tests/chaos/run.py --server target/debug/kalkidb --only moment-from,another-member,in-trouble,old-backups,without-a-set`. `indexes-made` checks that all members and a restore have the indexes that clients made at the same time. `in-a-bucket` does it with S3, through a line that breaks again and again, and needs `S3_SERVER=<versitygw>`, the program of [that name](https://github.com/versity/versitygw) |
| `tests/chaos/together.py` | a sharded cluster with `--backupTo` comes back to one moment: money goes between shards in transactions, chunks move and servers are killed. The moments tried include some in the middle of a commit. Build and run as above, with `--only cluster-comes-back` |
| `tests/many.py` | `updateMany` and `deleteMany` in collections of all sizes, by one client against a model and by many at once, with transactions: each match must be changed once, and an index counted once, also when the command moves to another thread |
| `tests/seekscan.py` | conditions on later fields of an index, after one without a condition or with a range: passing over the keys that can't match must find what a scan finds, in the right order, also beside writers, in snapshots and transactions, and give what an older version gives, whose port it takes too |
| `tests/mixedkeys.py` | whole and decimal numbers look alike in the keys of an index: what a covered query makes of them must be what a scan finds in the documents, also with nested fields, nulls and types that change |
| `tests/filterorder.py` | filters whose conditions stand in any order must find what the conditions find one by one |
| `tests/exprscan.py` | filters inside `$expr`, as Prisma sends them and random ones: with an index they must find what the expression finds document by document, in every kind of command, and must not read a whole collection |
| `tests/pipeorder.py` | random pipelines must answer the same when their stages may not change places |
| `tests/joins.py` | the same as `tests/lookup.py`, and inner pipelines that find the same for every document, in views, transactions and snapshots, and always with the newest writes. `tests/joinstate.py` changes everything that such a pipeline reads between the batches |
| `tests/joinrepeat.py` | a `$lookup` keeps what it finds for values that many documents ask for, and reads by `_id` without a plan: random ones must give what the usual way does while the other collection is written to, dropped, renamed, a view, capped or has a collation, each batch of a cursor must show the newest state, and no report may show a document older than when it began |
| `tests/lookup.py` | random joins must find with their temporary table what going through the collection finds, also beside writes |
| `tests/joinpage.py` | "the newest orders with their customers": a `$sort` and `$limit` behind joins must give the same rows, in the same order and with the same errors, whether or not they go first |
| `tests/spill.py` | sorts too large for memory must answer what Python's sort does, groups too large for it what they answer without the disk, and leave nothing on disk |
| `tests/widedocs.py` | random reports over documents with hundreds of fields must answer the same as over documents that only have the fields that are read, errors too |
| `tests/parallel.py` | random pipelines read by several threads must answer, to the byte, what one thread does, also beside writers |
| `tests/columns.py` | two servers get the same writes, one of them without [columns](columns.md): random filters, counts, sorts, groups and distinct values must give the same to the byte, also beside writers |
| `tests/columnrules.py` | when columns are made and dropped, that writers don't wait for them, and that answers stay right beside writers, index builds, time limits and too little memory. For a build without `tiny-segments` |
| `tests/columnspeed.py` | 951 combinations of filter and query must not take longer with columns than without, alone and beside writers. For a release build, on a machine that does nothing else |
| `tests/shares.py` | many large sorts and groups at once with little memory must all get their answers, also when the indexes have taken what they may |
| `tests/shell.py` | the [shell](shell.md): scripts, options, signing in, TLS, a set that changes its primary, and the prompt on a terminal. With `--mongosh "npx mongosh"`, 147 commands must also show what the real `mongosh` shows |
| `tests/logs.py` | the [log files](logs.md), with a debug build: each kind of error, crash and slow query is in them, no value of a document or query is, an exported time frame has its lines and no others, and full, broken or missing files never stop the server |
| `tests/cli.py` | each operation of the [command line](cli.md) against a server: what it prints, the numbers it ends with, `--readOnly`, limits, transactions, changes and signing in |
| `tests/oplogdiff.py` | random updates must be told in the oplog as MongoDB tells them |
| `tests/nextpage.py` | the next page of a sorted list, `{$or: [{a: {$gt: x}}, {a: x, _id: {$gt: y}}]}` with random branches, indexes and values of every type: the answer must be a scan's, also in transactions and beside writers, and a page far from the start must read no more than the first |
| `tests/streams.py` | many change streams that wait must be told of exactly what concerns them, and soon, while writers drop, rename, merge and commit; also with three members, or `--on cluster` while chunks move |
| `tests/swarm.py` | many clients at once with random features, settings, kills and restarts, then checks everything |
| `tests/harness/run.py` | runs cases for each of MongoDB's features on both, compares the answers and counts how many match ([how to use it and add cases](../tests/harness/README.md)) |
| `tests/drivers/run.py` | the same program with eight of MongoDB's drivers and mongoose, and with old versions of three of them ([more](../tests/drivers/README.md)) |
| `tests/apps/shadow.py` | stands between an application and MongoDB, sends every command to KalkiDB too and compares the answers ([how](../tests/apps/README.md)) |
| `tests/documentdb/suites.py` | runs DocumentDB's 62,000 driver tests and FerretDB's 130,000 checks, which other people wrote ([how](../tests/documentdb/README.md)) |
| `tests/mongotests/run.py` | runs MongoDB's own server tests, the "jstests", on both and lists those that only MongoDB passes ([how](../tests/mongotests/README.md)) |
| `tests/driverspecs/run.py` | runs the tests that all of MongoDB's drivers share, with retries and failures made on purpose ([how](../tests/driverspecs/README.md)) |
| `tests/documentdb/sql.py` | sends the 37,000 commands of DocumentDB's SQL tests to KalkiDB and MongoDB and compares the answers |
| `tests/harness/speed.py` | compares the speed and memory of two builds, or of a build and MongoDB, with one kind of query at a time and under load |

## Checks on every change

Nothing runs by itself on GitHub, so run these yourself before you merge a change. One command builds what they need, runs several at a time and prints a table for the pull request:

```bash
python3 tests/run.py                       # all of them
python3 tests/run.py --only bugs,sweep     # some of them; --list shows all
python3 tests/run.py --base origin/main    # also compares answers and speed with another version, which it builds too
```

| Check | What it runs |
| --- | --- |
| `unit` | `cargo test --workspace`, which includes the Rust package |
| `embed` | `cargo check` of the library and the Rust engine, which leave out parts of the source |
| `bugs` | `tests/bugs/run.py` |
| `sweep` | `tests/sweep.py` |
| `disk` | `tests/disk.py` with `fail` and `damage` |
| `crash` | a minute of `tests/crash.py` |
| `kept` | `tests/upgrade.py --kept` |
| `node`, `python` | the tests of these packages against a debug build of the library |
| `harness`, `speed` | only with `--base`: `tests/harness/run.py` and `tests/harness/speed.py` with release builds of both versions |

It needs cargo, `cc`, node and pymongo. What each check printed stays in `target/checks/logs`, and the files of one that failed in `target/checks/files`.
If you change the Docker image, also build it and test it with `tests/image.py` ([how](docker.md#make-a-new-version)). The other tests need MongoDB, hours, root or a machine of their own, so run those that fit your change.

To run the sweep alone, which takes about five minutes on four cores:

```bash
cargo build --features tiny-segments
cc -shared -fPIC -O2 -o target/sweep.so tests/sweep.c -ldl
python3 tests/sweep.py target/debug/kalkidb target/sweep.so 21000
```

A build with `tiny-segments` also says of one document in 16 that it is not in memory, so that all tests try what happens while the disk is read.
`tests/limits.py`, `tests/audit.py`, `tests/attack.py` and the 16 MB cases of the harness need a build without it: its segments are too small for large documents.
Its members keep their questions for records open ([how](replication.md#replication)) however near they are to each other, which others only do from a millisecond on.

It prints each failure that broke a promise in a form that repeats it alone. `new` is the situation it happened in:

```bash
ONLY="fsync directory:6:5:1" python3 tests/sweep.py target/debug/kalkidb target/sweep.so 21000 new
```

## The last run with columns

[Columns](columns.md) came after the full run below. These ran on 28 December 2026 on the version that has them, on the same kind of machine:

| Test | Result |
| --- | --- |
| Every feature against MongoDB 9.0.9 | 14,424 of 14,481 cases give the same answer. In up to four of the others MongoDB's own answer changes from run to run |
| Random queries with and without columns, one or several threads, beside writers | 30,960 queries and 9,360 pipelines, no difference |
| Rules of the columns | 25 of 25 |
| Combinations of filter and query that columns make slower | 0 of 951, alone and beside writers |
| Kills and power cuts of one server | 38 kills, 67 power cuts and 13 stops: no confirmed write lost |
| Failing system calls, damaged files | 40 rounds each, nothing confirmed lost |
| Limits, audit, attacks | no check failed |
| Data of all older versions | read without a difference |
| Killed, cut off, frozen, out of disk | all 126 tests of sets and clusters pass. In two of them a session's snapshot was refused once as too old after members restarted, as in the run below; nothing was lost |
| Unit tests | 197 of 197 |

Not repeated since: DocumentDB's tests and the grid of rights.

## The last full run

Everything below ran once on 26 December 2026 against commit [`d0a6768`](https://github.com/vinitkumargoel/kalkidb/commit/d0a6768a39c9e8a72192f69d4fb7fddb9493ab50), on one 4-core Linux machine.

| Test | Result |
| --- | --- |
| Every feature against MongoDB 9.0.9 | 14,369 of 14,423 cases give the same answer ([what differs](compatibility.md)) |
| DocumentDB's driver tests | 62,447 run, no failure that isn't in the list of known ones; 182 are in it, and 745 fail on MongoDB too |
| DocumentDB's SQL tests | 37,384 commands, 53 known differences; one more was found, see below |
| Killed, cut off, frozen, out of disk | 70 of 71 tests of sets and clusters pass. In the other, a snapshot was refused as too old after members restarted; nothing was lost |
| Kills and power cuts of one server | no confirmed write lost |
| Full disk, failing system calls, damaged files, 160 MB of memory | nothing confirmed lost; damaged files are refused at the start or told in the log |
| Attacks | 106 checks of rights, 481 of sign-in, 188 from the audit and 177 with heavy commands and crowds pass |
| Damaged messages | 458,000 to a build that checks itself: no crash, no hang |
| Who may do what, against MongoDB | 732,662 combinations; in 41 a user learns names of collections that MongoDB would keep back ([limits](limits.md)) |
| Unit tests | 79 of 79 |
| The library and its packages | all pass, but a Node.js program could abort when a worker thread ended in the middle of its work, see below |

The run found two bugs, which are fixed since: that one in the Node.js package, and `$merge` with a collation into a collection that isn't there yet,
which was refused. Tests inside an application found two more right after, also fixed since: a Node.js program could crash when it ended a worker
thread during slow commands, and a database whose last data file was full to the last byte did not open again. None of the four is in a path that the [benchmarks](benchmarks.md) measure, so their numbers are those of the same commit.
