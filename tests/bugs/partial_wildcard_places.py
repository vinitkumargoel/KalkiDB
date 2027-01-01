"""A partial wildcard index is not used for a path with a place in an array where it may leave documents out."""
from lab import *

s = Server()
c = s.c.t.c
c.insert_many([{"_id": 1, "a": [5], "b": 1}, {"_id": 2, "a": [5]}, {"_id": 3, "a": {"0": 5}}, {"_id": 4, "a": [6], "b": 1}])
for key in ("$**", "a.$**"):
    c.create_index([(key, 1)], partialFilterExpression={"b": {"$gt": 0}})
bad = []
for f, want in (({"a.0": 5}, [1, 2, 3]), ({"a.0": {"$gte": 5}}, [1, 2, 3, 4]), ({"a.0": {"$type": "number"}}, [1, 2, 3, 4]), ({"a.0": 5, "b": 1}, [1])):
    got = sorted(d["_id"] for d in c.find(f))
    if got != want:
        bad.append(f"{f}: {got}, not {want}")
    if c.count_documents(f) != len(want):
        bad.append(f"{f}: counts {c.count_documents(f)}, not {len(want)}")
if "IXSCAN" not in str(c.find({"a.0": 5, "b": 1}).explain()["queryPlanner"]["winningPlan"]):
    bad.append("the index is not used where it has every document")
verdict(bool(bad), "\n".join(bad) if bad else "every document is found")
