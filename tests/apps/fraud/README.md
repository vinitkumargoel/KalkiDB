# A fraud detection platform, on KalkiDB and on MongoDB

An application on invented payments that runs the same code on both servers and compares every result.
Payments become events, events become projections, and each payment is scored from what the database knows at that moment.

```bash
npm install
MONGOD=/path/to/mongod ./servers.sh start     # MongoDB 9.0.9 on 27118, KalkiDB on 27119, both empty
node run.js 1 1500 16                         # the whole platform: 38 checks
node repro.js                                 # each difference that was found, as small as it gets
node fuzz.js 1 60 20000                       # generated rules and reports on 20,000 payments, with writes, transactions and snapshots
node edges.js 1 60                            # odd and wrong rules; SIZE=7000 makes KalkiDB answer from columns, ALL=1 prints known differences too
node events.js 1 60; node events-one.js 1 60  # change streams, event by event
node stress.js kalkidb 1 3000 24 3            # many writers, the server killed 3 times
./servers.sh stop
```

| File | What it holds |
| --- | --- |
| `platform.js` | Events with a version for each stream, projections, rebuilding them, features of a payment (velocity, distance and speed, linked accounts), scoring, cases |
| `rules.js` | Rules as data, turned into filters and expressions |
| `run.js` | One payment after another, replay, reports, refused changes, change streams, then many writers with snapshot audits |

## Results on 30 December 2026

KalkiDB at commit `88cfc91` (an ordinary release build) and MongoDB 9.0.9, on the same 4 cores, each as a replica set of one.

37 of 38 checks of the platform gave the same result; the other is number 9 below. Replayed projections were identical to the live ones on both.
No confirmed payment was lost, doubled or half done when KalkiDB was killed, and no snapshot audit saw a torn total.
About 27,000 rounds of `fuzz.js` and 187,000 commands of `edges.js` found the rest. Numbers are those of `repro.js`.

### KalkiDB is wrong

| | Difference | Effect |
| --- | --- | --- |
| 1 | With an index on `m`, `{m: {$gt: MinKey}}` leaves out documents whose array holds only `MinKey`. Without the index they are found | Documents are missing from an answer; needs `MinKey` stored in an array |
| 2 | `distinct` with an index on the field, and a filter that is always true but not `{}` (`{$and: [{}]}`, `{a: {$nin: []}}`): nested arrays are taken apart, and `null` and `undefined` appear for documents without a value. MongoDB does that for `{}` only | Wrong values for a rule without conditions |
| 4 | `$jsonSchema` with `multipleOf` refuses very large decimals such as `1E+6000` | Only at such sizes |

### KalkiDB answers in another way

| | Difference | Effect |
| --- | --- | --- |
| 3 | `{$meta: "textScore"}` without a text search is error 40218 also in an update and after `$documents`, where MongoDB takes it as missing | An update is refused |
| 5 | Change streams: with two array filters, where only one of the elements that the first one picks is changed, the event names the inner field (`nest.1.sub.0.v`), MongoDB the whole element (`nest.1`) | Consumers that look for a path |
| 6 | Change streams: a field that is written with the value it had (`$rename` onto an equal value, `$inc` of `NaN`) is missing from `updatedFields` | Consumers that wait for that field |
| 7 | Change streams: a pipeline that only puts `_id` in another place gives an `update` without changes, MongoDB a `replace` | Hardly any |
| 8 | Change streams: `removedFields` can have another order | Hardly any |
| 10 | A wrong constant in a part of an expression that is never needed is an error, where MongoDB does not look inside operators such as `$toHashedIndexKey`; in other expressions it is the other way round | Rules with mistakes in them |
| 11 | In server-side JavaScript the `length` of `MaxKey` is 0, not `undefined` | Hardly any |

### MongoDB looks wrong

| | Difference |
| --- | --- |
| 9 | `$size` of a sliding `$addToSet` counts a missing field as a value, although the set is shown without it. A rule on the number of devices in the last payments sees one more on MongoDB |

`$group` by `$strcasecmp` with a timestamp, and by comparisons of a missing field with `MinKey`, also differ: there MongoDB's `$group` disagrees with its own `$project`, and KalkiDB agrees with that.

### Speed of one run

`node run.js 1 1500 16`, in milliseconds. One run on a shared machine, so take it as a rough picture.

| | MongoDB | KalkiDB |
| --- | ---: | ---: |
| Score and store one payment, median | 8.2 | 4.3 |
| The same with 16 writers, median | 26.3 | 18.1 |
| The same with 16 writers, slowest of 100 | 2,204 | 1,581 |
| Rebuild the projections from 3,120 events | 6,870 | 2,072 |
| Linked accounts, 15 accounts, 4 steps | 27.2 | 14.1 |

### Not tested

Several members, sharding, sign-in, power cuts, and data larger than memory.
