# Helpers in t-cases2
- free_port: tests/harness/servers.py:8 - a free localhost port (copied in tests/chaos/cluster.py:26)
- Process: tests/harness/servers.py:11 - starts a server, waits for its port, stop/restart/revive/log
- DocumentDB: tests/harness/servers.py:45 - DocumentDB from Docker in place of our server
- Lab: tests/harness/servers.py:88 - temp dir, mongod/kalkidb/pair("single"|"replset"|"sharded"|"auth"), close
- Lab.certificates: tests/harness/servers.py:162 - CA, server and client certs with openssl (tests/security/certs.py does it with cryptography)
- command: tests/harness/servers.py:174 - one command, exit on failure
- initiate: tests/harness/servers.py:178 - make a replica set and wait for the primary (tests/streams.py:25 has its own)
- Wire: tests/harness/wire.py:12 - exact-bytes OP_MSG client with SCRAM sign-in; Lost/Refused
- quiet/watch: tests/harness/run.py:74 - worker signal setup and reviving crashed servers
- smaller/shrink: tests/harness/run.py:107 - delta-debugging of a failing case
- generator: tests/harness/speed.py:32 - builds tests/bench/load.c when newer
- memory/disk: tests/harness/speed.py:39 - server RssAnon MB, disk MB
# Private re-implementations
- writes.py:9 plain() hides ObjectId/Timestamp; updates.py:14 clean() does the same with regexes on JSON
