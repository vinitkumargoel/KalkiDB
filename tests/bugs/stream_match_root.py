"""A change stream that requires images fails for a missing one with a $match on $$ROOT as with any other filter."""
from lab import *

s = replset(1)[0]
db = s.c.t
db.a.insert_one({"_id": 0, "n": 0})
got = {}
for i, e in enumerate(({"$eq": ["$operationType", "update"]}, {"$eq": [{"$type": "$$ROOT"}, "object"]}, {"$eq": [{"$type": "$$CURRENT"}, "object"]}), 1):
    with db.a.watch([{"$match": {"$expr": e}}], full_document="required", max_await_time_ms=300) as w:
        db.a.update_one({"_id": 0}, {"$set": {"n": i}})
        try:
            got[str(e)] = "nothing"
            for _ in range(5):
                if w.try_next() is not None:
                    got[str(e)] = "event"
                    break
        except pymongo.errors.OperationFailure as x:
            got[str(e)] = f"error {x.code}"
verdict(set(got.values()) != {"error 47"}, f"{got}")
