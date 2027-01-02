"""A vector of very large or very small numbers has the same neighbours with the index as without it, as a question and as a document."""
import random
from lab import *
from door_lab import check, done

s = Server()
c = s.c.t.c
pick = random.Random(5)
c.insert_many([{"_id": i, "v": [pick.gauss(0, 1) for _ in range(8)]} for i in range(3000)])
c.database.command("createSearchIndexes", "c", indexes=[{"name": "v", "type": "vectorSearch", "definition": {"fields": [{"type": "vector", "path": "v", "numDimensions": 8, "similarity": "cosine"}]}}])


def near(v, **more):
    how = more or {"numCandidates": 200}
    return attempt(lambda: [d["_id"] for d in c.aggregate([{"$vectorSearch": {"index": "v", "path": "v", "queryVector": v, "limit": 3, **how}}, {"$project": {"_id": 1}}])])


v, w = (c.find_one({"_id": i})["v"] for i in (7, 9))
until(lambda: isinstance(near(v), list), 20) or setup(str(near(v)))
time.sleep(3)
for f in (1, 1e155, 1e200, 1e-155, 1e-170):
    q = [x * f for x in v]
    check(near(q)[:1] == near(q, exact=True)[:1] == [7], f"a question times {f:g}: {near(q)}, compared with all {near(q, exact=True)}")
for f in (1e155, 1e-170):
    c.insert_one({"_id": f"{f:g}", "v": [x * f for x in w]})
    check(f"{f:g}" in near(w) and f"{f:g}" in near(w, exact=True), f"a document times {f:g}: {near(w)}, compared with all {near(w, exact=True)}")
done()
