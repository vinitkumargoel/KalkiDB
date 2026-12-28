# KalkiDB inside your application

KalkiDB is also a library: your program opens a directory, as it would open a SQLite file, and there is no server to run. It has the same
engine and data files as the server, and takes the same commands.

| Language | Package | Looks like |
| --- | --- | --- |
| Python | [`packages/python`](../packages/python/README.md) | PyMongo |
| Node.js, TypeScript | [`packages/node`](../packages/node/README.md) | MongoDB's Node.js driver |
| Rust | [`packages/rust`](../packages/rust/README.md) | MongoDB's Rust driver, without async |
| C, and whatever can call it | [`library`](../library/include/kalkidb.h) | ten functions; commands as BSON or JSON |

There are no ready-made packages yet: each page says how to build its own. All of them need Linux.

```python
import kalkidb

client = kalkidb.Client("./data")
client.shore.birds.insert_one({"name": "heron", "legs": 2})
```

From C, after `cargo build --release -p kalkidb-library`, which makes `target/release/libkalkidb.so` (13 MB once stripped) and `libkalkidb.a`:

```c
#include "kalkidb.h"

kalkidb *db;
kalkidb_reply reply = {0};
char why[200];
if (kalkidb_open("./data", 0, &db, why, sizeof why)) return puts(why), 1;
kalkidb_run_json(db, "{\"find\": \"birds\", \"filter\": {\"legs\": 2}, \"$db\": \"shore\"}", &reply);
puts((char *)reply.data);
kalkidb_reply_free(&reply);
kalkidb_free(db);
```

## Library or server?

Take the library when one program uses the data and speed or simplicity counts. Take the server when several programs or machines share it, or when
you need users, replicas or shards. You can change your mind: close the one, and start the other on the same directory.

## What to know

- **One process at a time** can have a directory open. A second one, library or server, gets an error at once. Threads share a handle freely, and one
  process can have several directories open.
- **Safety:** when your program crashes, everything it wrote is still there. A power cut can take the last tenth of a second. Flush, or write with `j: true`,
  for what must not be lost. The server's drivers wait for the disk by default when transactions are on; the library does not.
- **Transactions, change streams and retryable writes** are an option when you open the directory, because they need a log of all changes: up to 990 MB of
  disk. The data remembers it. Such a directory is a replica set `rs0` whose only member is `localhost:27017`, so a server takes it over with
  `--replSet rs0` on that port.
- **Backups:** the command `createBackup` copies the open directory to a new one while threads go on writing: `client.admin.command("createBackup",
  backupDir="/data/backup-monday")` in Python. [How it works and how to restore](backups.md)
- **Opening reads the data once** to check it, and builds the indexes if they weren't saved: at most 0.4 seconds for a million small documents. Indexes
  stay in memory, 11 MB in that case. Closing saves them in the directory (`.idx` files, [more](limits.md)), which takes a fifth of a second for 3 million
  documents with three indexes.
- **After a fork**, only the parent can go on. Open the directory in the child, once the parent has closed it.
- **When the disk fails, the program goes on** and only that database stops: every command on it gets the error with code 39 (`FileStreamFailed`), also those
  that wait or only read, because going on could lose what was confirmed. Close it and open the directory again to see what is saved. A command that got
  the error may have been carried out or not; everything that was confirmed before is there, unless the disk lost it. A server ends in the same place.
  A full disk is no such failure: writes are refused until there is room.
- **Many long queries at once** in Node.js take turns, one for each core at a time, so that a hundred of them leave time for your JavaScript. One that
  has just begun goes before those that have had a turn, so a short report hardly waits for long ones. Writes, transactions and change streams take no turns. From C, `KALKIDB_TURNS` does the same.
- **Three things still end the program:** no memory left, more recursion than a command has room for, and a Rust program that is built with `panic = "abort"`, because
  the way out of a failure is to unwind. The library also handles the signal `SIGBUS`, with which the kernel says that a mapped file cannot be read. It passes on
  what is not about its own files to the handler that was there before. A program that sets another handler later has to do the same, or such a page ends it.
- **Not there:** users and passwords, replication to other machines, sharding, the dashboard, and the commands `shutdown` and `replSet...`. Whoever can read the
  directory can read the data.

## How it is built

`src/embed.rs` runs a command on the thread that calls, on a stack of its own, since recursion may need more than the caller has. What waits, such as a change
stream, sleeps on a condition that writes wake. Threads that ask for the disk at the same time share one flush. Three threads of the library's own put
the log on disk ten times a second, tidy up and delete expired documents. A large `$group` or `$count` starts others for as long as it runs, for at most half of the cores. `src/own.rs` keeps apart what belongs to each open database. `src/fail.rs` ends one of them when it fails, where a server would stop.

`src/c.rs` is the C interface, with which Python and Node.js work. `src/turns.rs` shares the cores between long queries, in a server as well. The library is built from the server's source as one crate: split in two, the
compiler made grouping up to 25% slower. The Rust package has that disadvantage.

[How it compares with SQLite](sqlite.md) · [How it is tested](testing.md)
