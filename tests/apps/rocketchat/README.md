# Rocket.Chat, unmodified

[Rocket.Chat](https://github.com/RocketChat/Rocket.Chat) is a team chat with live support, one of the largest open source products built on MongoDB: about 100 collections,
350 indexes, transactions, change streams, text search and GridFS. These scripts run its official Docker images on KalkiDB and on MongoDB 9.0.9 and compare them.
Its source is not copied here. Measured on 30 December 2026 on 4 cores, with KalkiDB `88cfc91`; the bugs were seen again on `3e9c6ca9`.

## Bugs found

**Both are fixed since**; `tests/indexes/rightindex.py` keeps them so. The numbers are from before.

Both give the right answer, but read most of a collection where MongoDB reads a few documents. [`repro/index_choice.py`](repro/index_choice.py) shows them side by side:

| Query, with an index on each field | Documents read by MongoDB | By KalkiDB |
| --- | ---: | ---: |
| 1. `{room: "big", disc: {$exists: true}}`, also `{$ne: null}`; the index on `disc` is sparse and has 10 entries | 10 | 80,000 |
| 2. `{active: true, $or: [{kind: "bot"}, {pin: true}]}`, where few match the `$or` | 10 | 95,000 |

1. **A sparse index is ignored for `$exists` when another field has an equality.** Rocket.Chat asks this for the discussions of a room, and for the files of one.
   With 80,109 messages in a room it took 24 ms, against 0.2 ms on MongoDB, and it grows with the room.
   Likely cause: `drop_broad` in `src/engine/plan/choose.rs` drops every "loose" candidate as soon as there is a firm one, without looking at how many entries each has.
2. **An `$or` is never tried when an index fits another condition.** Rocket.Chat looks users up this way: `{$or: [{_id: …}, {username: …}], active: true}` reads all active users.
   With 3,000 users that is 0.7 ms against 0.2 ms, and it grows with the users. Likely cause: `among`, in the same file, asks `either` only if the best single index has no bound.

## What was the same

| Check | Result |
| --- | --- |
| Rocket.Chat 9.1.2's own API and live support tests | 3,118 tests, the same result for each on both. 194 fail on both and 360 are cancelled on both, see below |
| Rocket.Chat 6.13.1's own API tests | 2,537 tests, 44 fail on each |
| Every command of those runs, sent to both servers | about 165,000 answers. The only differences are orders that MongoDB leaves open: documents that a sort calls equal, results without a sort, and the fields of an upsert |
| What is stored afterwards, the indexes, and all change events | the same, but for times that each server's own clock gives (`$currentDate`) |
| 1,061 kinds of read on 300,000 messages, 3,000 users and 48,000 subscriptions | the same answers, 1.1 s in all against MongoDB's 2.6 s |
| Upgrade of that data from 6.13.1 to 9.1.2, with 49 migrations | the same data. KalkiDB reports 24 more `createIndexes` events, which [compatibility.md](../../../docs/compatibility.md) explains |
| 40 people chatting at once, then `kill -9` of the database in the middle | no message, edit or live update that was confirmed was lost, on either |

Not a fault of KalkiDB: when someone edits a message while others react or reply to it, a reaction or a reply count can get lost, on MongoDB too. Rocket.Chat writes the whole message back.

## What limits these tests

- Rocket.Chat 9 refuses to send messages when it can't report to its maker's server, as on the machine used. That is why many of 9.1.2's tests fail, and why 6.13.1, which has no such rule, was run too.
- Features that need a paid licence were not tested, nor the mock server for link previews and imports, nor clicking through the web pages.
- 6.13.1's two direct runs were compared by their number of failures. Test by test, KalkiDB's was compared with the run where MongoDB answered and both got the commands: one test differs, and it failed there, not on KalkiDB.

## Running it

It needs Docker, and Rocket.Chat's source at the version of the image, for its tests, with its packages installed and built.

```bash
cargo build --release
python3 repro/index_choice.py 27018 27019        # the bugs: ports of a MongoDB and a KalkiDB; ends with 1 while they are there

./stack.sh A mongo; ./stack.sh B kalki           # Rocket.Chat on each
./suite.sh A api <source> 'tests/end-to-end/api/**/*.ts' 'tests/end-to-end/apps/**/*.ts'      # its tests, the same for B
python3 compare.py /tmp/rocketchat/out/A-api.xml /tmp/rocketchat/out/B-api.xml
./stack.sh C shadow                              # one Rocket.Chat, every command to both; docker kill -s TERM C-shadow prints the summary
```

| Script | What it does |
| --- | --- |
| `state.py` | compares the data, indexes and change events that a `shadow` stack leaves |
| `seed.py <messages> <ports>` | fills servers with the same large workspace |
| `replay.py <reads.jsonl> <seconds>` | repeats each kind of read that `record.py` saw, and lists those that are slower on KalkiDB |
| `load.mjs <people> <seconds>` | many people at once over the web API, then looks for what got lost. It ran on 6.13.1 (`IMAGE=rocketchat/rocket.chat:6.13.1 TEST_MODE=true`) |

`state.py`, `seed.py`, `replay.py` and `load.mjs` run inside a stack's network: `docker run --network container:C-ns …`, with the ports of `stack.sh`.
