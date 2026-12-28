"""Documents inserted together while the ordered _id index is built are all in it."""
from lab import *
from pymongo import DeleteOne

N, G = 120000, 60000  # G places are freed, in the order high, low, high, low: they are taken again in no order
s = replset(1)[0]
missing = 0
for turn in range(4):
    db = s.c[f"t{turn}"]
    for i in range(0, N, 20000):
        db.a.insert_many([{"_id": j, "p": "x" * 100} for j in range(i, i + 20000)])
    order = [x for k in range(G // 2) for x in (N - 1 - k, k)]
    for i in range(0, G, 10000):
        db.a.bulk_write([DeleteOne({"_id": x}) for x in order[i:i + 10000]])
    t = threading.Thread(target=lambda: list(db.a.find({}, {"p": 0}).sort("_id", -1).limit(1)))
    t.start()
    n = 1000000
    while t.is_alive():
        db.a.insert_many([{"_id": n + k} for k in range(10)])
        n += 10
    t.join()
    everything = {d["_id"] for d in db.a.find({}, {"_id": 1}).hint([("$natural", 1)])}
    by_id = {d["_id"] for d in db.a.find({}, {"_id": 1}).sort("_id", 1)}
    print(f"turn {turn}: {n - 1000000} inserted during the build, {len(everything)} documents, {len(by_id)} in _id order")
    missing += len(everything - by_id)
    if missing:
        break
verdict(missing > 0, f"{missing} documents missing from queries in _id order")
