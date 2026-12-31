---
title: Embedded, without a server
seo: "Embedded MongoDB-compatible database library | KalkiDB"
description: "An embedded document database for Python, Node.js, Rust and C: MongoDB-compatible queries on a local directory, with no server to run."
group: Tools
order: 24
---

KalkiDB is also a library. Your program opens a directory, and there is no server to run. It has the same engine, the same data files and the same commands.

## Choose the library or the server

| Take the library when | Take the server when |
| --- | --- |
| one program uses the data | several programs or machines share it |
| you want nothing to run or look after | you need users, the dashboard, replicas or shards |

You can change your mind: close the one, and start the other on the same directory.

## Build and install the library

There are no ready-made packages yet. All of them need Linux, [Rust](https://rustup.rs) and a C compiler, and a copy of the repository. Run these commands in it.

```bash tab="Python"
pip install ./packages/python
```

```bash tab="Node.js"
cd packages/node && npm install && npm run build   # Node.js 20.19 or later
```

```bash tab="Rust"
# in your Cargo.toml: kalkidb-embedded = { path = "../kalkidb/packages/rust" }
cargo add serde --features derive
```

```bash tab="C"
cargo build --release -p kalkidb-library   # target/release/libkalkidb.so and .a
```

| Language | Looks like |
| --- | --- |
| Python | PyMongo |
| Node.js, TypeScript | MongoDB's Node.js driver |
| Rust | MongoDB's Rust driver, without async |
| C, and whatever can call it | ten functions, with commands as BSON or JSON. The header is in `library/include` |

## Open a directory and use it

```python tab="Python" title="app.py"
import kalkidb

client = kalkidb.Client("./data")
birds = client.shore.birds
birds.insert_one({"name": "heron", "legs": 2})
print(birds.find_one({"name": "heron"}))
client.close()
```

```js tab="Node.js" title="app.mjs"
import { MongoClient } from "kalkidb";

const client = await MongoClient.connect("./data");
const birds = client.db("shore").collection("birds");
await birds.insertOne({ name: "heron", legs: 2 });
await client.close();
```

```rust tab="Rust" title="src/main.rs"
use kalkidb_embedded::{Client, bson::doc};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
struct Bird {
    name: String,
    legs: i32,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let client = Client::open("./data")?;
    let birds = client.database("shore").collection::<Bird>("birds");
    birds.create_index(doc! { "name": 1 }, doc! { "unique": true })?;
    birds.insert_one(&Bird { name: "heron".into(), legs: 2 })?;
    Ok(())
}
```

```c tab="C" title="app.c"
#include <stdio.h>
#include "kalkidb.h"

int main(void) {
    kalkidb *db;
    kalkidb_reply reply = {0};
    char why[200];
    if (kalkidb_open("./data", 0, &db, why, sizeof why)) return puts(why), 1;
    kalkidb_run_json(db, "{\"find\": \"birds\", \"filter\": {\"legs\": 2}, \"$db\": \"shore\"}", &reply);
    puts((char *)reply.data);
    kalkidb_reply_free(&reply);
    kalkidb_free(db);
    return 0;
}
```

The directory `./data` is made if it isn't there. The Python example prints `{'_id': ObjectId('…'), 'name': 'heron', 'legs': 2}`.

## Turn on transactions and change streams

They are an option when you open the directory, as they need a log of all changes. The data keeps the option once it is on.

```python
client = kalkidb.Client("./data", transactions=True)
```

## Safety and limits of a directory

- **One process at a time** can have a directory open. A second one gets an error at once. Threads share it freely.
- **When your program crashes,** everything it wrote is still there. A power cut can take the last tenth of a second. `client.flush()` waits for the disk.
- **After a fork,** open the directory anew in the child, once the parent has closed it.
- **Back up while it is open** with `client.admin.command("createBackup", backupDir="/data/backup-monday")`.
- **There are no users.** Whoever can read the directory can read the data.
- **Not there:** users, replication to other machines, sharding and the dashboard. S3 file storage is part of the server, not of the library.

**Next:** [work with documents](documents.md), or [install the server](install.md).
