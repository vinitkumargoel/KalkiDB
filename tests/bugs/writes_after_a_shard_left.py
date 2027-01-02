"""A shard is removed through one router, while another one still knows it as the place of some documents: its writes of all kinds go to where those are now."""
from lab import *
from door_lab import check, done

with Cluster(3, 2) as c:
    a, b = c.routers
    a.admin.command("enableSharding", "t", primaryShard="s0")
    kinds = {
        "updateOne": lambda x: x.update_one({"k": 1}, {"$inc": {"n": 1}}).matched_count == 1,
        "updateOne by _id": lambda x: x.update_one({"_id": 1}, {"$inc": {"n": 1}}).matched_count == 1,
        "updateMany": lambda x: x.update_many({}, {"$inc": {"n": 1}}).matched_count == 10,
        "insert": lambda x: x.insert_one({"_id": 50, "k": 5}).acknowledged,
        "upsert": lambda x: x.update_one({"k": 51}, {"$set": {"a": 1}}, upsert=True).upserted_id is not None,
        "deleteOne": lambda x: x.delete_one({"k": 3}).deleted_count == 1,
        "deleteMany": lambda x: x.delete_many({"k": {"$gt": 5}}).deleted_count == 4,
        "findAndModify": lambda x: x.find_one_and_update({"k": 1}, {"$inc": {"n": 1}})["_id"] == 1,
        "a new shard key": lambda x: pymongo.MongoClient(*a.address, retryWrites=True).t[x.name].update_one({"k": 1}, {"$set": {"k": 20}}).modified_count == 1,
        "bulkWrite": lambda x: x.bulk_write([pymongo.UpdateOne({"k": 1}, {"$inc": {"n": 1}}), pymongo.DeleteOne({"k": 2})]).matched_count == 1,
        "find": lambda x: len(list(x.find())) == 10,
    }
    for i, k in enumerate(kinds):
        n = f"c{i}"
        a.admin.command("shardCollection", f"t.{n}", key={"k": 1})
        a.t[n].insert_many([{"_id": i, "k": i} for i in range(10)])
        a.admin.command("moveChunk", f"t.{n}", find={"k": 1}, to="s2")
        a.t[n].update_one({"k": 1}, {"$set": {"seen": 1}})
        b.admin.command("moveChunk", f"t.{n}", find={"k": 1}, to="s1")
    removed = until(lambda: b.admin.command("removeShard", "s2")["state"] == "completed", 60)
    check(removed, "the shard is removed")
    for i, (k, f) in enumerate(kinds.items()):
        said = attempt(f, a.t[f"c{i}"].with_options(codec_options=a.codec_options))
        check(said is True, f"{k}: {str(said)[:150]}")
done()
