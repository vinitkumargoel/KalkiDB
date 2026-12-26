# How SandpiperDB is tested

Most of these are Python programs and need `pip install pymongo`. The first lines of each say how to run it. Start with these two:

```bash
cargo test
python3 tests/harness/run.py      # every feature, compared with a real MongoDB 9.0.9 that it downloads (Linux on x86-64)
```

| Test | What it does |
| --- | --- |
| `tests/compare.py` | sends the same random commands to SandpiperDB and MongoDB and compares the answers |
| `cargo test` | index tree, regular expressions, password hashes, roles, JavaScript |
| `tests/cases/js.py` | 887 cases of server-side JavaScript that are run on SandpiperDB and MongoDB and compared |
| `tests/crash.py` | kills the server or cuts its power (`powercut.c`) and checks every confirmed write |
| `tests/embedded/library.c` | the library: opening and closing at any time, forks, two processes on one directory, threads with little room |
| `tests/embedded/bridge.c` | lets the library answer in the place of the server, so that most tests here can run against it: give them `target/bridge` as the server |
| `packages/*/test*` | the packages for Python (`pytest packages/python`), Node.js (`npm test`) and Rust (`cargo test --workspace`) |
| `tests/fuzz.py` | sends damaged messages |
| `tests/stress.py` | many clients changing the same data, then checks the totals |
| `tests/attack.py` | rights, sign-in, damaged messages, commands that never end, crowds of clients |
| `tests/audit.py` | the serious bugs that an audit of the source found: memory and time that nothing counted, depth, rights, and what sets and clusters lost |
| `tests/dashboard.mjs` | uses the dashboard in a browser: every screen, both themes, desktop to phone, values that try to become part of the page |
| `tests/security/` | the same attacks on ours and MongoDB, and attacks on the dashboard ([which there are](../tests/security/README.md)) |
| `tests/disk.py` | full disk, failing system calls (`fail.c`), damaged and missing files, too little memory |
| `tests/geoscan.py` | geo indexes must find what a scan finds, and `$near` the order that distances give |
| `tests/indexscan.py` | random filters on arrays in arrays: an index must find what a scan finds |
| `tests/notscan.py` | the same for `$ne`, `$nin`, `$not` and `$exists` over values of every type and kinds of index |
| `tests/planscan.py` | matches that are few or many, spread out or all at one end of the order asked for: which index is used may change how much is read, never the answer, and `explain` must show that little is read |
| `tests/chaos/run.py` | replica sets and sharded clusters whose members are killed, cut off, frozen and run out of disk, while transactions and chunk moves go on |
| `tests/pipeorder.py` | random pipelines must answer the same when their stages may not change places |
| `tests/spill.py` | sorts too large for memory must answer what Python's sort does, and leave nothing on disk |
| `tests/oplogdiff.py` | random updates must be told in the oplog as MongoDB tells them |
| `tests/swarm.py` | many clients at once with random features, settings, kills and restarts, then checks everything |
| `tests/harness/run.py` | runs cases for each of MongoDB's features on both, compares the answers and counts how many match ([how to use it and add cases](../tests/harness/README.md)) |
| `tests/drivers/run.py` | the same program with eight of MongoDB's drivers and mongoose, and with old versions of three of them ([more](../tests/drivers/README.md)) |
| `tests/apps/shadow.py` | stands between an application and MongoDB, sends every command to SandpiperDB too and compares the answers ([how](../tests/apps/README.md)) |
| `tests/documentdb/suites.py` | runs DocumentDB's 62,000 driver tests and FerretDB's 130,000 checks, which other people wrote ([how](../tests/documentdb/README.md)) |
| `tests/mongotests/run.py` | runs MongoDB's own server tests, the "jstests", on both and lists those that only MongoDB passes ([how](../tests/mongotests/README.md)) |
| `tests/driverspecs/run.py` | runs the tests that all of MongoDB's drivers share, with retries and failures made on purpose ([how](../tests/driverspecs/README.md)) |
| `tests/documentdb/sql.py` | sends the 37,000 commands of DocumentDB's SQL tests to SandpiperDB and MongoDB and compares the answers |
| `tests/harness/speed.py` | compares the speed and memory of two builds, or of a build and MongoDB, with one kind of query at a time and under load |
