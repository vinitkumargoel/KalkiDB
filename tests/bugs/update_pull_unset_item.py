"""$pull or $pullAll on an array item that $unset takes away under another spelling (a.0, a.00) is not an internal error."""
from lab import *

s = Server()
db = s.c.t
bad = []
for op, v in (("$pull", 1), ("$pullAll", [1])):
    db.a.drop()
    db.a.insert_one({"_id": 1, "a": [[1]]})
    r = attempt(db.a.update_one, {"_id": 1}, {"$unset": {"a.0": 1}, op: {"a.00": v}})
    doc = db.a.find_one()
    print(op, r, doc)
    if isinstance(r, str) or doc != {"_id": 1, "a": [None]}:
        bad.append(op)
verdict(bool(bad) or s.panicked(), f"wrong: {bad}")
