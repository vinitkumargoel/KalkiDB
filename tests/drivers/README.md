# Driver tests

The same program in nine clients: MongoDB's drivers for Node.js, Go, Java, C#, Ruby, Rust, PHP and Python (plain and asyncio), and mongoose. Each connects with
nothing but a connection string and does what applications do: writes, queries, cursors, indexes, errors, transactions that conflict and are
retried by the driver, change streams that resume, GridFS and compression. It prints one line per check. `run.py` runs it on
MongoDB 9.0.9 and on ours and compares the lines.

Applications often stay on an old driver, so the Node.js program also runs with drivers 3 to 6, mongoose with 5 to 8, and Python with PyMongo 3.13, 4.0 and 4.6.

```bash
python3 tests/drivers/run.py                  # all that can be built here; --only go,node for some
python3 tests/drivers/run.py > results.jsonl; python3 tests/harness/run.py --include results.jsonl
```

Libraries are downloaded and programs built in `~/.cache/sandpiperdb-harness/drivers`. What can't be built is reported as skipped. If PHP's `mongodb` extension
is not in `php.ini`, `PHP_MONGODB=/path/to/mongodb.so` names it.
