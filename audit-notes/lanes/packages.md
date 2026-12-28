# Lane packages

Branch claude/project-thread-90ykbg, from 3cbbbc2.

| id | state | commit | test |
|---|---|---|---|
| tpw1-1 | done | fbb32e2 | tests/bugs/tpw1-1.py |
| tc1-6 | done, in this lane's files | fbb32e2 | (no behaviour) |
| tpw1-2 | done | ecf7169 | package.test.js |
| tpw1-3 | done | ecf7169 | package.test.js |
| tpw1-4 | done | ecf7169 | package.test.js |
| tpw1-5 | done | ecf7169 | package.test.js |
| tpw1-7 | done | ecf7169 | package.test.js |
| tpw1-8 | done ('2d', '2dsphere', 'text'; not 'hashed', as the second opinion says) | ecf7169 | package.test.js |
| tpw1-9 | done | 887d31c | packages/rust/tests/package.rs |
| tpw1-10 | done: a second job in checks.yml with a debug build and 30 minutes | 1bb581e | run by hand as the job does; the job itself runs first on the pull request |
| t-pkg-web-ci2-1 | done | 8d911bb | tests/bugs/dashboard_days.py |
| t-pkg-web-ci2-2 | done; Date() and new Date() stay local | 8d911bb | tests/bugs/dashboard_dates.py |
| t-pkg-web-ci2-3 | done | 8d911bb | tests/bugs/dashboard_state.py |
| t-pkg-web-ci2-4 | done | 8d911bb | tests/bugs/dashboard_state.py |
| t-pkg-web-ci2-6 | done; the pictures it writes are unchanged | fb150b4 | tests/bugs/readme_chart.py |

## Found beside the findings, and fixed (dd69489)

packages/node/addon.c started its threads with every signal blocked, so a data file that cannot be read ended the whole Node.js
program with SIGBUS. The package's own test "a data file that cannot be read" crashed; with tpw1-10, CI would have failed on it.
SIGBUS, SIGSEGV, SIGILL and SIGFPE stay unblocked now, as crew::quiet does.

## Behaviour a user could notice
- Every saved index is built once more after the update (the hash takes in the data files, and no longer the geo-scan bit).
- The empty feature geo-scan is gone: a build script that passes --features geo-scan fails.
- Node: createIndex and createCollection take write, BSON and session options; a collection made with a session is no longer bound to
  it, nor does it repeat capped, size, comment and such on its commands; readConcern may be a string; clone() keeps chained
  settings; insertMany/bulkWrite refuse a document that is no object; createIndex reads ['loc','2dsphere'] as one key.
- Node: an unreadable data file is an error again, not the end of the program.
- Rust: replace_one/replace_with with a $ key is Error::Usage.
- Dashboard: "2 days"; ISODate with a time and no zone is UTC; a new or deleted collection starts with empty filter and results.

## Checks run
cargo check --all-targets and -p kalkidb-library: clean. cargo clippy --all-targets: the 3 errors that were there, none in files of
this lane. cargo test --workspace: all pass. Node tests 29/29 (debug and release library), Python tests 27/27 (debug library).
tests/bugs/run.py, tiny-segments build: 6 ok. tests/upgrade.py --kept: 0 wrong.

## Not run
The new CI job on GitHub (no pull request from a lane). Dashboard screens in a browser (PROVE step). sweep, disk, crash, MongoDB
comparison: nothing of this lane is in the server's code paths.

## Needs from others
- tests/cases/geo.py: drop the sentence on --features geo-scan (tests-suites has tc1-6 too).
- PR 133 and 134 edit app.js, app.js.z and package.test.js: after merging main, run tools/pack_web.py again.
- docs/testing.md says the tests CI leaves out need MongoDB, root or hours; the package tests are now in CI.
