"""$indexStats counts the reads that go through the _id_ index, as it does for any other."""
from lab import *

s = Server()
db = s.c.t
db.a.insert_many([{"_id": i} for i in range(4000)])


def ops():
    return [i["accesses"]["ops"] for i in db.a.aggregate([{"$indexStats": {}}]) if i["name"] == "_id_"][0]


q = db.a.find({"_id": {"$gt": 5}})
if "_id_" not in str(q.explain()["queryPlanner"]["winningPlan"]):
    setup("the range on _id does not use the index")
before = ops()
list(q)
ranged = ops() - before
list(db.a.find({"_id": {"$in": [1, 2, 3]}}))
listed = ops() - before - ranged
verdict(ranged != 1 or listed != 1, f"uses of _id_ counted: a range {ranged}, an $in {listed}")
