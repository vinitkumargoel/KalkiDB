"""The last shard that is not draining must not be told to drain."""
import sys
from _cluster import Cluster, attempt
with Cluster(sys.argv[1]) as c:
    adm = c.r.admin
    adm.command("balancerStop")
    adm.command("shardCollection", "d.c", key={"x": 1})
    c.r.d.c.insert_many([{"_id": i, "x": i, "y": i} for i in range(100)])
    print(attempt(adm.command, "removeShard", "s0"))
    second = attempt(adm.command, "removeShard", "s1")
    print(second)
    bad = isinstance(second, dict)
    if bad:
        print("reshard hashed:", attempt(adm.command, "reshardCollection", "d.c", key={"_id": "hashed"}))
        print("reshard ranged:", attempt(adm.command, "reshardCollection", "d.c", key={"y": 1}))
        print("new database:", attempt(c.r.other.c.insert_one, {}))
        print([l[:300] for l in c.log("config").splitlines() if "panic" in l][:4])
print("BUG" if bad else "fixed")
sys.exit(bad)
