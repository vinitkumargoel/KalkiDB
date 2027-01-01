"""A document with the highest shard key that there is, which a move of an earlier version has left on a shard, is found again when the last chunk comes back there, and one that was deleted meanwhile doesn't come back with it."""
from lab import *
from bson.max_key import MaxKey

with Cluster(2) as k:
    a, t, bad = k.r.admin, k.r.t, []
    a.command("enableSharding", "t", primaryShard="s0")
    a.command("shardCollection", "t.c", key={"k": 1})
    a.command("split", "t.c", middle={"k": 500})
    move = lambda to, wait=True: a.command("moveChunk", "t.c", find={"k": 600}, to=to, _waitForDelete=wait)
    t.c.insert_many([{"_id": i, "k": i} for i in range(1000)])
    move("s1")
    # as the earlier version left it: no note tells of it
    k.shards[0].t.c.insert_one({"_id": "left", "k": MaxKey()})
    print("seen before:", t.c.count_documents({"k": MaxKey()}))
    move("s0")
    if t.c.count_documents({"k": MaxKey()}) != 1 or not t.c.find_one({"_id": "left"}):
        bad.append("the only copy is deleted")
    if t.c.count_documents({}) != 1001:
        bad.append(f"{t.c.count_documents({})} documents instead of 1001")
    # from here on by moves of this version
    move("s1", False)
    if not t.c.find_one({"k": MaxKey()}):
        bad.append("it did not move along")
    t.c.delete_one({"k": MaxKey()})
    move("s0", False)
    if t.c.find_one({"k": MaxKey()}):
        bad.append("one that was deleted is back")
    t.c.insert_one({"_id": "new", "k": MaxKey()})
    move("s1")
    left = k.shards[0].t.c.count_documents({"k": MaxKey()})
    if left or t.c.count_documents({}) != 1001:
        bad.append(f"{left} are left behind, {t.c.count_documents({})} found")
verdict(bool(bad), "; ".join(bad) or "kept")
