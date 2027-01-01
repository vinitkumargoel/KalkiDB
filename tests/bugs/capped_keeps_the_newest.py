"""A collection that becomes capped keeps its newest documents, also when they lie in places that deleted ones have left."""
from lab import *

s = Server()
bad = []
for how in ("convert", "clone"):
    db = s.c[how]
    db.c.insert_many([{"_id": i} for i in range(10000)])
    db.c.delete_many({"_id": {"$lt": 8000}})
    db.c.insert_many([{"_id": i} for i in range(10000, 11000)])
    if how == "convert":
        db.command("convertToCapped", "c", size=60000)
        k = db.c
    else:
        db.command("cloneCollectionAsCapped", "c", toCollection="k", size=60000)
        k = db.k
    left = [d["_id"] for d in k.find()]
    newest = sum(i >= 10000 for i in left)
    print(how, len(left), "left,", newest, "of the newest 1000, the first", left[:3], "the last", left[-3:])
    if len(left) < 1000 or newest < 1000 or left != sorted(left):
        bad.append(f"{how}: {newest} of the newest 1000 of {len(left)} that are left")
    k.insert_many([{"_id": i} for i in range(20000, 20300)])
    left = [d["_id"] for d in k.find()]
    if left[-300:] != list(range(20000, 20300)) or 10999 not in left:
        bad.append(f"{how}: later ones take the place of the wrong ones")
verdict(bool(bad), "; ".join(bad) if bad else "the newest are left, in order")
