# Fix plan

Base: `main` at 6b06598 (after PR 135, whose new files the audit did not read) plus this branch. One pull request at the end.

**Wave 0, one commit, before all lanes:** WAVE0.md: the shared helpers, only added, with tests, `tests/bugs/lab.py` and `run.py`, and `tests/harness/threads.py`. Nobody uses them yet. WAVE0.md goes before CONNECT.md where they differ.

**Wave 1, eleven lanes at the same time**, each in its own thread: see LANES.md. In each lane first bugs, then clean-ups, then splits. LANES.md has cautions for each lane, and the names that must stay because other lanes use them. So each lane compiles alone on wave 0, whatever the order of merging.

**When the notes differ:** a finding whose second opinion says `no` stays undone even if CONNECT.md says do (T1, T3, a10-11). Its other "don't"s: a13-9 only the 40414 and 40415 helpers; a13-10 only lines touched anyway; a04-6, a05-9, a12-9, a15-8 are done; a14-7 is not. a03-12: CONNECT.md holds, bson's K is not shared. a02-4: done, last in its lanes.

**All splits are children** (`src/net/pool.rs`, `src/explain/normal.rs`, `src/admin/profile.rs`, `src/repl/..`, `src/state/..`) that the parent re-exports. So `main.rs`, and the files of other lanes that call them, are not touched.

| Lane | Splits a big file |
|---|---|
| commands | `cmd.rs` (a01-6), thread pool out of `net.rs` (a11-7) |
| admin | profiler and index commands out of `admin.rs` (a06-12) |
| storage | `store.rs` (a02-7), `log.rs` (a03-15) |
| queries | `exec.rs` (a04-12), `query.rs` (a05-5), filter normal form out of `explain.rs` (a15-1) |
| values | `regex.rs` (a22-11) |
| scripts | none |
| cluster | `cluster.rs` (a07-9), `router.rs` (a08-10) |
| replication | set commands out of `repl.rs` (a09-8), `follow.rs` (a10-6), system collections and features out of `state.rs` (a12-6), commit out of `txn.rs` (a10-7) |
| tests-suites | none; shared sign-in and case builders (CONNECT.md T2 and T4) |
| tests-programs | none |
| packages | none; Node and Python tests in CI (tpw1-10) |

Decisions the owner accepted: limit validation error details as MongoDB does (a22-9), refuse upserts into admin.system.users and system.roles (a13-7), count `_id_` in $indexStats (a04-2), one number format for coordinates (a16-4). Not done: see the end of LANES.md. Findings marked `no` stay as they are.

**Wave 2, the lead:** merge the lanes in the order values, scripts, storage, replication, cluster, queries, admin, commands, packages, tests-suites, tests-programs; make the "needs from others" edits; remove the names that only waited for another lane (`txn::hex`, `txn::again`, `store::uuid`, `check::shown`, `explain::doc_of`), each after a grep; put `tests/bugs/run.py` into CI (small-segments build) if its time allows; merge the latest `main`; prove (types, clippy, all unit tests, sweep, disk, crash, upgrade, tests/bugs, MongoDB comparison against `harness-before.json`, speed against the old build, dashboard screens before and after); top-tier review of the diff; remove `audit-notes/`; open the pull request.
