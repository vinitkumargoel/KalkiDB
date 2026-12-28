"""matchCollectionUUIDForUpdateLookup is accepted and ignored: an update of a dropped collection is shown with the document of its successor.
The claim about MongoDB rests on what the option is for; no MongoDB was at hand to compare."""
import sys
from _c6 import *
a, = replset(sys.argv[1], 1)
a.ok({"insert": "t", "documents": [{"_id": 1, "x": "old"}]}, "db")
at = a.ok({"ping": 1})["operationTime"]
a.ok({"update": "t", "updates": [{"q": {"_id": 1}, "u": {"$set": {"x": "older"}}}]}, "db")
a.ok({"drop": "t"}, "db"); a.ok({"insert": "t", "documents": [{"_id": 1, "x": "successor"}]}, "db")
def full(**o):
    r = a.ok({"aggregate": 1, "pipeline": [{"$changeStream": {"startAtOperationTime": at, "fullDocument": "updateLookup", **o}}], "cursor": {}}, "db")
    return next(e["fullDocument"] for e in r["cursor"]["firstBatch"] if e["operationType"] == "update")
plain, same = full(), full(matchCollectionUUIDForUpdateLookup=True); print("without the option:", plain, "| with it:", same)
verdict(same is not None, "the lookup with the option")
