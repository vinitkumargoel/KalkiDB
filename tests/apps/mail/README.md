# An email service on KalkiDB and MongoDB

A mail service with made-up mail only (all addresses end in `.example`, `.test` or `.invalid`, and nothing is sent). It threads conversations by references and
subject, joins threads when a missing link arrives, labels, runs each user's filters as stored queries, searches with a language of its own, keeps attachments once with counted references,
gives many devices what changed since their token, moves and deletes in masses, snoozes, expires, and keeps what is under legal hold. `app.mjs` is the service and `search.mjs` its search language;
neither knows which server it talks to.

Run on 30 December 2026: KalkiDB at `6b9da90` (0.1.71, ordinary release build), MongoDB 9.0.9, Node.js driver 8.0.0, 4 cores and 16 GB.

**Result: no wrong answer to a mail operation, no lost or repeated message, no broken rule.** Found were one report that gets slower when several run at once, queries that read far too much, two kinds of
text search that are refused, and small differences in regular expressions.

**All of these are fixed since**; `tests/harness/cases/found_round_two.py` keeps them so. The numbers and causes below are from before.

## What was found

`node repro.mjs` shows 1 to 10 side by side (`node repro.mjs 2` for one), `node crowded.mjs` shows A. Where a cause is named, it was read in the source; only A's was also tried.

### Speed

| | What | MongoDB | KalkiDB |
| --- | --- | --- | --- |
| **A** | **Some reports slow each other down.** `$group` with `$top` that gives a document, over 60,000 documents, by 1, 2 and 4 clients at once | on 2 cores 52, 76 and 84 a second | on 2 cores 54, then for 2 clients anything from 108 down to **18** a second. On 4 cores 54, 108 and 109; without the limit named below, 181 for the last |
| **1** | **The newest messages with label a *or* b** (`$in` or `$or`, sort and limit), when the index is on an array. 100,000 messages | 28 keys, 6,308 a second | 15,758 keys and documents, 265 a second: **24 times slower** |
| **2** | **A range of dates in one mailbox**, when each index has another field between the two (`{box: 1, from: 1, at: -1}`) | hops over the senders: 1,679 keys, 932 a second | reads the whole mailbox: 100,000 documents, 47 a second: **20 times slower** |
| **3** | `$nor: [{snooze: null}, …]` with more than one branch, and a sparse index on `snooze` | 20 documents | 20,000. With one branch, or `$ne: null`, it is right |
| **4** | Conditions that nothing can meet, such as `{held: true, $nor: [{held: true}]}`, as a search with a contradiction makes them | reads nothing | reads all that the other conditions leave |
| **5** | Counting what a partial index holds: `{box, "flags.read": false}` with an index for `flags.read: false` | keys only, 2,467 a second | reads each document, 860 a second: 2.9 times slower |

- **A.** `set_up_memory` in `src/base/sys/linux.rs` limits glibc to 4 arenas (`M_ARENA_MAX`). Threads that share one wait for each other at each small allocation, and `$top` makes some for each document. Which threads share one is
  chance and stays so for a while: of five starts on 2 cores, two clients got 18 a second in one, 99 with moments of 68 in another, 61 in a third (an earlier form of the program) and all in the other two. With a preloaded library that makes
  `mallopt` do nothing it was 107 or 108 in each of five starts. (That also takes away `M_TOP_PAD`, and what it does to memory was not measured.) In the benchmark below, the storage report's slowest took 1,214 ms, its median 135.
- **1.** `legs` in `src/engine/plan/size.rs` gives up when `i.multikey`, whichever field has the arrays. Here it is the one with the equality, not the one of the sort. A document can come in two legs, so it has to be left out the second time.
  The same query on a field without arrays reads 39 keys.
- **2.** Two places: `compare` in `src/engine/plan/compare.rs` weighs a candidate by the keys below its first fields, so all indexes that begin with `box` look alike, and which one is taken is chance; and `finish` in `choose.rs` tries `skipping` only
  if no first field has a condition. With a hint KalkiDB hops as it should (1,000 keys).
- **5.** For the count to be told from keys, the condition that the index's own filter promises has to be left out.

### Errors

| | What | MongoDB | KalkiDB |
| --- | --- | --- | --- |
| **6** | `{$or: [{box: 1}], $text: …}` with a text index `{box: 1, t: "text"}` | finds | code 291. An `$or` of one is not taken as its only branch; `$and` of one is |
| **7** | `{$or: [{box: 1, $text: …}, {box: {$ne: 1}, l: "a"}]}` with an index `{box: 1, l: 1}`; also `$exists` and `$not` | finds | code 291, "other non-TEXT clauses under OR have to be indexed", but only once the collection is large (3,000 documents, not 4). Probably `drop_broad` in `choose.rs`, which takes out the loose index though nothing else may answer |
| **8** | `/a+ ?b/x`: with option `x`, a space between a quantifier and its `?` or `+` | finds | code 51091. `quant` in `src/regexes/parse.rs` skips space before the quantifier, not after |
| **9** | `(*CRLF)` and `(*ANYCRLF)` at the start of an expression | a search that fails at `\r\n` goes on behind both | goes on between the two, and finds more |
| **10** | `(*sr:…)`; `(?R)?` | works; finds nothing | "script runs are not supported"; code 51156 |

### Not faults, or MongoDB is the odd one

- KalkiDB takes `{box: 1, $or: [{$text: …}, {labels: "todo"}]}`, which MongoDB refuses with 291. Of messages that both branches of an `$or` find, KalkiDB always knows the text score, MongoDB only if the text branch came first.
- MongoDB's `$group` gives the wrong `$min` and `$max` of `{$setIntersection: …}`: for the lists `[b] [a] [] [c] [b]`, each met with `[a, b]`, both are `["b"]`. KalkiDB gives `[]` and `["b"]`.
- MongoDB finds nothing for `\R?\s` in `"\n"`. KalkiDB does. With `(*COMMIT)` in front, KalkiDB passes over places where the rest can't begin and MongoDB does not; PCRE2 leaves that open.
- About 1 in 10,000 generated expressions still differed otherwise, KalkiDB finding more. They are long and nonsensical (such as ``(*UTF)\p{^Lu}*?(?^:\D+\x41*\p{Any}){1,3}…``), and why was not found out.
- Undoing a delete of 60,895 messages in one transaction: MongoDB ran out of cache and gave up with 112, KalkiDB did it.
- As known from round one: which of `1` and `1.0` names a group, the order of an upsert's fields, how far an `updateMany` got before an error, which of several mistakes is named.

## Speed of the service

`bench.mjs`: one server at a time in a container with 2 cores and 4 GB, the clients on the other 2 cores; the same data (121,000 messages in 31 mailboxes, one of 100,000), the same 15 indexes on messages; both a replica set of one member with their own defaults
for writes (`w: "majority"`). Middle of 3 rounds of 4 seconds for each operation, with the order of the servers changed. Times are in milliseconds.

| Operation | Clients | MongoDB a second | KalkiDB a second | MongoDB median, 99% (ms) | KalkiDB median, 99% (ms) | KalkiDB is | Spread of rounds M, K |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| deliver a message (transaction) | 16 | 763 | 1,406 | 13.1, 114 | 6.54, 66.1 | 1.8x as fast | 2%, 6% |
| open the inbox (25 threads) | 16 | 9,978 | 10,758 | 1.09, 5.76 | 1.04, 5.08 | 1.1x as fast | 5%, 6% |
| open a thread | 16 | 24,193 | 31,331 | 0.51, 3.30 | 0.39, 2.51 | 1.3x as fast | 4%, 2% |
| newest 25 of a label | 16 | 6,249 | 6,572 | 1.76, 7.19 | 1.74, 6.30 | 1.1x as fast | 2%, 3% |
| newest 25 of either of two labels | 16 | 6,308 | 265 | 1.75, 7.29 | 58.6, 112 | 23.8x slower | 5%, 3% |
| count unread (7,000) | 16 | 2,467 | 860 | 6.38, 12.9 | 14.3, 59.3 | 2.9x slower | 1%, 1% |
| a device asks what is new (snapshot) | 16 | 4,075 | 4,727 | 3.40, 11.7 | 2.77, 10.0 | 1.2x as fast | 5%, 2% |
| search words, best first | 16 | 1,601 | 6,167 | 9.17, 19.9 | 2.28, 7.40 | 3.9x as fast | 10%, 11% |
| search a phrase without a word (100,000 messages) | 4 | 2.95 | 2.36 | 1,196, 1,640 | 1,492, 2,039 | 1.2x slower | 5%, 4% |
| search by a regular expression | 16 | 1,458 | 2,574 | 10.5, 22.9 | 6.45, 10.7 | 1.8x as fast | 8%, 11% |
| search by sender or recipient | 16 | 18.2 | 54.4 | 823, 1,249 | 292, 420 | 3.0x as fast | 5%, 2% |
| search the last days (100,000 messages) | 4 | 932 | 47.3 | 4.21, 8.43 | 86.2, 129 | 19.7x slower | 2%, 4% |
| facets of a search | 8 | 1,132 | 2,509 | 6.84, 14.3 | 3.04, 5.84 | 2.2x as fast | 7%, 7% |
| report: storage by label (100,000 messages) | 2 | 11.3 | 6.88 | 174, 193 | 135, 1,214 | 1.6x slower | 4%, 67% |
| mark one message as read | 16 | 11,145 | 23,428 | 1.18, 7.20 | 0.60, 2.36 | 2.1x as fast | 1%, 12% |
| label a few messages (transaction) | 16 | 751 | 1,325 | 16.9, 76.0 | 9.51, 45.0 | 1.8x as fast | 4%, 13% |
| move about 9,000 messages at once | 1 | 3.64 | 10.00 | 260, 361 | 99.9, 106 | 2.7x as fast | 2%, 5% |
| delete 500 messages for good (transaction) | 1 | 7.23 | 23.1 | 152, 219 | 43.0, 139 | 3.2x as fast | 4%, 34% |

| | MongoDB | KalkiDB |
| --- | ---: | ---: |
| Loading 121,000 messages with all indexes | 19.8 s | 8.2 s |
| Own memory after loading / after all operations | 631 / 994 MB | 78 / 159 MB |
| Disk after loading / after all operations | 413 / 727 MB | 140 / 965 MB |

- Own memory leaves out the system's file cache for both. MongoDB keeps its cache of data in its own memory, KalkiDB leaves that to the system.
- The disk sizes at the end are not a fair comparison: each did as much as it could in the time, so KalkiDB wrote more.
- Operations below about 25 a second have few samples in 4 seconds (9 to 100), so their 99% is about the slowest one.
- A single search or report of `big.mjs` with one client: 80 kinds, of which KalkiDB was slower in 1, 2, 5, a phrase (1.6 to 1.9 times) and two of a mass change's searches (1.5 times).

## What was run

| Program | What it does | Result |
| --- | --- | --- |
| `run.mjs` | weeks of the service with 3 users, step by step on both; every answer and all that is stored | 4 histories, 5,900 steps: the same |
| `fuzz.mjs` | `regex`: random expressions; `words`: text search with a mailbox in front; `find`, `report`; `update`: changes, bulks and their change events | about 120,000 commands: 6 to 10 |
| `big.mjs`, `plans.mjs` | a mailbox of 100,000 messages: what is read for 80 usual and 2,600 random searches | 1 to 5; no count differed |
| `mass.mjs` | one command that moves, deletes or expires up to 63,000 messages, undone, kept, beside an old snapshot | the same. Undoing a move of 62,796 took 1.8 s, MongoDB 67 s |
| `live.mjs` | 23 clients and 24 devices at once, a copy fed by the change stream, sums in snapshots; `kill -9` every 4 to 6 seconds | 3 runs, 7,300 messages delivered, 14 kills: all rules hold. Up again after 0.5 s |
| `crowded.mjs` | the same report by 1 to 8 clients | A |

## Running it

```bash
cargo build --release                       # or KALKIDB=<program>
cd tests/apps/mail && npm install           # Node.js 22 or later, Python 3. MongoDB 9.0.9 comes from the harness
node up.mjs                                 # both servers, empty, on 27401 and 27402; leave it running for all but the last three
node repro.mjs                              # ends with 1 while something differs
node run.mjs 1 1200                         # seed, steps
node fuzz.mjs regex 1 40                    # part, seed, seconds; then node show.mjs or kinds.mjs /tmp/mail-fuzz-regex-1.json
node big.mjs 100000 --all; node plans.mjs 1 40; node mass.mjs      # in this order; mass.mjs changes the data
node crowded.mjs kalkidb 0-1                # A, on cores 0 and 1. It starts its own server, as the next one does
node live.mjs kalkidb 40 5 1                # seconds, a kill every so many seconds, seed
node bench.mjs 3 4                          # rounds, seconds; needs Docker, takes 10 minutes
```
