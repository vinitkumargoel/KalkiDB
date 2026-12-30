# The log: what to send when something goes wrong

KalkiDB writes down every kind of error, every crash and every slow query, in files that are made to be sent to someone else. They
hold no values of documents or queries.

## Send the log of a time frame

On the server's machine, whether the server runs or not:

```bash
kalkidb logs --dbpath /data --last 2h
kalkidb logs --dbpath /data --from 2026-12-29T19:30:00+05:30 --to 2026-12-29T21:00:00+05:30
```

This makes one file, `kalkidb-logs-….log`, and shows what is in it. Without a browser or a terminal on that machine:

- **In the [dashboard](dashboard.md):** Server, Log, Download. It takes the time in your own time zone, and asks for the right `getLog`, which `clusterMonitor` has.
- **With Docker:** `docker exec kalkidb kalkidb logs --dbpath /data --last 2h --out - > kalkidb.log`

Send it soon after it happened: the oldest files are deleted when all of them take more than 200 MB.

## Read one that you were sent

`kalkidb logs --read kalkidb.log` puts what is alike together: crashes, errors by how often they came, and slow queries by the time they took in all.

```
Crashes and bugs: none

Errors:
  32 x DuplicateKey (11000) in insert shop.people
      E11000 duplicate key error collection: shop.people index: name_1 dup key: {?}

Slow queries:
  212 x shop.orders  {"find":"orders","filter":{"city":"?string"},"sort":{"day":-1}}
      412 ms on average, 1893 ms at most, plan COLLSCAN, 21200000 documents read for 4180 found
      It reads the whole collection: an index may help
```

"MongoDB is faster here" can be looked into with the same file: it has the query's shape, its plan, how much it read, [what it waited for](slow.md), the
collection's size and indexes, and how busy the server was in that minute. If the query takes less than 100 ms, have the server started with a
lower limit first, such as `--slowms 20`, or run `db.setProfilingLevel(0, { slowms: 20 })`, which holds until the next start.

## What is in it

Each line is JSON in [the form of MongoDB's log](https://www.mongodb.com/docs/manual/reference/log-messages/), so programs that read that can read this.

| `id` | What it says |
| --- | --- |
| 70001 | the version, machine and options. Each file begins with it |
| 70010, 70011 | a command failed, or some statements of a write: the error, the command's shape, who sent it, how long it took |
| 51803 | a slow query, with the fields that MongoDB has for it |
| 70020 | how many documents and which indexes a collection with slow queries has, once an hour |
| 70021 | how often the same came again. Of errors and slow queries that are alike, ten in a minute are written and the others counted |
| 70012, 70013 | a bug in KalkiDB: where it was, the functions that led there, and the command that met it |
| 70014, 70015 | the process crashed: the signal, the command that ran, and the places in the program |
| 70004, 70005 | why the server gave up, or did not start |
| 70003 | the last run did not end in good order: it crashed, was killed (as when memory runs out), or the machine went down. The next start says so |
| 70002 | the server was stopped |
| 70030 | every minute with work: operations, mean times, errors, connections, processor, memory, free disk |
| 70040 | with `--s3Log`, each request at the [S3 door](files.md): what it asked for, the bucket, the key and the address it came from, the status, bytes and milliseconds. Not the name of the file |
| 70031 | so many lines are missing, because the disk was full or too slow |
| 0 | everything else that the server says on the standard error |

The places in 70015 become names with the same program: `addr2line -i -f -e kalkidb 0xf5347b …`. The one in the Docker image names functions, but no lines.

What keeps `kalkidb shell`, `kalkidb find` and the others, `restore` and `backup` from working where no server can note it, such as an address that
does not answer, goes to `.kalkidb_log` in the user's home. `kalkidb logs` adds it if the same user runs it.

## What is not in it

Values are left out before anything is written, so the files on the server don't have them either.

- **In commands**, a value is replaced by its type: `{"name": "?string", "age": {"$gt": "?int"}}`. Documents are only counted.
- **In errors**, the values that came with the command are taken out, and everything else in quotes or braces and all numbers. An error's text is free,
  so this is thorough but no proof: look through a file before you send it if a single word would do harm.
- **What does stand there:** names of databases, collections, fields, indexes, users and programs, addresses of clients and members, the paths and
  options of the server. Passwords never do. If your field names are data themselves, such as `{"visits": {"bob@example.com": 3}}`, they are in it.

## Options

| | |
| --- | --- |
| `--logDir <dir>` | where the files go, instead of `logs` in the data directory. `off` for none. A router (`--configdb`) has none without this |
| `--logSize <n>` | megabytes for all of them, at least 10 (default: 200, or a fiftieth of the disk if that is less) |
| `--slowms <n>` | milliseconds from which on a query is slow (default: 100; 0 for all of them) |

`db.adminCommand({ logRotate: 1 })` begins a new file. On Linux only the user that runs the server can read them. Backups don't contain them.

## What it costs

Commands don't wait for the disk: one thread writes the lines, and when it can't keep up they are dropped and counted. A disk that is full or broken, or
files that someone deleted, never stop the server. Measured on 29 December 2026 against the version before, on 4 cores with 32 connections: reads, inserts,
updates and `ping` differed by -2% to +3%, which is less than from one run to the next, and memory by nothing.

## Not yet

- A database [inside an application](embedded.md) has no files: its errors go to the application, and so does its log.
- Connections that come and go are counted each minute and not listed.
- On Windows it was only tried [under Wine](windows.md#what-was-tried), and on macOS it was compiled but never ran.
