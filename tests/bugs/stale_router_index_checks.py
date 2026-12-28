"""A router that does not know yet that a collection was sharded must check changes to its indexes all the same."""
from lab import *

bad = []
with Cluster(shards=1, routers=2) as c:
    a, b = c.routers
    b.admin.command("balancerStop")
    for n, code, f in (("u", " 67:", lambda: a.d.u.create_index("y", unique=True)), ("i", " 370:", lambda: a.d.i.drop_index("x_1"))):
        a.d[n].insert_one({"x": 1, "y": 1})
        a.d[n].create_index("x")
        a.d[n].find_one()
        b.admin.command("shardCollection", f"d.{n}", key={"x": 1})
        r = attempt(f)
        have = sorted(b.d[n].index_information())
        print(n, "by the stale router:", r, "| indexes:", have)
        if not (isinstance(r, str) and code in r) or have != ["_id_", "x_1"]:
            bad.append(n)
verdict(bool(bad), f"index changes through a stale router: {bad}")
