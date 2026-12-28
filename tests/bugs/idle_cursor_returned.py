"""An idle cursor's nDocsReturned counts the document that a getMore returned alone, the one held over from the batch before."""
from lab import *

s = Server()
s.c.t.c.insert_many([{"_id": i, "s": "x" * (7 << 20)} for i in range(4)])
first = s.c.t.command("find", "c", batchSize=4)["cursor"]
got = len(first["firstBatch"])
got += len(s.c.t.command("getMore", Int64(first["id"]), collection="c", batchSize=1)["cursor"]["nextBatch"])
idle = list(s.c.admin.aggregate([{"$currentOp": {"idleCursors": True, "localOps": True}}, {"$match": {"type": "idleCursor"}}]))
said = idle[0]["cursor"]["nDocsReturned"]
verdict(said != got, f"returned {got}, nDocsReturned {said}")
