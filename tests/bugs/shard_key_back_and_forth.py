"""Documents whose shard key goes back and forth between two shards: a write for one of them always finds it, and what it has left behind is in nobody's way."""
from lab import *

bad = []
with Cluster(shards=2) as c:
    port_ = c.servers["router0"].port
    a, t = c.r.admin, c.r.app.t
    for s in c.shards:
        s.admin.command("setParameter", 1, orphanCleanupDelaySecs=900)
    a.command("balancerStop")
    a.command("enableSharding", "app", primaryShard="s0")
    t.create_index("k")
    a.command("shardCollection", "app.t", key={"k": 1})
    a.command("split", "app.t", middle={"k": 100})
    a.command("moveChunk", "app.t", find={"k": 100}, to="s1")
    t.insert_one({"_id": 1, "k": 10})
    over = threading.Event()

    def mover():
        b, i = pymongo.MongoClient("127.0.0.1", port_, directConnection=True).app.t, 0
        while not over.is_set():
            i += 1
            b.update_one({"_id": 1}, {"$set": {"k": 10 if i % 2 else 150}})

    th = threading.Thread(target=mover)
    th.start()
    n, lost, end = 0, 0, time.monotonic() + 15
    while time.monotonic() < end:
        n += 1
        lost += t.update_one({"_id": 1}, {"$inc": {"n": 1}}).matched_count != 1
        lost += t.find_one_and_update({"_id": 1}, {"$inc": {"f": 1}}) is None
        lost += t.update_one({"_id": 1}, {"$inc": {"u": 1}}, upsert=True).matched_count != 1
    over.set()
    th.join()
    print(f"{n} rounds, {lost} writes found nothing")
    if lost:
        bad.append(f"{lost} writes did not find the document")
    t.delete_many({})
    r = pymongo.MongoClient("127.0.0.1", port_, directConnection=True).app.t
    t.insert_many([{"_id": 2, "k": 10}, {"_id": 3, "k": 20}])
    a.command("moveChunk", "app.t", find={"k": 10}, to="s1")
    r.update_one({"_id": 2}, {"$set": {"k": 1000}})
    a.command("split", "app.t", middle={"k": 500})
    m = attempt(a.command, "moveChunk", "app.t", find={"k": 1000}, to="s0")
    if "rror" in str(m):
        bad.append(f"moveChunk: {m}")
    m = attempt(r.update_one, {"_id": 3}, {"$set": {"k": 2000}})
    if "rror" in str(m):
        bad.append(f"a new shard key: {m}")
    if sorted((d["_id"], d["k"]) for d in t.find()) != [(2, 1000), (3, 2000)]:
        bad.append(f"what is there: {list(t.find())}")
verdict(bool(bad), "; ".join(bad) or "found each time")
