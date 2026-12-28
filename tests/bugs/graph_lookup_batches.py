"""$graphLookup finds what was inserted into `from` between two batches, with an index on connectToField or without."""
from lab import *

s = Server()
db = s.c.t
got = {}
for index in (True, False):
    db.a.drop(), db.c.drop()
    db.a.insert_many([{"_id": i, "s": i} for i in range(3000)])
    db.c.insert_one({"_id": 0, "k": 0})
    if index:
        db.c.create_index("k")
    cur = db.a.aggregate([{"$graphLookup": {"from": "c", "startWith": "$s", "connectFromField": "n", "connectToField": "k", "as": "r"}}], batchSize=2)
    next(cur)
    db.c.insert_one({"_id": 1, "k": 2999})
    got[index] = len(list(cur)[-1]["r"])
verdict(got != {True: 1, False: 1}, f"found in the last document, by index or not: {got}")
