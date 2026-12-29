"""A pipeline on a view that is on too many others gets the same message whatever its stages are, as MongoDB gives it."""
from lab import *
from pymongo.errors import OperationFailure

db = Server().c.t
db.a.insert_one({"_id": 1, "n": 1})
for i in range(20):
    db.command("create", f"v{i}", viewOn=f"v{i - 1}" if i else "a", pipeline=[])
PLAIN = "View depth too deep or view cycle detected; maximum depth is 20"
INSIDE = "Failed to resolve view 't.v19 :: caused by :: " + PLAIN
CASES = [
    ("v19", [], PLAIN),
    ("v19", [{"$sample": {"size": 1}}], PLAIN),
    ("v19", [{"$redact": "$$KEEP"}], PLAIN),
    ("v19", [{"$facet": {"a": [{"$count": "c"}]}}], PLAIN),
    ("v19", [{"$unionWith": "a"}], PLAIN),
    ("v19", [{"$rankFusion": {"input": {"pipelines": {"x": [{"$sort": {"n": 1}}]}}}}], PLAIN),
    ("a", [{"$unionWith": "v19"}], INSIDE),
    ("a", [{"$lookup": {"from": "v19", "pipeline": [], "as": "r"}}], INSIDE),
]
bad = 0
for coll, pipeline, want in CASES:
    try:
        got = f"{len(list(db[coll].aggregate(pipeline)))} documents"
    except OperationFailure as e:
        got = e.details["errmsg"]
    print("ok " if got == want else "BUG", coll, pipeline, got)
    bad += got != want
verdict(bad, f"{bad} of {len(CASES)} messages are not MongoDB's")
