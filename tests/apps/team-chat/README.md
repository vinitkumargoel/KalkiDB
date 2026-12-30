# A team chat on KalkiDB and MongoDB

`chat.js` is the data layer of a team chat: channels, threads, reactions, unread counts, mentions, search, reports, presence that expires, and live
updates through change streams. The programs beside it run it, and random variations of it, on KalkiDB and on MongoDB 9.0.9, and compare.

```bash
npm install && pip install pymongo
python3 servers.py ../../../target/release/kalkidb     # both servers, empty, on ports 27118 and 27119. Leave it running
node bugs.js                                           # what was found, each as one small command
```

| Program | What it does |
| --- | --- |
| `workload.js [seed] [steps]` | the same day of chat on both: every answer, all that is stored and every change event |
| `fuzz.js [seed] [steps]` | random updates of nested arrays, their change events, and random filters |
| `history.js [seed] [messages] [questions]` | search, paging, sorting and reports over a long history |
| `streams.js [seed]` | stages behind a stream, images, large events in parts, transactions, going on from tokens, dropped collections |
| `sessions.js [seed] [rounds]` | transactions that cross, commands sent twice, TTL, tailable cursors, GridFS |
| `crowd.js <port> [seconds] [clients] [kill command]` | many people at once on one server, and what must hold afterwards |

`servers.py mongodb` starts MongoDB twice: a control. `workload.js` and `fuzz.js` found no difference there.

## What was found on 30 December 2026, commit `88cfc91`

**1. An event names a smaller path than MongoDB's.** When `$[]` or `$[r]` matches several elements but changes only one, MongoDB tells the
whole element (`reactions.1`) and KalkiDB the field in it (`reactions.1.users.0`). Whoever applies the event gets the same document, but a stream with a `$match` on such a path misses it.

**2. An event says that nothing changed.** `updatedFields` is empty when an update counts as a change but gives the same value: `$push` with `$sort` or `$slice`
on a list that stays as it is (a "latest three" list that is given an older one), and `$inc` of `NaN`. MongoDB names the field with its value.

Both are fixed, and so are the cases that the store, the editor, the fraud check and the workflow engine found. They had one cause: KalkiDB compared the
documents afterwards to guess what an update did. Now its operators note what they do as they do it (`src/language/update/told.rs`).
`tests/bugs/update_told.py` and the cases "what updates did" in `tests/harness/cases/found_changes.py` watch over it.

**3. Another error when two operators of one update both fail.** MongoDB goes through the paths by name, KalkiDB through the fields as the document has them,
so the code could differ (2 and 14, for example). The update was refused on both. Fixed since: when an update fails, `first_error` in
`src/language/update.rs` looks again in MongoDB's order.

**4. `$rename` with `$[]` in a path that another operator writes to** was refused with code 2 instead of 40. Fixed since, too.

Not counted: other words in some errors with the same code, which of two failing parts of a `$setWindowFields` is named, and which of two equal numbers (`2` and `2.0`) `distinct` returns.

**MongoDB's own oddities**, where KalkiDB's answer is the sensible one: a stream with `{$match: {txnNumber: {$exists: false}}}` leaves out ordinary writes of
drivers that retry, though their events show no `txnNumber`. After some pipeline updates, the `fullDocument` of an event has its fields in another order than KalkiDB's.

## What was the same

- Five days of chat (seeds 1, 2, 21, 22, 23): 13,000 to 14,000 answers each, no difference.
- 4 long histories of 8,000 to 20,000 messages with search in several languages, phrases and exclusions: no difference.
- About 330 rounds of crossing transactions, and 120 commands sent twice: only the words of two errors.
- 24 people at once: no gap in a channel's numbers, no lost or repeated event, right counts. The same with KalkiDB killed (`kill -9`) five times in 25 seconds.
