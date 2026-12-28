# Review: lanes scripts and packages

Read: the whole diff of both lanes and the code around it. Ran: about 85 script expressions on the old build, the new one and
node 22; garbage-collection, queue and parser-speed scripts; the 17 programs of tests/bugs of these lanes (all ok on the new build).
Builds are debug builds with opt-level 1, so times are only good for comparing.

## Problems

### 1. arrow_after is quadratic, and maxTimeMS doesn't stop it (new, reproduced, medium)
src/js_parse.rs `arrow_after` with `closing`, and js_lex.rs `comment`. A `/*` that never closes makes `comment` search to the end and
answer 0, then the next character is tried; the same for a backtick whose followers are all escaped (`closing` answers `i`).
Nothing in the loop asks crate::work::more.
- `$function` body `"function(){return async (a " + "/* ".repeat(60000) + "}"` (180 KB): 3.7 s, before 0.00 s, with maxTimeMS 500.
- 150000 times (450 KB), 8 at once on 4 cores: 46 to 54 s each, with maxTimeMS 500. Pings of others still answered.
- `"function(){return async (a `" + "\\`".repeat(60000) + "}"` (120 KB): 4.1 s, before 0.01 s.
Anyone who may run a script can keep cores busy with a few MB.
Fix: end the walk with `false` when a comment or a backtick string doesn't close (the program can't be valid then), and ask
crate::work::more in the loop for the rest (`/` with an open `[` on one long line has the same shape; traced, not run).

### 2. A Map or Set used as a queue is quadratic and never shrinks (new, reproduced, medium)
src/js_lib.rs `table_delete`, src/js_run.rs `iter_next`. `walked` only grows, also after every walk has ended, so an entry that was walked
and deleted leaves its gap for good, and each new walk starts at 0 and steps over all gaps.
- `const q=new Set([0]); while(n<40000){for(const x of q){q.delete(x);q.add(x+1);n++;break}}`: 1.07 s, before 0.03 s; at 10000 0.04 s
  against 0.01 s. The same with `q.keys().next().value`: 0.81 s against 0.04 s.
- Traced: the gaps count 80 bytes each toward the heap limit, where the old list stayed at one entry.
The lane's report says "add/delete churn does not grow it"; that holds only without a walk between.
Fix: when a delete or clear() leaves the table empty, clear the list, set `walked` to 0 and raise a counter in Table; an iterator and
table_each keep the counter they saw and start at 0 when it differs.

### 3. a21-6 misses three callers with the same failure (old, reproduced, low)
All give the same wrong answer on both builds. Each callback empties the container and allocates until a collection runs.
- src/js_array.rs `toLocaleString`: `items()` are held only in `v`. `[{toLocaleString(){a.length=0; CHURN; return 'x'}},
  {v:1,toLocaleString(){return 'ok'+this.v}}]` gives `x,[object Object]`; without CHURN `x,ok1`.
- src/js_text.rs JSON.stringify `value`, the Obj arm: the object being written is not on temp. `o={a:[{toJSON(){o.a=null; CHURN; return
  1}},{v:2}]}` gives `{"a":[1,null]}`; node gives `{"a":[1,{"v":2}]}`.
- src/js_types.rs tojson: the same input with `tojson` gives `{ "a" : [ 1, { "z" : 15828 } ] }`, another object's content.
Fix: push the items (toLocaleString) or the object (the other two) on js.vm.temp before `mark` is taken.

### 4. createCollection with a readConcern cannot work (old, low)
packages/node/index.js createCollection. readConcern is picked for the returned collection but not in NOT_FIELDS, so it still goes into
`create`. The server refuses it (reproduced by sending the command): a string with 14, `{level:"majority"}` with 72. The pick is
therefore never of use for those. Fix: add "readConcern" to the names that createCollection takes out (not to createIndexes).

## Limits left in arrow_after (old, not regressions)
`async (a = x => { return /\)/ }) => 1` and ``async (a = `${`)`}`) => 1`` are still refused; node takes them.

## Checked without a finding
- a20-1: closures over own parameters, destructured and rest parameters, class bodies, getters, nested arrows, `arguments`, `this`,
  recursion, var and let of the same name: all as node.
- a20-5, a20-6: eval ends, comments at every look-ahead, `async`, `get`, `set`, `static`, labels: as node, but for the two above and `eval("({a:1}) ;; // x")`, undefined on both builds.
- a21-4: the order and content of walks match node, with clear() during a walk too. map over 2 million items: no slower.
- a20-4, a20-2, a20-3, a21-1, a21-2, a21-3, a21-5, a21-7, the shared md5, hex, uuid and clock: read, no problem seen.
- build.rs: every file under src but src/web is hashed; no key depends on src/web. No use of geo-scan is left but the sentence in
  tests/cases/geo.py that the lane names.
- packed app.js.z and bson.js.z hold today's sources.
- Node, Rust, addon.c, checks.yml: read only. The package tests were not run (no library built here), nor the new CI job.
