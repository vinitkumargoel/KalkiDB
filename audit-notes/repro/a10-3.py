"""applyOps with a difference for an array whose key begins with a character of several bytes."""
import sys
from _c6 import *
a, = replset(sys.argv[1], 1)
a.ok({"insert": "t", "documents": [{"_id": 1, "arr": [1, 2]}]}, "db")
r = a.run({"applyOps": [{"op": "u", "ns": "db.t", "o2": {"_id": 1}, "o": {"$v": 2, "diff": {"sarr": {"a": True, "\u00e9": 1}}}}]})
print(r); verdict("panicked" in a.log(), "applyOps: " + next((l for l in a.log().splitlines() if "panicked" in l), "no panic"))
