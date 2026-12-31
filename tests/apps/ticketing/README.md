# Selling tickets on KalkiDB and MongoDB

A box office for live events: a waiting queue, seats that are held for a while, payments and refunds that are tried again, and several worker processes
that share a queue of jobs in the database. The same code runs on KalkiDB and on a real MongoDB 9.0.9, with the official Node.js driver 8.0.0.

```bash
cargo build --release
cd tests/apps/ticketing && npm install && pip install pymongo
node sale.mjs kalkidb --seconds 25 --restarts kill,stop,kill       # and the same with mongodb
```

| Program | What it does |
| --- | --- |
| `sale.mjs` | the sale, with 9 processes. `--cut 0.001` cuts connections before a request or before its answer, `--restarts` kills, stops, freezes or steps down servers, `--members 3` runs a replica set of three, `--tabs` adds customers with two tabs. Workers are always killed too |
| `clash.mjs` | several sessions send the same random commands in the same order to both, with transactions left open across each other. Compares every answer, error code and label, and what is stored |
| `probes.py` | crashes, writes sent twice, locks, expiry, change streams and changes of the schema, one by one |
| `reports.mjs` | 18 reports of a box office and random ones over 40,000 orders, answers and times |
| `repro/duplicate_that_is_gone.py` | the bug below. Ends with 1 while it is there |

After a sale `lib/check.mjs` looks at every rule: no seat sold twice, everything confirmed is still there, the money equals what the payment company
charged, no job is lost or done twice, a copy made from the change stream equals the database, indexes find what scans find, and members are equal.
During the sale a process checks the same sums in one snapshot after another.

## What was found on 30 December 2026, commit `88cfc91`

### 1. A transaction is told "duplicate key" for a value that nobody has

Transaction A begins. Somebody else takes a value of a unique index (or an `_id`) and gives it back. A inserts it. MongoDB answers `WriteConflict` (112) with
`TransientTransactionError`, so `withTransaction` tries again and succeeds. KalkiDB answers `DuplicateKey` (11000) without the label, so the application gives up.

```bash
python3 repro/duplicate_that_is_gone.py     # 7 of 12 cases differ
node sale.mjs kalkidb --tabs --seconds 15   # customers whose two tabs hold seats and give them back
```

In the sale 116 of 825 such customers got the error on KalkiDB, and none of 660 on MongoDB. No data is wrong afterwards.

The cause, from reading the code and not yet tried: `Changes::check` in `src/storage/mvcc.rs` answers `dup()` when `freed` has a time after the transaction's
snapshot, taking the key as "in use when this transaction began". But `freed` does not say since when the key was in use, so it may have been taken after the
snapshot too. Those cases should be `conflict()`.

### Small differences

`python3 probes.py small` and `python3 probes.py operator` show them. All but the third are fixed since (`tests/harness/cases/found_by_apps.py`).

- **A write that runs out of time** (`maxTimeMS`) got no `writeConcernError` beside error 50. MongoDB adds one.
- **`$currentOp`** showed only `parameters` and `timeOpenMicros` of an open transaction. `readTimestamp`, `startWallClockTime`, `timeActiveMicros`, `timeInactiveMicros` and `expiryTime` were missing.
- **An `_id` that an open transaction has deleted and put back:** another insert of it waits for that transaction. MongoDB refuses it at once as a duplicate. The end is the same.
- **The words of some errors:** duplicate keys in an upsert lacked "Plan executor error during update :: caused by ::".

### What held

Sales with cut connections, killed, stopped, frozen and deposed servers kept every rule, on both. All 318 reports gave the same answers.
MongoDB's own trap applies here as well: a killed process leaves its transactions open, and they hold their seats until `transactionLifetimeLimitSeconds` (60 by default) is over.
