"""An idle cursor's nDocsReturned counts the document that a getMore returned alone, the one held over from the batch before."""
from lab import *

s = Server()
# more than one batch may hold, in documents that the small segments of a test build take too
for i in range(50):
    s.c.t.c.insert_one({"_id": i, "s": "x" * (400 << 10)})
first = s.c.t.command("find", "c", batchSize=50)["cursor"]
got = len(first["firstBatch"])
if got >= 50:
    setup("the batch was not cut at its size")
got += len(s.c.t.command("getMore", Int64(first["id"]), collection="c", batchSize=1)["cursor"]["nextBatch"])
idle = list(s.c.admin.aggregate([{"$currentOp": {"idleCursors": True, "localOps": True}}, {"$match": {"type": "idleCursor"}}]))
said = idle[0]["cursor"]["nDocsReturned"]
verdict(said != got, f"returned {got}, nDocsReturned {said}")
