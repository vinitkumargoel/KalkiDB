# A bank ledger on KalkiDB and MongoDB

A small bank that runs unchanged on both databases, to find where they differ: accounts in five currencies, double-entry transfers, currency
exchange, payroll, card holds and captures, reversals, interest, statements and an outbox. Each payment is one transaction over up to six
collections, has a key so that sending it twice pays once, and keeps its amounts as `Decimal128`.

```bash
cargo build --release                       # or KALKIDB=<program>
cd tests/apps/bank-ledger && npm install    # Node.js 22 or later
node run.js                                 # all checks; takes MongoDB 9.0.9 from the harness, or MONGOD=<program>
node run.js conflicts load                  # only some
SEEDS=2,3 STEPS=4000 KINDS=1 node run.js parity
```

It starts its own servers on free ports and removes their files. It ends with 1 when something differs.

| Check | What it does |
| --- | --- |
| `parity` | a month of the bank, the same steps with the same ids and clock on both; every answer, error, report and document is compared |
| `interleave` | three sessions with overlapping transactions, step by step in a random but fixed order |
| `conflicts` | every short history of a key that others insert, change or delete after a transaction began, and then the transaction uses it |
| `edges` | decimals at their limits, 30 MB in one transaction, transactions that are forgotten or killed, writes and commits sent twice, also across a restart, change streams resumed after a crash, collections changed in transactions, reads of the past, races of upserts |
| `queries` | random filters, reports and window functions over 40,000 entries, while entries and indexes change. An even seed adds odd amounts such as `NaN`, `-0` and `1E+6000` |
| `load` | 24 clients on 12 accounts, some payments sent three times at once, beside audits in snapshots and a reader of the change stream that keeps its own balances |
| `kill`, `cut`, `failover` | the server is killed, connections are cut before or after the answer, the primary of three is killed, paused, stopped or told to step down. Clients ask again with the same key |

After the last three no answered payment may be missing or paid twice, all books must balance, `validate` must pass and all members must hold the same data.

## What was found on 30 December 2026, with commit `88cfc91`

### Bug, fixed since: "duplicate key" for a key that no document has

A transaction takes its snapshot. Meanwhile others insert a key **and delete it again**. When the transaction then uses this key, KalkiDB answers `11000 DuplicateKey`, where
MongoDB answers `112 WriteConflict` with the label `TransientTransactionError`. It concerns `_id` and other unique indexes, and inserts, upserts and updates.

The first error is final and the second means "try again", so `withTransaction()` of the drivers gives up. With a lock document that is inserted and deleted inside each
transaction, 8 to 12 of 20 deposits at once failed on KalkiDB in three runs, and none on MongoDB. No money was lost: the failed ones did nothing.

```bash
node repro/duplicate-key-nobody-has.js      # both side by side, or give it the URI of a replica set
```

**Why it happened.** Beside each unique key that was given up, KalkiDB kept only when. `Changes::check` in `src/storage/mvcc.rs` concluded from a time after the snapshot that the key had been in
use at the snapshot, which is wrong when it was also taken after it. No test had a key that comes *and* goes while a transaction is open.

**What changed.** KalkiDB now keeps which record gave the key up, and looks at the version that the record had at the snapshot. Whether the key was there then, and whether someone has taken it since, are two
questions with an answer each, and the error follows from both as in MongoDB. `conflicts` tries every history of up to three steps, 654 in all, and all answers are the same.
`tests/bugs/txn_key_come_and_gone.py` holds the main ones.

### Smaller differences

- **Fixed since:** an insert of an `_id` that others had deleted and inserted again got `112` instead of `11000`, or waited for their transaction if it was still open.
- **Reads of the past need a first one.** `atClusterTime` a moment ago fails with `239 SnapshotTooOld` until somebody has made a snapshot read, where MongoDB answers. This is [known](../../../docs/replication.md#not-the-same-as-mongodb).
  A bank that wants "the balance as of 5 minutes ago" will meet it, unless it starts the servers with `--setParameter minSnapshotHistoryWindowInSeconds=300`: then the past is kept from the start. (`edges` asks once first, so it does not count this)
- **An index made after a snapshot** can be named in `hint` in that transaction, where MongoDB refuses. The answer is right.
- **Words of errors** of some updates lack MongoDB's `Plan executor error during update :: caused by ::`. Codes, labels and `keyPattern` are the same. `src/compare.js` leaves
  these words out, and the name of the storage engine in write conflicts.
- **Not faults:** which of equal amounts a report shows (`0.2` or `0.20`), and the last digits of standard deviations and of sums of endless fractions, follow the order of reading. Neither database
  promises it. `queries` rounds them away.

### What held

- `parity`: about 38,700 answers in 9 runs, without a difference.
- `edges`: 1,032 of 1,033 answers the same.
- `kill`, `cut` and `failover`: no answered payment lost or paid twice, in about 54,000 payments on KalkiDB.
- `load`: about 720 payments a second on KalkiDB and 630 on MongoDB, with 24 clients that fight over 12 accounts, on 4 cores shared with the clients. This is one short run each, not a benchmark.
