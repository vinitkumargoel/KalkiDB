"""A router that does not know yet that a collection was sharded must check index changes all the same."""
import sys
from _cluster import Cluster, attempt
bad = []
with Cluster(sys.argv[1], shards=1, routers=2) as c:
    a, b = c.routers
    b.admin.command("balancerStop")
    for n, f in (("u", lambda: a.d.u.create_index("y", unique=True)), ("i", lambda: a.d.i.drop_index("x_1"))):
        a.d[n].insert_one({"x": 1, "y": 1})
        a.d[n].create_index("x")
        a.d[n].find_one()
        b.admin.command("shardCollection", f"d.{n}", key={"x": 1})
        r = attempt(f)
        print(n, "by the stale router:", r, "| indexes:", list(b.d[n].index_information()))
        if not (isinstance(r, str) and "OperationFailure" in r): bad.append(n)
        print(n, "again:", attempt(f))
print("BUG:" if bad else "fixed", bad)
sys.exit(bool(bad))
