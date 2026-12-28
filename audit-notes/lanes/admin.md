# Lane admin: done

Branch `claude/project-thread-l5sip9`, from `3cbbbc2`.

| id | state | commit | note |
|---|---|---|---|
| a02-5, a06-8, a07-10 | done | ace06c9 | admin.rs and users.rs use `new_uuid`/`as_v4`; `admin::uuid` gone |
| a02-6, a09-11, a10-10 | done | ace06c9 | `bin`/`binary` in admin, seen, auth, upkeep. `recent::binary` stays (WAVE0) |
| a03-14, a12-12 | done | ace06c9 | recent.rs and status.rs use `work::rusage` |
| a06-1 | done | 8b5244c | as the second opinion says; `$indexStats` and analyze.rs unchanged |
| a06-10 | done | 6a352e5 | |
| a06-12 | done | 4528ab2 | profiler only; a pure move to `src/admin/profile.rs` |
| a06-2 | done | 336cdf4 | |
| a06-3, a06-4, a06-5, a06-6, a06-9 | done | ace06c9 | session minutes are a const in admin.rs; txn.rs and across.rs `IDLE` left |
| a08-8 | done | ace06c9 | analyze.rs uses `mesh::batch` |
| a12-10 | done | ace06c9 | `admin::FCV`, `FCV_MAJOR`; error texts unchanged |
| a12-11, a15-7 | done | ace06c9 | options, seen, status use `store::internal_db` |
| a12-13, a12-15, a12-9 | done | ace06c9 | a12-13: server.rs only; `auth::WAYS` |
| a12-2 | done | e7c7e18 | capped at 1024; unit test in server.rs |
| a12-3 | done | 9354cf5 | |
| a12-4 | done in wave 0 | 3cbbbc2 | `params::forked` exists; the call in `child()` is lane commands |
| a13-1 | done | 3b51d4e | before and after, `check::option` and `shape::operation` gave byte-identical answers for 34,800 combinations. `findAndModify.stmtId` stays: live for `undefined` |
| a13-10 | skipped | | no `extra: vec![]` line of mine was touched for another reason |
| a13-12 | done | ace06c9 | encoder only; `unbase64` as lenient as before |
| a13-2 | done | cf7b068 | |
| a13-3 | done | ad43719 | |
| a13-4 | done | 37fec6c | |
| a13-5 | done | 70562a8 | no test: the window is too small to hit |
| a13-7 | done | 2397252 | refused only when the upsert matches nothing, so would have been passed over |
| a13-9 | partly | ace06c9 | 40414 and 40415 go through `err::`; wrong-type helpers left. auth.rs `{field}.{key}' is an unknown field.` kept byte for byte (no `BSON field '` before it) |
| a16-4 | done | 51748eb | delete limit and failpoint; geo.rs is not mine |
| a22-9 | nothing to do | | options.rs needs nothing; `schema::details` bounds itself, the sum over writeErrors is lane commands |

## Behaviour changes a user could notice
- An upsert on admin.system.users or system.roles that matches nothing is now an error (code 2, "upsert is not supported on admin.system.users"), not `ok, n: 0`.
- collStats, dbStats, $listCatalog: no `_id_` index for clustered and time series collections (nindexes of a clustered one stays as it was). listDatabases sizeOnDisk of such databases is a little smaller.
- profile with a level outside 0..2 makes no system.profile.
- The first createUser takes `authenticationRestrictions: null`; a first user that could not be saved no longer closes the localhost exception.
- filemd5 answers for a short subtype 2 chunk instead of "internal error".
- $planCacheStats lists an `$or` (inside `$nor`) apart from the `$and`.
- At most 1024 startup warnings are kept.
- Numbers with more than six digits are cut to six in the delete limit and activationProbability errors.
- The made-up SCRAM salts of unknown users are different from before, and differ between the two mechanisms.

## Checks run
- `cargo check --all-targets`, `cargo check -p kalkidb-library`: clean, no new warning
- `cargo clippy --all-targets`: the same 3 errors and warnings as at 3cbbbc2
- `cargo test --workspace`: pass (162 + 5 + 2)
- `tests/bugs/run.py`, tiny-segments build: 10 of 10 ok; the 9 new programs and the unit test failed before their fix (a16-4's program too)
- release build: `tests/audit.py rights` 13/13, `tests/attack.py rights signin` 106 and 481 checks 0 failed, `tests/limits.py users answers nothing` 0 failed, `tests/expire.py` pass, `tests/catalog.py` (60 s) 0 failed
- `tests/harness/run.py` against MongoDB 9.0.9, compared with `harness-before.json`: 14429 of 14484, 1 better, 0 worse

## Not run
disk, crash, sweep, upgrade, speed, dashboard screens (lead, wave 2). The `embed` fork test (the call is lane commands).

## Needs from others
- commands: call `params::forked()` in `child()` (a12-4).
- lead: `check::shown` is still used by geokeys.rs; `check::absent` is used outside and now calls `err::missing`.
