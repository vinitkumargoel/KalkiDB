# Fix plan

Base: `main` at 6b06598 (after PR 135, whose new files the audit did not read) plus this branch. One pull request at the end.

**Wave 0, one commit, before all lanes:** the shared helpers of CONNECT.md ("Suggested order", wave 0), only added, with tests, together with `tests/bugs/lab.py` and `tests/bugs/run.py`. Nobody uses them yet.

**Wave 1, nine lanes at the same time**, each in its own thread: see LANES.md. In each lane first bugs, then clean-ups, then splits.

| Lane | Splits a big file |
|---|---|
| commands | `cmd.rs` (a01-6), thread pool out of `net.rs` (a11-7) |
| admin | profiler and index commands out of `admin.rs` (a06-12) |
| storage | `store.rs` (a02-7), `log.rs` (a03-15) |
| queries | `exec.rs` (a04-12), `query.rs` (a05-5), filter normal form out of `explain.rs` (a15-1) |
| values | `regex.rs` (a22-11) |
| cluster | `cluster.rs` (a07-9), `router.rs` (a08-10) |
| replication | set commands out of `repl.rs` (a09-8), `follow.rs` (a10-6), system collections and features out of `state.rs` (a12-6) |
| tests | shared start-up, sign-in and case builders (CONNECT.md T1 to T4) |
| packages | none; Node and Python tests in CI (tpw1-10) |

Decisions the owner accepted: limit validation error details as MongoDB does (a22-9), refuse upserts into admin.system.users and system.roles (a13-7), count `_id_` in $indexStats (a04-2), one number format for coordinates (a16-4). Not done: see the end of LANES.md. Findings marked `no` stay as they are.

**Wave 2, the lead:** merge the lanes in the order values, storage, replication, cluster, queries, admin, commands, packages, tests; make the "needs from others" edits; merge the latest `main`; prove (types, clippy, all unit tests, sweep, disk, crash, upgrade, tests/bugs, MongoDB comparison against `harness-before.json`, speed against the old build, dashboard screens before and after); top-tier review of the diff; remove `audit-notes/`; open the pull request.
