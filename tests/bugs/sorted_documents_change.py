"""A sort finds the order first and gives the documents later. Those that others change or remove in between must come as they were
when they got their place, as sorts and $geoNear do in MongoDB: a document with new values in its old place is out of order. Every way to an order: $near,
$geoNear, sorts with and without an index, few and many documents, and changes of a few bytes in large ones."""
from lab import *

BATCH = 3
s = Server(*(["--replSet", "rs"] if "--set" in sys.argv else []))
if "--set" in sys.argv:
    s.c.admin.command("replSetInitiate")
    until(lambda: s.c.admin.command("hello").get("isWritablePrimary"), 20)
db, bad = s.c.t, []


def point(x):
    return {"type": "Point", "coordinates": [x, 0]}


def fill(c, n, pad=0):
    c.drop()
    c.insert_many([{"_id": i, "n": i, "loc": point(i / n), "text": "word " * (n - i if n < 50 else 1), "on": 1, "pad": "x" * pad} for i in range(n)])


def change(c, n):
    """Far away, nearer, out of the filter, out of the collection and back again as another."""
    c.update_one({"_id": 5}, {"$set": {"n": 10 * n, "loc": point(50)}})
    c.update_one({"_id": n - 2}, {"$set": {"n": -1, "loc": point(0)}})
    c.update_one({"_id": 6}, {"$set": {"on": 0}})
    c.delete_one({"_id": 7})
    c.insert_one({"_id": 7, "n": 20 * n, "loc": point(60), "text": "word", "on": 1})
    c.update_one({"_id": 8}, {"$set": {"n": 30 * n}})
    c.update_one({"_id": 8}, {"$set": {"n": 40 * n}})
    c.delete_one({"_id": 9})
    c.insert_one({"_id": "new", "n": 4, "loc": point(4 / n), "text": "word", "on": 1})


near = {"$near": {"$geometry": point(0)}}
WAYS = {
    "$near": lambda c: c.find({"loc": near, "on": 1}, batch_size=BATCH),
    "$near with a limit": lambda c: c.find({"loc": near, "on": 1}, batch_size=BATCH, limit=12),
    "$geoNear": lambda c: c.aggregate([{"$geoNear": {"near": point(0), "key": "loc", "distanceField": "d", "query": {"on": 1}}}], batchSize=BATCH),
    "sort": lambda c: c.find({"on": 1}, batch_size=BATCH).sort("n", 1),
    "sort with a limit": lambda c: c.find({"on": 1}, batch_size=BATCH, limit=12).sort("n", 1),
    "sort by two fields": lambda c: c.find({"on": 1}, batch_size=BATCH).sort([("on", 1), ("n", 1)]),
    "sort in a pipeline": lambda c: c.aggregate([{"$match": {"on": 1}}, {"$sort": {"n": 1}}], batchSize=BATCH),
}
for n, pad in ((20, 0), (20, 9000), (3000, 0)):
    for index in (None, "on"):
        for name, way in WAYS.items():
            c = db.a
            fill(c, n, pad)
            c.create_index([("loc", "2dsphere")])
            if index:
                c.create_index(index)
            cur = way(c)
            got = [next(cur) for _ in range(BATCH)]
            change(c, n)
            got += list(cur)
            want = list(range(12 if "limit" in name else n))
            if n == 3000 and "$" in name:
                got = got[:40]   # a $near looks for what is far away later, and finds that as it is then
                want = want[:40]
            if [d["_id"] for d in got] != want or [d["n"] for d in got] != want:
                bad.append(f"{name}, {n} documents of {pad} bytes, index {index}: {[(d['_id'], d['n']) for d in got][:14]}")
            if name == "$geoNear" and [d["d"] for d in got] != sorted(d["d"] for d in got):
                bad.append(f"{name}: distances out of order")

# the first ones of several stretches of an index: what is gone or does not match any more is left out, as in a walk along the index
for n in (20, 3000):
    c = db.a
    fill(c, n)
    c.create_index([("on", 1), ("n", 1)])
    cur = c.find({"on": {"$in": [1, 2]}}, batch_size=BATCH, limit=12).sort("n", 1)
    got = [next(cur) for _ in range(BATCH)]
    change(c, n)
    got = [d["n"] for d in got + list(cur)]
    if got != [i for i in range(12) if i not in (6, 7, 9)]:
        bad.append(f"stretches of an index, {n} documents: {got}")

# what is remembered for them is forgotten when they end
c = db.a
fill(c, 3000)
cur = c.find(batch_size=2).sort("n", -1)
next(cur)
c.update_many({}, {"$inc": {"n": 1}})
if [d["n"] for d in cur] != list(range(2998, -1, -1)):
    bad.append("all changed at once: not as they were")
for b in bad[:12]:
    print(b)
verdict(bool(bad), f"{len(bad)} answers with a document in the wrong place")
