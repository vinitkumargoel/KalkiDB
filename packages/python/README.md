# SandpiperDB for Python

MongoDB's queries on a local directory, inside your program. There is no server to start, and the methods are PyMongo's.

```python
import sandpiperdb

client = sandpiperdb.Client("./data")
birds = client.shore.birds
birds.insert_one({"name": "sandpiper", "legs": 2})
birds.create_index("name", unique=True)
print(birds.find_one({"name": "sandpiper"}))
client.close()
```

The documents, results, errors and requests (`UpdateOne`, `InsertOne` and so on) are the classes of PyMongo and its `bson`, which
this package installs. Existing code mostly needs another first line. For asyncio, call it through `asyncio.to_thread`.

- **Transactions and change streams:** open with `Client("./data", transactions=True)`. The data keeps this once it is on.
- **Certainty:** a write is safe from a crash of your program at once, and from a power cut within a tenth of a second.
  `client.flush()` waits for the disk, and `write_concern=WriteConcern(j=True)` does so for every write.
- **One process at a time** can have a directory open. Threads can share a `Client`. After a fork, open it again in the child.

[What differs from a server](../../docs/embedded.md)

## Build it

It needs Linux, Rust and a C compiler; there are no ready-made packages yet.

```bash
pip install ./packages/python
```

To test it: `pip install pytest`, then `pytest packages/python`.
