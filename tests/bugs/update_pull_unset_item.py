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
    # MongoDB 9 refuses both at one item
    if "13688701" not in str(r) and "Conflict in update" not in str(r) or doc != {"_id": 1, "a": [[1]]}:
        bad.append(op)
verdict(bool(bad) or s.panicked(), f"wrong: {bad}")
