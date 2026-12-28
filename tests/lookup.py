#!/usr/bin/env python3
"""A $lookup without an index makes a table of the foreign field once it has gone through the collection a few times. It must
find what going through the collection finds: every random join runs on all documents at once, which uses the table, and on
one document at a time, which never does. Also joins beside writes, and between batches of a cursor.
usage: lookup.py [seed] [seconds] [server or port]"""
import datetime, os, random, socket, subprocess, sys, tempfile, threading, time
sys.path.append(os.path.join(os.path.dirname(os.path.abspath(__file__)), "harness"))
import threads as thread_errors
thread_errors.watch()
import pymongo
from bson import Binary, Decimal128, Int64, MaxKey, MinKey, ObjectId, Regex, Timestamp, encode

seed = int(sys.argv[1]) if len(sys.argv) > 1 else 1
seconds = float(sys.argv[2]) if len(sys.argv) > 2 else 20
where = sys.argv[3] if len(sys.argv) > 3 else os.path.join(os.path.dirname(os.path.abspath(__file__)), "../target/release/kalkidb")
R = random.Random(seed)
proc = None
if where.isdigit():
    port = int(where)
else:
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0)); port = s.getsockname()[1]
    folder = tempfile.TemporaryDirectory()
    proc = subprocess.Popen([where, "--port", str(port), "--dbpath", folder.name, "--dashboard", "off"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
client = pymongo.MongoClient("127.0.0.1", port, directConnection=True, serverSelectionTimeoutMS=20000)
client.drop_database("lookups"); db = client.lookups
failed = []
def check(ok, what):
    if not ok:
        failed.append(what)
        if len(failed) <= 5: print("FAILED", what)
def examined(): return client.admin.command("serverStatus")["metrics"]["queryExecutor"]["scannedObjects"]

VALUES = [None, 1, 1.0, 2, Int64(2), 2.5, Decimal128("1.0"), Decimal128("2"), Decimal128("2.5"), Decimal128("NaN"), float("nan"), float("inf"), 0, -0.0, 2**53, float(2**53), Int64(2**53 + 1),
          "a", "A", "b", "", "é", "e", "a\0b", True, False, [], [None], [1, 2], [[1]], [[1, 2]], ["a", "A"], [1, "a"], {}, {"a": 1}, {"a": 1.0}, {"a": "x"}, {"a": "X"}, {"a": None}, {"b": None}, {"a": [1, 2]}, [{"a": 1}, {"a": 2}],
          datetime.datetime(2020, 1, 1), ObjectId("0" * 24), Binary(b"x"), Binary(b"x", 5), Timestamp(1, 1), MinKey(), MaxKey(), Regex("a"), Regex("a", "i")]
def value(): return R.choice(VALUES)
def doc(i):
    d = {"_id": i, "n": R.randrange(5)}
    if R.random() < .85: d["k"] = value()
    if R.random() < .8: d["o"] = R.choice([lambda: {"k": value()}, lambda: [{"k": value()}, {"k": value()}], lambda: [], lambda: [{}], lambda: 5, lambda: [[{"k": value()}]], lambda: {"k": {"a": value()}}])()
    return d
PIPES = [None, [], [{"$match": {"n": {"$gt": 1}}}], [{"$sort": {"_id": -1}}, {"$limit": 3}], [{"$sort": {"n": 1, "_id": 1}}, {"$skip": 1}], [{"$limit": 2}], [{"$match": {"$expr": {"$lte": ["$n", "$$n"]}}}],
         [{"$count": "c"}], [{"$group": {"_id": "$n", "c": {"$sum": 1}}}, {"$sort": {"_id": 1}}], [{"$project": {"n": 1}}],
         [{"$lookup": {"from": "a", "localField": "n", "foreignField": "n", "as": "y", "pipeline": [{"$match": {"_id": {"$lt": 9}}}, {"$project": {"_id": 1}}]}}]]

def joins():
    runs = 0
    end = time.time() + seconds
    while time.time() < end or not runs:
        for c in "abv": db.drop_collection(c)
        kind = R.choice(["plain", "plain", "plain", "capped", "clustered", "view", "holes"])
        if kind == "capped": db.create_collection("b", capped=True, size=1 << 20, max=70)
        elif kind == "clustered": db.create_collection("b", clusteredIndex={"key": {"_id": 1}, "unique": True})
        elif kind == "view": db.create_collection("v", viewOn="b", pipeline=[{"$match": {"n": {"$ne": 3}}}])
        db.a.insert_many([doc(i) for i in range(60)])
        ids = list(range(90)); R.shuffle(ids)
        db.b.insert_many([doc(i) for i in ids])
        if kind == "holes":
            db.b.delete_many({"n": 2})
            db.b.insert_many([doc(i) for i in range(100, 130)])
        if R.random() < .3: db.b.create_index(R.choice(["n", "k", "o"]), sparse=R.random() < .5)
        for _ in range(12):
            pipe = R.choice(PIPES)
            stage = {"from": "v" if kind == "view" else "b", "localField": R.choice(["k", "o.k", "o", "k.a", "k.0"]), "foreignField": R.choice(["k", "o.k", "o", "k.a", "k.0", "_id", "o.0.k"]), "as": "x"}
            if pipe is not None: stage |= {"pipeline": pipe, "let": {"n": "$n"}}
            after = R.choice([[], [], [{"$unwind": "$x"}], [{"$unwind": {"path": "$x", "preserveNullAndEmptyArrays": True}}], [{"$unwind": "$x"}, {"$match": {"x.n": 1}}]])
            o = {"collation": {"locale": "en", "strength": R.choice([1, 2])}} if kind != "view" and R.random() < .3 else {}
            whole = [encode(d) for d in db.a.aggregate([{"$sort": {"_id": 1}}, {"$lookup": stage}] + after, **o)]
            single = [encode(d) for i in range(60) for d in db.a.aggregate([{"$match": {"_id": i}}, {"$lookup": stage}] + after, **o)]
            runs += 1
            check(whole == single, f"{kind} {stage} {after} {o}")
    return runs

def fill(n):
    for c in "ab": db.drop_collection(c)
    db.a.insert_many([{"_id": i, "k": i} for i in range(n)])
    db.b.insert_many([{"_id": i, "k": i, "v": 0} for i in range(n)])
JOIN = {"$lookup": {"from": "b", "localField": "k", "foreignField": "k", "as": "x"}}

def few_looks():
    fill(4000)
    was = examined()
    check(db.a.aggregate([JOIN, {"$match": {"x": {"$size": 1}}}, {"$count": "n"}]).next()["n"] == 4000, "a join finds every document")
    seen = examined() - was
    # 17 times through the collection, and once for each document of both
    check(seen < 25 * 4000, f"a join of 4,000 with 4,000 documents looked at {seen}")

def between_batches():
    """A batch sees everything written before it was asked for. The server joins 256 documents at a time."""
    fill(600)
    cu = db.a.aggregate([{"$sort": {"_id": 1}}, JOIN], batchSize=256)
    for i, d in enumerate(cu):
        if i in (255, 511):
            db.b.update_many({"_id": {"$gt": i}}, {"$inc": {"v": 1}})
            db.b.delete_one({"_id": i + 1})
            db.b.insert_one({"_id": 1000 + i, "k": i + 2})
        want = 0 if d["_id"] in (256, 512) else 2 if d["_id"] in (257, 513) else 1
        check(len(d["x"]) == want and all(x["_id"] >= 1000 or x["v"] == i // 256 for x in d["x"]), f"document {i} of a join in batches has {d['x']}")

def beside_writes():
    """Documents that nobody changes are always found, and none is given that doesn't match."""
    fill(3000)
    stop, runs = threading.Event(), 0
    def write(me):
        w, n = random.Random(seed * 3 + me), 0
        while not stop.is_set():
            n += 1
            i = w.randrange(3000)
            if i % 3 == 0: db.b.update_one({"_id": i}, {"$set": {"k": w.randrange(3000), "big": "x" * w.randrange(300)}})
            elif i % 3 == 1: db.b.update_one({"_id": i}, {"$inc": {"v": 1}})
            elif n % 2: db.b.insert_one({"_id": 10_000 + 3 * n + me, "k": -1})
            else: db.b.delete_many({"k": -1})
    writers = [threading.Thread(target=write, args=(me,)) for me in range(3)]
    for w in writers: w.start()
    end = time.time() + 5
    try:
        while time.time() < end or not runs:
            for d in db.a.aggregate([JOIN]):
                got = {x["_id"] for x in d["x"]}
                check(all(x["k"] == d["k"] for x in d["x"]) and (d["_id"] % 3 == 0 or d["_id"] in got), f"beside writes {d['_id']} got {d['x']}")
            runs += 1
    finally:
        stop.set()
        for w in writers: w.join()
    return runs

try:
    n = joins(); few_looks(); between_batches(); m = beside_writes()
    client.drop_database("lookups")
finally:
    if proc: proc.terminate(); proc.wait()
failed += thread_errors.failed()
print(f"seed {seed}: {'FAILED, ' + str(len(failed)) + ' wrong' if failed else 'OK'}, {n} random joins, {m} beside writes")
sys.exit(bool(failed))
