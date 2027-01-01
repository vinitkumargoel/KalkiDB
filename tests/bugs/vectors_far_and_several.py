"""$vectorSearch: large numbers, vectors that hardly differ though they are far from zero, and documents with several vectors."""
import random
from lab import *
from bson.binary import BinaryVectorDtype

s = Server()
db = s.c.t
bad = []


def index(name, dims, similarity, path="v"):
    db.create_collection(name)
    db[name].create_search_index({"name": "v", "type": "vectorSearch", "definition": {"fields": [{"type": "vector", "path": path, "numDimensions": dims, "similarity": similarity}]}})
    return db[name]


def ask(c, q, n, path="v", **more):
    how = more or {"exact": True}
    return [(d["_id"], d["s"]) for d in c.aggregate([{"$vectorSearch": {"index": "v", "path": path, "queryVector": q, "limit": n, **how}}, {"$project": {"s": {"$meta": "vectorSearchScore"}}}])]


f32 = lambda v: Binary.from_vector([float(x) for x in v], BinaryVectorDtype.FLOAT32)
c = index("large", 2, "cosine")
c.insert_many([{"_id": i, "v": f32([1, 1 + i / 10])} for i in range(5)] + [{"_id": 99, "v": f32([3e19, 0])}])
got = ask(c, [1, 0], 2)
print("large numbers:", got)
if got[0][0] != 99:
    bad.append("the nearest has large numbers and is not found")

c = index("several", 2, "cosine", "p.v")
c.insert_many([{"_id": 1, "p": [{"v": [1, 0]}, {"v": [1, 0]}, {"v": [0, 1]}]}, {"_id": 2, "p": [{"v": [1, 1]}]}, {"_id": 3, "p": [{"v": [1, 2]}]}])
for how in ({"exact": True}, {"numCandidates": 10}):
    got = [d[0] for d in ask(c, [1, 0], 3, "p.v", **how)]
    print("several:", got)
    if got != [1, 2, 3]:
        bad.append(f"a document with several vectors: {got}")

R = random.Random(3)
for far, apart, dims, similarity in ((1e7, 1, 3, "euclidean"), (1.0, 1e-7, 128, "dotProduct"), (1e5, 1, 3, "euclidean")):
    c = index(f"far{dims}{far:g}", dims, similarity)
    all_ = [[far + apart * R.gauss(0, 1) for _ in range(dims)] for _ in range(4000)]
    c.insert_many([{"_id": i, "v": v} for i, v in enumerate(all_)])
    def by_bits():
        db.command("profile", 2)
        ask(c, all_[0], 10, numCandidates=100)
        db.command("profile", 0)
        p = db.system.profile.find_one({"ns": "t." + c.name}, sort=[("$natural", -1)])
        return p and p.get("planSummary") == "VECTOR_SEARCH"
    until(by_bits, 20)   # (until the index is ready all are compared, which is right as well)
    found = 0
    for _ in range(10):
        q = R.choice(all_)
        least = ask(c, q, 10)[-1][1]
        found += sum(x[1] >= least for x in ask(c, q, 10, numCandidates=4000))
    print("far", far, similarity, found, "of 100")
    if found < 97:
        bad.append(f"{found} of the 100 nearest around {far:g}")
verdict(bool(bad), "; ".join(bad) if bad else "the nearest are found, each document once")
