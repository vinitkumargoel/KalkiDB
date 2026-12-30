"""$$USER_ROLES has the user's own roles through a router too: neither none, nor those of whoever a shard's thread served before."""
from guarded import *

with Guarded(1) as k:
    k.r.app.c.insert_one({"_id": 1})
    k.r.app.command("create", "v", viewOn="c", pipeline=[{"$match": {"$expr": {"$not": {"$in": ["readWrite", "$$USER_ROLES.role"]}}}}])
    c = k.user("low", {"role": "readWrite", "db": "app"})()
    k.shard().admin.command("createUser", "other", pwd="pw", roles=["readAnyDatabase", "directShardOperations"])
    ask = [{"$project": {"r": "$$USER_ROLES.role"}}]
    for _ in range(8):   # each on a connection of its own, to reach all threads of the shard
        list(sign(k.servers["s0"], "other").app.c.aggregate(ask))
    roles = {tuple(list(c.app.c.aggregate(ask))[0]["r"]) for _ in range(100)}
    seen = list(c.app.v.find())
    verdict(bool(seen) or roles != {("readWrite",)}, f"roles {roles}, documents that the view hides from readWrite: {seen}")
