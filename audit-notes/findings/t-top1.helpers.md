# t-top1 helpers and private re-implementations
## Start a server and wait for it (same job, each private)
- tests/attack.py:21, tests/audit.py:23, tests/catalog.py:20, tests/expire.py:15, tests/faults.py:18 `class Server`
- tests/disk.py:17 start(); tests/crash.py:20 start(); inline in tests/builds.py:9, tests/fuzz.py:11, tests/dashboard.mjs:21 serve()
- shared one next door: tests/harness/servers.py:12 Process, :8 free_port (these files take a port argument instead)
## check / wait
- check(): attack.py:14, audit.py:16, catalog.py:15, faults.py:13, expire.py:11, image.py:17
- until(): expire.py:35, faults.py:34, image.py:33
- replica set of one + wait for primary: audit.py:48-59, builds.py:13, catalog.py:30, expire.py:22, faults.py:162
## Wire and auth by hand (tests/harness/wire.py:13 Wire exists)
- OP_MSG build/read: attack.py:49-62, audit.py:85-93 and 248-263, fuzz.py:13-18
- SCRAM-SHA-256: attack.py:135 sock_auth (with cheats); harness/wire.py:47 sign_in
## Other
- self-signed certificate via openssl: audit.py:73, image.py:98, harness/servers.py certificates()
- raw BSON by hand: audit.py:79-84; dashboard.mjs:62-79 random BSON; random query/value generators per scan test (deliberate)
