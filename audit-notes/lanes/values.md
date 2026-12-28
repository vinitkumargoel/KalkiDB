# Lane values: report

Branch `claude/project-thread-4y9fec`, from 3cbbbc26.

## Findings

| id | state | commit | note |
| --- | --- | --- | --- |
| a16-1 | done | dde07e1 | a table much larger than its list is dropped at clear. `tests/bugs/text_language_switch.py` (skips on tiny-segments) |
| a22-1 | done | 788bc46 | group 0 is clamped to [from, end]; also covers a start before the search (`\K` under a lookbehind call) |
| a22-2 | done | eb748b6 | every addition in the size estimate saturates |
| a18-1 | done | b2ad62c | |
| a19-1 | done | c2117a2 | |
| a18-2 | done | 73a9f61 | |
| a19-2 | done | c121dee | |
| a19-3 | done | 790354d | |
| a22-8 | done | f9406ca | |
| a22-9 | partly | 23387e2 | one document's details are bounded (12 MB, ten `consideredValues`). The sum over `writeErrors` is lane commands'; `repro/a22-9.py` fails until that is in |
| a04-5, a18-7, a06-8 | done | 21eddcb | convert_ops.rs only |
| a09-12, a22-4, a22-5 | done | 21eddcb | schema.rs; `cmd.rs` of a22-5 is lane commands' |
| a13-10 | done | 21eddcb | arrays.rs, sets.rs, err.rs |
| a13-11 | done | 21eddcb | show.rs; hash.rs is the home already |
| a13-12 | nothing to do | | the change is in auth.rs (lane admin): `base64` can call `convert_bin::put_base64(b, false, o)`, which is `pub` already |
| a16-2, a16-4, a16-5, a16-6, a16-7, a16-9, a19-4, a19-5, a19-6 | done | 21eddcb | a16-4: `geo::short` is gone |
| a22-3, a22-7 | done | ccbc4a4 | |
| a18-4, a18-6 | done | 9e4d200 | |
| a18-5 | done | 9052d42 | old and new compared on 2,000,000 random inputs before the old went |
| a22-11 | done | 14a458a | `src/regex/{parse,compile,run}.rs`; sorted lines differ only in `use`, `mod`, `pub(super)`, headers and one `impl Regex` line |

## Behaviour changes a user could notice

- Validation error details over 12 MB for one document leave out `specifiedAs` and `consideredValue(s)` and say `truncated: true`; if still too large they are `{note: "detailed error was too large"}`. At most ten `consideredValues`, with `consideredValuesTruncated: true`.
  `truncated` and `note` stand inside `errInfo.details`; MongoDB puts them beside `failingDocumentId` (see below).
- A decimal128 that is not canonical (more than 34 digits, or the second form) now prints, converts and counts in `multipleOf` as the zero it compares as.
- `\K` called from a lookaround: a match from where it starts to where it ends, not an internal error or a wrong `$replaceAll`/`$split`.
- A pattern too large to count is "regular expression is too large".
- A month offset beyond all dates in a date string is the overflow error (159), not an internal error. A huge `%Z` offset no longer panics in debug builds.
- "Longitude/latitude is out of bounds" writes numbers with six digits as C's `%g` does (`1234.57`, `1e+06`).
- A `$jsonSchema` filter with large subschemas under `patternProperties`, `additionalProperties`, `dependencies` or `additionalItems` is costed higher by the planner.

## Needs from others

- options.rs (lane admin), optional, to be exactly as MongoDB: when `schema::details` gives a document with `truncated` or `note`, move that field to `errInfo` itself, before `details` (and with `note` there is no `details`).
- cmd.rs (lane commands): the limit over all `writeErrors` of one reply (a22-9), and `err::code_text` in `write_error` (a22-5).
- After the merge: `check::shown` has one user less to wait for (geo.rs never used it); nothing of this lane needs a name removed.

## Checks

- `cargo check --all-targets`, `cargo check -p kalkidb-library`: clean, no warnings.
- `cargo test --workspace`: all pass (175 in the server).
- clippy: no message in this lane's files that the starting commit does not have. The 3 errors of the base remain.
- `tests/bugs/run.py`: 2 ok with a normal build; with tiny-segments 1 ok and 1 skipped (the text index program).
- `tests/harness/run.py` against MongoDB 9.0.9: 14,429 of 14,484 pass; against `harness-before.json` 2 better, 1 worse: `Time series / what is listed` (order of `distinct`), which also fails on the starting build in 2 of 3 runs.
- 24 decimal operations, sorting and index keys over 6,000 documents, starting build against this one: the same, but for `$toString` of 35 non-canonical values.

## Not run

sweep, disk, crash, upgrade, speed, fuzz, the library's C tests: left to the lead's round on the merged result. Speed of `quad::plus/minus` in decimal arithmetic was not measured.
