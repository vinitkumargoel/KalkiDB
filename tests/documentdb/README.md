# Tests that others wrote

Two other projects speak MongoDB's protocol and have large open source test suites: [DocumentDB](https://github.com/documentdb/documentdb)
and [FerretDB](https://github.com/FerretDB/FerretDB). These programs run their tests against SandpiperDB. Where a test expects something else than
MongoDB 9.0.9 does, MongoDB is right, so each run also knows what fails there.

| Suite | What it is | Run it | Takes |
| --- | --- | --- | --- |
| Driver tests | [documentdb/functional-tests](https://github.com/documentdb/functional-tests): 62,000 tests in Python, through the official driver | `suites.py drivers` | 10 minutes |
| SQL tests | the tests of DocumentDB's PostgreSQL extension, turned into 37,000 commands that go to SandpiperDB and MongoDB, whose answers are compared | `sql.py --jobs 4` | 2 minutes |
| FerretDB's tests | FerretDB's integration tests: 130,000 checks in Go, most of which compare two servers | `suites.py ferretdb` | 5 minutes |

```bash
pip install pymongo
cargo build --release
python3 tests/documentdb/suites.py drivers                          # all of it, on a replica set with one member; --alone for a single server
python3 tests/documentdb/suites.py drivers core/operator/stages/fill --verbose     # one directory or file, and why its tests fail
python3 tests/documentdb/suites.py ferretdb --only TestAggregate    # only tests whose name matches
python3 tests/documentdb/sql.py --jobs 4 --file window --verbose    # only files whose name matches
```

Each prints the failures that are not in `known.txt` yet, and exits with 1 if there are any or if the server crashed. The suites are downloaded once,
at a fixed commit, into `~/.cache/sandpiperdb-harness/`, as is MongoDB. This needs Linux on x86-64, and also:

- **FerretDB's tests:** Go 1.25 or later.
- **SQL tests, first run only:** PostgreSQL 15 or later (`apt install postgresql`), to read the SQL. It takes about ten minutes more.

## known.txt

One line for each test that is expected to fail: the suite, who fails it, and its name.

- `mongodb`: MongoDB 9.0.9 fails it too. The test asks for something that only DocumentDB or FerretDB does, or for another version of MongoDB.
- `ours`: SandpiperDB differs. [docs/compatibility.md](../../docs/compatibility.md) lists the features behind them.

The four tests of `test_changeStream_early_start_cluster_scope` only fail in a whole run: they ask for all changes since the beginning, and by then
the server has let go of the oldest, as it keeps 990 MB of them. On their own they pass.

After a fix, take the lines out that the run names. To write the list anew after changing the commit of a suite, do a whole run on each server with
`--remember`, first with `--mongodb` and then without. Look at what is new before you commit it: this list must not hide a bug.

## How the SQL tests become commands

DocumentDB's own tests call functions of its PostgreSQL extension, such as `SELECT documentdb_api.insert(...)`. No server but DocumentDB can run those, so:

1. `stand_in.py` reads the names and parameters of those functions from DocumentDB's source, and makes empty ones that only tell what they were called with.
2. `record.py` starts a PostgreSQL of its own, puts them in, runs every SQL file and writes the calls down. Loops, variables and procedures in the SQL all run as usual.
3. `convert.py` turns each call into the command that a client would send.
4. `sql.py` sends them to both servers and compares. Answers that are random or whose order MongoDB doesn't promise are counted on their own.

Tests of what only the extension has, such as its storage tables and planner, are left out.

## Licences

Nothing of these suites is copied into this repository: `known.txt` holds names of tests, and everything else here was written for SandpiperDB.
DocumentDB and its functional tests are under the MIT licence, FerretDB under Apache 2.0. Parts of DocumentDB's SQL tests say they come from MongoDB's own,
which have another licence, so please keep the generated commands out of here too. When a suite finds a bug, write a case of your own in
[`tests/harness/cases/`](../harness/cases/), as `found_by_suites.py` does.
