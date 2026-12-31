---
title: Embedded, without a server
description: Open a directory from Python, Node.js, Rust or C, as you would open a SQLite file.
group: Tools
order: 24
---

KalkiDB is also a library. Your program opens a directory, and there is no server to run. It has the same engine, the same data files and the same commands.

```python
import kalkidb

client = kalkidb.Client("./data")
birds = client.shore.birds
birds.insert_one({"name": "heron", "legs": 2})
print(birds.find_one({"name": "heron"}))
client.close()
```

## Library or server?

| Take the library when | Take the server when |
| --- | --- |
| one program uses the data | several programs or machines share it |
| you want nothing to run or look after | you need users, the dashboard, replicas or shards |

You can change your mind: close the one, and start the other on the same directory.

## Build and install

There are no ready-made packages yet. All of them need Linux, Rust and a C compiler, and a copy of the repository.

| Language | Build | Looks like |
| --- | --- | --- |
| Python | `pip install ./packages/python` | PyMongo |
| Node.js 20.19 or later | `cd packages/node && npm install && npm run build` | MongoDB's Node.js driver |
| Rust | add `packages/rust` as a path dependency | MongoDB's Rust driver, without async |
| C | `cargo build --release -p kalkidb-library` | ten functions, with commands as BSON or JSON |

### Node.js

```js
const { MongoClient } = require("kalkidb");

const client = await MongoClient.connect("./data");
const birds = client.db("shore").collection("birds");
await birds.insertOne({ name: "heron", legs: 2 });
await client.close();
```

### Rust

```rust
use kalkidb_embedded::{Client, bson::doc};

let client = Client::open("./data")?;
let birds = client.database("shore").collection::<Bird>("birds");
birds.create_index(doc! { "name": 1 }, doc! { "unique": true })?;
birds.insert_one(&Bird { name: "heron".into(), legs: 2 })?;
```

### C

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

## Transactions and change streams

They are an option when you open the directory, as they need a log of all changes. The data keeps the option once it is on.

```python
client = kalkidb.Client("./data", transactions=True)
```

## What to know

- **One process at a time** can have a directory open. A second one gets an error at once. Threads share it freely.
- **When your program crashes,** everything it wrote is still there. A power cut can take the last tenth of a second. `client.flush()` waits for the disk.
- **After a fork,** open the directory anew in the child, once the parent has closed it.
- **Back up while it is open** with `client.admin.command("createBackup", backupDir="/data/backup-monday")`.
- **There are no users.** Whoever can read the directory can read the data.
