# How KalkiDB is tested

Most of these are Python programs and need `pip install pymongo`. The first lines of each say how to run it. Start with these two:

```bash
cargo test
python3 tests/harness/run.py      # every feature, compared with a real MongoDB 9.0.9 that it downloads (Linux on x86-64)
```

The programs are in folders by what they are about. `tests/common` has what they share: starting, stopping and killing servers, a connection that sends commands as they are given, and the libraries that make a disk fail.

### The parts, the packages, and bugs that were fixed

| Test | What it does |
| --- | --- |
| `cargo test` | index tree, regular expressions, password hashes, roles, JavaScript, and that no module uses a [higher layer](architecture.md) |
| `tests/embedded/library.c` | the library: opening and closing at any time, forks, two processes on one directory, threads with little room |
| `tests/embedded/failing.c` | the library on a disk that fails: every command gets an answer, other databases go on, and what was confirmed is there after opening again |
| `tests/embedded/bridge.c` | lets the library answer in the place of the server, so that most tests here can run against it: give them `target/bridge` as the server |
| `tests/bugs/` | programs that each show a bug that was fixed: `python3 tests/bugs/run.py <server binary>` (a debug build with `--features tiny-segments`) runs them all. `text_language_switch` needs an ordinary build, and is skipped on the other |
| `packages/*/test*` | the packages for Python (`pytest packages/python`), Node.js (`npm test`) and Rust (`cargo test --workspace`), and the two that talk to a server, `packages/client` and the one for HTTP (`npm test`), behind a proxy that loses answers. The one for Mongoose is compared with plain Mongoose, and `node packages/mongoose/suite.js` runs Mongoose's own tests with it |
| `installer/check.py` | the downloads on other Linux systems, in Docker: installing, the basics, a kill, an update and removing |

### Compared with MongoDB

| Test | What it does |
| --- | --- |
| `tests/harness/run.py` | runs cases for each of MongoDB's features on both, compares the answers and counts how many match ([how to use it and add cases](../tests/harness/README.md)) |
| `tests/drivers/run.py` | the same program with eight of MongoDB's drivers and mongoose, and with old versions of three of them ([more](../tests/drivers/README.md)) |
| `tests/apps/shadow.py` | stands between an application and MongoDB, sends every command to KalkiDB too and compares the answers ([how](../tests/apps/README.md)) |
| `tests/apps/sensormon/` | sensor monitoring on both, with random reports, kills and expiry; `buckets.py` sends random time series there and back as mongodump and mongorestore do ([how, and what it found](../tests/apps/sensormon/README.md)) |
| `tests/apps/ticketing/` | a ticket sale by many processes on both, while connections are cut and servers killed ([how, and what it found](../tests/apps/ticketing/README.md)) |
| `tests/apps/warehouse/` | an analytics warehouse on both: daily loads, random reports and loads, many analysts at once, and a benchmark ([how, and what it found](../tests/apps/warehouse/README.md)) |
| `tests/apps/workflow/` | a workflow engine on both, whose workers, servers and network are broken at random; every step is checked afterwards ([how, and what it found](../tests/apps/workflow/README.md)) |
| the other folders in `tests/apps/` | [some twenty applications](../tests/apps/README.md) of our own that run on both. What they found has cases in `tests/harness/cases/found_*.py` |
| `tests/documentdb/suites.py` | runs DocumentDB's 62,000 driver tests and FerretDB's 130,000 checks, which other people wrote ([how](../tests/documentdb/README.md)) |
| `tests/mongotests/run.py` | runs MongoDB's own server tests, the "jstests", on both and lists those that only MongoDB passes ([how](../tests/mongotests/README.md)) |
| `tests/driverspecs/run.py` | runs the tests that all of MongoDB's drivers share, with retries and failures made on purpose ([how](../tests/driverspecs/README.md)) |
| `tests/documentdb/sql.py` | sends the 37,000 commands of DocumentDB's SQL tests to KalkiDB and MongoDB and compares the answers |
| `tests/harness/speed.py` | compares the speed and memory of two builds, or of a build and MongoDB, with one kind of query at a time and under load |

### Answers and reports

What queries answer: against MongoDB, against a simple model, or the same query on another way.

| Test | What it does |
| --- | --- |
| `tests/answers/compare.py` | sends the same random commands to KalkiDB and MongoDB and compares the answers |
| `tests/answers/run_cases.py` | 211,000 cases about operators, stages, dates, numbers, geo, JavaScript and more, in the files of `tests/answers/cases`, on KalkiDB and MongoDB, compared to the last bit of a decimal and the words of an error. Takes a minute or two |
| `tests/answers/sample.py` | `$sample` must give each document as often as any other (a chi-square test), none twice and as many as asked for: after deletes, in capped collections, time series, views and transactions, and beside writers |
| `tests/answers/snapscan.py` | random reads in transactions, of snapshots and with open cursors, while others write: they must find what a simple model holds, and indexes of all kinds, also ones made later, what a scan of the same snapshot finds. Run it with a debug build too (`cargo build`): that one checks at each such read that `Extra::replaced` was told of all keys that changed |
| `tests/answers/sameread.py` | `distinct`, counts and groups must answer the same outside of a transaction, in one, in a snapshot, after others wrote and after own writes, with every kind of index and with texts longer than an index key |
| `tests/answers/filterorder.py` | filters whose conditions stand in any order must find what the conditions find one by one |
| `tests/answers/counts.py` | random counts that an index can tell without the documents must be those of a scan, whatever types, nulls and missing fields it holds |
| `tests/answers/pipeorder.py` | random pipelines must answer the same when their stages may not change places |
| `tests/answers/joins.py` | the same as `tests/answers/lookup.py`, and inner pipelines that find the same for every document, in views, transactions and snapshots, and always with the newest writes. `tests/answers/joinstate.py` changes everything that such a pipeline reads between the batches |
| `tests/answers/joinrepeat.py` | a `$lookup` keeps what it finds for values that many documents ask for, and reads by `_id` without a plan: random ones must give what the usual way does while the other collection is written to, dropped, renamed, a view, capped or has a collation, each batch of a cursor must show the newest state, and no report may show a document older than when it began |
| `tests/answers/lookup.py` | random joins must find with their temporary table what going through the collection finds, also beside writes |
| `tests/answers/joinpage.py` | "the newest orders with their customers": a `$sort` and `$limit` behind joins must give the same rows, in the same order and with the same errors, whether or not they go first |
| `tests/answers/ends.py` | every group's first, last, newest or largest document, which an index has at its ends, must be what a scan finds, with few keys read; sums by the hour or day of a time zone must be what each document's own gives |
| `tests/answers/spill.py` | sorts too large for memory must answer what Python's sort does, groups, window functions, `$fill` and `$bucketAuto` too large for it what they answer without the disk, `$sample` must give each document once, and nothing may stay on disk |
| `tests/answers/widedocs.py` | random reports over documents with hundreds of fields must answer the same as over documents that only have the fields that are read, errors too |
| `tests/answers/parallel.py` | random pipelines read by several threads must answer, to the byte, what one thread does, also beside writers |
| `tests/answers/columns.py` | two servers get the same writes, one of them without [columns](columns.md): random filters, counts, sorts, groups and distinct values must give the same to the byte, also beside writers. With `FILES=1` the documents are larger, and the first server is stopped or killed now and then and finds its files with fields and its compressed copies whole, damaged, mixed up or gone |
| `tests/answers/columnrules.py` | when columns are made and dropped, that writers don't wait for them, and that answers stay right beside writers, index builds, time limits and too little memory. For a build without `tiny-segments` |
| `tests/answers/columnspeed.py` | 951 combinations of filter and query must not take longer with columns than without, alone and beside writers. For a release build, on a machine that does nothing else |
| `tests/answers/shares.py` | many large sorts and groups at once with little memory must all get their answers, also when the indexes have taken what they may |

### Indexes

An index must find what a scan finds, whatever is asked, and while others write.

| Test | What it does |
| --- | --- |
| `tests/indexes/distinct.py` | `distinct` answered from an index must give the values of the documents, with writes in between |
| `tests/indexes/vectors.py` | `$vectorSearch` must find 99 of 100 of the nearest documents that comparing all of them gives, with and without filters, and exactly those with `exact`: after changes, deletions and growth, in transactions and snapshots, beside writers, and after a restart, a kill and damage to the saved file |
| `tests/indexes/geoscan.py` | geo indexes must find what a scan finds, and `$near` the order that distances give |
| `tests/indexes/legscan.py` | a few values of an index's first fields, sorted by the next one, with a limit: only the first documents of each value are read, and the answer must be a full sort's, also among equals, in batches, in transactions, beside writers and while the index is dropped and made again |
| `tests/indexes/restsort.py` | a sort without a limit begins along the index that gives its order and finds the rest by another one: every document once and in the same order as along the first index alone, also among equals, backwards, in batches, beside writers and when that index is dropped |
| `tests/indexes/indexscan.py` | random filters on arrays in arrays: an index must find what a scan finds |
| `tests/indexes/textbest.py` | the best results of a `$text` search, of which only those that can be among them are read, must be the first of all its results, and come once each beside writers |
| `tests/indexes/sameindex.py` | an index is dropped and made again under the same name, by another field, while others read: they get every document or an error |
| `tests/indexes/notscan.py` | random filters with `$ne`, `$nin`, `$not` and `$exists` must find by an index what a scan finds, over values of every type and kinds of index |
| `tests/indexes/countscan.py` | counts by an index, with `count` and in pipelines, must say what a scan and MongoDB say, also in transactions and while others write |
| `tests/indexes/arrayskip.py` | counts by an index on arrays must say what a scan says, and pages far from the start must leave out exactly what the same query gives before them, also in batches, pipelines, transactions and beside writers. With the port of another build it compares every answer with that one's |
| `tests/indexes/builds.py` | builds and drops indexes, and changes and deletes documents in masses, while others read and write: indexes must find what scans find, and nobody may wait for long |
| `tests/indexes/indexbuild.py` | indexes of every kind are built by all cores while others insert, change, move and delete documents: each must pass `validate` and find what a scan finds, and a unique one must be refused exactly when two documents have the same value. It gives most with the feature `tiny-segments` |
| `tests/indexes/planscan.py` | matches that are few or many, spread out or all at one end of the order asked for: which index is used may change how much is read, never the answer, and `explain` must show that little is read |
| `tests/indexes/oddplans.py` | random indexes of every kind over values of every type: whichever plan is tried or given up, the answer and its order must be a scan's, also in transactions, beside writers and for `findAndModify` |
| `tests/indexes/rightindex.py` | random filters beside indexes that hold only some documents (partial, sparse, wildcard) and beside `$or`: an index that fits must be used, whatever words say that a field is there or null, and no more read than a few times what MongoDB or the best index needs; the answer must be a scan's. First come the filters that applications ran into. Whoever changes how an index is chosen should run it with a MongoDB beside it |
| `tests/indexes/skipscan.py` | filters on later fields of an index only: hopping from one value of the first field to the next must find what a scan finds, in the right order, also while others write |
| `tests/indexes/seekscan.py` | conditions on later fields of an index, after one without a condition or with a range: passing over the keys that can't match must find what a scan finds, in the right order, also beside writers, in snapshots and transactions, and give what an older version gives, whose port it takes too |
| `tests/indexes/mixedkeys.py` | whole and decimal numbers look alike in the keys of an index: what a covered query makes of them must be what a scan finds in the documents, also with nested fields, nulls and types that change |
| `tests/indexes/exprscan.py` | filters inside `$expr`, as Prisma sends them and random ones: with an index they must find what the expression finds document by document, in every kind of command, and must not read a whole collection |
| `tests/indexes/nextpage.py` | the next page of a sorted list, `{$or: [{a: {$gt: x}}, {a: x, _id: {$gt: y}}]}` with random branches, indexes and values of every type: the answer must be a scan's, also in transactions and beside writers, and a page far from the start must read no more than the first, and a queue whose `$or` has an order in one branch only, taken from by several workers |
| `tests/indexes/churn.py` | heavy random writes on a collection with every kind of index, and kills in the middle: every confirmed write must be there, and every index hold what a scan finds, in the right order |
| `tests/indexes/holes.py` | stretches of an index are emptied and filled again in every order, with keys of several lengths: the whole index and many ranges must hold what a model holds |

### What is on disk

Kills, power cuts, failing disks, damaged files, and data of other versions.

| Test | What it does |
| --- | --- |
| `tests/disk/crash.py` | kills the server or cuts its power (`powercut.c`), also on a disk that is slow to flush, and checks every confirmed write, and every index that a client was told of |
| `tests/disk/smallchanges.py` | small changes in large documents, beside replacements, deletes and cleaning: every document must be right by `_id`, in a scan and by indexes, also after stops, kills, power cuts and repairs, with `--compress`, and with `ENDS=stop` after normal stops only |
| `tests/disk/smallset.py` | the same changes in a replica set whose members are killed, frozen, emptied and elected: all members, a change stream, with pre- and post-images or without, and snapshots must show the right documents, also after changes that never reached a majority are undone |
| `tests/disk/mixedimages.py` | pre- and post-images in a set that has a member of a version from before December 30, 2026 (it takes both binaries): all are right, that member gets whole documents, and it refuses data files that it can't read |
| `tests/disk/mixedset.py` | a member of an older version, which doesn't know records of small changes, in a set of newer ones |
| `tests/disk/mixedusers.py` | the same for changes of users and roles that bring only what has changed |
| `tests/disk/saved.py` | what a start takes from disk (`*.idx`, `start`) must say what indexes built from the documents say, also with damaged, old and swapped files, a disk that returns other bytes, and backups made under load |
| `tests/disk/stall.py` | the disk stands still for a while (`stall.c`): clients that read must go on, and every confirmed write must be there |
| `tests/disk/disk.py` | full disk, failing system calls (`fail.c`), damaged and missing files, too little memory, a cold start with more data than memory |
| `tests/disk/shrink.py` | compressed data files (`--compress`) on a small disk: every document comes back as it was, also after kills, and a full disk refuses writes and takes them again after deletes |
| `tests/disk/fulldeletes.py` | a full disk in a replica set: `deleteMany`, bulk deletes, transactions that only delete and TTL must go on, also on a secondary that copies them, and transactions that bring anything stay refused |
| `tests/disk/catalog.py` | collections are made, changed, renamed and dropped, and roles given and taken, on a slow disk (`fail.c`): once a client has its answer all others must see the change, transactions must see all of it or nothing, and nobody else may wait for the disk |
| `tests/disk/repair.py` | damages databases in many ways: each repair must open, hold nothing that was never written, and tell what is missing or old |
| `tests/disk/upgrade.py` | another version opens the same data, and then the first one again: documents, indexes, users, the oplog, resume tokens and repeated writes, also after kills, with old backups, and with three members that change one by one. `--kept` does it with the data in `tests/disk/versions/`, which each version has left |
| `tests/disk/faults.py` | faults that once hid damage, lost confirmed writes or kept a server from starting: damaged records, a catalog or a segment that was not flushed, unreadable pages, memory running out, a first copy that never ended |
| `tests/disk/sweep.py` | makes every system call on the database directory fail in turn (`sweep.c`), once and for good, and checks after a restart that what was confirmed is there and what was refused is not |

### Many clients at once

Locks, change streams, and what one client may not do to another.

| Test | What it does |
| --- | --- |
| `tests/clients/dropped.py` | a collection is dropped again and again while others change and index it: every command must end |
| `tests/clients/stress.py` | many clients changing the same data, then checks the totals |
| `tests/clients/waits.py` | makes commands wait for each reason there is, and checks that the server names it |
| `tests/clients/lists.py` | lists of 1 to 1,100 changes in one command, by many clients and by one alone: each change must be made once, and counted once in the reply, on whichever thread the list runs and also when the command is repeated |
| `tests/clients/expire.py` | expired documents (TTL) must go, and only they, while other work, transactions and a shutdown go on |
| `tests/clients/many.py` | `updateMany` and `deleteMany` in collections of all sizes, by one client against a model and by many at once, with transactions: each match must be changed once, and an index counted once, also when the command moves to another thread |
| `tests/clients/oplogdiff.py` | random updates must be told in the oplog as MongoDB tells them |
| `tests/clients/streams.py` | many change streams that wait must be told of exactly what concerns them, also by the values their filters ask for, and soon, while writers drop, rename, merge and commit; also with three members, or `--on cluster` while chunks move |
| `tests/clients/swarm.py` | many clients at once with random features, settings, kills and restarts, then checks everything |
| `tests/clients/state.py` | index filters, query settings, cluster parameters and the block on writes: what they do, to whom, and what a restart keeps |

### Attacks

Rights, encryption, damaged messages and floods. More programs, which are also run on MongoDB, are in [their own list](../tests/security/README.md).

| Test | What it does |
| --- | --- |
| `tests/security/fuzz.py` | sends damaged messages |
| `tests/security/encryption.py` | encrypted connections, large messages, slow and broken clients, certificate sign-in, also for the dashboard |
| `tests/security/attack.py` | rights, sign-in, damaged messages, commands that never end, crowds of clients, clients that don't read their replies |
| `tests/security/audit.py` | the serious bugs that an audit of the source found: memory and time that nothing counted, depth, rights, and what sets and clusters lost |
| `tests/security/overload.py` | what one client could take from all others: memory before it has signed in, threads, cursors, sessions, transactions, and guessing passwords |
| `tests/security/release.py` | what a release is made of: versions in the instructions, what is fixed by digest, how open the Linux service is, keys in the source. It needs no server |
| `tests/security/limits.py` | what the attempts to break the server found: covered queries that must agree with every plan, documents given twice, commands that never end, neighbours that wait, disk and memory that grow, damaged files and their repair, commands that change nothing but write to the disk |
| `tests/security/` | the same attacks on ours and MongoDB, and attacks on the dashboard and on the doors for AI agents and for HTTP ([which there are](../tests/security/README.md)) |

### Files

The door for [S3's protocol](files.md) and the store behind it. `python3 tests/files/run.py <server binary>` runs all of them, several at a time ([more](../tests/files/README.md)). They need `pip install boto3 pymongo zstandard`.

| Test | What it does |
| --- | --- |
| `tests/files/temporary.py` | temporary keys: from a lasting key, a sign-in and the command, with aws cli, boto3 and MinIO's library; what they may do, when they end, and on every member of a set. Needs `pip install cryptography`; without aws cli or `minio` it leaves those out |
| `tests/files/tools.py` | aws cli, boto3, s3cmd, rclone and Amazon's kit for JavaScript with their default settings: sync, copy, move, large files, odd names, links |
| `tests/files/crash.py` | kills under uploads, replacements, copies, uploads in parts and deletes: every confirmed file must be there and whole, every deleted one gone, and nothing left over |
| `tests/files/full_disk.py` | files fill a small disk: uploads are refused, all else goes on, and room comes back after deletes. Needs root |
| `tests/files/many.py`, `mix.py` | up to a million small files: memory, starts, lists; and how much uploads slow the database beside them |
| `tests/files/space.py` | the space of deleted files comes back, and nothing else goes: at random with kills, on a full disk, and on members of a set |
| `tests/files/powercut.py`, `failing.py` | power cuts, and system calls that fail one after another, under all kinds of changes: every confirmed file is whole afterwards |
| `tests/files/drives.py` | files on [several drives](drives.md) with a real server: drives that go, come back, are emptied, damaged, replaced, added and taken away, kills in the middle of uploads, backups, and drives lent by other servers that are killed. With `KALKIDB_DRIVES=4` the other tests keep their files on four drives. `src/storage/spread/tests.rs` does it all by chance on drives that only exist in memory: `SPREAD_ROUNDS=2000 cargo test --features tiny-segments whatever_happens` |
| `tests/files/network.py`, `slowdisk.py`, `clocks.py` | members that are cut off or have slow lines, a disk with slow flushes, a clock that jumps |
| `tests/files/front.py`, `dump.py` | nginx and Apache as [files.md](files.md#behind-a-proxy-or-a-tunnel) sets them up, TLS, and `mongodump` beside files |
| `tests/files/tunnels.py` | behind a [tunnel](tunnels.md): no first user from elsewhere, the PROXY protocol for drivers and SFTP, real addresses for agents and Prometheus, signatures over a header that Cloudflare replaces, what caches may keep, and a backup through Cloudflare Access |
| `tests/files/together.py` | versions, tags, rules, forms, public files, events and renames in one bucket |
| `tests/files/tiers.py`, `jobs.py` | old files go to cheaper storage and are read from there, with kills between all steps, and jobs copy and delete many files. Google's service is a stand-in |
| `tests/files/copies.py` | live copies on another server: one that is away, kills on both sides, large files that break off, two that copy to each other, another primary, MinIO |
| `tests/files/docs.py` | every command and piece of code in [files.md](files.md), run as it stands there |
| `tests/files/odd.py` | 600 clients at once, 10,000 buckets, a million files in one folder, the longest names |
| `tests/files/hostile.py` | broken requests, wrong signatures, strange names, huge heads, crowds of slow senders, and good requests with random changes |

### What people use

The command line, the shell, the dashboard, the log files and the Docker image.

| Test | What it does |
| --- | --- |
| `tests/programs/dashboard.mjs` | uses the dashboard in a browser: every screen, both themes, desktop to phone, values that try to become part of the page |
| `tests/programs/image.py` | the Docker image as [docker.md](docker.md) says to run it: sign-in, health, stops, kills, TLS, backups |
| `tests/programs/shell.py` | the [shell](shell.md): scripts, options, signing in, TLS, a set that changes its primary, and the prompt on a terminal. With `--mongosh "npx mongosh"`, 147 commands must also show what the real `mongosh` shows |
| `tests/programs/logs.py` | the [log files](logs.md), with a debug build: each kind of error, crash and slow query is in them, no value of a document or query is, an exported time frame has its lines and no others, and full, broken or missing files never stop the server |
| `tests/programs/cli.py` | each operation of the [command line](cli.md) against a server: what it prints, the numbers it ends with, `--readOnly`, limits, transactions, changes and signing in |

### Replica sets and sharded clusters

| Test | What it does |
| --- | --- |
| `tests/chaos/run.py` | replica sets and sharded clusters whose members are killed, cut off, frozen, run out of disk, or have damaged files or a disk that hangs, while transactions and chunk moves go on |
| `tests/chaos/archive.py` | part of the line above, for `--backupTo`: data deleted after kills, members that take over the saving, disks that go away, wrong secrets, damage, and an older state that comes back. Each moment must come back exactly. Give it a build with `tiny-segments`: `python3 tests/chaos/run.py --server target/debug/kalkidb --only moment-from,another-member,in-trouble,old-backups,without-a-set`. `indexes-made` checks that all members and a restore have the indexes that clients made at the same time. `in-a-bucket` does it with S3, through a line that breaks again and again, and needs `S3_SERVER=<versitygw>`, the program of [that name](https://github.com/versity/versitygw) |
| `tests/chaos/together.py` | a sharded cluster with `--backupTo` comes back to one moment: money goes between shards in transactions, chunks move and servers are killed. The moments tried include some in the middle of a commit. Build and run as above, with `--only cluster-comes-back` |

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
| `sweep` | `tests/disk/sweep.py` |
| `disk` | `tests/disk/disk.py` with `fail` and `damage` |
| `crash` | a minute of `tests/disk/crash.py` |
| `kept` | `tests/disk/upgrade.py --kept` |
| `node`, `python` | the tests of these packages against a debug build of the library |
| `client` | the tests of `packages/client` and `packages/mongoose` against a debug build of the server |
| `files` | `tests/files/run.py` |
| `harness`, `cases`, `speed` | only with `--base`: `tests/harness/run.py`, `tests/answers/run_cases.py` and `tests/harness/speed.py` with release builds of both versions |

It needs cargo, `cc`, node, pymongo, boto3 and zstandard. What each check printed stays in `target/checks/logs`, and the files of one that failed in `target/checks/files`.

`tests/run.py` leaves out three quick checks of security. Run them as well, `cargo audit` also now and then without a change, because new faults in crates become known at any time:

```bash
cargo install cargo-audit --locked --version 0.23.0   # once
cargo audit                                           # no crate has a known fault
python3 tests/security/release.py
cargo build --profile quick --locked
python3 tests/security/first_user.py --binary target/quick/kalkidb
```

Nobody tries the server on Windows here, but it has to compile. After a change in `src/base/sys` or in what only some systems have, check that, for example on Debian or Ubuntu:

```bash
apt install gcc-mingw-w64-x86-64
rustup target add x86_64-pc-windows-gnu
cargo check --target x86_64-pc-windows-gnu
```

If you change the Docker image, also build it and test it with `tests/programs/image.py` ([how](docker.md#make-a-new-version)). The other tests need MongoDB, hours, root or a machine of their own, so run those that fit your change.

To run the sweep alone, which takes about five minutes on four cores:

```bash
cargo build --features tiny-segments
python3 tests/disk/sweep.py target/debug/kalkidb 21000
```

A build with `tiny-segments` also says of one document in 16 that it is not in memory, so that all tests try what happens while the disk is read.
`tests/security/limits.py`, `tests/security/audit.py`, `tests/security/attack.py` and the 16 MB cases of the harness need a build without it: its segments are too small for large documents.
Its members keep their questions for records open ([how](replication.md#replication)) however near they are to each other, which others only do from a millisecond on.

It prints each failure that broke a promise in a form that repeats it alone. `new` is the situation it happened in:

```bash
ONLY="fsync directory:6:5:1" python3 tests/disk/sweep.py target/debug/kalkidb 21000 new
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
