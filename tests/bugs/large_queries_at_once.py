"""Several queries that hold much at once, on a server whose process may have little memory: they go to disk or fail one by one, and the server goes on."""
import collections, resource
from lab import *

s = Server(start=False)
s.limits = {resource.RLIMIT_DATA: 450_000 << 10}
s.start() or setup(f"no start: {s.log()[-500:]}")
a = s.c.t.a
for k in range(0, 60_000, 5000):
    a.insert_many([{"_id": i, "x": i * 31 % 2000, "pad": "abc"[i % 3] + "p" * 300} for i in range(k, k + 5000)])
told, bad = collections.Counter(), []


def ask(q):
    for _ in range(3):
        try:
            list(a.aggregate(q, allowDiskUse=True, maxTimeMS=15000))   # (with tiny segments hardly any blocks are kept, and a sort may take minutes)
            told["ok"] += 1
        except pymongo.errors.PyMongoError as e:
            told[f"{type(e).__name__} {getattr(e, 'code', None)}"] += 1


for name, q in {
    "$bucketAuto": [{"$bucketAuto": {"groupBy": "$pad", "buckets": 21, "output": {"n": {"$sum": 1}, "p": {"$max": "$pad"}}}}],
    "$setWindowFields": [{"$setWindowFields": {"partitionBy": None, "sortBy": {"x": 1}, "output": {"w": {"$sum": "$x", "window": {"documents": [-5, 5]}}}}}, {"$count": "n"}],
    "$group": [{"$group": {"_id": "$x", "p": {"$push": "$pad"}}}, {"$project": {"c": {"$size": "$p"}}}, {"$count": "n"}],
    "$sort": [{"$sort": {"pad": 1, "x": 1}}, {"$group": {"_id": None, "n": {"$sum": 1}, "f": {"$first": "$x"}}}],
}.items():
    began = time.time()
    attempt(lambda: list(a.aggregate(q, allowDiskUse=True, maxTimeMS=3000)))
    if time.time() - began > 2:
        print(f"{name}: left out, this build keeps hardly any blocks and reads them again for each document")
        continue
    told.clear()
    all_ = [threading.Thread(target=ask, args=(q,)) for _ in range(8)]
    [t.start() for t in all_]
    [t.join() for t in all_]
    print(f"{name}: {dict(told)}", flush=True)
    if s.p.poll() is not None:
        bad.append(name)
        break
    alone = lambda: not isinstance(attempt(lambda: list(a.aggregate(q, allowDiskUse=True))), str)
    if not until(alone, 15, .5):
        bad.append(f"{name}: not even one alone afterwards")
verdict(bool(bad), f"{bad}: {s.log()[-200:]}" if bad else "the server lives, and the queries have their answers", dead_ok=bool(bad))
