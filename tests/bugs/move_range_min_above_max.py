"""moveRange with min above max, or equal to it, must be refused, and the chunk table must stay readable to every router."""
from lab import *

with Cluster(shards=2, routers=2) as c:
    adm, other = c.r.admin, c.routers[1]
    adm.command("balancerStop")
    adm.command("enableSharding", "d", primaryShard="s0")
    adm.command("shardCollection", "d.c", key={"x": 1})
    c.r.d.c.insert_many([{"_id": i, "x": i} for i in range(100)])
    said = [attempt(adm.command, "moveRange", "d.c", min={"x": lo}, max={"x": hi}, toShard="s1") for lo, hi in ((50, 10), (50, 50.0))]
    print("moveRange:", said)
    print("chunks:", [(x["min"], x["max"], x["shard"]) for x in c.config.config.chunks.find()])
    after = attempt(other.d.c.find_one, {"x": 5})
    print("find through another router:", after)
    verdict(any(isinstance(r, dict) for r in said) or not isinstance(after, dict) or c.config.config.chunks.count_documents({}) != 1, "moveRange of an empty or backward range")
