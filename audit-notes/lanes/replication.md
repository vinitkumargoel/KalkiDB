# Lane replication

Branch `claude/project-thread-i09ens`, from 3cbbbc2. 38 findings: 36 done, 1 partly (a12-13), 1 skipped (a13-10).

| Id | State | Commit | Note |
| --- | --- | --- | --- |
| a10-1 | done | 2a54dd6 | `State::take_open` at every abort in `take()` and in `end()`; the loop in `pull::stream` returns when `quit` or `moves` changes. `tests/bugs/txn_refused_create.py` |
| a12-1 | done | 2869d74 | cluster parameters left as they are. `write_block_lifted.py` |
| a09-2 | done | 195000b | test moved to the top of `Config::check()`, so parse's errors keep their order. `configsvr_reconfig.py` |
| a10-2 | done | fbfd463 | `commit_then_killed.py`, a race: before 1 of 1 run failed, after 7 of 7 runs passed |
| a09-1 | done | 04539ec | `sync_from_outside_set.py` |
| a09-3 | done | 8df30c4 | `resize_oplog_sizes.py` |
| a10-3 | done | 84c4637 | unit test in apply.rs |
| a10-4 | done | 1d1ea12 | only with the option. `lookup_by_uuid.py` |
| a10-5 | done | ddee804 | no test: no way found to have the stop set at that point |
| a02-6, a06-8, a09-11, a10-10 | done | 9fcc317 | `oplog::lsid` is new, with a test that pins the bytes. No v4 UUID making in these files |
| a05-7 | done | 9fcc317 | prepare.rs is not this lane's |
| a05-8, a10-9, a13-11 | done | 9fcc317 | `txn::hex` stays as the re-export for other lanes |
| a09-4, a09-5, a09-6, a09-7, a09-10, a09-15, a09-16, a09-17 | done | 9fcc317 | |
| a09-9 | done | 9fcc317 | `Repl::update`; `adopt` and `reign` stay by hand; `save` is gone |
| a10-8 | done | 9fcc317 | `follow::Names` |
| a10-12 | done | 9fcc317 | `end()` keeps its `try_lock` filter |
| a10-13 | done | 9fcc317 | this lane's use calls `retriable`; `txn::again` stays for cmd.rs |
| a12-11, a15-7 | done | 9fcc317 | |
| a12-13 | partly | 9fcc317 | state.rs done; the line in server.rs is another lane's |
| a09-8, a10-6, a10-7, a12-6 | done | 6ac6272 | moves only: sorted lines differ in `use`, `mod`, `pub(super)` and headers |
| a02-4 | done | 36f0dae | repl.rs part, with a test that pins the file's bytes |
| a13-10 | skipped | | PLAN.md: only lines touched anyway; pull.rs:38 and state.rs:99 were not |

## Behaviour changes a user could notice
- A transaction that a refused `create` or `createIndexes` aborted no longer counts as open; replication goes on after a step-down.
- A secondary lifts the user write block that the primary lifted.
- `replSetReconfig` on a config server refuses a config without `configsvr:true` (code IncompatibleConfig, as other check errors there).
- A commit whose session was killed while it ran answers ok when asked again.
- `replSetSyncFrom` outside one's own config says "no replset config" instead of panicking.
- `replSetResizeOplog` refuses NaN and sizes above 2^30 MB; it now writes to disk before it changes memory.
- `applyOps` skips a difference key that begins with a multi-byte character instead of answering "internal error".
- With `matchCollectionUUIDForUpdateLookup`, the lookup gives null for a successor of the same name.

## Checks run
- `cargo check --all-targets`, `cargo check -p kalkidb-library`: no warnings. `cargo test --workspace`: pass (163 + 5 + 2).
- clippy: nothing new in this lane's files, two warnings fewer (the 3 errors elsewhere are as before).
- `tests/bugs/run.py`: 8 ok (tiny-segments build). `upgrade.py --kept`: 0 wrong. `expire.py`: all passed. `crash.py` 60 s: OK. `disk.py fail damage`: OK.
- `sweep.py ... 21000` (tiny-segments): all three situations OK.
- `streams.py --on three`: fine. `--on set`: see below.

## Found, not fixed: a confirmed insert can be logged after its collection was dropped (old too)
`tests/streams.py <server> --on set --seed 13` fails now and then with "confirmed inserts were not told". In the oplog of a failed run
there is an entry without `op` or `ns`: an insert logged right AFTER a `renameCollection` with `dropTarget` into whose dropped target it
went. The insert was answered ok; change streams and the oplog cannot name it. The build before this lane (3cbbbc2) does the same
(seen with the same kind of entry). It is in the write/drop path (store or commands files), not this lane's. Failures seen: before 2 of
about 22 runs of seed 13, after 5 of about 17; same entry kind, the rates are too few runs to compare. One other `--on set` run with a
random seed had an event 5.3 s late (limit 5 s); 9 later runs with fixed seeds did not show that.

## Checks not run
`tests/chaos` (needs root and loop devices), comparison with MongoDB, speed, `streams.py --on cluster`.

## Needs from others
- storage / commands lane, or the lead: the insert against drop race above.
- admin lane: server.rs:55, the doc comment "What MongoDB says about its commands" belongs on `TABLE` (a12-13).
- lead, after the merge: remove `txn::hex` once cmd.rs, the cluster files and prepare.rs use `hash::hex`; `txn::again` after cmd.rs does.
