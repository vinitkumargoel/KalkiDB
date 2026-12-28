"""A hashed shard key in a cluster of one shard (needs a build with overflow checks)."""
import sys
from _cluster import Cluster, attempt
with Cluster(sys.argv[1], shards=1) as c:
    r = attempt(c.r.admin.command, "shardCollection", "d.c", key={"_id": "hashed"})
    print(r)
    print([l[:300] for l in c.log("config").splitlines() if "panic" in l or "overflow" in l][:4])
    bad = not isinstance(r, dict)
print("BUG" if bad else "fixed")
sys.exit(bad)
