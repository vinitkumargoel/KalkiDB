# Chaos tests

Many clients work on a server or a replica set while it is killed, loses power, runs out of disk space, freezes, is cut off
or loses its primary. Then the tests prove that nothing confirmed was lost and nothing was doubled, half done or seen too early.

```bash
pip install pymongo
sudo python3 tests/chaos/run.py                              # every test on target/release/kalkidb
sudo python3 tests/chaos/run.py --only power,split --seed 7 --seconds 60
sudo python3 tests/chaos/run.py --server mongodb             # on MongoDB 9.0.9, which must pass: this tests the tests
sudo python3 tests/chaos/run.py > results.jsonl; python3 tests/harness/run.py --include results.jsonl
```

It needs root on Linux with iptables, ext4 and loop devices. `--list` names the tests, `KEEP=1` keeps files and logs.

| File | What it does |
| --- | --- |
| `cluster.py` | Starts servers and does the damage. A power cut shuts the file system down without flushing, so only what was flushed is there afterwards. Splits drop packets per link and direction. |
| `load.py` | The clients: lists, money transfers, tickets that move between collections, claims under a unique index, causal and snapshot reads. `judge()` checks what is left, that all members hold the same bytes and that indexes agree with documents. |
| `history.py` | Decides whether a recorded history can have happened under snapshot isolation, and shows the cycle if not. |
| `streams.py` | Change streams that are interrupted all the time. Replaying their events must rebuild every document. |
| `tests.py` | What a test is made of (`test`, `Cx`), and the tests of clients that fight, disks that fail, servers that die, elections and split networks. `Sharded` in `cluster.py` starts routers of ours as `kalkidb --configdb config/<address>`, and members with `--shardsvr` and `--configsvr`. |
| `catchup.py` | Copies that fall behind, new members under load, and writes and commits that are sent twice. |
| `waiting.py` | Change streams while servers get into trouble, and commands that wait for events, for each other and for transactions. |
| `transactions.py` | Transactions over several shards, while pieces move and servers die. |
| `members.py` | Members come and go, copy from each other and answer reads. For `first-copy-while-the-log-rolls-over`, build the server with `--features tiny-segments`: otherwise its log is too large to. |
| `healing.py` | Members that are broken rather than gone: hanging disks, damaged files, members away for too long, first copies whose connection breaks, new members that never come, index builds under load. `a-member-away-*` need a build with `tiny-segments`. |
| `keyfile.py` | Sets that sign in: strangers, wrong keys, keys replaced while running. |
| `shards.py` | Pieces of sharded collections move, split and join under load, without transactions. Repeated writes, also when the search for their document would now fail or find another one. |
| `routers.py` | Reads through a router keep what the client chose: options of the cursor, orders of text, views, tags. Secondaries are frozen or dead meanwhile. |
| `shardplans.py` | What a router asks its shards for, and how often: `$lookup`, `$graphLookup`, limits, and only the fields that are needed. |
| `shardwrites.py` | Commands of many statements that go to several shards: order, repeats, moves under them, and what they cost a router. |
| `reshard.py` | Snapshots over shards, pieces that move between a read and a write of a transaction, documents that change their shard, new shard keys under load, `$out` and `$merge` cut short by a failover, the last write before a piece changes hands, moves after a primary has stepped down, linearizable reads of both shards, a move whose shards die. |
| `restore.py` | Mistakes undone: whatever two backups made under load are taken, the data of a moment between them must come back exactly. |
| `backup.py` | Backups while clients write and after a power cut, files copied while the server is locked, and defaults that outlive a primary. |

A write whose answer was lost may or may not be there, but never half. Reads of a transaction that was never confirmed may come from a
branch that a failover undid, as in MongoDB. Everything else counts as a failure, also an error code that no failover explains.
