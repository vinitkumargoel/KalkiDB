# Lane tests-programs

All 34 findings are done. Only tests/ (not tests/bugs, harness or the suites' folders) and docs/testing.md changed; no file of the server.
The first words of each id's commit subject below are enough to find it (`git log 3cbbbc2..`).

| id | state | commit | note |
|---|---|---|---|
| t-sets3-1 | done | 86960d6, 3457145 | also checked at every stop, so a death just before a kill is seen |
| t-sets3-2 | done | last test commit | |
| t-top1-1 | done | 5997158, 6eb94e4, 3457145 | fuzz.py also crashed at its own validate step on a stored date Python cannot hold (seed 1); fixed |
| t-top1-2, t-top1-3 | done | 70c6723 | |
| t-top1-4, t-top1-5 | done | 688e1b1 | order checked and positional update on again; run against MongoDB 9.0.9, 0 differ in both kinds, seeds 1-4 |
| t-top1-6 | done | a0cd4c1 | |
| t-top1-7 | done | 3de4374 | |
| t-top1-8 | done | a0d7408 | |
| t-top1-9 | done | 545532d | |
| t-top1-11 | done | 7c23d66 | the cgroup v2 branch of 'memory' was NOT run: this machine has v1 |
| t-top1-12 | done | f7c9af0 | the signal case itself was not forced; dashboard.mjs passes (15 of 15) |
| t-top1-13 | done | 6100680 | |
| t-top1-14, t-top3-8 | done | 619dd10 | |
| t-top2-1 | done | e72ca26, 6eb94e4 | |
| t-top2-2 | done | cbeb0b9, 6eb94e4 | uses tests/harness/threads.py, imported as thread_errors |
| t-top2-3 | done | f48ec21, 6eb94e4 | |
| t-top2-4 | done | 1f8c55e | |
| t-top2-5 | done | 3c19626 | |
| t-top2-7 | done | 89f9337 | |
| t-top2-8, t-top2-9 | done | 0ff44d7, 400d95f | |
| t-top2-10 | done | 4a8dbf6 | |
| t-top3-1 | done | e967376 | same build as old and new only; not tried with a really older build |
| t-top3-2 | done | 1cb1252, 6eb94e4 | |
| t-top3-3 | done | b6db47c, 6eb94e4 | |
| t-top3-4 | done | 3a75205 | |
| t-top3-7 | done | 29ce6e8 | |
| tpw1-10 | docs part done | 619dd10 | the CI job is the packages lane's |
| ts1-7 | done | e57686d | bench/run.py not run (a tool for hand use) |
| ts1-8, ts1-12 (load.c) | done | 7aafe5f | load then read: 20,000 documents, 0 errors |

## Behaviour a user could notice (test programs only)
- Programs that passed by exit status now fail on: a server that ends by itself, a panic, a thread's exception, a refused command that must work.
- limits.py, audit.py and attack.py refuse an unknown section name. tls.py and state.py remove their temporary folder when all passed.
- bench/run.py with ONLY builds the index for server runs too, so earlier ONLY results of server runs don't compare.

## Checks (server at wave 0, debug build, and tiny-segments where the program asks)
Passed: cargo check --all-targets; cargo test --workspace (167 passed); legscan, lists, many, nextpage, sample, seekscan, lookup, joins,
geoscan (2 seeds), distinct, dropped, sameindex, stress, parallel, textbest, streams (set, cluster), state, churn, fuzz (3 seeds), crash,
audit, limits, attack, tls, notscan, repair, upgrade (alone, set, --kept), disk (fail, damage, memory, cold, N=10), dashboard.mjs.
The repro scripts t-top1-1, -7, -8, t-top2-1, -9 now pass. t-top1-9 and t-sets3-1 pass when they send SIGABRT: as written they send one
SIGSEGV, which Rust's stack-overflow handler swallows, so the server lives on and they prove nothing.

Failed, and not by this lane's change (the old compare.py gives the same): compare.py seeds 3 and 4, see below.
Not run: sweep.py, faults.py, catalog.py (not changed), upgrade.py rolling, bench/run.py, clippy and the library build (no Rust changed),
tests/bugs (this lane adds no program there).

## Needs from others
- Server differs from MongoDB 9.0.9, found by compare.py (not in this lane's findings):
  1. seed 3: `updateOne({_id: {$gt: 17}, s: {$ne: "red"}}, {$unset: {a: 1}})` says nModified 1, MongoDB 0.
  2. seeds 3 and 4: a find sorted on two arrays of one document (`{b: -1, "arr.x": -1}`) succeeds; MongoDB refuses with "cannot sort with keys that are parallel arrays".
- docs/testing.md now says CI runs the Node.js and Python package tests against a debug library: true only with the packages lane's job (tpw1-10).
  If the lead puts tests/bugs/run.py into CI, add it to "Checks on every change".
