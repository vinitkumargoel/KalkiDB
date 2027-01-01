"""$graphLookup finds the same through arrays as a filter does, with and without an index."""
from lab import *
s = Server()
t, bad = s.c.t, []
cases = [("arr.0", -2, [{"_id": 1, "arr": [["a", -2], -3]}, {"_id": 2, "arr": [-2, 5]}, {"_id": 3, "arr": {"0": [-2]}}], [2, 3]),
         ("arr.b", None, [{"_id": 0, "arr": ["A", {"x": -2}, {"b": 2}]}, {"_id": 1, "arr": [{"x": 1}]}, {"_id": 2}, {"_id": 3, "arr": [{"b": None}]}, {"_id": 4, "arr": [{"b": 1}]}], [0, 3]),
         ("arr", 3, [{"_id": 0, "arr": [1, 3]}, {"_id": 1, "arr": 3}, {"_id": 2, "arr": [[3]]}], [0, 1])]
t.src.insert_one({"_id": 1})
for path, v, docs, want in cases:
    for index in (False, True):
        t.other.drop()
        t.other.insert_many(docs)
        if index:
            t.other.create_index(path)
        r = t.src.aggregate([{"$graphLookup": {"from": "other", "startWith": {"$literal": v}, "connectFromField": "none", "connectToField": path, "as": "j"}}]).next()["j"]
        got = sorted(d["_id"] for d in r)
        print(path, v, "with an index" if index else "", got)
        if got != want:
            bad.append(f"{path} = {v}{' with an index' if index else ''}: {got} in place of {want}")
verdict(bad, "; ".join(bad) or "the same as a filter")
