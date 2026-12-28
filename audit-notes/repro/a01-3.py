from _c1 import *
server(31013)
c = pymongo.MongoClient("127.0.0.1", 31013, directConnection=True)
c.t.c.insert_many([{"_id": i, "s": "x" * (7 << 20)} for i in range(4)])
cur = c.t.command("find", "c", batchSize=4)["cursor"]
got = len(cur["firstBatch"])
more = c.t.command("getMore", bson.Int64(cur["id"]), collection="c", batchSize=1)["cursor"]["nextBatch"]
got += len(more)
i = list(c.admin.aggregate([{"$currentOp": {"idleCursors": True, "localOps": True}}, {"$match": {"type": "idleCursor"}}]))
said = i[0]["cursor"]["nDocsReturned"]
print("returned", got, "nDocsReturned", said)
sys.exit(said != got)
