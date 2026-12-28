"""listIndexes through a router must give a list longer than the batch in several, through a cursor on <db>.<collection>."""
from lab import *

bad = []
with Cluster(shards=1) as c:
    d = c.r.d
    d.c.create_index("a")
    d.c.create_index("b")
    for n in (1, 0, 2, 100):
        r = attempt(d.command, "listIndexes", "c", cursor={"batchSize": n})
        if isinstance(r, str):
            print(n, r)
            bad.append(n)
            continue
        cur = r["cursor"]
        names = [x["name"] for x in cur["firstBatch"]]
        if len(names) != min(n, 3) or cur["ns"] != "d.c":
            bad.append(n)
        if cur["id"]:
            more = attempt(d.command, "getMore", cur["id"], collection="c")
            if isinstance(more, str) or more["cursor"]["ns"] != "d.c":
                print(n, more)
                bad.append(n)
                continue
            names += [x["name"] for x in more["cursor"]["nextBatch"]]
        if names != ["_id_", "a_1", "b_1"]:
            print(n, names)
            bad.append(n)
    r = attempt(d.command, "listIndexes", "none")
    print(r)
    if not (isinstance(r, str) and " 26:" in r):
        bad.append("a collection that is not there")
verdict(bool(bad), f"listIndexes with a batchSize: {bad}")
