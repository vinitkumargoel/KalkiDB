# Review of lane queries

No wrong answers found. One small thing to consider, one sentence of the report to correct, one older fault met on the way. The whole diff of the lane's files was read.

## Findings
1. src/exec/writes.rs:263 (`Passed`, a04-1), reproduced, low. The table of matched documents costs far more than the "16 bytes or so" of the report, and no memory limit counts it: `updateMany({$expr: {$gte: ["$_id", 0]}})` that matches 2,000,000 documents raised the peak of the process by 115 MB (old program: 2 MB), so nearly 60 bytes a document while the map grows; 100 million would be some 5 GB. It is kept for every `$expr` and `$where`, although nearly none of them is random.
   Smallest fix: in `Passed::of`, keep it for `$expr` only if the expression has an operator marked `impure()` (src/ops.rs:58) or a script. Or hold the hashes in a `Vec<u64>` beside `rids` (8 bytes; `list_passed` sorts `rids` in one case, so sort both).
2. Older than the lane, and not fixed by it; reproduced on the old program, low. src/expr.rs:226 `folding`: a panic while a pipeline is read leaves the thread's `FAULT` at `Fine`. From then on this thread reports errors in constant parts as "Executor error during aggregate command ..." where it should say "Failed to optimize pipeline ...". The panics that led there in my runs (a19-2, a19-3, a22-1) are fixed. Smallest fix: set `FAULT` to `Off` in `exec::begin`, as it does with the collation.

## Checked
- a14-1, a14-2: 13,884 random cases on a one-node replica set, each on an indexed collection and an equal one without the index, with inserts, replaces and deletes in between: transactions, snapshot sessions and plain reads; $graphLookup alone, in $lookup, $facet and $unionWith; small batches. All equal (old program: 1,175 of 2,364 differ). The overlay is fetched before `c.look()`, `copy()` leaves the table out, and the state is compared at most once a batch.
- The report's open note: `$graphLookup` inside `$unionWith` gives the same with and without the index when `from` changes between batches (3000 documents, batchSize 2). Not a problem there.
- a04-1: read for all paths (change_first, change_many, find_few, remove_many, the restart after a killed plan, a changed document, a record that was used again): a document that others changed is tested in full. Ordinary filters go the old way. The time of `$expr` updates is within a tenth of a second of before on 60,000 small and 1,500 large documents.
- a04-2, a15-10, a17-1, a17-2: right as read. The order of the gathered `$in` is that of before.
- The three splits (exec, explain, query): the sorted lines of each commit differ only in `use`, `mod`, `pub(super)`, headers and the wrappers of query/hints.rs.
- ddf8bf2 line by line: `placed`/`numbered`, `d.index`, `meet`, `under`, `fixed`, `few`, `Unit::parse` do what the copies did.
- Old against new (kalkidb-5), same random data, indexes (compound, multikey, wildcard, hashed, sparse, partial, with collation) and commands, standalone and replica set, some 208,000 finds, 83,000 explains with all verbosities, 104,000 aggregations and 42,000 explains of them, counts, distincts, updates, deletes, findAndModify, $minN/$maxN, $median, windows with units: no difference. One explain of a failing $group once gave another totalDocsExamined; it did not come again with the same seed (how far the reader had got).
- About 109,000 of these finds on the new program again with `hint: {$natural: 1}`: the same documents. The only differences are sorts by parallel arrays, an error without the _id lookup and none with it; the old program does the same.
- planscan, seekscan, skipscan, legscan, indexscan, exprscan, snapscan, filterorder, joinstate (25 s, seed 77) on the new program: right. The lane's seven programs in tests/bugs: fixed on the new, bug on the old.

## Not run
Unit tests (no cargo), sharded clusters, time series writes, a write under a04-1 while others change the same documents (read only).
