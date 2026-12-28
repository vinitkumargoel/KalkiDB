"""find over two shards with limit + skip above 2^63 (panics in a build with overflow checks)."""
import sys
from _cluster import Cluster, attempt
with Cluster(sys.argv[1]) as c:
    c.r.admin.command("shardCollection", "d.c", key={"_id": "hashed"})
    c.r.d.c.insert_many([{"_id": i} for i in range(50)])
    r = attempt(c.r.d.command, {"find": "c", "skip": 2**63 - 1, "limit": 1})
    print(r)
    print([l[:300] for l in c.log("router0").splitlines() if "panic" in l or "overflow" in l][:4])
    bad = isinstance(r, str) and "nternal" in r
print("BUG" if bad else "fixed")
sys.exit(bad)
