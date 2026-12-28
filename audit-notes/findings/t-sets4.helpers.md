# Helpers in t-sets4
- certs.everything: used by tests/security/tls.py:841 (certs.py is not in this area)
- Web / Link: tests/security/dashboard.py:42, :438 - HTTP client and keep-alive raw HTTP connection
- Bench.start/refuses: tests/security/dashboard.py:80, :93 - start a server with a dashboard; stderr of a refused start
- crc32c, msg, packed, squeezed, query: tests/security/hostile.py:39-96 - hand-built wire messages (tests/attack.py:49 and tests/fuzz.py:18 build their own)
- probe: tests/security/hostile.py:160 - send bytes then a ping, describe what came back
# Private re-implementations
- OP_MSG framing: grid.py:49, hostile.py:123, tls.py:51 (and harness/wire.py:31)
- SCRAM-SHA-256: grid.py:64 (and harness/wire.py:45, tests/attack.py:138)
- object.__new__(wire.Wire) sign-in adapter: hostile.py:587, tls.py:138
- server memory from /proc: hostile.py:581, dashboard.py:769, harness/speed.py:39
- stop with SIGKILL and remove the home dir: first_user.py:95, tls.py:874
- wait-until retry loops: dashboard.py:85, :749
