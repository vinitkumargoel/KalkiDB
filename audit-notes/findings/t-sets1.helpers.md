# General helpers defined in t-sets1 files
- sh(*a, ok) tests/chaos/cluster.py:19 (also bench/small.py:16, with ok meaning the opposite): run a command, raise on failure.
- free_port() tests/chaos/cluster.py:26: unused local port, never twice (tests/harness/servers.py:8 has another).
- Server tests/chaos/cluster.py:160: start/stop/kill/pause a server (ours or MongoDB), wait_up, client, raw command.
- ReplicaSet / Alone / Sharded tests/chaos/cluster.py:326,501,436: clusters with primary(), wait_healthy(), heal(), close().
- Net / Disk / Far / full(path) tests/chaos/cluster.py:39,91,280,519: link faults, power cuts, slow links, full disk.
- key_file() tests/chaos/cluster.py:148: write a key file.
- reconfig(rs, change) tests/chaos/members.py:14: read, change and send the set configuration with retries (tests/chaos/tests.py has a local second one in new_member_copies_under_load).
- same_everywhere(rs), contents(server) tests/chaos/load.py:425,443: members hold the same bytes and indexes validate.
- history.check(history, final) tests/chaos/history.py:27: snapshot-isolation checker.
- Crowd tests/chaos/reshard.py:19: threads repeating jobs, collecting unexplained errors.
- digests(folder) tests/chaos/backup.py:147; copy_files backup.py:74.
- tried(f) tests/chaos/reshard.py:510: return the PyMongoError of a call.

# Private re-implementations of generic jobs
- receive()/message()/msg() tests/apps/shadow.py:21-57: exact read and OP_MSG framing (tests/harness/wire.py Wire.read/raw).
- now/mix/memory/percentiles tests/bench/load.c and sqlite.c.
- disk usage walk: tests/bench/run.py:78 and :104, tests/harness/speed.py disk().
- wait-for-server loops: tests/bench/run.py:89 and :135, cluster.py:208.
- "wait until isWritablePrimary": cluster.py:353, keyfile.py:70, restore.py:246.
