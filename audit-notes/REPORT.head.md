# Codebase audit of KalkiDB

Commit `062e1b4`, 28 December 2026. No source file has been changed yet.

**In short:** the code is in good shape: small modules, clear headers, 142 unit tests and all five CI checks passing. It still has 9 serious bugs, all reproduced on a running server, mostly where two operations meet (a rename during cleaning, a failover, a chunk move). Several test programs also cannot fail, one of them in CI. The clean-up itself is modest: about 20 small helpers that exist in 3 to 25 copies. Splitting the big files is possible but not worth doing while 15 pull requests are open.

## What was read

| | |
|---|---|
| Files | 412 source files in 36 areas |
| Lines | 157,756: Rust, dashboard, Python, Node and Rust packages, tests, tools, CI |
| Left out | lockfile, licences, fonts, images, Unicode and collation tables, `commands.txt`, `known.txt`, the packed data of old versions |

**About the 99% coverage you asked for:** every reader reported each of its files as read in full, and the text each one took in fits the size of its area, with none falling short. But this machine keeps no record of the exact lines a reader received, so I can't prove the figure line by line.

## Findings

The readers reported 399 findings. A different, stronger agent then tried to disprove each one: 4 were wrong, 17 said the same as another, and many were lowered in severity. That leaves **{{LIVE}}**, of which {{REPRO}} were reproduced on a running program.

{{TABLE}}

I would fix {{FIX}}, leave {{LEAVE}} as they are, and need you for {{OWNER}}.

## The 9 high ones

I opened each of these in the code myself.

| Id | What goes wrong | When | Fix |
|---|---|---|---|
| a02-1 | **Deleted documents come back after a restart.** 5,227 of 6,000 did in the test. | A collection is renamed, or made capped, while old data files are being cleaned | Small |
| a02-3 | **Sorts and ranges on `_id` miss documents** until a restart, and `validate` says all is well. | `insertMany` on a replica set while the first index on `_id` order is being built, after many deletes | Small |
| a07-1 | **A sharded collection becomes unreachable** and no command repairs it. | `moveRange` with `min` above `max` | Small |
| a07-2 | **Confirmed new collections vanish.** They stay behind on the old shard. | A collection is created while `movePrimary` copies | Medium |
| a07-3 | **A unique index stops being unique** across shards. | `reshardCollection` or `refineCollectionShardKey` with a key the index doesn't begin with | Small |
| a10-1 | **Replication stops** on a former primary, so majority writes in a set of two hang. | A refused `create` in a majority or snapshot transaction, then a stepdown | Small |
| a12-1 | **The new primary refuses all writes by users.** | `setUserWriteBlockMode` was turned on and off again, then a failover | Small |
| a14-1 | **`$graphLookup` ignores the transaction it runs in**: it misses the transaction's own inserts and shows old versions. | No index on `connectToField`; with one, only for collections made in the transaction | Medium |
| a20-4 | **One script can end the whole server** by using up memory while it is compiled. A 7 MB script did with 700 MB. | Any user who may run `$where` or `$function` | Small |

## What the clean-up would do

- **One home for repeated jobs.** UUIDs are made or framed by hand in about 35 places, "is this an internal database" is written 18 times, a router reads a cursor's batch in 24 places. Also hex, MD5, xxHash64, `getrusage` and Decimal128 decoding. Each gets one function in a module that exists already.
- **Dead code.** `main.rs` turns the compiler's warnings about unused code off, so some has gathered: functions nobody calls, checks that can't be reached, comments that sit on the wrong item.
- **Tests that can't fail.** `crash.py`, which runs in CI, said OK although 4 of 11 servers had crashed by themselves. `fuzz.py`, `distinct.py`, `dropped.py`, `stress.py`, `sameindex.py` and others exit with 0 when they find a fault. 17 cases of the MongoDB comparison never send the field they test. Many of the stricter checks were tried on copies and all pass today, so they hid no fault that we know of.
- **Left alone on purpose:** 180 hand-written "missing field" messages, 41 error literals, the 4 view depth limits and the two base64 readers. They look alike but differ, or sharing them would gain little.

## Behaviour that would change

Only bug fixes change behaviour. These are the ones a user could notice, beside the high ones:

- **killCursors** (a01-1): root, and whoever may kill any cursor, can kill other users' cursors. A role for one database can no longer reach cursors of another.
- **Refused where they were accepted:** `reshardCollection` with `unique: true` (a07-6), removing the last shard that isn't draining (a07-4), and a config server's set without `configsvr: true` (a09-2).
- **`$sampleRate` and `$rand` in updates and deletes** (a04-1): the share asked for is the share changed. Today `updateMany` with 0.5 changes a quarter.
- **Node package:** `createIndex`, `createCollection`, string read concerns and `clone()` accept what the driver accepts (tpw1-2 to -5).
- **Dashboard:** `ISODate` without a time zone means UTC, as in `mongosh`.
- **After an update, the first start builds the indexes anew once**, as with every new version.

No public API is removed, and no stored format or schema changes.

## Decisions only you can make

| | Decision | What I'd do |
|---|---|---|
| 1 | **How much to fix now** | Everything marked *fix*: bugs, small helpers, dead code and tests |
| 2 | **The 15 open pull requests.** 7 of them change `exec.rs`, 5 `store.rs` and 4 `cmd.rs` | Go ahead now with small edits, and merge `main` in again before the pull request |
| 3 | **Splitting the big files** (a01-6, a02-7, a03-15, a04-12, a05-5, a07-9, a08-10, a22-11) | Not now. Do it when the open pull requests are in, as each split would conflict with them |
| 4 | **`tests/cases/`** (tc1-1): about 300 KB of test cases that nothing in the repository can run. PR 94 quotes results from them, so you may have the runner elsewhere | Leave the files alone. If you have the runner, commit it; if not, I'd remove them |
| 5 | **Node and Python package tests in CI** (tpw1-10). Neither runs today | Add them, with a debug build to keep it short |
| 6 | **Validation errors have no size limit** (a22-9): ten 4 MB documents gave an 80 MB reply that broke the connection | Limit them as MongoDB does |
| 7 | **Upsert into `admin.system.users` or `system.roles`** says ok and does nothing (a13-7) | Refuse it with an error |
| 8 | **`$indexStats` never counts `_id_`** (a04-2) | Count it, as MongoDB does |
| 9 | **Coordinates in geo error messages** are rounded differently from place to place (a16-4) | Use the one correct number format |
| 10 | **Node: options of a collection** aren't used by `aggregate`, `watch` and `listIndexes` (tpw1-6) | Leave for a release of its own, as results change type |
| 11 | **Log lines of `dbCheck`** (a06-11) and **the version embedded builds report** (tpw1-11) | Leave as they are |

If you just say "go", I'll follow the right-hand column.

## Checks before any change

| Check | Result at `062e1b4` |
|---|---|
| Build, with and without small segments | passes |
| `cargo test --workspace` | 142 of 142 pass |
| `sweep.py`, `disk.py`, `crash.py`, `upgrade.py --kept` (all that CI runs) | pass |
| `cargo clippy` (not in CI) | fails already: 3 errors in `cluster.rs:1104`, `compress.rs:1073`, `js_types.rs:336`, and 171 warnings |
| `cargo fmt --check` (not in CI) | differs in 265 places already |
| Comparison with a real MongoDB 9.0.9 | 14,428 of 14,484 cases give the same answer; 538 of 561 features match in every case, as the README says |

There is no `CLAUDE.md` or `AGENTS.md`. The rules I follow are those the code itself shows: small modules with a header, plain comments, no new dependencies.
