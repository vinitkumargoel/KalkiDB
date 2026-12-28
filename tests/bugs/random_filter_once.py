"""A write tests a filter with random parts ($sampleRate, $rand, Math.random) once for each document, as a find does."""
from lab import *


def check(s, what):
    db = s.c.t
    db.a.drop(), db.o.drop()
    db.a.insert_many([{"_id": i} for i in range(8000)])
    got = {
        "updateMany $sampleRate": db.a.update_many({"$sampleRate": .5}, {"$inc": {"x": 1}}).matched_count,
        "updateMany $rand": db.a.update_many({"$expr": {"$lt": [{"$rand": {}}, .5]}}, {"$inc": {"x": 1}}).matched_count,
        "updateMany $where": db.a.update_many({"$where": "Math.random() < .5"}, {"$inc": {"x": 1}}).matched_count,
        "updateMany $nor": db.a.update_many({"$nor": [{"$sampleRate": .5}]}, {"$inc": {"x": 1}}).matched_count,
        "deleteMany": db.a.delete_many({"$sampleRate": .5}).deleted_count,
    }
    db.o.insert_one({"_id": 1})
    got["updateOne (scaled)"] = 8 * sum(db.o.update_one({"$sampleRate": .5}, {"$inc": {"x": 1}}).matched_count for _ in range(1000))
    print(f"{what}, about 4000 expected each: {got}")
    return [f"{what}: {k}" for k, n in got.items() if not 3500 < n < 4500]


bad = check(Server(), "alone") + check(replset(1)[0], "replica set")
verdict(bool(bad), f"wrong: {bad}")
