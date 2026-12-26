# SandpiperDB for Rust

MongoDB's queries on a local directory, inside your program. There is no server to start, and nothing is async.

```rust
use sandpiperdb_embedded::{Client, bson::doc};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
struct Bird {
    name: String,
    legs: i32,
}

let client = Client::open("./data")?;
let birds = client.database("shore").collection::<Bird>("birds");
birds.create_index(doc! { "name": 1 }, doc! { "unique": true })?;
birds.insert_one(&Bird { name: "sandpiper".into(), legs: 2 })?;
for bird in birds.find(doc! { "legs": { "$lt": 4 } }).sort(doc! { "name": 1 }).run()? {
    println!("{}", bird?.name);
}
client.close();
```

The names are those of MongoDB's driver. Options that have no method are given as a document, with the names that MongoDB's commands use.

- **Transactions and change streams:** `Client::open_with("./data", Options { transactions: true, ..Default::default() })`. The data keeps this once it is on.
- **Certainty:** a write is safe from a crash of your program at once, and from a power cut within a tenth of a second.
  `client.flush()` waits for the disk, and the option `durable` does so for every write.
- **One process at a time** can have a directory open. Threads can share a `Client`, which is cheap to clone.

[What differs from a server](../../docs/embedded.md)

## Use it

It needs Linux and Rust. It is not on crates.io yet:

```toml
[dependencies]
sandpiperdb-embedded = { git = "https://github.com/vinitkumargoel/sandpiperdb" }
```
