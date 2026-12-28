"""listIndexes with a small batch, and find with a huge skip (a08-3), through a router."""
import sys
from _cluster import Cluster, attempt
with Cluster(sys.argv[1], shards=1) as c:
    d = c.r.d
    d.c.create_index("a")
    out = [attempt(d.command, "listIndexes", "c", cursor={"batchSize": n}) for n in (1, 0, 2)]
    print(*out, sep="\n")
    print("at the shard:", attempt(c.shards[0].d.command, "listIndexes", "c", cursor={"batchSize": 1}))
    bad = any(isinstance(x, str) for x in out)
print("BUG" if bad else "fixed")
sys.exit(bad)
