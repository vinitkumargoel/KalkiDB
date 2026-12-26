# Comparison harness

Runs the same operations on our server and on a real MongoDB 9.0.9, compares the full answers and what is stored
afterwards, and counts each feature as works, partial or pending.

```bash
pip install pymongo
python3 tests/harness/run.py                            # every feature; builds nothing, uses target/release
python3 tests/harness/run.py --area "Update operators"  # one area (any part of its name), or --feature '$push'
python3 tests/harness/run.py --area Index --case unique --verbose     # only cases with that text in their name, all answers
python3 tests/harness/run.py --area Aggregation --random 60           # also random cases for 60 seconds; --seed repeats a run
python3 tests/harness/run.py --on single,replset        # only cases for these servers; for the library, with --binary target/bridge
python3 tests/harness/run.py --json now.json --against before.json    # what got better and worse; exit code 1 if anything got worse
python3 tests/harness/run.py --documentdb ghcr.io/documentdb/documentdb/documentdb-local:latest --area Index   # DocumentDB in our place; needs Docker
```

The first run downloads MongoDB from Docker Hub into `~/.cache/`. Every run starts its own servers on free ports and
removes them afterwards, so several runs can share a machine.

In the result, "Wrong but ok" counts cases where our server answers ok with something else than MongoDB, the worst kind of difference. What differs only because an
earlier write or transaction of the case was refused is not counted. "Only field
order" counts those whose answers have the same content in another order. A crash of our server is always reported and makes the exit code 1.

## Speed and memory

```bash
python3 tests/harness/speed.py /tmp/main/sandpiperdb target/release/sandpiperdb   # did this change make anything slower or bigger? exit code 1 if so
python3 tests/harness/speed.py mongodb target/release/sandpiperdb --queries       # which kinds of query are slower than in MongoDB?
```

It needs `cc`, takes about two minutes, and should have the machine to itself. `--load` or `--queries` runs one half, `--only text` a part of it.
The two builds take turns in short slices, and a figure counts as worse only if it is more than 7% off (`--tolerance`) in the median, in the best
slice and in three quarters of the pairs, three times in a row. Comparing a build with itself should report nothing; if it does, the machine is too busy.
Add a line to `queries.py` for each new feature that does work per document.

## Writing cases

A module in `cases/` has a list `CASES`, and may have `generate(seed)`, which yields random cases for ever.
A case is a dict. Steps are raw commands, sent without a driver, so nothing is added or hidden.

```python
from lib import Ref
from bson import Int64

CASES = [
    {"area": "Update operators", "feature": "$push", "name": "position and slice",
     "setup": {"c": [{"_id": 1, "a": [1, 2]}]},
     "steps": [{"update": "c", "updates": [{"q": {"_id": 1}, "u": {"$push": {"a": {"$each": [9], "$position": 0, "$slice": 2}}}}]}]},

    {"area": "Reading and writing", "feature": "getMore", "name": "second batch",
     "setup": {"c": [{"_id": i} for i in range(5)]},
     "steps": [{"run": {"find": "c", "batchSize": 2, "sort": {"_id": 1}}, "as": "f"},
               {"getMore": Ref("f.cursor.id"), "collection": "c"}]},
]
```

| Key of a case | Meaning |
| --- | --- |
| `area`, `feature`, `name` | Area and feature as spelled in `features.json`. `name` is unique for the feature within a file. A module names features that are missing there in `FEATURES = {"area": ["feature"]}`. |
| `setup` | Collections to make: `{"c": [documents]}` or `{"c": {"options": {...}, "docs": [...], "indexes": [{"key": {"a": 1}, "name": "a_1"}]}}`. `options` go to `create`. |
| `steps` | What to run, in order. See below. |
| `on` | Servers it needs: `"single"` (default), `"replset"` (one member), `"replset3"`, `"testing"` (one member that takes test commands such as `configureFailPoint`), `"sharded"`, `"auth"` (with TLS offered). |
| `fails` | `True` if MongoDB refuses a step on purpose. Without it, an error from MongoDB, `writeErrors` included, is reported as a mistake in the case. `"lost"`: MongoDB closes the connection, as after `shutdown`. `"maybe"`: whatever MongoDB answers is right. Steps after a refused one still run. |
| `unordered` | `True` if documents may come back in any order. |
| `ignore`, `only` | Dotted paths to leave out of every reply, or the only ones to compare. `*` stands for any key or array position. |
| `sets` | Dotted paths of arrays without an order, such as `["users.*.roles", "roles.*.privileges.*.actions"]`. |
| `state` | `False` skips the comparison of all documents, options and indexes of the case's database after the last step. |
| `timeout` | Seconds to wait for one answer (default 60). |
| `alone` | `True` if it changes a server-wide setting: nothing else runs meanwhile. |

A step is a command, or a dict with `run` and any of these:

| Key of a step | Meaning |
| --- | --- |
| `run` | The command. `$db` is the case's own database unless given. |
| `as` | A name for the reply. `Ref("name.path.0.to.value")` in a later step is replaced by that value, separately for each server. |
| `all` | `True` reads the cursor to its end and compares all documents together, whatever the batch sizes were. |
| `client` | Any text: another connection. Steps without it share one. |
| `user` | `("name", "password", "database")`: that connection signs in first. On `auth`, the default connection is an administrator; `"user": None` is nobody. |
| `background`, `join` | `{"run": ..., "client": "b", "background": True, "as": "x"}` doesn't wait; `{"join": "x"}` waits and compares its reply. |
| `until` | `{"path": value}`: repeats the command until the reply has that value, up to `timeout` seconds (default 75). |
| `same` | Any text: all steps of the case with the same text must give the same documents on our server, for example one query with several hints. |
| `sleep`, `restart` | Steps of their own: `{"sleep": 0.5}`; `{"restart": "clean"}` or `{"restart": "kill"}`, only with `alone`. |
| `fails`, `unordered`, `ignore`, `only`, `sets` | As for a case, for this step. |

- The text `@db` in any string becomes the name of the case's database, as in `{"renameCollection": "@db.a", "to": "@db.b", "$db": "admin"}`.
- Values are compared by BSON type and exact value, and fields by order. Doubles are compared to 13 digits. Errors are compared by code and name; add
  `"message": True` to a step to compare the text too.
- ObjectIds, dates and timestamps made during the run are only compared by type, and open cursors only by being open.
- `$clusterTime`, `operationTime`, `opTime` and `electionId` are never compared.
- Users and roles of the case's database are removed before and after a case on `auth`.
- Helpers shared by several modules go next to `lib.py`, which modules can import from.
- When steps can't say it, use `"call": function` instead of `steps`. It gets a context `x` with `x.db` and `x.client(**options)` (pymongo), `x.run(command)`,
  `x.name` (the case's database), `x.port` and `x.tool("mongodump", ...)`, and returns the value to compare.
  A function that catches a refusal returns `"refused: ..."` or `["refused", ...]`, so that it isn't counted as a wrong answer.
  An error in the function's own Python (not a refusal from the server, a tool that fails or a file error) on MongoDB is listed under "Check these cases".

## Separate programs

Tests that a list of commands can't express (killing servers, network splits, broken bytes, long random runs) are programs of their own under `tests/`.
Each prints one JSON object per line for each result: `{"id": "failover-1", "area": "...", "feature": "...", "status": "pass" | "fail" | "skipped", "detail": "..."}`,
and exits with 1 if anything failed. `run.py --include results.jsonl` counts them in the same table.
