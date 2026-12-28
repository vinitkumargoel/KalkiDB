"""moveRange with min above max must be refused, and must not leave a chunk table that nobody can read.
The router that was used and the shard still know the old table; a second router stands for any that starts later."""
import sys
from _cluster import Cluster, attempt
with Cluster(sys.argv[1], shards=1, routers=2) as c:
    adm, other = c.r.admin, c.routers[1]
    adm.command("balancerStop")
    adm.command("shardCollection", "d.c", key={"x": 1})
    c.r.d.c.insert_many([{"_id": i, "x": i} for i in range(100)])
    print("moveRange:", attempt(adm.command, "moveRange", "d.c", min={"x": 50}, max={"x": 10}, toShard="s0"))
    print("chunks:", [(x["min"], x["max"], x["shard"]) for x in c.config.config.chunks.find()])
    after = attempt(other.d.c.find_one, {"x": 5})
    print("find through another router:", after)
    bad = not isinstance(after, dict)
    if bad:
        print("mergeChunks:", attempt(other.admin.command, "mergeChunks", "d.c", bounds=[{"x": 50}, {"x": 10}]))
        print("drop:", attempt(other.d.c.drop))
        print("dropDatabase:", attempt(other.drop_database, "d"))
print("BUG" if bad else "fixed")
sys.exit(bad)
