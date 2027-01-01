"""A document whose shard key is the highest there is, MaxKey, goes with the last chunk: when that moves, and when the collection gets another shard key."""
from lab import *
from bson.max_key import MaxKey

bad = []
with Cluster(shards=2) as c:
    a = c.r.admin
    for s in c.shards:
        s.admin.command("setParameter", 1, orphanCleanupDelaySecs=0)
    a.command("balancerStop")
    a.command("enableSharding", "app", primaryShard="s0")
    for name, key in (("one", {"k": 1}), ("two", {"k": 1, "l": 1})):
        t = c.r.app[name]
        t.create_index(list(key.items()))
        a.command("shardCollection", f"app.{name}", key=key)
        t.insert_many([{"_id": i, "k": i, "l": i} for i in range(6)] + [{"_id": 99, "k": MaxKey(), "l": MaxKey()}])
        for to in ("s1", "s0", "s1"):
            a.command("moveChunk", f"app.{name}", find={"k": 1, "l": 1}, to=to, _waitForDelete=True)
            time.sleep(.3)
            n, one, by = t.count_documents({}), t.find_one({"_id": 99}), t.find_one({"k": MaxKey()})
            if n != 7 or not one or not by:
                bad.append(f"{name}: {n} documents on {to}, by _id {one}, by the key {by}")
    u = c.r.app.again
    u.insert_many([{"_id": i, "k": i} for i in range(20)] + [{"_id": 100 + i, "k": MaxKey()} for i in range(20)])
    u.create_index("k")
    a.command("shardCollection", "app.again", key={"_id": 1})
    a.command("reshardCollection", "app.again", key={"k": 1}, numInitialChunks=4)
    if u.count_documents({}) != 40:
        bad.append(f"{u.count_documents({})} of 40 after reshardCollection")
    r = attempt(a.command, "split", "app.again", find={"k": 19})
    if u.count_documents({}) != 40:
        bad.append("lost by a split")
verdict(bool(bad), "; ".join(bad) or "it goes with its chunk")
