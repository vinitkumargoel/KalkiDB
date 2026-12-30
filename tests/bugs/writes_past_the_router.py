"""A user of one shard who may not issueDirectShardOperations must not write to a cluster's collections past the router."""
from guarded import *

with Guarded(2) as k:
    a = k.r.admin
    a.command("enableSharding", "app", primaryShard="s0")
    a.command("shardCollection", "app.c", key={"_id": 1})
    a.command("split", "app.c", middle={"_id": 100})
    a.command("moveChunk", "app.c", find={"_id": 200}, to="s1")
    k.shard(0).admin.command("createUser", "low", pwd="pw", roles=[{"role": "readWrite", "db": "app"}])
    r = wire(k.servers["s0"], "low").run({"insert": "c", "documents": [{"_id": 200}]}, "app")
    took = r["ok"] == 1 and not r.get("writeErrors")
    verdict(took, f"shard s0 took a document that belongs to s1; through the router it is {k.r.app.c.find_one({'_id': 200})}" if took else "refused")
