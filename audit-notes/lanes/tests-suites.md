# Lane tests-suites

Branch `claude/tests-suites-lane`, from 3cbbbc2. Only files under `tests/` changed (and this report); no Rust.
`tests/bugs/chaos_only.py` is new.

## Findings

| id | state | commit | note |
| --- | --- | --- | --- |
| t-harness3-1 | done | e45edbe |  |
| t-harness3-2 | done | e45edbe |  |
| t-harness2-1 | done | 7810473 |  |
| t-harness3-3 | done | b9c5143 | 4 empty `compare` cases are gone |
| th4-1 | done | bed1bc5 |  |
| th4-2 | done | d3dd67b |  |
| th4-3 | done | 2280751 | 30 s deadline |
| t-harness5-5 | done | 9a53c73 |  |
| th1-1 | done | 01c6f58 | one `$merge` case became two |
| t-cases2-2 | done | 017589e |  |
| t-cases2-3 | done | 8540c38 |  |
| t-sets2-1 | done | d3cdc1a |  |
| ts1-1 | done | 0ba5f7c |  |
| ts1-2 | done | 2a1a68f |  |
| t-sets2-3 | done | ce8c6c8 | not run: needs PostgreSQL and FerretDB |
| t-sets2-4 | done | 521a07b | not run: needs PostgreSQL |
| t-sets2-5 | done | bd2f257 |  |
| t-sets2-6 | done | b7dfb13 |  |
| ts1-3 | done | de9630d |  |
| ts1-4 | done | 4342502 |  |
| ts1-6 | done | 649fc8c |  |
| ts1-5 | done | a8c5198 | test: `tests/bugs/chaos_only.py` |
| t-sets4-1 | done | e2f07e9 |  |
| t-sets4-3 | done | 658d660 |  |
| t-sets4-5 | done | d184721 |  |
| t-sets4-6 | done | 64c9a8c |  |
| t-sets3-8 | done | ad5d82f |  |
| t-harness2-3 | done | b5dc552 |  |
| t-harness3-6 | done | b5dc552 |  |
| t-harness3-7 | done | b5dc552 |  |
| t-harness5-3 | done | b5dc552 |  |
| t-harness5-4 | done | b5dc552 |  |
| t-harness5-6 | done | b5dc552 |  |
| t-harness5-7 | done | b5dc552 |  |
| th1-2 | done | b5dc552 |  |
| th4-6 | done | b5dc552 |  |
| th4-7 | done | b5dc552 |  |
| th4-8 | done | b5dc552 |  |
| th4-9 | done | b5dc552 |  |
| th4-10 | done | b5dc552 |  |
| t-harness2-2 | done | fe000ee | T4 as narrowed: shared builders only |
| t-harness3-4 | done | fe000ee | T4 as narrowed: shared builders only |
| th1-4 | done | fe000ee | T4 as narrowed: shared builders only |
| th4-4 | done | fe000ee | T4 as narrowed: shared builders only |
| t-sets4-4 | done | 07c4e13 | T2 as narrowed: one sign-in; the clients stay |
| t-cases2-4 | done | 07c4e13 | T2 as narrowed: one sign-in; the clients stay |
| t-sets2-2 | done | 6198a85 |  |
| t-sets2-7 | done | 6198a85 |  |
| t-sets2-8 | done | 6198a85 |  |
| t-sets2-10 | done | 6198a85 |  |
| t-sets2-11 | done | 6198a85 |  |
| ts1-10 | done | 6198a85 |  |
| ts1-11 | done | 6198a85 |  |
| ts1-12 | done | 6198a85 | `load.c` is tests-programs' |
| t-sets2-12 | done | aba748c |  |
| t-sets3-3 | done | aba748c |  |
| t-sets3-4 | done | aba748c |  |
| t-sets3-6 | done | aba748c |  |
| t-sets3-7 | done | aba748c |  |
| t-sets4-7 | done | aba748c |  |
| tc1-6 | partly | aba748c | only the `geo.py` docstring; the feature flag is the packages lane's |
| t-top2-2 | nothing to do here | - | `threads.py` comes from wave 0; the programs that use it are tests-programs' |

## Behaviour a user of the test programs could notice

- `chaos/run.py --only` with a name no test has is refused; a test that takes too long now cleans up after itself.
- `suites.py`, `sql.py`, `hostile.py` and the comparison runners now fail or refuse where they passed silently (dead test binary, crash, nothing compared).
- `drivers/run.py` stops with the start-up error if our server cannot start as a replica set, instead of going on without one.
- The harness has 14,481 cases instead of 14,484: four that compared nothing are gone, one is new. `docs/testing.md` quotes an older count.

## Checks run (debug build)

- `cargo check --all-targets`, `cargo check -p kalkidb-library`, `cargo test --workspace` (167 passed). No Rust changed, so clippy was not run.
- `tests/bugs/run.py ... chaos_only`: ok. It gave "bug" before the fix. The tiny-segments build was not used: it does not matter to this program.
- Harness against MongoDB 9.0.9, compared with the same run of the original cases: 2 better, 0 worse, 1 new, 4 gone; 14,426 of 14,481.
- All cases dumped as text before and after the clean-up: only the intended differences.
- `chaos/run.py`: 126 of 126 passed (at 6198a85; chaos files unchanged since).
- `security/tls.py`, `hostile.py`, `grid.py`: same results as the original programs (differences below). `first_user.py`: 21 of 22, same as before. `dashboard.py`: 25 of 26.
- `drivers/run.py --only node,python`: all passed. `driverspecs/run.py crud_unified transactions_unified`: 535 of 535.
- `mongotests/run.py core/query/find core/write/update`: 16 of 16. `apps/shadow.py`: a short session, no differences.

## Not run

- `documentdb/` programs (need PostgreSQL with DocumentDB's files); they compile.
- The other drivers (Go, Java and so on), most of `driverspecs` and of MongoDB's jstests (hours), `speed.py`, `tests/dashboard.mjs`.

## Needs from others

- None.

## Noticed, not changed (none is a finding of this lane)

- Server, access control: `grid.py` reports 37,144 differences, 41 of them done by us although MongoDB refuses (for one, `__queryableBackup` with `$out`, `$merge`). The same with the original program. Worth a look.
- Server, access control: `first_user.py` "with a transaction or a cursor": we answer ok where MongoDB answers 13. The same before.
- `hostile.py`: 171 differences in how broken messages are answered, the same before.
- `dashboard.py` "memory" fails on the debug build (AssertionError, 1188 KB); not compared with the original.
- Harness "MongoDB doesn't do what they expect": the three "a change stream that asks for the document before" cases; also in the original run.
- `tests/cases/numbers.py:32` calls `X`, which the file does not define, so the set cannot be loaded (NameError). `tests/chaos/streams.py:166` uses an undefined `at`. Both were so before.
