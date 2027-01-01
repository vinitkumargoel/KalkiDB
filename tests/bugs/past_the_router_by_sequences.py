"""A shard sees which collections a command is for also when the list comes as a part of the message of its own, as drivers send it, and a change stream of the whole cluster goes past the router too."""
from guarded import *


def parts(w, cmd, **lists):
    b = b"\0" * 4 + b"\0" + bson.encode(cmd)
    for name, docs in lists.items():
        x = name.encode() + b"\0" + b"".join(bson.encode(d) for d in docs)
        b += b"\x01" + struct.pack("<i", 4 + len(x)) + x
    w.s.sendall(struct.pack("<iiii", 16 + len(b), 1, 0, 2013) + b)
    return w.recv()


with Guarded(2) as k:
    a, bad = k.r.admin, []
    a.command("enableSharding", "app", primaryShard="s0")
    a.command("shardCollection", "app.c", key={"_id": 1})
    k.r.app.c.insert_many([{"_id": i} for i in range(4)])
    u = k.shard(0).admin
    u.command("createUser", "low", pwd="pw", roles=[{"role": "readWrite", "db": "app"}])
    u.command("createUser", "reader", pwd="pw", roles=["readAnyDatabase"])
    w = wire(k.servers["s0"], "low")
    for op in ({"insert": 0, "document": {"_id": 7}}, {"delete": 0, "filter": {}, "multi": True}, {"update": 0, "filter": {}, "updateMods": {"$set": {"x": 1}}, "multi": True}):
        r = parts(w, {"bulkWrite": 1, "$db": "admin"}, ops=[op], nsInfo=[{"ns": "app.c"}])
        if r.get("code") != 13:
            bad.append(f"{next(iter(op))}: {r}"[:200])
    left = list(k.r.app.c.find())
    if left != [{"_id": i} for i in range(4)]:
        bad.append(f"the collection has changed: {left}")
    r = wire(k.servers["s0"], "reader").run({"aggregate": 1, "pipeline": [{"$changeStream": {"allChangesForCluster": True}}], "cursor": {}})
    if r.get("code") != 13:
        bad.append(f"the changes of the cluster are told at a shard: {r}"[:200])
verdict(bool(bad), "; ".join(bad) or "refused")
