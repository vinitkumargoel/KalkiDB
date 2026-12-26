# MongoDB's own server tests

MongoDB tests its server with thousands of JavaScript programs, the "jstests". `run.py` runs those that a single server or a replica set can
run on a real MongoDB 9.0.9 and on SandpiperDB, and lists the ones that only MongoDB passes.

```bash
cargo build --release
python3 tests/mongotests/run.py core aggregation change_streams    # directories or files under jstests/; about 15 minutes
python3 tests/mongotests/run.py core/query --json last.json        # keeps the results
python3 tests/mongotests/run.py --failed last.json --logs /tmp/logs    # again those that failed, and what they printed
python3 tests/mongotests/run.py --all core/index                   # also those that are known to fail
```

It needs Linux on x86-64 and Node.js 22 or later. The tests and MongoDB are downloaded on the first run into `~/.cache/sandpiperdb-harness/`
(or set `MONGO_SOURCE` to a copy of MongoDB's source). What MongoDB answered is kept there, so later runs need only SandpiperDB.

| File | What it is |
| --- | --- |
| `shell.mjs` | a test shell: it runs MongoDB's own shell scripts and tests in Node.js, in the place of the `mongo` program that MongoDB builds for its tests |
| `io.mjs`, `bson.mjs` | its connection to the server, and its values |
| `skip.txt` | the tests that are known to fail here, each with the reason |

## What skip.txt says

Most of its tests look at how MongoDB works inside: the exact shape of `explain`, its plan cache, its two query engines, its fail points, its
storage engine. The reasons were given by what a test uses. Only about 90 were read one by one, and there may be a real difference behind one
of the others: a second look at those 90 found fifteen. A test that fails and is not in the list has not been explained yet.

## Licence

MongoDB's tests are under the Server Side Public License, so nothing of them is copied into this repository, and please keep it that way.
When one finds a bug, write a case in your own words in [`tests/harness/cases/`](../harness/cases/), as `found_reads.py`, `found_writes.py`
and `found_changes.py` do.
