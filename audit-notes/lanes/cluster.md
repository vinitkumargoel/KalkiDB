# Lane cluster

Branch `claude/project-thread-nit0b1`, from 3cbbbc2.

| Id | State | Commit | Note |
| --- | --- | --- | --- |
| a07-1 | done | 07faaeb | checked in moveRange and in divide() |
| a07-2 | done | 02b7512 | up to 4 rounds; a drop or change aborts and removes what was copied |
| a07-3 | done | b80c765 | prepareUnique counts, also for shardCollection |
| a07-4 | done | c42dc8c | reshard also refuses when every shard drains |
| a07-6 | done | e4bc8d7 | |
| a07-7 | done | 9d6362e | |
| a07-8 | done | a4b14d6 | Rust unit test |
| a08-1 | done | 0676363 | |
| a08-2 | done | ed4791d | |
| a08-3 | done | 537c4fc | |
| a05-12 | done | 12e48e2 | |
| a02-5, a06-8, a07-10 | done | bd8cf13 | |
| a02-6 | done | bd8cf13 | encoders; the decoders in these files check the length or compare, and stay |
| a09-11, a05-7, a05-8, a10-9, a13-11 | done | bd8cf13 | |
| a07-12, a08-8, a08-5, a08-7 | done | 6d512b1 | |
| a07-11, a07-13, a07-14, a07-15, a08-4, a08-6 | done | 23a90e6 | a07-11 shares the name only |
| a11-6 | done (afar.rs) | 23a90e6 | |
| a12-11, a15-7 | done (cluster.rs) | 23a90e6 | only where all three names were tested |
| a13-10 | partly | 23a90e6 | only the line touched; 4 `extra: vec![]` remain in mesh, moving and router |
| a07-9 | done | 2dec808 | cluster/{shards,collections,chunks,moves,zones}.rs |
| a08-10 | done | 3af6ca5 | router/{pipeline,write,catalog}.rs |

Both splits move code only: the sorted lines before and after differ in `use`, `mod`, `pub(super)` and headers.

## Behaviour a user could notice
- moveRange with min not below max is refused.
- movePrimary fails with 117 if a collection or view is dropped or changed while it copies, or new ones keep appearing for 4 rounds. Writes to the database stay held while late collections are copied.
- reshardCollection and refineCollectionShardKey refuse (72) a key that a unique or prepareUnique index does not allow; shardCollection now counts prepareUnique.
- removeShard refuses (20) to drain the last shard that is not draining; reshardCollection refuses when all are.
- reshardCollection with unique: true is refused.
- shardCollection refuses (61) zones whose fields are no prefix of the key, and fills up the others with MinKey.
- A router with old knowledge now refuses the same createIndexes and dropIndexes as others.
- listIndexes through a router pages with a cursor. find with a huge skip over shards answers.

## Checks run
- `cargo check --all-targets`, `cargo check -p kalkidb-library`, builds with `tiny-segments` and release: no warnings.
- `cargo test --workspace`: all pass (161 in the server).
- clippy: 5 errors before and after. One new warning found and fixed.
- `tests/bugs/run.py` (tiny-segments build): 11 ok. The new programs failed on the base build first. a07-2: 5 runs ok.
- `tests/chaos/run.py`, all tests of area "Sharding", release build: 48 of 48 pass.
- `tests/streams.py --on cluster`: fine.
- `tests/audit.py cluster`: 31 checks, 0 failed.
- `tests/audit.py set`: 1 of 8 fails ("connection closed"), the same on the base build.

## Not run
`tests/harness/run.py` (MongoDB comparison), sweep, disk, crash, upgrade, speed.

## Needs from others
- lead: `txn::hex` is no longer used by this lane's files (check other lanes, then remove).
- lead: the `Session` literals of net.rs, web.rs and embed.rs (a11-6) and SessionPart in txn.rs (a05-7) are other lanes'.
- lead: put `tests/bugs/run.py` into CI as planned.
