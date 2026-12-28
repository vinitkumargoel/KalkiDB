"""With matchCollectionUUIDForUpdateLookup, the lookup for an update of a dropped collection must not give the successor's document."""
from lab import *
a, = replset(1)
a.ok({"insert": "t", "documents": [{"_id": 1, "x": "old"}]}, "db")
at = a.ok({"ping": 1})["operationTime"]
a.ok({"update": "t", "updates": [{"q": {"_id": 1}, "u": {"$set": {"x": "older"}}}]}, "db")
a.ok({"drop": "t"}, "db"); a.ok({"insert": "t", "documents": [{"_id": 1, "x": "successor"}]}, "db")
def full(**o):
    r = a.ok({"aggregate": 1, "pipeline": [{"$changeStream": {"startAtOperationTime": at, "fullDocument": "updateLookup", **o}}], "cursor": {}}, "db")
    return next(e["fullDocument"] for e in r["cursor"]["firstBatch"] if e["operationType"] == "update")
plain, same = full(), full(matchCollectionUUIDForUpdateLookup=True); print("without the option:", plain, "| with it:", same)
verdict(same is not None, "the lookup with the option")
