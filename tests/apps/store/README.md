# An online store on both databases

A store with 10 collections, run with the same code on MongoDB and on KalkiDB: products with varied attributes, search and filters, carts, coupons,
checkout in a transaction that reserves stock, orders, returns and 15 sales reports. `app/` is the store. The rest drives it and compares.

```bash
npm install
# two empty replica sets of one member: MongoDB on 27117, KalkiDB on 27118 (or set MONGODB and KALKIDB to their addresses)
node repro.js                      # the differences below, in their smallest form
node workload.js 1 2500            # a day in the store: every answer, then every document
node searches.js 1 50              # random filters, reports and edits for 50 seconds; SIZE=9000 for more documents
node sessions.js 1 45              # three clients with overlapping transactions, and a change stream
node race.js kalkidb 40 20         # 40 shoppers at once, then checks stock, coupons, orders and events against each other
node totals.js kalkidb 15          # sums in snapshots while stock moves
CRASH="command that kills and restarts KalkiDB" node crash.js 1 6
```

`race.js` takes `CRASH` too. For `crash.js`, KALKIDB should name the replica set (`?replicaSet=rs0`).

## Found on 30 December 2026

KalkiDB at 88cfc91, MongoDB 9.0.9, Node.js driver 8.0.0. Both differences are small, and neither loses or changes stored data.

1. **`distinct` leaves out `null` in a transaction or snapshot session.** With an index on the field and no filter, MongoDB lists `null` when some document lacks
   the field. KalkiDB does so too, but not in a transaction or snapshot, so the same query gives two answers. `leap` in `src/engine/distinct.rs` steps aside
   when `run.view` is set, and the documents are read instead, which gives no `null`. *Fixed since:* `leap` goes by what MongoDB goes by, and a snapshot only changes how
   the index is read. `tests/bugs/distinct_one_way.py` and `tests/answers/sameread.py` watch over it.
2. **A change event leaves out a list that `$push` left the same.** When `$slice` cuts the new item off again, or `$sort` finds the list in order, the update counts as
   a change on both. MongoDB's event has the list in `updatedFields`, KalkiDB's has not (`{}` if nothing else changed). A listener that waits for that
   field is not called. The event seems to be made from the difference of the two documents (`diff` in `src/storage/oplog.rs`), which can't show it.

## Looked at, and no fault

- Last digits of averages and `$stdDevPop`, which depend on the order of adding up.
- Which of several equal numbers (`2.5`, `2.50`) names a group, and how far an `updateMany` got before a duplicate key: both follow the plan. With the same `hint` both agree.
- The text of some errors, with the same code: `cannot sort with keys that are parallel arrays` and some write conflicts.
- Writes under way when the server is killed: the driver reports about 23 of 24 as failed, on MongoDB as well.
