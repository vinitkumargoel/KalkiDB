# A factory's ERP

An application written to try KalkiDB beside MongoDB: multi-level bills of materials, planning, stock lots in three warehouses, purchasing, production,
sales, costing, and a journal that must balance. Each step is one transaction over up to ten collections. Nothing in it knows which server it talks to.

| Program | What it does |
| --- | --- |
| `lockstep.py` | one user does the same work on both servers, and every reply is compared to the byte |
| `live.py` | users, period close, checks, reports in snapshots, a change stream that feeds a copy, and index builds all at once. `--crash` runs a command that kills the server meanwhile |
| `fuzz.py` | random reports and mass updates over two years of history, on both |
| `txnfuzz.py` | random long transactions, kept or undone, that read back what they changed, on both |
| `schedule.py` | four sessions and plain writes on the same 24 lots in a random order: conflicts, waits and what each one sees, on both |
| `selfcheck.py` | many writers, then each report in a transaction, by a scan and as usual: all must say the same |
| `corners.py` | 22 situations that ordinary work seldom meets, on both |
| `speed.py` | how long the reports take on both, as usual and in a transaction |
| `repro.py` | the differences found, each as small as it gets |

`base.py`, `setup.py`, `modules.py`, `reports.py` and `checks.py` are the application. `checks.py` holds the rules: journal = balances, stock = its accounts,
lots = stock ledger, reservations = orders, no gap in any number, nothing posted to a closed period.

```bash
pip install pymongo
mongod --port 27101 --dbpath /tmp/a --replSet rs         # then replSetInitiate on each
kalkidb --port 27102 --dbpath /tmp/b --replSet rs
python3 tests/apps/factory-erp/lockstep.py mongodb://127.0.0.1:27101 mongodb://127.0.0.1:27102
python3 tests/apps/factory-erp/repro.py mongodb://127.0.0.1:27101 mongodb://127.0.0.1:27102
```

They drop and fill databases of their own (`erp1`, `live`, `hist1`, ...), so use empty servers.

## What was found on 30 December 2026

KalkiDB at 88cfc91 and MongoDB 9.0.9. The numbers are those of `repro.py`.

| | What | MongoDB | KalkiDB |
| --- | --- | --- | --- |
| 1 | More than 64 MB gathered in one document between two stages, by `$push`, `$lookup` or `$facet`, even if the next stage counts, filters or unwinds it | works (tried up to 90 MB) | failed with code 13548; works since the fix of the same day (`tests/bugs/large_documents_between_stages.py`) |
| 3 | `errInfo` of a `$jsonSchema` beside other conditions | has its `title` and `description` in `clausesNotSatisfied` too | left them out there; fixed since (`tests/harness/cases/found_by_apps.py`) |
| 4 | `findAndModify` on a time series with retryable writes, the drivers' default | refuses, code 7308305 | does it |
| 5 | A hint for an index that is newer than the snapshot | refuses, code 2 | uses it, and the answer is right |
| 9 | An insert into a time series inside a transaction, which neither allows | the command fails, code 263 | the same code, but as an entry in `writeErrors` |
| 7 | Speed: different pairs counted in a transaction, 100,000 documents | 16 ms | 42 ms (0.5 ms outside of one) |

Twice MongoDB is the odd one: a window over months leaves out documents at the end of long months (6), and `$merge` with `let` and `whenNotMatched: "discard"` doesn't know `$$new` (2).

Not faults: the last digits of sums of doubles, whether 3 or 3.0 stands for a group of both, the order of rows without a sort, and the words of a few errors.
