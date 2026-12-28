# Lane: queries

Branch `claude/project-thread-dp66xh`, from 3cbbbc2.

## Findings

| Id | State | Commit | Note |
|---|---|---|---|
| a14-1, a14-2 | done | 3e4eec1 | `join::State` is kept beside the table |
| a04-1 | done, differently | b84576b | A document that is still what it was when the filter matched it (hash) is not tested again, for filters with `$sampleRate`, `$expr` or `$where`. No part has to be told apart as random, so `$nor`, `$where` with Math.random and updateOne are covered. A changed document is tested in full, as before. |
| a04-2 | done | e5dec3f | `_id_` counts for index scans and where `used()` already runs for `Access::Ids`; the IDHACK paths do not count |
| a15-10 | done | 36a41e5 | |
| a17-1 | done | 36d48c3 | safe minimum: Pull and PullAll only |
| a17-2 | done | 3b7c119 | |
| a02-5, a06-8, a07-10, a13-11 | done (out.rs) | ddf8bf2 | |
| a03-8, a04-3, a04-4, a04-6, a04-7, a05-3, a05-9 | done | ddf8bf2 | distinct.rs:28 keeps its own rule |
| a04-11 | done | ddf8bf2 | comment only |
| a04-5 | done (update.rs) | ddf8bf2 | |
| a05-10 | done (project.rs) | ddf8bf2 | |
| a12-11, a15-7 | done | ddf8bf2 | exec, mapreduce, out |
| a13-10 | done (acc_parse.rs) | ddf8bf2 | |
| a14-3 | partly | ddf8bf2 | `want_doc` deleted; see needs from others |
| a14-4, a14-5, a14-6 | done | ddf8bf2 | |
| a15-2, a15-3, a15-5, a15-6, a15-8 | done | ddf8bf2 | a15-6 is `M::empty()` |
| a17-3 to a17-8 | done | ddf8bf2 | a17-6: `acc::fractions` |
| a17-9 | partly | ddf8bf2 | the sentence is shared (`project::USE`), the three checks stay |
| a04-12 | done | 4cd2003 | exec/scan.rs, exec/writes.rs |
| a15-1 | done | 1a045a9 | explain/normal.rs |
| a05-5 | done | 6380f14 | query/parse.rs, query/hints.rs |

## Behaviour a user could notice
- `$graphLookup` in a transaction or snapshot session reads what that sees; between batches it sees what others added, without an index too (the table is made anew, at most once a batch).
- updateOne/updateMany/deleteMany with `$sampleRate`, `$rand` or Math.random match the fraction asked for. Such writes (and any with `$expr`/`$where`) keep 16 bytes or so per matched document while they run.
- `$indexStats` shows uses of `_id_`.
- explain of a very wide `$or` is fast.
- `{$unset: {"a.0"}, $pull: {"a.00"}}` leaves null instead of "internal error".
- A change stream that requires images fails for a missing one (47) with a `$match` on `$$ROOT`/`$$CURRENT` too.

## Checks run
- `cargo test --workspace`: pass. `cargo check --all-targets`, `-p kalkidb-library`: pass, no warnings.
- `cargo clippy --all-targets`: the 3 errors of before (cluster.rs, compress.rs, js_types.rs).
- `tests/bugs/run.py`, tiny-segments build: 8 ok. Each new program failed on the old build first.
- `tests/harness/run.py --against harness-before.json`: 14429 of 14484, 1 better, 0 worse.
- lookup, joins, joinstate, joinpage, exprscan, planscan, snapscan, legscan, countscan, oddplans, many, filterorder, pipeorder, notscan, indexscan, seekscan, skipscan, nextpage (20 s each, seed 1), lists, streams (set), expire: pass.
- `sample.py`: passes on the normal build. On a tiny-segments build it gives too few documents, and so does the base commit: not from this lane, worth a look.
- A throwaway comparison of 111 error and explain cases between old and new build after the clean-ups: no difference.
- The splits: sorted lines before and after differ only in uses, mods, visibility, headers and the new `impl M {`/test-module lines of query/hints.rs.

## Not run
crash, disk, sweep, upgrade, speed, cluster suites.

## Needs from others
- commands lane (cmd.rs): call `stage::listed` in place of the two inline checks (a14-3), or delete it.
- Note: `$graphLookup` inside a `$unionWith` sub-pipeline may not get `rest()`, so its table could still outlive a batch there (not tested).
