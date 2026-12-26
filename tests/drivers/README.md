# Driver tests

The same program in seven clients: MongoDB's drivers for Node.js, Go, Java, Ruby, Rust and Python (asyncio), and mongoose. Each connects with
nothing but a connection string and does what applications do: writes, queries, cursors, indexes, errors, transactions that conflict and are
retried by the driver, change streams that resume, GridFS and compression. It prints one line per check. `run.py` runs it on
MongoDB 9.0.9 and on ours and compares the lines.

```bash
python3 tests/drivers/run.py                  # all that can be built here; --only go,node for some
python3 tests/drivers/run.py > results.jsonl; python3 tests/harness/run.py --include results.jsonl
```

Libraries are downloaded and programs built in `~/.cache/sandpiperdb-harness/drivers`.
