# t-sets2 helpers
General-purpose helpers defined here
- two_shards(rs, c, name)  tests/chaos/shards.py:1542  shard by k, split at 0, one piece on each shard (buggy, see t-sets2-1)
- bulk(ops, names) / told(r)  tests/chaos/shards.py:1667,1672  build a repeatable bulkWrite / summarise its reply
- Cx (set/alone/sharded/storm/close), test()  tests/chaos/tests.py:15,22  test registry and server start-up
- admin(s, ...)  tests/chaos/tests.py:72  admin command at one member (imported by backup, keyfile, members, reshard, restore)
- until_leader(rs, s, cmd, db)  tests/chaos/tests.py:684  resend until a primary takes it (retry loop, own list of not-primary codes)
- Watch / Watcher / apply / strip / brief / together  tests/chaos/streams.py  change-stream readers, replay, updateDescription
- suites.source(name) / known / remember  tests/documentdb/suites.py:17,70  fetch a suite at a commit; known-differences file

Private re-implementations of generic jobs seen
- cursor draining with getMore: tests/documentdb/sql.py:39 (also tests/harness/lib.py:183 drain)
- extended-JSON READ options: tests/documentdb/convert.py:10 and sql.py:14 (identical)
- CPU time from /proc/<pid>/stat: tests/chaos/shards.py:1607 and tests/chaos/tests.py:1088
- "move to the other shard" and config.chunks lookup by uuid: ~20 places in shards.py, tests.py, reshard.py
- profile off / drop system.profile / on: shards.py:212, 1250, 1299, 1406
- temp PostgreSQL start/stop: tests/documentdb/record.py:10
- test server start-up: documentdb/sql.py and suites.py use harness Lab; drivers/run.py uses chaos cluster.ReplicaSet
- drivers/{python,node,go,java,csharp,...} repeat the same checks on purpose (one per driver)
