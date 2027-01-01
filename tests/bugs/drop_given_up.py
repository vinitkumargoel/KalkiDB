"""A drop that ran out of time, because a shard is away, does not come later and take along what was written since."""
from lab import *

bad = []
with Cluster(shards=2) as c:
    a, t = c.r.admin, c.r.app.t
    a.command("balancerStop")
    a.command("enableSharding", "app", primaryShard="s0")
    a.command("shardCollection", "app.t", key={"_id": 1})
    a.command("split", "app.t", middle={"_id": 100})
    a.command("moveChunk", "app.t", find={"_id": 100}, to="s1")
    t.insert_many([{"_id": i} for i in range(0, 200, 10)])
    s = c.servers["s1"]
    for drop in ({"drop": "t"}, {"dropDatabase": 1}):
        s.kill()
        r = attempt(c.r.app.command, {**drop, "maxTimeMS": 3000})
        print(drop, r)
        new = []
        for i in range(1, 6):
            if "rror" not in str(attempt(t.with_options(write_concern=pymongo.WriteConcern("majority")).insert_one, {"_id": i})):
                new.append(i)
        s.start()
        time.sleep(8)
        have = [d["_id"] for d in t.find({"_id": {"$in": new}})]
        if "rror" in str(r) and have != new:
            bad.append(f"{drop}: {len(new)} writes confirmed after it had ended, {len(have)} of them are there")
        print(new, have, t.count_documents({}))
        t.delete_many({"_id": {"$in": new}})
verdict(bool(bad), "; ".join(bad) or "they are there")
