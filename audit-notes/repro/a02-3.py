"""Documents inserted together while the ordered _id index is built can be missing from it (replica set, reused places)."""
import sys, threading, time, random
from c2_common import *
from pymongo import DeleteOne
s = Server(sys.argv[1], repl=True)
N, G = 120000, 60000  # G places are freed, in the order: high, low, high, low...
bad = 0
for turn in range(4):
    db = s.c[f"t{turn}"]
    for i in range(0, N, 20000):
        db.a.insert_many([{"_id": j, "p": "x" * 100} for j in range(i, i + 20000)])
    order = [x for k in range(G // 2) for x in (N - 1 - k, k)]
    for i in range(0, G, 10000):
        db.a.bulk_write([DeleteOne({"_id": x}) for x in order[i:i + 10000]])
    def build():
        c = pymongo.MongoClient("127.0.0.1", s.port, directConnection=True)
        list(c[db.name].a.find({}, {"p": 0}).sort("_id", -1).limit(1))
    t = threading.Thread(target=build); t.start()
    n, during = 1000000, 0
    while t.is_alive():
        db.a.insert_many([{"_id": n + k} for k in range(10)]); n += 10; during += 10
    t.join()
    all_ = {d["_id"] for d in db.a.find({}, {"_id": 1}).hint([("$natural", 1)])}
    by_id = {d["_id"] for d in db.a.find({}, {"_id": 1}).sort("_id", 1)}
    print(f"turn {turn}: {during} inserted during the build, {len(all_)} documents, {len(by_id)} in _id order")
    bad += len(all_ - by_id)
verdict(bad > 0, f"{bad} documents missing from queries in _id order")
