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

The readers reported 399 findings. A different, stronger agent then tried to disprove each one: 4 were wrong, 17 said the same as another, and many were lowered in severity. That leaves **378**, of which 96 were reproduced on a running program.

| Question | High | Medium | Low | All |
|---|---:|---:|---:|---:|
| Bugs | 9 | 51 | 90 | 150 |
| Unify: one job done in several ways | 0 | 0 | 94 | 94 |
| Centralise: constants, limits, formats | 0 | 0 | 34 | 34 |
| Modularise: files with several jobs | 0 | 1 | 31 | 32 |
| Clean up: dead code, stale comments | 0 | 0 | 68 | 68 |
| **All** | 9 | 52 | 317 | 378 |

I would fix 298, leave 58 as they are, and need you for 22.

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


## Every finding

Plan: *fix* now, *leave* (true, but not worth the change), or *your call*. Proof: *reproduced* on a running program, or *traced* in the code.


### Bugs


**High** (9)

| Id | Where | Finding | Proof | Plan |
|---|---|---|---|---|
| a02-1 | `src/store.rs:1888` | A rename during cleaning makes the cleaner discard deletion markers, so deleted documents can return after a restart | reproduced | fix |
| a02-3 | `src/store.rs:2454` | insert_together can leave documents out of the _id index while it is being built | reproduced | fix |
| a07-1 | `src/cluster.rs:1485` | moveRange with min above max commits an overlapping chunk table and the collection stays unroutable | reproduced | fix |
| a07-2 | `src/cluster.rs:1802` | A collection created while movePrimary copies is left behind on the old shard and vanishes | reproduced | fix |
| a07-3 | `src/cluster.rs:1901` | reshardCollection and refineCollectionShardKey ignore existing unique indexes, so uniqueness is silently lost across shards | reproduced | fix |
| a10-1 | `src/txn.rs:672` | A transaction aborted by take() keeps `began`, so it counts as open for ever and can hang replication | reproduced | fix |
| a12-1 | `src/state.rs:436` | A secondary never lifts the user write block that the primary has lifted | reproduced | fix |
| a14-1 | `src/graph.rs:168` | $graphLookup ignores the transaction/snapshot view when connectToField has no index | reproduced | fix |
| a20-4 | `src/js_comp.rs:328` | Compiling nested immediately-invoked functions copies their source per level: memory grows as depth x size | reproduced | fix |

**Medium** (51)

| Id | Where | Finding | Proof | Plan |
|---|---|---|---|---|
| a01-1 | `src/cmd.rs:2886` | killCursors checks killAnyCursor on the command's namespace, not the cluster or the cursor's namespace | reproduced | fix |
| a02-2 | `src/store.rs:1606` | Renaming or re-capping a collection during an index build leaves a half-built index nobody fills; queries and createIndexes then wait for ever | reproduced | fix |
| a03-1 | `src/log/salvage.rs:287` | --repairTo can panic on a damaged record head with the trailer flag and length below 4 | reproduced | fix |
| a04-1 | `src/exec.rs:2518` | Multi update/delete tests a random filter twice ($sampleRate, $rand) | reproduced | fix |
| a05-1 | `src/spec.rs:679` | Wildcard index key making is quadratic in the number of array paths of one document | reproduced | fix |
| a07-4 | `src/cluster.rs:779` | removeShard lets every shard drain; reshardCollection then panics | reproduced | fix |
| a07-6 | `src/cluster.rs:1918` | reshardCollection with unique: true records a unique shard key that no index enforces | reproduced | fix |
| a07-7 | `src/cluster.rs:1175` | shardCollection does not check or pad zone ranges defined before it | reproduced | fix |
| a08-1 | `src/router.rs:2501` | Shard-key index checks use a route read outside the retry, so a stale router skips them | reproduced | fix |
| a08-2 | `src/router.rs:2378` | listIndexes through a router fails when the client asks for a batch smaller than the list | reproduced | fix |
| a09-2 | `src/repl.rs:938` | replSetReconfig on a config server accepts a config without configsvr:true, after which the server cannot start | reproduced | fix |
| a10-2 | `src/txn.rs:423` | A doomed session's kind is replaced with Aborted even when it is not an open transaction | reproduced | fix |
| a11-1 | `src/net.rs:1122` | Pipelined commands: a later reply can overtake an earlier one, and the earlier one can be dropped | reproduced | fix |
| a16-1 | `src/text.rs:579` | Alternating languages inside one document make text indexing quadratic | reproduced | fix |
| a20-1 | `src/js_parse.rs:737` | A closure in an arrow function's default value makes the parameter it captures read as undefined/null | reproduced | fix |
| a20-2 | `src/js.rs:495` | A RegExp whose source holds a NUL is written as a corrupt BSON regex | reproduced | fix |
| a20-3 | `src/js.rs:528` | Code(code, scope) with a non-object scope returns a corrupt CodeWithScope element | reproduced | fix |
| a21-4 | `src/js_lib.rs:987` | Map/Set walk skips entries added after trailing entries are deleted | reproduced | fix |
| a21-6 | `src/js_array.rs:96` | Values held only in Rust locals can be collected while a callback runs | reproduced | fix |
| a22-1 | `src/regex.rs:2617` | \K reached by a subroutine call from a lookahead gives a match with start > end, and $regexFind/$regexFindAll panic | reproduced | fix |
| t-harness3-1 | `tests/harness/cases/found_writes.py:68` | Constants and upsertSupplied cases never send `c`: it is taken as the collection name, so 17 cases test nothing | reproduced | fix |
| th4-1 | `tests/harness/cases/migration.py:122` | Compound wildcard index in the SERVER-83322 case is sliced off and never made | traced | fix |
| tpw1-1 | `build.rs:10` | Source hash for saved indexes skips the data files that decide index keys | reproduced | fix |
| tpw1-2 | `packages/node/index.js:392` | createIndex copies command options (writeConcern, w, j, comment, maxTimeMS) into the index specification | reproduced | fix |
| tpw1-3 | `packages/node/index.js:209` | createCollection sends w/j/journal and BSON options as fields of the create command | reproduced | fix |
| tpw1-4 | `packages/node/index.js:238` | readConcern given as a string fails for reads | reproduced | fix |
| tpw1-5 | `packages/node/index.js:601` | FindCursor.clone() lets the original find options override later chained settings | reproduced | fix |
| t-pkg-web-ci2-2 | `src/web/bson.js:172` | ISODate without a zone is read as local time, not UTC as in the shell | reproduced | fix |
| ts1-1 | `tests/chaos/reshard.py:555` | documents_come_back_while_a_piece_moves hides errors in its writer threads | traced | fix |
| ts1-2 | `tests/chaos/reshard.py:540` | indexes_made_while_a_piece_moves passes if every index operation or every move fails | traced | fix |
| t-sets2-1 | `tests/chaos/shards.py:1542` | two_shards picks another collection's chunk, so the second sharded collection is not split over both shards | traced | fix |
| t-sets2-3 | `tests/documentdb/suites.py:54` | suites.py passes when a FerretDB test binary or a pytest run dies | traced | fix |
| t-sets3-1 | `tests/indexes/churn.py:192` | churn.py does not notice a server that died by itself before a restart | reproduced | fix |
| t-sets4-1 | `tests/security/hostile.py:621` | hostile.py forgets a crash that does not happen again one message at a time | traced | fix |
| t-top1-1 | `tests/fuzz.py:108` | fuzz.py exits 0 when the server panics or a collection is invalid | reproduced | fix |
| t-top1-2 | `tests/geoscan.py:165` | geoscan.py compares $near with limit only if every distance differs | traced | fix |
| t-top1-3 | `tests/geoscan.py:152` | $near over non-point shapes with a limit is checked vacuously | traced | fix |
| t-top1-4 | `tests/compare.py:209` | compare.py never checks the order of aggregate results | traced | fix |
| t-top1-6 | `tests/audit.py:69` | audit.py cases that want 'any error' pass when the command succeeds with a number or string | reproduced | fix |
| t-top1-7 | `tests/distinct.py:22` | distinct.py exits with status 0 when it finds a wrong distinct answer | reproduced | fix |
| t-top1-8 | `tests/dropped.py:21` | dropped.py cannot fail: always exit 0, and prints 'fine' for a dead server | reproduced | fix |
| t-top1-9 | `tests/crash.py:129` | crash.py does not notice a server that dies by itself | reproduced | fix |
| t-top2-1 | `tests/sameindex.py:46` | sameindex.py exits 0 when readers get unexpected errors or nothing succeeds | reproduced | fix |
| t-top2-2 | `tests/legscan.py:163` | Errors in test worker threads do not fail the test | traced | fix |
| t-top2-3 | `tests/limits.py:65` | limits.py latency and disk checks pass when the measured client fails | traced | fix |
| t-top2-4 | `tests/state.py:89` | state.py 'its own limit' check never runs the slow pipeline | reproduced | fix |
| t-top2-5 | `tests/joins.py:194` | joins.py prints unexpected refusals during concurrent writes but still passes | traced | fix |
| t-top3-1 | `tests/upgrade.py:199` | upgrade.py check of the new version on the old backup passes whatever the data is | reproduced | fix |
| t-top3-2 | `tests/stress.py:107` | stress.py exits 0 even when its checks fail | traced | fix |
| t-top3-3 | `tests/streams.py:77` | An exception in a writer thread is printed but the test still says fine | traced | fix |
| tc1-1 | `tests/cases/regex.py:1` | Nothing in the repo can run tests/cases/*.py: their runner (tools/cmp.py) does not exist (also t-cases2-1) | traced | your call |

**Low** (90)

| Id | Where | Finding | Proof | Plan |
|---|---|---|---|---|
| a01-2 | `src/cmd.rs:3458` | insert into a view can panic if the view is dropped meanwhile | reproduced | fix |
| a01-3 | `src/cmd.rs:2545` | nDocsReturned misses the held-over document when a getMore returns only it | reproduced | fix |
| a02-12 | `src/store/repair.rs:146` | repairTo's 'not inside the damaged directory' check can be passed with '..' or a symlink | reproduced | fix |
| a03-2 | `src/log.rs:1033` | Oplog entry count of a slot survives a startup cut and is added to the segment that reuses the slot | traced | fix |
| a03-3 | `src/log.rs:1678` | push_from() can underflow when another thread pushes between its two loads | traced | fix |
| a03-4 | `src/log.rs:236` | ask() measures segments from the newest log's mapping, also for other logs | traced | fix |
| a03-5 | `src/log.rs:840` | Startup deletes any <number>.seg file whose number is 8192 or more | reproduced | fix |
| a05-12 | `src/prepare.rs:266` | Pieces of an aborted multi-piece promise can stay in config.promisedTransactions for good | traced | fix |
| a06-1 | `src/admin.rs:392` | collStats, dbStats and $listCatalog report an _id_ index that clustered and time series collections do not have | reproduced | fix |
| a06-2 | `src/upkeep.rs:365` | filemd5 panics on a chunk whose BinData subtype 2 payload is shorter than 4 bytes | reproduced | fix |
| a06-10 | `src/admin.rs:2151` | profile with a level above 2 and slowms still creates system.profile | reproduced | fix |
| a07-8 | `src/cluster.rs:1014` | hashed_parts overflows for one part | reproduced | fix |
| a08-3 | `src/router.rs:771` | find over several shards adds limit and skip without overflow protection | reproduced | fix |
| a09-1 | `src/repl.rs:1289` | replSetSyncFrom panics and poisons the replica-set lock on a member that has not found itself | reproduced | fix |
| a09-3 | `src/repl.rs:1327` | replSetResizeOplog takes NaN or absurd sizes, which become an oplog size of 0 | reproduced | fix |
| a10-3 | `src/apply.rs:330` | applyOps panics on a difference key that starts with a multi-byte character | reproduced | fix |
| a10-4 | `src/follow.rs:1032` | updateLookup finds the document by namespace even when matchCollectionUUIDForUpdateLookup is asked for | reproduced | fix |
| a10-5 | `src/txn.rs:957` | commit() leaves made collections in the catalog when work::check() fails | unsure | fix |
| a11-2 | `src/net.rs:1330` | A write re-run by look_again() skips the wrote flag and the lags() wait | traced | fix |
| a11-3 | `src/net.rs:381` | Commands released from `later` when a transaction starts wake only one idle pool thread | traced | fix |
| a11-4 | `src/web.rs:653` | A dashboard command that waits keeps its thread and slot after the browser has gone | reproduced | fix |
| a11-5 | `src/lock.rs:259` | Lock::glance() does not count itself in READING, but its guard's Drop subtracts | traced | fix |
| a12-2 | `src/server.rs:218` | The startup warning list grows without end inside an application | traced | fix |
| a12-3 | `src/seen.rs:159` | $planCacheStats treats an $and and an $or over the same parts as one kind of query | reproduced | fix |
| a12-4 | `src/params.rs:31` | Two shared RwLocks in params are not made anew in a forked process | traced | fix |
| a13-2 | `src/auth.rs:253` | Made-up SCRAM salts let a client tell unknown user names from real ones | reproduced | fix |
| a13-3 | `src/users.rs:83` | A failed save of the first user still ends the localhost bypass | reproduced | fix |
| a13-4 | `src/users.rs:193` | First createUser rejects authenticationRestrictions: null that other calls accept | reproduced | fix |
| a13-5 | `src/users.rs:501` | rolesInfo reads the catalog lock twice at once | traced | fix |
| a14-2 | `src/graph.rs:267` | $graphLookup hash table outlives batches, so documents inserted into `from` between getMores are missed without an index | reproduced | fix |
| a15-10 | `src/explain.rs:119` | Gathering $or equalities is quadratic and cannot be interrupted | reproduced | fix |
| a17-1 | `src/update.rs:1035` | Update panics when $unset a.0 and $pull a.00 hit the same array item | reproduced | fix |
| a17-2 | `src/expr.rs:804` | Change stream $match with $expr on bare $$ROOT or $$CURRENT drops events | reproduced | fix |
| a18-1 | `src/dec.rs:238` | Dec::read keeps the exponent bias on the second (non-canonical) decimal128 form | reproduced | fix |
| a19-2 | `src/date_text.rs:605` | Huge negative month offset in a date string wraps inside days() and gives a garbage date | reproduced | fix |
| a19-3 | `src/date_text.rs:876` | %Z minutes offset can overflow i64 in the multiplication by 60 | reproduced | fix |
| a20-5 | `src/js.rs:409` | eval fails with SyntaxError when the last expression is followed by ';' and a comment | reproduced | fix |
| a20-6 | `src/js_parse.rs:375` | Parser look-aheads skip blanks but not comments | reproduced | fix |
| a21-1 | `src/js_array.rs:496` | Array.fill and copyWithin panic when an argument's valueOf shrinks the array | reproduced | fix |
| a21-2 | `src/js_array.rs:349` | Array.prototype.slice on an array-like panics if its length shrinks between reads | reproduced | fix |
| a21-3 | `src/js_types.rs:558` | Type toJSON methods panic when called on an empty string | reproduced | fix |
| a21-5 | `src/js_lib.rs:516` | Accessor defined on an array index stores the internal getter/setter pair as the item | reproduced | fix |
| a21-7 | `src/js_text.rs:1232` | JSON.parse and URI decoding accept invalid escapes | reproduced | fix |
| a22-2 | `src/regex.rs:2427` | Pattern size estimate overflows: deeply repeated groups pass the 64 kB check in release and panic with overflow checks | reproduced | fix |
| a22-8 | `src/schema.rs:545` | Schema::weight ignores the subschemas of patternProperties/additionalProperties, dependencies and additionalItems | traced | fix |
| t-cases2-2 | `tests/harness/run.py:242` | --against hides failed random cases in the exit code | traced | fix |
| t-cases2-3 | `tests/harness/servers.py:26` | A server that never listens is left running | traced | fix |
| th1-1 | `tests/harness/cases/agg_stages_joins.py:57` | Case inputs are silently thrown away by 'a and b', 'x if False' and '[..][:1]' expressions | traced | fix |
| t-harness2-1 | `tests/harness/cases/cmd_server.py:129` | 'connections are counted' cannot fail: the lambda ends in 'and True' | reproduced | fix |
| t-harness3-2 | `tests/harness/cases/found_by_suites.py:75` | $merge-with-collation case reads `find` with an unknown field `c` instead of the merged collection | reproduced | fix |
| t-harness3-3 | `tests/harness/cases/features.py:518` | BSON type 'compare' probe checks nothing for undefined, dbPointer, symbol and regex | traced | fix |
| th4-2 | `tests/harness/cases/migration.py:181` | 'connecting while databases are made and dropped' passes when a connecting client fails with a lost connection | traced | fix |
| th4-3 | `tests/harness/cases/repl_cases.py:546` | Change-stream cases block forever if an expected event never arrives | traced | fix |
| t-harness5-5 | `tests/harness/cases/tools_cases.py:20` | The tool round trips label a value "nan" but store infinity, so NaN is never dumped or exported | traced | fix |
| tpw1-7 | `packages/node/index.js:461` | insertMany with a null or undefined element stores {document: null} instead of failing | reproduced | fix |
| tpw1-8 | `packages/node/index.js:91` | keys() reads ['loc','2dsphere'] (also 'text', 'hashed', '2d') as two ascending fields | reproduced | fix |
| tpw1-9 | `packages/rust/src/lib.rs:340` | Rust replace_one/replace_with runs an operator update when the value has $ keys | traced | fix |
| t-pkg-web-ci2-1 | `src/web/app.js:11` | Dashboard writes '2 daies' for any time of two days or more | reproduced | fix |
| t-pkg-web-ci2-4 | `src/web/app.js:128` | History answer can be filed under the wrong time range | traced | fix |
| t-pkg-web-ci2-6 | `tools/readme_chart.py:24` | readme_chart.py is a syntax error before Python 3.12 | reproduced | fix |
| ts1-3 | `tests/chaos/members.py:636` | reader threads die silently on an empty stale read | traced | fix |
| ts1-4 | `tests/chaos/keyfile.py:117` | a hanging server counts as 'refuses to start' | traced | fix |
| ts1-5 | `tests/chaos/run.py:51` | a mistyped --only runs nothing and reports success | reproduced | fix |
| ts1-6 | `tests/chaos/run.py:64` | a timed-out test leaves servers, mounts and iptables chains behind | traced | fix |
| ts1-7 | `tests/bench/run.py:118` | with ONLY, server runs skip the index while library runs build it | traced | fix |
| t-sets2-4 | `tests/documentdb/sql.py:157` | sql.py --remember writes known.txt even when our server crashed or a file broke | traced | fix |
| t-sets2-5 | `tests/chaos/shards.py:133` | Pieces.change raises UnboundLocalError instead of recording an unexpected error | traced | fix |
| t-sets2-6 | `tests/chaos/tests.py:987` | readers_that_the_log_overtakes accepts any error from the capped-collection reader | traced | fix |
| t-sets3-2 | `tests/indexes/churn.py:162` | churn.py asks the same three random questions instead of nine different ones | traced | fix |
| t-sets3-8 | `tests/mongotests/run.py:150` | Comparison runners succeed when nothing was compared | traced | fix |
| t-sets4-3 | `tests/security/grid.py:281` | grid.py breaks on Python 3.14: a default multiprocessing pool with unguarded top-level code | traced | fix |
| t-sets4-5 | `tests/security/grid.py:270` | grid.py leaves its servers running when it stops early | traced | fix |
| t-sets4-6 | `tests/security/dashboard.py:736` | An assert that cannot fail in the dashboard's TLS check | traced | fix |
| t-top1-12 | `tests/dashboard.mjs:482` | dashboard.mjs misses servers killed by a signal and then hangs on cleanup | reproduced | fix |
| t-top2-7 | `tests/notscan.py:109` | notscan.py counts a failing index-backed sorted find as 'refused' | traced | fix |
| t-top2-9 | `tests/limits.py:300` | limits.py with a misspelt section name runs nothing and exits 0 | reproduced | fix |
| t-top2-10 | `tests/repair.py:92` | repair.py silently drops the bad-disk-block damage when fail.so is absent | traced | fix |
| t-top3-7 | `tests/tls.py:7` | tls.py leaves its temp directory behind on every run | traced | fix |
| a04-2 | `src/exec.rs:1231` | $indexStats never counts any use of the _id_ index | reproduced | your call |
| a13-7 | `src/users.rs:941` | upsert on admin.system.users/system.roles is silently ignored | reproduced | your call |
| a22-9 | `src/schema.rs:1119` | Validation error details have no size limit | reproduced | your call |
| tc1-2 | `tests/cases/numbers.py:32` | numbers.py calls X(), which it never defines or imports | reproduced | your call |
| tc1-3 | `tests/cases/bucket_auto.py:14` | `and` / `if 0 else` between dict literals silently drops cases | traced | your call |
| tc1-4 | `tests/cases/stages_basic.py:20` | Cases meant to send duplicate field names send one field, because Python dicts drop duplicates | traced | your call |
| tc1-5 | `tests/cases/js.py:704` | grouped() glues the bare `return` case onto the next line | traced | your call |
| a22-10 | `src/collation.rs:418` | Every distinct collation document is leaked for good and found by a linear search under a global lock | traced | leave |
| t-pkg-web-ci2-5 | `src/web/app.js:210` | Slow queries says 'Index is there' for hidden or partial indexes that cannot serve the query | traced | leave |
| t-sets3-5 | `tests/mongotests/shell.mjs:391` | Threads in the test shell retry writes although the main shell does not | unsure | leave |
| t-sets4-2 | `tests/security/tls.py:902` | A check that throws the same exception on both servers passes | traced | leave |
| t-top2-6 | `tests/joins.py:199` | joins.py differences from the other server never fail the run | traced | leave |

### Unify: one job done in several ways


**Low** (94)

| Id | Where | Finding | Proof | Plan |
|---|---|---|---|---|
| a01-4 | `src/cmd.rs:952` | The 30-odd field Cx literal is written out three times | traced | fix |
| a01-11 | `src/cmd.rs:3118` | 'Does the pipeline write / is it a change stream' is spelled out repeatedly | traced | fix |
| a01-12 | `src/cmd.rs:1639` | common_view repeats the body of await_others; the time-limit error is built in several files | traced | fix |
| a02-5 | `src/store.rs:1418` | Random version-4 UUIDs are built by hand in seven places (also a07-10, a06-8) | traced | fix |
| a02-6 | `src/store.rs:506` | UUID BinData encoding ([16,0,0,0,4]) and decoding (v.get(5..21)) are repeated although store::uuid() exists | traced | fix |
| a03-8 | `src/exec.rs:1152` | Two only_id() helpers build {_id: ..} | traced | fix |
| a03-14 | `src/log.rs:194` | getrusage is wrapped in three places (also a12-12) | traced | fix |
| a04-5 | `src/exec.rs:2656` | Wall-clock milliseconds are read in several ways (also a18-7) | traced | fix |
| a04-7 | `src/distinct.rs:56` | Plan literals that repeat Plan::new | traced | fix |
| a04-11 | `src/plan.rs:1631` | Three range-merge loops, and a comment that does not match plan::merge | traced | fix |
| a05-7 | `src/prepare.rs:371` | SessionPart (session key + txnNumber) is assembled by hand in five places | traced | fix |
| a05-9 | `src/index.rs:275` | 'Has this path a numeric part' is written out in many places, one of them differently | traced | fix |
| a05-10 | `src/spec.rs:147` | 'Path is this one or below it' implemented several times | traced | fix |
| a06-9 | `src/admin.rs:1488` | unbuilt() formats a UUID with dashes itself instead of options::shown_uuid | traced | fix |
| a07-11 | `src/cluster.rs:1133` | Shard-key index name and createIndexes body are built twice | traced | fix |
| a07-12 | `src/cluster.rs:908` | Reading another server's listCollections/listIndexes/find answers is repeated (also a08-8) | traced | fix |
| a07-13 | `src/cluster.rs:686` | config.shards is turned into (id, host) pairs in two identical closures | traced | fix |
| a08-5 | `src/router.rs:1752` | A write reply's writeErrors element is turned into Err in three identical copies | traced | fix |
| a08-6 | `src/router.rs:2007` | Router frames reply documents by hand although bson has begin()/end() | traced | fix |
| a08-7 | `src/router.rs:593` | Forwarding the remaining maxTimeMS is written four times | traced | fix |
| a09-9 | `src/repl.rs:296` | 'Change a copy of Kept, write it, then install it' is written out about ten times | traced | fix |
| a09-10 | `src/repl.rs:815` | The same `fn repl(cx)` helper is defined three times | traced | fix |
| a09-11 | `src/pull.rs:49` | Writing a subtype-0 binary field is hand-rolled in many places (also a13-13) | traced | fix |
| a09-12 | `src/oplog.rs:386` | The general 'build one BSON document' helper lives in oplog.rs and is re-implemented elsewhere (also a22-4) | traced | fix |
| a09-15 | `src/member.rs:140` | A whole Config is cloned just to ask whether it is newer than a (version, term) pair | traced | fix |
| a09-16 | `src/member.rs:114` | The state a member shows and the 'has data' states are each spelled out twice | traced | fix |
| a10-10 | `src/follow.rs:126` | The lsid {id, uid} document is built by hand in several places | traced | fix |
| a10-12 | `src/txn.rs:163` | Copying out a partition's sessions is written out five times | traced | fix |
| a11-6 | `src/net.rs:1584` | Session is built field by field in four places | traced | fix |
| a11-12 | `src/web.rs:554` | The dashboard reads its cookie with two copies of the same parsing | traced | fix |
| a12-11 | `src/state.rs:695` | 'Is this an internal database?' is spelled out about eighteen times (also a15-7) | traced | fix |
| a13-10 | `src/err.rs:44` | No constructor for an Err value: 'extra: vec![]' is written out over 40 times | traced | fix |
| a13-11 | `src/hash.rs:91` | Two identical public hex() functions, plus inline copies (also a05-8, a10-9) | traced | fix |
| a13-12 | `src/auth.rs:14` | Two base64 codecs | traced | fix |
| a14-5 | `src/agg.rs:1029` | $lookup collects the localField values twice, identically | traced | fix |
| a14-6 | `src/merge.rs:267` | $merge hand-rolls 'value at a path that arrays end' although agg::under does it | traced | fix |
| a15-3 | `src/explain.rs:1085` | Same projection document and same 'whole fields' test written twice in explain_in | traced | fix |
| a15-5 | `src/geonear.rs:31` | $geoNear re-implements the 'expression needs no document' test | traced | fix |
| a15-6 | `src/geonear.rs:131` | The 'filter matches everything' test is spelled out twice | traced | fix |
| a16-2 | `src/vector.rs:67` | BinData vector header is parsed twice, with the same error codes and messages | traced | fix |
| a16-5 | `src/geo.rs:2057` | Grid::cover repeats the range coalescing of join() | traced | fix |
| a17-4 | `src/many.rs:79` | $minN/$maxN expression repeats acc::many's check of n | traced | fix |
| a17-5 | `src/many.rs:67` | $minN/$maxN arguments are read by a second parser with the same codes and texts | traced | fix |
| a17-6 | `src/many.rs:140` | $median/$percentile answer is built twice | traced | fix |
| a18-2 | `src/dec.rs:228` | Decimal128 bytes are decoded by hand in three places that disagree (also a19-1) | traced | fix |
| a18-5 | `src/dec_math.rs:224` | Multiword add, subtract, times and divide-by-word are written two or three times | traced | fix |
| a18-6 | `src/convert.rs:69` | convert::decimal is a second double-to-15-digit-decimal conversion next to Dec::from_f64 | traced | fix |
| a19-4 | `src/string.rs:171` | string::int is the same function as the public arrays::small | traced | fix |
| a19-5 | `src/date_ops.rs:380` | date_ops::text repeats ops::end_text to finish a BSON string | traced | fix |
| a19-6 | `src/show.rs:215` | show.rs formats UUIDs and hex by hand although convert_bin has put_uuid and put_hex | traced | fix |
| a20-7 | `src/js_use.rs:63` | $accumulator has its own constant-expression test that searches the Debug text for "Path(" | traced | fix |
| a20-9 | `src/js_comp.rs:590` | Repeated emit sequences in the compiler (TDZ hole, push a name, build a spread array) | traced | fix |
| a21-8 | `src/js_types.rs:714` | js_types carries its own MD5 and hex, duplicating hash.rs | traced | fix |
| a21-9 | `src/js_text.rs:611` | Same helper written twice in the text library | traced | fix |
| a22-3 | `src/compress.rs:1438` | compress.rs has its own copy of xxh64 although hash.rs exports the same function | traced | fix |
| a22-5 | `src/schema.rs:1035` | The 'codeName or Location<code>' rule is written twice | traced | fix |
| a22-7 | `src/regex.rs:1463` | The 'run of plain case-free characters' extraction is written twice | traced | fix |
| th1-4 | `tests/harness/cases/_make.py:4` | _make.no and oplib.bad are the same step builder under two names | traced | fix |
| t-harness2-2 | `tests/harness/cases/_make.py:4` | Case-building helpers are copied between case modules although _make.py exists (also t-harness5-2, th4-4) | traced | fix |
| t-harness3-4 | `tests/harness/cases/found_changes.py:15` | area()/LISTS wrapper and command builders (agg, upd, ins, mk, find) are redefined per file with different signatures | traced | fix |
| t-harness3-7 | `tests/harness/cases/features.py:59` | features.norm duplicates lib.text and is only a sort key | traced | fix |
| t-harness5-3 | `tests/harness/cases/shard_cases.py:106` | shard_cases.even() is a copy of lib.sorted_fields() | traced | fix |
| t-pkg-web-ci2-3 | `src/web/app.js:517` | Changing collection resets the view state in ACT.open but not in New/Delete collection | traced | fix |
| ts1-10 | `tests/chaos/cluster.py:183` | Server.raw and Server.stranger are the same function | traced | fix |
| ts1-11 | `tests/chaos/cluster.py:543` | the iptables chain is removed by two copies of the same commands | traced | fix |
| t-sets2-8 | `tests/chaos/shards.py:482` | Finding a chunk and moving it to the other shard is written out about twenty times | traced | fix |
| t-sets2-10 | `tests/chaos/tests.py:141` | The failing-disk and full-disk troubles are each written twice | traced | fix |
| t-sets4-4 | `tests/security/grid.py:42` | Three wire clients and two sign-in hacks besides harness/wire.py | traced | fix |
| t-top1-11 | `tests/disk.py:139` | disk.py 'memory' handles only cgroup v1 while 'cold' beside it handles v1 and v2 | traced | fix |
| a06-11 | `src/upkeep.rs:477` | dbCheck findings and validationAction warnings bypass server::say | traced | your call |
| a16-4 | `src/geo.rs:1262` | Two implementations of C's %g number format that disagree | reproduced | your call |
| tpw1-6 | `packages/node/index.js:384` | Collection options apply to find and #run commands but not to aggregate, watch or listIndexes | reproduced | your call |
| a01-13 | `src/cmd.rs:3737` | The 'collection moved, look it up again' retry loop is written twice for update and delete | traced | leave |
| a03-7 | `src/ids.rs:535` | find() and among() repeat the walk over a page's entries with the same tag | traced | leave |
| a03-11 | `src/log.rs:2073` | bottom() decodes the header's start stamp itself and skips its checksum | traced | leave |
| a03-13 | `src/log.rs:1565` | Free disk space is queried with two separate statvfs blocks | traced | leave |
| a04-10 | `src/exec.rs:2297` | The same Query copy is built by hand in several write paths | traced | leave |
| a05-11 | `src/spec.rs:407` | Two near-identical walkers refuse $expr/$jsonSchema/$text/$where in sub-filters | traced | leave |
| a09-13 | `src/pull.rs:447` | Reassembling record groups from answers is coded twice | traced | leave |
| a09-14 | `src/repl.rs:565` | adopt() and join() both set up `several`, log.alone and the majority snapshot | traced | leave |
| a10-11 | `src/txn.rs:465` | The list of retryable commands exists twice | traced | leave |
| a11-8 | `src/net.rs:919` | `hold this reply until the log is on disk` is written out five times | traced | leave |
| a11-13 | `src/web.rs:90` | Binding all addresses of a name, forgiving an unavailable `localhost` one, is done twice | traced | leave |
| a14-8 | `src/agg.rs:1731` | Three hand-written loops split a buffer into (document, meta) pairs | traced | leave |
| a15-4 | `src/explain.rs:41` | General BSON document builders live in unrelated modules and are re-implemented | traced | leave |
| th1-3 | `tests/harness/cases/agg_stages_joins.py:9` | The two stage-case files each define their own tried/varied/values, with different argument order | traced | leave |
| th4-5 | `tests/harness/cases/query_schema_geo_text.py:8` | ids() and everywhere() are defined twice in the query case files | traced | leave |
| t-harness5-1 | `tests/harness/cases/sec_signin.py:33` | sec_signin has its own OP_MSG socket client beside harness/wire.py (also t-harness3-5) | traced | leave |
| ts1-9 | `tests/bench/load.c:34` | load.c and sqlite.c carry copies of the same benchmark helpers | traced | leave |
| t-sets3-9 | `tests/mongotests/run.py:49` | jstests runner has its own server start, wait and replica set initiation | traced | leave |
| t-top1-10 | `tests/attack.py:21` | Server start/stop, check() and until() are copied across test programs and have drifted | traced | leave |
| t-top2-11 | `tests/limits.py:22` | Server start and wait-until-ready is written anew in each test that starts one (also t-top3-6, t-sets3-10) | traced | leave |
| t-top2-12 | `tests/joinpage.py:59` | joinpage.py and pipeorder.py copy the value normaliser and the BARRIER stages | traced | leave |
| t-top3-5 | `tests/streams.py:25` | streams.py has its own command() and initiate() beside those of the harness | traced | leave |

### Centralise: constants, limits, formats


**Low** (34)

| Id | Where | Finding | Proof | Plan |
|---|---|---|---|---|
| a02-4 | `src/store.rs:1213` | The catalog file format (8-byte hash seeded 7, then a document with colls/users/roles lists) is written and checked in several places | traced | fix |
| a02-11 | `src/store.rs:1487` | The rule for Coll::choosy is written out three times | traced | fix |
| a03-9 | `src/mvcc.rs:126` | The 120 bytes per remembered version is written twice | traced | fix |
| a03-12 | `src/log.rs:584` | Hash multiplier K is defined twice and a third time as a literal | traced | fix |
| a04-6 | `src/exec.rs:684` | Lookup of an index by name, including _id_, is written out about ten times | traced | fix |
| a05-2 | `src/index.rs:550` | Per-document index key limit and its error are written out four times | traced | fix |
| a06-3 | `src/admin.rs:184` | hello repeats MAX_WRITES as a literal, and the session timeout is written twice | traced | fix |
| a09-17 | `src/repl.rs:26` | Error codes are named in one file and literal in another | traced | fix |
| a11-9 | `src/web.rs:51` | The 16 MiB command-thread stack size is defined three times | traced | fix |
| a12-9 | `src/status.rs:188` | The list of sign-in mechanisms is written out three times | traced | fix |
| a12-10 | `src/params.rs:253` | The feature compatibility version is a bare "9.0" in several places | traced | fix |
| a13-9 | `src/check.rs:15` | IDL errors (missing field, wrong type, unknown field) are spelled out by hand in dozens of places | traced | fix |
| a15-8 | `src/window_parse.rs:88` | window_parse keeps its own table of time unit names and lengths | traced | fix |
| a16-9 | `src/geo.rs:1748` | The list of GeoJSON type names is written twice | traced | fix |
| a17-3 | `src/update.rs:13` | update.rs has its own copy of MAX_DOC | traced | fix |
| a17-9 | `src/expr.rs:307` | The FieldPath hint and name errors are written out in several places | traced | fix |
| a18-4 | `src/dec_math.rs:13` | Decimal128 limits (34 digits, bias 6176, EMIN, EMAX) are restated as literals | traced | fix |
| t-sets2-7 | `tests/chaos/shards.py:221` | 'Is this real MongoDB' is spelled os.path.isdir(cx.binary) in many places | traced | fix |
| t-sets3-6 | `tests/mongotests/shell.mjs:18` | MongoDB version is written again in the test shell | traced | fix |
| tpw1-11 | `library/Cargo.toml:3` | Version number written by hand in many places; embedded builds still report 0.1.0 while the server is 0.1.1 | traced | your call |
| a03-10 | `src/log.rs:1188` | Decoding of a record head's first word is repeated with bare masks | traced | leave |
| a04-8 | `src/plan.rs:1150` | Planner error prefix repeated six times in plan.rs | traced | leave |
| a04-9 | `src/plan.rs:1130` | 'Read the whole index' and 'plain index access' are built by hand repeatedly | traced | leave |
| a06-7 | `src/admin.rs:1818` | Capped size and max limits are written out in create, collMod and convertToCapped | traced | leave |
| a08-9 | `src/router.rs:113` | Error 246 (SnapshotUnavailable) is a bare number at seven sites; the router's 24h LONG is defined twice | traced | leave |
| a11-10 | `src/web.rs:639` | OP_MSG opcode 2013 and its header layout are magic numbers across four files | traced | leave |
| a11-11 | `src/web.rs:672` | The replication-timeout error (64, 'waiting for replication timed out') is built in three places | traced | leave |
| a14-7 | `src/agg.rs:1572` | The view depth limit 20 and its error are written out in four places | traced | leave |
| a15-9 | `src/explain.rs:773` | explain's sort memLimit is a bare 100 << 20 | traced | leave |
| a21-10 | `src/js_lib.rs:716` | __lookupGetter__, __lookupSetter__ and bsonsize are listed twice for Object | traced | leave |
| a21-11 | `src/js_vm.rs:653` | Memory accounting sizes are bare numbers repeated between allocation and sweep | traced | leave |
| a22-6 | `src/schema.rs:285` | Code 51091 and its 'Regular expression is invalid' message are built in two places | traced | leave |
| t-sets2-9 | `tests/chaos/tests.py:1205` | The codes for 'someone else moved or split this piece' are listed separately | traced | leave |
| t-sets4-8 | `tests/security/dashboard.py:794` | Default binary path, result line and memory reading copied between the security programs | traced | leave |

### Modularise: files with several jobs


**Medium** (1)

| Id | Where | Finding | Proof | Plan |
|---|---|---|---|---|
| a01-6 | `src/cmd.rs:1` | cmd.rs (4224 lines, most often changed) holds several separate jobs with clean seams | traced | your call |

**Low** (31)

| Id | Where | Finding | Proof | Plan |
|---|---|---|---|---|
| a06-12 | `src/admin.rs:2124` | admin.rs is 2400 lines doing several jobs; profiler and index commands have clean seams | traced | fix |
| a09-8 | `src/repl.rs:770` | repl.rs mixes member state/election driving with the whole set of replSet commands | traced | fix |
| a10-6 | `src/follow.rs:1` | follow.rs (1300 lines) holds four jobs with clear seams | traced | fix |
| a10-7 | `src/txn.rs:834` | The commit machinery of mvcc::Changes lives in the sessions file | traced | fix |
| a10-8 | `src/follow.rs:395` | A second Reader is faked just to get its name cache | traced | fix |
| a11-7 | `src/net.rs:241` | net.rs mixes the command thread pool with the event loops and server start-up | traced | fix |
| a12-6 | `src/state.rs:609` | state.rs holds five separate features and the generic system-collection helpers | traced | fix |
| a15-1 | `src/explain.rs:18` | explain.rs does three jobs; the filter normal form is a separate module | traced | fix |
| a02-7 | `src/store.rs:1` | store.rs (2886 lines) holds five or six separate jobs with clear seams | traced | your call |
| a03-15 | `src/log.rs:1` | log.rs does several jobs; page-cache/read-ahead and opening/recovery have clear seams | traced | your call |
| a04-12 | `src/exec.rs:145` | exec.rs holds four separable jobs in 2673 lines | traced | your call |
| a05-5 | `src/query.rs:1` | query.rs (1500 lines) holds parsing, matching, plan rewrites and $expr index hints | traced | your call |
| a07-9 | `src/cluster.rs:1` | cluster.rs does six jobs in 2245 lines | traced | your call |
| a08-10 | `src/router.rs:309` | router.rs holds four separate jobs in 2800 lines | traced | your call |
| a22-11 | `src/regex.rs:291` | regex.rs (2700 lines) holds a parser, a compiler and a matching machine in one file | traced | your call |
| a01-5 | `src/cmd.rs:884` | command() is about 420 lines doing dispatch, error labelling, statistics and durability waits | traced | leave |
| a04-13 | `src/plan.rs:1731` | Explain's bounds rendering sits inside the planner | traced | leave |
| a05-6 | `src/spec.rs:448` | spec.rs does both specification validation and key generation | traced | leave |
| a12-7 | `src/seen.rs:130` | seen.rs is three unrelated features | traced | leave |
| a12-8 | `src/server.rs:133` | The logger used by the whole program lives in the module of server commands | traced | leave |
| a13-8 | `src/users.rs:756` | users.rs also holds the system-collection views, system.views, and generic create rights | traced | leave |
| a14-9 | `src/agg.rs:1319` | agg.rs (1966 lines) holds several separate jobs | traced | leave |
| a16-3 | `src/geo.rs:1` | geo.rs (2269 lines) is sphere maths, loops/polygons, document parsing, $near and index cell covering in one file | traced | leave |
| a17-11 | `src/acc.rs:704` | General value helpers live in the accumulator file | traced | leave |
| a17-12 | `src/update.rs:696` | update.rs holds both reading updates and applying them | traced | leave |
| a18-3 | `src/bson.rs:646` | bson.rs holds reading/validation, ordering, the index key codec, keyed hashing/randomness and the owned value type | traced | leave |
| a20-10 | `src/js.rs:414` | js.rs mixes running functions with converting script values to BSON | traced | leave |
| a21-12 | `src/js_types.rs:13` | js_types.rs holds three unrelated libraries | traced | leave |
| a22-12 | `src/compress.rs:342` | compress.rs (2000 lines) holds three independent codecs | traced | leave |
| a22-13 | `src/schema.rs:899` | schema.rs also holds the explanation of ordinary query filters | traced | leave |
| th4-11 | `tests/harness/cases/repl_cases.py:435` | Sharding command cases live in repl_cases.py while shard_cases.py exists | traced | leave |

### Clean up: dead code, stale comments


**Low** (68)

| Id | Where | Finding | Proof | Plan |
|---|---|---|---|---|
| a01-7 | `src/cmd.rs:3098` | Dead checks in aggregate() | traced | fix |
| a01-8 | `src/cmd.rs:2516` | Cur::owned_by has no callers | traced | fix |
| a01-9 | `src/cmd.rs:855` | Doc comments sit on the wrong items or describe code that is gone | traced | fix |
| a01-10 | `src/cmd.rs:1774` | Small leftovers: Some() matched at once, one-field struct, one-line wrapper | traced | fix |
| a02-8 | `src/store.rs:1570` | rename() makes the same 'view already exists' check twice in a row | traced | fix |
| a02-9 | `src/store.rs:2788` | Needless unsafe raw-pointer cast in Coll::fill | traced | fix |
| a02-10 | `src/store.rs:2034` | Doc comment of lock_dir sits on the Sizes struct | traced | fix |
| a03-6 | `src/mvcc.rs:151` | Overlay.bytes is never used and Overlay.count is written but never read | traced | fix |
| a04-3 | `src/plan.rs:424` | Doc comment of preds() is attached to static NOTHING | traced | fix |
| a04-4 | `src/exec.rs:36` | Orphaned doc line on Run::changes | traced | fix |
| a05-3 | `src/query.rs:115` | query::no_where is dead code | traced | fix |
| a05-4 | `src/index.rs:77` | Doc comment of Def::shape sits on Def::keyed | traced | fix |
| a06-4 | `src/admin.rs:513` | dbStats tests cx.name == "collStats", which is never true there; scale is read three ways | traced | fix |
| a06-5 | `src/admin.rs:93` | Dead abortTransaction/commitTransaction arm in admin::nothing | traced | fix |
| a06-6 | `src/admin.rs:772` | Doc comment of admin::source names the wrong stages | traced | fix |
| a07-14 | `src/route.rs:173` | Key::cut and Home.name are never used | traced | fix |
| a07-15 | `src/cluster.rs:1534` | Garbled doc comments on give and decision; no-op statement in zone_range; stale comment in balance::run | traced | fix |
| a08-4 | `src/router.rs:789` | Dead locals, unused parameters and a stale comment in the router | traced | fix |
| a09-4 | `src/repl.rs:788` | about_data is dead code | traced | fix |
| a09-5 | `src/repl.rs:1205` | stepdown has a dead store and a no-op min/max | traced | fix |
| a09-6 | `src/repl.rs:1071` | replSetGetStatus writes the same three fields in both branches of `if own` | traced | fix |
| a09-7 | `src/repl.rs:1225` | stepup clones the Arc<Repl> it already holds | traced | fix |
| a10-13 | `src/txn.rs:795` | txn::again is a bare alias of txn::retriable, next to an unrelated router::again | traced | fix |
| a12-13 | `src/state.rs:223` | Doc comments left behind on the wrong items | traced | fix |
| a12-14 | `src/embed.rs:360` | The `told` closure repeats From<Err> for io::Error | traced | fix |
| a12-15 | `src/failpoint.rs:106` | failpoint mode() loops over pairs of identical strings | traced | fix |
| a13-1 | `src/shape.rs:32` | Much of shape::wants is unreachable: check.rs answers those options first | traced | fix |
| a14-3 | `src/agg.rs:243` | Dead code: Step::takes_away, agg::want_doc, stage::listed | traced | fix |
| a14-4 | `src/out.rs:134` | Unreachable view check in $out with timeseries | traced | fix |
| a15-2 | `src/explain.rs:920` | Stale doc comment above `hashes` belongs to `plan_of` | traced | fix |
| a16-6 | `src/text.rs:295` | Unreachable second check for '$' and '.' field names in Walk::doc | traced | fix |
| a16-7 | `src/text.rs:136` | Spec::is_text has no callers | traced | fix |
| a16-8 | `src/geokeys.rs:36` | geokeys::parse takes a key pattern it never uses | traced | fix |
| a17-7 | `src/expr.rs:296` | expr::truthy is a needless wrapper of El::truthy | traced | fix |
| a17-8 | `src/update.rs:887` | Op::copy is a hand-written Clone | traced | fix |
| a20-8 | `src/js_comp.rs:574` | Dead code and a misplaced comment in the parser and compiler | traced | fix |
| a21-13 | `src/js_array.rs:391` | reverse() copies the whole array just to count it | traced | fix |
| tc1-6 | `tests/cases/geo.py:1` | geo.py asks for a --features geo-scan build that no longer does anything | traced | fix |
| t-cases2-4 | `tests/harness/wire.py:13` | Dead code in the harness: unused tls parameter, a needless recv expression, unused imports | traced | fix |
| th1-2 | `tests/harness/cases/agg_expr_array.py:69` | Unused constants and never-passed parameters in the aggregation cases | traced | fix |
| t-harness2-3 | `tests/harness/cases/cmd_server.py:39` | Small dead code in the case modules | traced | fix |
| t-harness3-6 | `tests/harness/cases/found_reads.py:25` | Unused helpers, imports and parameters in the case files | traced | fix |
| th4-6 | `tests/harness/cases/query_schema_geo_text.py:9` | everywhere() has an unused `setup` parameter | traced | fix |
| th4-7 | `tests/harness/cases/migration.py:168` | Function cases are made with CASES[-1].update(...) followed by del CASES[-1]['steps'] | traced | fix |
| th4-8 | `tests/harness/cases/index_kinds.py:73` | NEST's last document is written and then removed on the next line; `Ref` import unused | traced | fix |
| th4-9 | `tests/harness/cases/index_special.py:95` | index_special.py: a no-effect tuple-to-list rewrite of MultiPolygon, and unused imports | reproduced | fix |
| th4-10 | `tests/harness/cases/repl_cases.py:327` | resume() has an unused `skip` parameter | traced | fix |
| t-harness5-4 | `tests/harness/oplib.py:43` | oplib.CORE_DOCS is never used | traced | fix |
| t-harness5-6 | `tests/harness/cases/sec_roles.py:174` | Cases are patched afterwards by positional slices CASES[-19:] and CASES[-5:] | traced | fix |
| t-harness5-7 | `tests/harness/cases/tools_cases.py:53` | class folder re-implements tempfile.TemporaryDirectory | traced | fix |
| ts1-8 | `tests/bench/load.c:151` | the load workload builds every 500-document batch twice | reproduced | fix |
| ts1-12 | `tests/chaos/load.py:3` | unused imports and dead code in the set | traced | fix |
| t-sets2-2 | `tests/chaos/tests.py:1139` | writes_wait_for_transactions and move are defined twice, word for word | traced | fix |
| t-sets2-11 | `tests/chaos/tests.py:470` | Stray lines in tests.py: a read of app.big, a second import threading, an unused parameter | traced | fix |
| t-sets2-12 | `tests/documentdb/stand_in.py:104` | Unused variables and a stale comment in the DocumentDB tools | traced | fix |
| t-sets3-3 | `tests/mongotests/run.py:74` | No-op and convoluted lines in the jstests runner and shell | traced | fix |
| t-sets3-4 | `tests/mongotests/bson.mjs:248` | _id-first reordering in the shell's BSON writer can never run | traced | fix |
| t-sets3-7 | `tests/drivers/run.py:83` | Driver tests keep a stale fallback to a server without a replica set | traced | fix |
| t-sets4-7 | `tests/security/hostile.py:227` | Unused names and a dead branch in the security programs | traced | fix |
| t-top1-5 | `tests/compare.py:220` | The positional-update comparison is switched off with 'if 0' | traced | fix |
| t-top1-13 | `tests/attack.py:367` | Small dead code in the test programs | traced | fix |
| t-top1-14 | `tests/distinct.py:1` | distinct.py and dropped.py are referred to by nothing | traced | fix |
| t-top2-8 | `tests/limits.py:74` | limits.py says a covered query must not give null for a missing field, then accepts null | reproduced | fix |
| t-top3-4 | `tests/streams.py:46` | Dead 'from' marker on Stream in streams.py | traced | fix |
| t-top3-8 | `tests/tls.py:1` | tests/tls.py is referred to by nothing, beside a second TLS test in tests/security | traced | fix |
| tc1-7 | `tests/cases/numbers.py:9` | Dead code in numbers.py: unused UNDEF and an always-true condition | traced | your call |
| tpw1-10 | `.github/workflows/checks.yml:52` | CI never runs the Node or Python package tests | traced | your call |
| a11-14 | `src/work.rs:499` | machine() reads two cgroup root files that limit() already reads | traced | leave |

### Rejected by the second check

| Id | Claim | Why it is wrong |
|---|---|---|
| a07-5 | shardCollection validates numInitialChunks and then ignores it | The observation is right (numInitialChunks 8 gives 2 chunks, -5 and 1e9 are accepted), but MongoDB 8.0 does the same: its IDL marks the field deprecated (TODO SERVER-83006), the r8.0.4 initial_split_policy.cpp makes one chunk per shard, and in the create coordinator the only use of the field is to clear it. The manual no longer  |
| a12-5 | A fail point whose lock was held at a fork loses its name in the child | True of the code but out of reach: enableTestCommands can only be set at startup (params.txt: 's'), by the server's command line. The library, the only one with a fork handler, never sets it, so configureFailPoint does not exist there and these locks are never held at a fork. |
| a13-6 | updateRole on a built-in role says 'not found' instead of 'cannot be modified' | MongoDB does the same. Its UpdateRole (user_management_commands.cpp r8.0.0:1690-1770, read) has no built-in check: rolesExist passes, then updateRoleDocument finds no document and answers RoleNotFound (31) 'Role read@db not found'. The other five commands do check. tests/harness/cases/sec_roles.py:117 ('built-in', 'built-in of a |
| a17-10 | Longest field path is 199 parts in expressions but 200 in projections and field_path | The difference is right. MongoDB's FieldPath allows 200 parts, and an expression path is made as 'CURRENT.' + path (source v8.0, field_path.cpp:94 and expression.cpp:2550), so 199 are left. Seen here: 200 parts are refused in '$a...' and taken in $addFields, $project names and sort, as MongoDB does. At most add a comment at MAX_ |

The reasoning, proposed fix and risk of each finding are in `audit-notes/findings/`, the second opinions in `audit-notes/verdicts/`, and the scripts that show the bugs in `audit-notes/repro/`.
