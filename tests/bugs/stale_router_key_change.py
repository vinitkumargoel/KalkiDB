"""A document gets a shard key whose chunk has moved, through a router that has not heard of the move. It may refuse once, at once, and must know better the next time."""
from lab import *

LOW = bson.min_key.MinKey()
bad = []
with Cluster(shards=3, routers=2) as c:
    a, b = (pymongo.MongoClient("127.0.0.1", c.servers[f"router{i}"].port, directConnection=True) for i in range(2))   # with retryWrites, which a change of the shard key takes
    adm = a.admin
    adm.command("balancerStop")
    for name in "cdefgh":      # it takes a little luck
        home, one, two = (f"s{(ord(name) + k) % 3}" for k in range(3))
        adm.command("enableSharding", name, primaryShard=home)
        ns, x, y = f"{name}.c", a[name].c, b[name].c
        adm.command("shardCollection", ns, key={"r": 1, "_id": 1})
        x.insert_many([{"_id": i, "r": i % 2} for i in range(8)])
        adm.command("split", ns, middle={"r": 1, "_id": LOW})
        adm.command("moveChunk", ns, find={"r": 0, "_id": 1}, to=one, _waitForDelete=True)
        list(y.find())
        y.update_one({"_id": 0}, {"$set": {"y": 1}})      # the second router learns where all is
        adm.command("moveChunk", ns, find={"r": 1, "_id": 1}, to=two, _waitForDelete=True)
        for i, k in ((2, y), (4, y), (6, x)):
            t = time.time()
            r = attempt(lambda: k.update_one({"_id": i, "r": 0}, {"$set": {"r": 1}}).modified_count)
            t = time.time() - t
            print(f"{ns}, _id {i}: {str(r)[:60]} after {t:.1f} s")
            if t > 5 or i != 2 and r != 1:
                bad.append(f"{ns} {i}")
        if x.count_documents({}) != 8:
            bad.append("documents lost")
        if bad:
            break
verdict(bool(bad), f"writes that hang or fail through a router that knows an old place: {bad}")
