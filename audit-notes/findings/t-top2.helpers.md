# t-top2 helpers and private copies
## Reusable things in these files
- packed(cmd, db) tests/limits.py:58: an OP_MSG as bytes, for pipelining (harness/wire.py builds the same frame).
- Neighbour tests/limits.py:60: longest wait of a small read beside a load.
- timed(f) tests/limits.py:53: (result or error code, seconds).
- Server tests/limits.py:22: start/stop/RssAnon/disk use of one server process.
## Private copies of generic jobs
- Server start-up and readiness loop: limits.py:22, lookup.py:17, parallel.py:14, repair.py:13, saved.py:30, shares.py:15, shrink.py:14, spill.py:11, state.py:11 (harness/servers.py:11 Process exists).
- Free port: lookup.py:18, state.py:10 (harness/servers.py:8 free_port).
- Wait for primary after replSetInitiate: limits.py:33, repair.py:32, state.py:32 (harness/servers.py:178 initiate).
- RssAnon of a process: limits.py:38, shares.py:18.
- "answer or error code": joinpage.py:54, joins.py:62, legscan.py:24, nextpage.py:102, oddplans.py:69, pipeorder.py:61, state.py:22.
- Order-insensitive value normalisers: joinpage.py:59, pipeorder.py:68, legscan.py:91, notscan.py:28, oddplans.py:26, seekscan.py:79, skipscan.py:24.
- argv "port seconds seed" parsing: in most random tests, with two orders (lookup.py takes seed first).
