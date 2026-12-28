# Lane "commands": report

Base 3cbbbc2, branch `claude/project-thread-3wqd7s`. All 34 ids of the lane are done in the lane's files; what is left of some of them lies in other lanes' files (see the end).

| id | state | note | commit |
| --- | --- | --- | --- |
| a11-1 | done | also in `consume()`'s late path, which had the same gap after a turn was cut short. Test `tests/bugs/pipeline_order.py` (a race: failed before in 4 s, passed after over its 25 s) | d550cfe |
| a11-2 | done, **no test** | needs a disk that stands still while a write that waited is run again; not reproduced by the audit either | d550cfe |
| a11-3 | done, **no test** | the effect is a delay of at most 1 s / 9 s as the first transaction begins | d550cfe |
| a11-4 | done | `tests/bugs/dashboard_left.py`; only an end of stream counts as gone | fa4de1d |
| a01-1 | done | `tests/bugs/kill_cursors_rights.py`; need()'s error text is unchanged | cf26fe8 |
| a01-2 | done | `tests/bugs/insert_dropped_view.py` (a race: hit in 5 s before, none in 20 s after) | 2d0431e |
| a01-3 | done | `tests/bugs/idle_cursor_returned.py` | 59df120, f0f38cd |
| a22-9 | done | `tests/bugs/details_limit.py`; the first entry keeps its details, later ones lose errInfo past 16 MB | c60d9c0 |
| a11-5 | done | unit test in lock.rs | 453b835 |
| a12-4 | done | unit test in embed.rs, which only `cargo test -p kalkidb-library --lib` runs (see below) | a412e32 |
| a01-4, a01-7, a01-8, a01-9, a01-10, a01-11, a01-12 | done | a01-12: no shared time-limit constructor, as the second opinion says | 75349ff |
| a02-6, a06-8 | done in cmd.rs | the one encoder here; the strict 21-byte decoders stay | 75349ff |
| a05-8, a10-9, a13-11 | done in cmd.rs | | 75349ff |
| a06-3 | done | cmd.rs side was wave 0 (`MAX_WRITES` is pub); hello's literals are in admin.rs | wave 0 |
| a10-13 | done in cmd.rs | | 75349ff |
| a11-6, a11-9, a11-12, a12-14 | done | a11-6: net, embed, web; afar.rs is the cluster lane's | 75349ff |
| a13-10 | partly, as planned | only lines touched anyway | 75349ff |
| a14-3 | done in cmd.rs | `stage::listed` is used; `takes_away` stays | 75349ff |
| a17-9, a22-5 | done in cmd.rs | | 75349ff |
| a01-6 | done | cmd/wire.rs, cmd/args.rs, cmd/cursors.rs, cmd/writes.rs; lines only moved | 653ad8e |
| a11-7 | done | net/pool.rs; lines only moved | db275ab |

## Behaviour changes a user can notice
- killCursors: killAnyCursor on the cluster (so root) now ends anyone's cursor; the right on the database that the command merely names no longer does.
- Validation errors of one batch: past 16 MB of writeErrors, later entries come without errInfo.
- A dashboard command that waits (fsync lock, awaiting hello) is given up when the browser goes, and its write is not done.
- Pipelined commands are answered in order, and none is lost.
- A write that waited and ran again is answered only once handed to the files, as other writes are.
- An insert into a view that is dropped meanwhile says it is a view (166), not "internal error".
- nDocsReturned of an idle cursor counts the held-over document.
- A forked process of an application can set parameters although another thread read them during the fork.

## Checks run
- `cargo check --all-targets`, `cargo check -p kalkidb-library`: no warnings. `cargo test --workspace`: pass.
- `cargo clippy --all-targets`: its errors are all in files of other lanes.
- `tests/bugs/run.py` with the tiny-segments build: all ok (idle_cursor_returned alone after its change).
- `cargo test -p kalkidb-library --lib`: 161 pass; `stem::tests::rules` and `web::tests::packed_files_are_the_newest` fail only because CARGO_MANIFEST_DIR is library/ (the crate has `test = false`).
- attack.py, audit.py (all but cluster), limits.py (answers neighbours crowds nothing users), waits.py, streams.py, expire.py, lists.py, many.py, embedded/library.c, security/agents.py and agent_writes.py: pass.
- security/first_user.py (1 row), dashboard.py (memory), tls.py (2 rows): the same failures as the base build at 3cbbbc2.

## Not run
Comparison with MongoDB (tests/harness), sweep, disk, crash, upgrade, clusters, speed, dashboard screenshots (dashboard.mjs): the lead's wave 2.

## Needs from others
- admin: hello's `100_000` and the 30 minutes (a06-3, admin.rs); err::code_text where codeName is written there.
- queries: delete `agg::want_doc` (a14-3); a17-9 sentence in expr.rs (`project::USE`).
- values: schema.rs `failure` can use `err::code_text` (a22-5); the per-document limit of details (a22-9).
- cluster: afar.rs `Session::new` (a11-6); `txn::hex` callers.
- replication: member.rs:566 still calls `txn::again`.
- lead: remove `txn::again` and `txn::hex` after those; consider `cargo test -p kalkidb-library --lib parameters_can` in CI, or the fork test is never run there. Router and bulkWrite build their own write errors: the 16 MB limit of a22-9 does not reach the router's merged replies.
