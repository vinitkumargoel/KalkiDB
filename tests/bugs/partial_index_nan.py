"""Partial indexes and filters with NaN for a bound: no document is missed."""
from lab import *
from bson.decimal128 import Decimal128
nan, dnan = float("nan"), Decimal128("NaN")
s = Server()
t, bad = s.c.t, []
n = 0
for bound in ({"$gt": nan}, {"$gte": nan}, {"$gt": dnan}, {"$lt": nan}, {"$lte": nan}, {"$lt": 5}, {"$lte": 5}, {"$gt": 5}, {"$gte": 5}):
    c = t[f"c{n}"]
    n += 1
    c.insert_many([{"_id": i, "d": v} for i, v in enumerate([5, 100, nan, -3, dnan, None, "x", [nan, 7]])])
    c.create_index("d", partialFilterExpression={"d": bound}, name="p")
    for op in ("$gt", "$gte", "$lt", "$lte", "$eq"):
        for v in (5, nan, dnan, 4, 200):
            q = {"d": {op: v}}
            got, want = (sorted(d["_id"] for d in c.find(q).hint(h) if True) if h else sorted(d["_id"] for d in c.find(q)) for h in (None, {"$natural": 1}))
            if got != want:
                bad.append(f"{q} with an index for {bound}: {got} in place of {want}")
print("\n".join(bad))
verdict(bad, f"{len(bad)} filters miss documents")
