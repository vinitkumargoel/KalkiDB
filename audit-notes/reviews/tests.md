# Review: lanes tests-programs and tests-suites, and the last script fixes

Read: both diffs whole, docs/testing.md, checks.yml, the three script fixes 3364736, 085603b, 0c5b92b (6847b83 itself changes only notes).
Builds: "new" is /tmp/new/kalkidb-5 (small segments), "old" is /tmp/t/kalkidb and kalkidb-plain (made before the lanes).

**Answer to the main question: I found no check that tests less than before, but for the lost files in 3.** Problems 1 and 2 are places where a check
can still pass (or be made to pass) when it should fail; the old programs could too.

## Problems

### 1. dropped.py still says "fine" when a command stops working (old, reproduced, medium)
tests/dropped.py:17. Every PyMongoError counts as an expected refusal, and one success in 8 s is enough for `ok`.
- With a proxy that answers every `update` after the 100th with code 8 "UnknownError": 2,680 false answers, "fine", exit 0. The same for `update` and `delete` together (4,832).
- Traced: a thread that dies of something else (InvalidBSON, a Python error) after its first success is only printed; the program doesn't use harness/threads.py.
Fix: expect only the codes of a dropped collection, as stress.py does (175 is the only one seen in a normal run; 26, 27, 43, 276 are of the same kind), report others as failed, and add `thread_errors.watch()` / `failed()`.

### 2. suites.py --remember writes an aborted run into known.txt (new keys, traced, medium)
tests/documentdb/suites.py: an early end of pytest or of a Go test binary is now a "failed" entry (`pytest -n 4`, `session/TestA TestB`), but the guard of
`--remember` looks only at `crashed`, the servers. With --remember the entry goes to known.txt; the next run that ends early in the same way is then "known" and exits 0.
The rest of the list is overwritten with the failures of an incomplete run.
Fix: refuse --remember also when a run was aborted, as sql.py now does for crashes. Keep those entries apart (or marked), and never look them up in known.txt.

### 3. state.py and tls.py delete the evidence when they end by an exception (new, reproduced, low)
tests/state.py:9, tests/tls.py:27. `end()` keeps the files only if `bad` is set, and an exception doesn't set it.
- state.py with a server that gets SIGABRT after 1.5 s: AutoReconnect, exit 1, folder gone. tls.py on the small-segments build: BulkWriteError, exit 1, folder gone. Before, the folder stayed.
Their exit code is right. Fix: set a flag on the last line, before sys.exit, and delete only if it is set and `bad` is 0.

### 4. sql.py --remember hides what crashed (new, traced, low)
tests/documentdb/sql.py:157. The new sys.exit comes before --json is written and before crashes and broken files are printed: after a long run one learns only two numbers.
Fix: refuse at the place of `remember`, but exit after the report (leave out only the writing).

### 5. chaos/run.py --only still takes an unknown name beside a known one (old, reproduced, low)
`--only failing-disk,nosuch` runs what fits failing-disk and says nothing of nosuch. The lane's report says such a name "is refused". README.md shows lists (`power,split`).
Fix: refuse when any part of the list fits no test, as attack.py, audit.py and limits.py do.

### 6. docs/testing.md, "Checks on every change" (low)
- What it says CI runs is true: each named step is in checks.yml, also the new `packages` job.
- "The other tests need MongoDB, hours or root" is not true, among others for tests/bugs/run.py: it needs pymongo and the build that CI makes already, and took under 3 minutes with -j 3
  (67 programs: 66 ok, 1 skipped). CI doesn't run it, so nothing keeps the fixed bugs fixed. Fix: a step in the job `checks`, or at least name it.
- text_language_switch is always skipped on the build the docs name for tests/bugs ("log segments are too small"), so its bug is checked by nobody. Fix: a smaller document, or say in the docs that it needs the ordinary build.
- The sentence has "and ..., and ..." twice since the packages were added.

### 7. hostile.py can miss a server that is just dying (suspected, low)
tests/security/hostile.py:627. If the probe fails but the process has not ended yet at `s.proc.poll()`, `gone` gets nothing, and the loop below starts the server again without a word.
Fix: wait up to a few seconds for the process there before asking.

### 8. Scripts: a queue that never gets empty is still quadratic (old, reproduced, low)
085603b starts the list over only when the table is empty. With one more entry in it nothing changes: `new Set([0,-1])`, take the first, add one:
10,000 steps 0.02 s, 20,000 0.08 s, 40,000 0.41 s (old build 0.03, 0.13, 0.69; one entry: 0.03 s for 40,000). js_queue_speed.py tests only queues of one.
Fix: drop the gaps when they are more than half of the list, and move the places of walks (or count the gaps dropped at the front, so that `at` can be corrected).

## Do the checks fail on a wrong answer?
A proxy gave one false error (code 8) in a run, once for a write and once for a read:
- exit 1 each time it was given: stress, joins, legscan, many, nextpage, seekscan, lists, lookup, geoscan, notscan, distinct, and sample and sameindex for reads (for writes no false error was given there).
- exit 0: dropped, see 1.
- without a false answer all exit 0, but for sample (below).
A server that gets SIGABRT in the run: exit 1 from fuzz, crash, churn, textbest, parallel, streams, state.

Shared code
- harness: all cases dumped before and after. 4 gone (all `compare` probes with nothing to compare), 1 new, 24 differ: 23 as the commits say, 1 only by a random ObjectId.
- chaos: same tests; the block taken out of tests.py was an exact copy, and it held one test registered twice. With the time limit cut to 7 s, 4 tests failed as "did not finish"
  and left no process, mount or iptables chain.
- harness/run.py --against is stricter only by failed random cases, not by known failed cases.
- threads.py: SystemExit with a code counts, without one it doesn't; limits.py clears it per section and passed (4 sections).
- Unknown section names are refused (attack.py run, audit.py and limits.py read).

Scripts
- Order of walks over Map and Set with clear() and emptying, a finished walk that stays finished, and async arrows with brackets in patterns, strings and comments: as node.
- Out of time in the look-ahead gives 50, not a syntax error.

## Noticed, no fault of these lanes
- sample.py fails often on every build tried, the old ordinary one too (2 of 3 seeds): "900 asked for, 897 given" while others write. Either $sample gives too few beside writers or the test asks too much; worth a look. The lane lists it as passed.
- tls.py ("60 MB there and back") and `audit.py set` can't pass on the small-segments build, old or new; on the old ordinary build they pass. Their usage lines don't say so.

## Not run
Everything that needs MongoDB, PostgreSQL or other drivers (compare.py, hostile.py, grid.py, documentdb/, drivers/, driverspecs/, mongotests/): read only. Also upgrade.py with a really older build,
disk.py `memory` on cgroups v2, dashboard.mjs, bench/, and the packages job of CI.
