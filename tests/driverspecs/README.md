# The tests that all of MongoDB's drivers share

MongoDB publishes [specifications](https://github.com/mongodb/specifications) for its drivers, with tests in files that every driver runs:
sessions, transactions, retries, change streams, bulk writes, monitoring and more. `run.py` runs them through the test suite of PyMongo,
the driver for Python, on a real MongoDB 9.0.9 and on SandpiperDB, and lists the tests that only MongoDB passes.

```bash
cargo build --release
python3 tests/driverspecs/run.py                         # everything that talks to a server; about 5 minutes
python3 tests/driverspecs/run.py change_stream cursor    # these files of PyMongo's suite
```

It needs Linux on x86-64 and Python 3.10 or later. PyMongo's source, the packages for its tests and MongoDB are downloaded on the first run
into `~/.cache/sandpiperdb-harness/`. The server is started with `--setParameter enableTestCommands=1`, see below.

3,361 of the 3,363 tests that MongoDB passes pass here too. The other two:

- `test_connection_pool_is_not_cleared` changes a parameter for the rate of new connections, which SandpiperDB does not have.
- `test_unix_socket` needs a Unix socket, which SandpiperDB does not open.

## Fail points

The tests of retries need a server that fails when told to. With `--setParameter enableTestCommands=1`, and only then, SandpiperDB has the
command `configureFailPoint` with four of MongoDB's fail points: `failCommand`, `onPrimaryTransactionalWrite`, `failGetMoreAfterCursorCheckout`
and `maxTimeAlwaysTimeOut`. Never start a server for real data that way: any client could make it fail.

## Licence

The specifications are under a licence that does not allow every use (CC BY-NC-SA 3.0), so none of their files are in this repository.
