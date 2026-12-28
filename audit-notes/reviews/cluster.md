# Review of lane cluster

No lost or doubled writes found, and both splits are pure moves. One caution of LANES.md is not fully kept (1), one hole of the same kind as a07-2 is still open (2), and two comments are off (3).

## Problems

1. **src/cluster/moves.rs `leave()` (called from `move_primary`) does nothing when the command itself was ended** (maxTimeMS, killOp). Reproduced, both ways.
   - `leave` runs in the thread whose work has ended, so its first `boss.write` gets an error (`Sent::answer` -> `work::look()`), the test for `Ok(1)` fails and it returns. The copied collections go later through `shard::clean`, but views stay on the new shard.
   - Order: view v and a large collection on s0; `movePrimary to s1, maxTimeMS: 150` -> 50; v is still on s1 after 3 s; `collMod v` with another pipeline; `movePrimary to s1` -> 48 "namespace 'd.v' already exists, but with pipeline ..." each time. killOp on the config server gives the same.
   - The old program does this too, so it is no regression, but the caution for a07-2 ("an abort must leave no views or copies") and the lane's report ("removes what was copied") do not hold here.
   - Smallest fix: start `leave` with `work::begin(false, None, vec![])`, as the background threads do; check that the command still answers 50 / 11601. Also push a view's name to `views` before its `create` is sent, as a create that is cut short may have been carried out (traced). Add the maxTimeMS case to tests/bugs/move_primary_new_collections.py.

2. **src/cluster/moves.rs `Entry`/`entries()`: an index made while movePrimary copies is lost.** Reproduced; the old program does the same.
   - Order: movePrimary of 30,000 documents is copying `big`; `createIndex({k: 1}, unique)` through the router answers ok; afterwards listIndexes shows only `_id_`. So uniqueness is silently gone. By reading, a dropIndexes or a collMod of an index meanwhile is undone the same way.
   - `moving::make` copies the indexes once at the start; `router::everywhere` asks other shards again only for collections with a table. The caution asked for names, uuids and options only, so the lane did what it was told.
   - Smallest fix: keep the `listIndexes` answer in `Entry` for everything that is not a view, so that a change ends the move with 117. The listing for the first round is taken before the copy begins, so the comparison covers `make`. If not done now, name it in the PR as open.

3. Comments. src/router/write.rs:570: "The beginning of a document whose length is still to come." belonged to `begun()`, which is gone, and now stands on `sent_nothing`. Remove it. src/router/catalog.rs:151: the first line says "It shows what each of them said; `whole`: and what the first said, at the top" - right, only for a sharded collection.

## Behaviour the lane's report does not name
- A movePrimary now fails with 117 when a temporary collection of an `$out` comes or goes during the copy (traced, not run). Fits "dropped or changed".
- Writes wait while late collections are copied: with 4 writers and about 46 new collections the longest write took 1.3 to 1.5 s of a move of 1.7 to 1.9 s. The report names the hold, not its length. It has no upper limit.

## Checked
- a07-2, holds: a hold that has run out (10 s) is ended by the first waiting writer through the config servers, which clears `told`; the next `stop_writes` then fails with 117. So a gap between rounds cannot lose a write to a collection that is done already (traced). `create`, `createIndexes`, `drop`, `collMod` count as writes and are held. `leave` compares the uuid before it drops; time series collections have one too.
- a07-2, run: 4 rounds of 4 writers (inserts and $inc on the large collection) plus one that makes collections of 300 documents during the move: nothing lost, no $inc lost or doubled, no short collection.
- a07-7: padded zones are in the list of the same `op.commit`, read under the same Hold(ns) that updateZoneKeyRange takes. Zone MinKey..MaxKey with key {x, y}: the new program stays readable from a second router; the old one ends with "no chunks are known". Hashed key with a zone: fine.
- a05-12: `torn()` looks again at every piece under the session's lock, and skips busy and Prepared sessions; prepare, carry_out and tend itself set `busy` while `kind` is taken out. After a failover a whole set that is not taken up yet has count == pieces and stays. No path found that deletes a live promise (traced; no failover with a transaction over 12 MB was run).
- a08-1: the check runs in the closure of `everywhere` with the route the command is sent by; STALE from listIndexes is retried, NS_NOT_FOUND is an empty list. 14 forms of createIndexes and dropIndexes give the same answers and errors on both programs.
- a08-2: 16 forms of listIndexes compared: only small batches differ. getMore works, also in a session, with ns `<db>.<coll>`.
- a07-1: the callers of `divide` only pass points inside the chunk, so the new check refuses nothing that worked; an error ends one collection's round in the balancer. a07-3, a07-4, a07-6, a07-8, a08-3: read, no problem.
- a07-9, a08-10: sorted lines of old and new compared, without `pub(super)`: only `use`, `mod`, re-exports and headers differ.
- Helpers (UUID, hex, bin, session_part, batch, listing, stmt_error, put_left): same bytes, same time limits.
- Tests of the lane run on the new program: move_primary_new_collections, list_indexes_batches, last_shard_stays, reshard_keeps_unique, old_zones_and_new_key, torn_promise_rows, stale_router_index_checks: all fixed. torn_promise_rows shows the bug on the old program.

## Not run
cargo, chaos, harness, failovers of a shard or of the config servers during a move.
