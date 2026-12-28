# Lane: scripts

| id | state | commit | note |
|---|---|---|---|
| a20-4 | done | ff44b5a | cap of 1000 bytes on what a message spells of one expression |
| a20-1 | done | 2cde342 | also covers names an outer function declares |
| a20-2 | done | 22a8e63 |  |
| a20-3 | done | 48e29bd | document and array scopes still allowed |
| a21-4 | done | c045ffd | list is cut only down to where walks have been, and started over when the table empties |
| a21-6 | done | 92bbdd5 | also Array.sort and the JSON.parse reviver, which failed the same way |
| a21-1 | done | d8f5552 |  |
| a21-2 | done | d8f5552 |  |
| a21-3 | done | 89e2d8e |  |
| a21-5 | done | 5aa80c6 | arrays refuse; plain objects unchanged |
| a21-7 | done | 9a61dc3 |  |
| a20-5 | done | 339b55d |  |
| a20-6 | done | 90936ce | arrow_after also skips strings and patterns |
| a20-7 | done | 262d210 | clean-up only; unit test `js_use::tests::constants` |
| a20-8 | done | 8381d56 |  |
| a20-9 | done | 8381d56 |  |
| a21-9 | done | b6a1ac1 |  |
| a21-13 | done | b6a1ac1 |  |
| a21-8 | done | 7e09fe7 |  |
| a05-8 | done | 7e09fe7 | js_types only; txn is not this lane's |
| a13-11 | done | 7e09fe7 | js_types only |
| a04-5 | done | 7e09fe7 | js_types only |
| a06-8 | done | 7e09fe7 | js_types only |
| a07-10 | done | 7e09fe7 | js_types only |
| a13-10 | skipped |  | PLAN.md: only lines touched anyway, and none with `extra: vec![]` was |

## After the lead's review (audit-notes/reviews/scripts-packages.md, problems 1 to 3)
All three fixed, each with a test that failed on ed18576: the quadratic look-ahead (`js_lookahead_speed`), the quadratic Map/Set queue (`js_queue_speed`) and the three missed callers of a21-6 (`js_callback_collects`). Rerun after: cargo check (both), cargo test, clippy counts, 15 of 15 tests/bugs, 887 js.py cases against the 3cbbbc2 build: no difference. The counts under "Checks run" are from before the review.

## Behaviour changes a user could notice
- Error messages that quote a long expression (a function, a string) are cut at 1000 bytes.
- A returned RegExp with a NUL in its source is refused (16985). A RegExp that was the whole value used to be stored cut off at the NUL.
- `Code(code, scope)` with a scope that is no document or array is refused (code 2).
- Defining an accessor on an array index throws a TypeError. MongoDB returns the getter's value.
- `toJSON` of ObjectId, NumberLong and NumberDecimal on another receiver throws a TypeError.
- `JSON.parse`, URI decoding and pattern escapes no longer accept a sign or a wide letter as part of an escape.
- `Array.prototype.reverse` on something like an array reads its items once less.

## Checks run
- `cargo check --all-targets`, `cargo check -p kalkidb-library`: clean, no warnings.
- `cargo test --workspace`: all pass (161 + 5 + 2).
- `cargo clippy --all-targets`: same counts as at 3cbbbc2, in src/js* too.
- `tests/bugs/run.py`, tiny-segments build: 13 of 13 ok. Each of the 12 new programs showed its bug on the 3cbbbc2 build.
- The 887 cases of `tests/cases/js.py`, run on the 3cbbbc2 build and on this one: no difference.
- 18 `$accumulator` `init` expressions, old against new: only a random number in one error text differs.

## Checks not run
- Comparison with a real MongoDB, and the other programs of docs/testing.md (none of them is about scripts).
- No speed measurement. `walk` (forEach, map, filter, ...) now pushes one value per item to the root list.

## Needs from others
Nothing. No file outside the lane changed, apart from new files in tests/bugs/.
