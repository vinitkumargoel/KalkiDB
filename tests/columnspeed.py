#!/usr/bin/env python3
"""No kind of query may become slower because of columns (docs/columns.md): the same queries go to a server with columns and to one
without. Each kind of filter is combined with each way to ask, over fields with few and many different values of every type, first
alone and then beside clients that write. Shows those that take longer with columns, and fails if any does.

Usage: columnspeed.py <binary, a release build> <port> [documents] [only those with this in their name]
"""
import atexit, datetime, random, statistics, subprocess, sys, tempfile, threading, time
import pymongo
from bson import Int64

exe, port = sys.argv[1], int(sys.argv[2]); N = int(sys.argv[3]) if len(sys.argv) > 3 else 400000; only = sys.argv[4] if len(sys.argv) > 4 else ""
R = random.Random(5); running = []
atexit.register(lambda: [p.kill() for p in running])
def server(i, *options):
    d = tempfile.mkdtemp(prefix="columnspeed")
    running.append(subprocess.Popen([exe, "--port", str(port + i), "--dbpath", d, "--dashboard", "off", *options], stdout=open(d + ".log", "w"), stderr=subprocess.STDOUT))
    c = pymongo.MongoClient(port=port + i, directConnection=True); c.admin.command("ping"); return c
cs = [server(0), server(1, "--columnMemory", "0")]
day = datetime.datetime(2024, 1, 1)
def doc(i):
    d = {"_id": i, "few": i % 7, "some": R.randrange(300), "many": R.randrange(50000), "own": R.randrange(10 ** 9), "half": i // 2, "price": R.randrange(300) / 4, "real": R.random() * 1000, "long": Int64(R.randrange(10 ** 14)),
         "city": f"city {R.randrange(50)}", "name": f"name {R.randrange(50000)}", "mail": f"someone{R.randrange(10 ** 9)}@example.com", "at": day + datetime.timedelta(seconds=R.randrange(3 * 10 ** 7)), "o": {"x": R.randrange(100)},
         "tags": R.sample(["a", "b", "c", "d", "e"], 2), "l": [{"p": R.randrange(9)}, {"p": 3}], "key": R.randrange(400), "ka": R.randrange(90), "kb": R.randrange(300) / 4, "text": "x" * R.randrange(300)}
    if i % 2: d["maybe"] = R.randrange(20)
    if i % 1000 == 0: d["price"] = i % 300; d["long"] = "none"
    return d
for i in range(0, N, 10000):
    l = [doc(k) for k in range(i, min(N, i + 10000))]
    for c in cs: c.t.c.insert_many(l, ordered=False)
for c in cs: c.t.c.create_index("key"); c.t.c.create_index([("ka", 1), ("kb", 1)]); c.t.o.insert_many([{"_id": i, "name": f"o{i}"} for i in range(7)])

filters = {"all": {}, "few": {"few": 3}, "rare": {"many": 77}, "range": {"real": {"$lt": 500}}, "narrow": {"real": {"$gt": 990}}, "city": {"city": {"$in": ["city 1", "city 7"]}}, "name": {"name": "name 77"}, "regex": {"name": {"$regex": "7.*7"}},
           "mail": {"mail": {"$gte": "someone5"}}, "date": {"at": {"$gte": day + datetime.timedelta(days=300)}}, "missing": {"maybe": None}, "not": {"few": {"$ne": 3}}, "or": {"$or": [{"few": 1}, {"some": {"$lt": 9}}]}, "nested": {"o.x": 7},
           "tags": {"tags": "a"}, "items": {"l.p": 5}, "mod": {"own": {"$mod": [6, 1]}}, "expr": {"$expr": {"$gt": ["$some", "$many"]}}, "index": {"key": 3}, "index range": {"key": {"$lt": 40}}, "nothing": {"some": 1000}, "keys": {"ka": {"$gte": 9}}, "few keys": {"ka": {"$lt": 9}}}
S = lambda e: {"$sum": e}
group = lambda k, **a: [{"$group": {"_id": k, **a}}, {"$limit": 5}]
ways = {"count": lambda c, f: c.count_documents(f), "find 100": lambda c, f: len(list(c.find(f).limit(100))), "find 3000": lambda c, f: len(list(c.find(f, {"_id": 1}).limit(3000)))}
for by in ["few", "own", "real", "name", "mail", "at", "maybe", "tags"]: ways["top by " + by] = lambda c, f, by=by: list(c.find(f, {"_id": 1}).sort(by, -1).limit(10))
ways["top by two"] = lambda c, f: list(c.find(f, {"_id": 1}).sort([("some", 1), ("real", -1)]).limit(10))
ways["page 50"] = lambda c, f: list(c.find(f, {"_id": 1}).sort("own", 1).skip(1000).limit(20))
for by in ["few", "some", "name", "own", "at", "tags"]: ways["distinct " + by] = lambda c, f, by=by: len(list(c.aggregate([{"$match": f}, {"$group": {"_id": "$" + by}}, {"$count": "n"}])))
ways["distinct city"] = lambda c, f: c.distinct("city", f)
for by in ["few", "city", "some", "many", "half", "own", "name", "maybe", "o.x", "tags", "real"]:
    ways["sums by " + by] = lambda c, f, by=by: list(c.aggregate([{"$match": f}] + group("$" + by, n=S(1), a=S("$real"), b={"$avg": "$some"})))
G = {"total": group(None, n=S("$price")), "from keys": group("$ka", n=S("$kb"), m={"$max": "$kb"}), "total of keys": group(None, n=S("$kb"), c=S(1)), "keys worked out": group({"$gt": ["$ka", 40]}, n=S({"$multiply": ["$kb", 1.2]})), "by month": group({"$month": "$at"}, n=S("$price")), "by minute": group({"$dateTrunc": {"date": "$at", "unit": "minute"}}, n=S(1)), "by hour text": group({"$dateToString": {"date": "$at", "format": "%Y-%m-%d %H"}}, n=S(1)),
     "by two": group({"a": "$city", "b": "$few"}, n=S(1)), "by three": group({"a": "$city", "b": "$some", "c": "$few"}, n=S(1)), "by upper": group({"$toUpper": "$name"}, n=S(1)), "by rest": group({"$mod": ["$own", 10]}, n=S(1)), "by range": group({"$floor": {"$divide": ["$price", 10]}}, n=S(1)),
     "times": group("$few", n=S({"$multiply": ["$price", "$real"]})), "times whole": group("$few", n=S({"$multiply": ["$some", "$few"]})), "times many": group("$few", n=S({"$multiply": ["$many", "$some"]})), "if": group("$few", n=S({"$cond": [{"$gt": ["$some", 100]}, 1, 0]})), "if own": group("$few", n=S({"$cond": [{"$gt": ["$own", 100000]}, "$price", 0]})),
     "extremes": group("$few", a={"$min": "$real"}, b={"$max": "$name"}, c={"$min": "$mail"}, d={"$max": "$at"}), "upper max": group("$few", a={"$max": {"$toUpper": "$name"}}), "first last": group("$few", a={"$first": "$name"}, b={"$last": "$at"}), "sets": group("$few", a={"$addToSet": "$some"}), "lists": group("$few", a={"$push": "$some"}),
     "top": group("$few", a={"$top": {"output": "$name", "sortBy": {"real": -1}}}), "deviation": group("$few", a={"$stdDevPop": "$price"}), "many sums": group("$few", **{f"n{i}": S({"$add": ["$price", i]}) for i in range(6)}),
     "bucket": [{"$bucket": {"groupBy": "$price", "boundaries": [0, 10, 30, 1000], "output": {"n": S(1)}}}], "sort by count": [{"$sortByCount": "$city"}, {"$limit": 3}], "facet": [{"$facet": {"a": [{"$count": "n"}], "b": [{"$sortByCount": "$few"}]}}],
     "join": [{"$lookup": {"from": "o", "localField": "few", "foreignField": "_id", "as": "o"}}, {"$group": {"_id": "$o.name", "n": S(1)}}], "unwind": [{"$unwind": "$tags"}, {"$group": {"_id": "$tags", "n": S("$price")}}], "project": [{"$project": {"x": {"$add": ["$price", 1]}}}, {"$group": {"_id": None, "n": S("$x")}}],
     "set": [{"$addFields": {"m": {"$month": "$at"}}}, {"$group": {"_id": "$m", "n": S(1)}}], "sort group": [{"$sort": {"own": 1}}, {"$limit": 1000}, {"$group": {"_id": "$few", "n": S(1)}}], "window": [{"$limit": 5000}, {"$setWindowFields": {"partitionBy": "$few", "sortBy": {"own": 1}, "output": {"r": {"$rank": {}}}}}, {"$count": "n"}]}
for name, p in G.items(): ways[name] = lambda c, f, p=p: list(c.aggregate([{"$match": f}] + p, allowDiskUse=True))
base = {"all", "few", "range", "index range", "rare", "keys", "few keys"}
def took(c, w, f): a = time.perf_counter(); w(c.t.c, f); return time.perf_counter() - a
def compare(beside):
    slow, gains = [], []
    for fname, f in filters.items():
        for wname, w in ways.items():
            if wname in G and fname not in base or only not in f"{wname} of {fname}": continue
            for _ in range(3): took(cs[0], w, f)
            rounds, a, b = 2, [], []
            while True:
                for _ in range(rounds): a.append(took(cs[0], w, f)); b.append(took(cs[1], w, f))
                x, y = (statistics.median(a), statistics.median(b)) if beside else (min(a), min(b))
                worse = x > y * 1.25 + 0.003
                if not worse or len(a) >= 12: break
                rounds = 5
            gains.append(y / x)
            if worse: slow.append((x / y, f"{wname} of {fname}", x, y)); print(f"  {x / y:.1f}x as long: {wname} of {fname}: {x * 1000:.0f} ms, {y * 1000:.0f} without", flush=True)
    gains.sort(); print(f"{'beside writers' if beside else 'alone'}: {len(gains)} queries, {len(slow)} slower; half are at least {gains[len(gains) // 2]:.1f}x as fast, a tenth {gains[len(gains) * 9 // 10]:.1f}x")
    return slow
slow = compare(False); stop = threading.Event()
def write(c, k):
    r = random.Random(k)
    while not stop.is_set():
        c.t.c.update_one({"_id": r.randrange(N)}, r.choice([{"$inc": {"n": 1}}, {"$set": {"some": r.randrange(300)}}, {"$set": {"real": r.random() * 1000}}])); time.sleep(0.002)
ts = [threading.Thread(target=write, args=(c, k)) for c in cs for k in range(2)]; [t.start() for t in ts]
try: slow += compare(True)
finally: stop.set(); [t.join() for t in ts]
sys.exit(bool(slow))
