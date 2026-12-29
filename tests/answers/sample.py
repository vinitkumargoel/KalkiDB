#!/usr/bin/env python3
"""$sample must give as many documents as asked for, none twice, and each as often as any other: whatever was deleted before, in
capped collections, time series, views, transactions and joins, and while others write.

Usage: sample.py <port> [seconds] [seed]; with transactions too when the server is in a replica set
"""
import collections
import datetime
import math
import random
import sys
import threading
import time
import os
sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
from common import threads as thread_errors
thread_errors.watch()

from pymongo import MongoClient

port = int(sys.argv[1])
seconds = float(sys.argv[2]) if len(sys.argv) > 2 else 20
seed = int(sys.argv[3]) if len(sys.argv) > 3 else random.randrange(1 << 30)
R = random.Random(seed)
client = MongoClient("127.0.0.1", port, directConnection=True)
db = client[f"sample{seed}"]
member = "setName" in client.admin.command("hello")
N = 20_000


def even(name, c, k, session=None, ids=None, before=[], draws=60_000):
    """Pearson's test, over the documents one by one and over parts of the collection."""
    ids = ids or [d["_id"] for d in c.find({}, {"_id": 1})]
    met = collections.Counter()
    for _ in range(max(1, draws // k)):
        got = [d["_id"] for d in c.aggregate([*before, {"$sample": {"size": k}}, {"$project": {"_id": 1}}], session=session)]
        assert len(got) == k and len(set(got)) == k, f"{name}: {k} asked for, {len(got)} given, {len(set(got))} different, seed {seed}"
        met.update(got)
    assert met.keys() <= set(ids), f"{name}: documents that aren't there, seed {seed}"
    said = []
    for size in (1, len(ids) // 50):
        parts = [sum(met[i] for i in ids[a:a + size]) for a in range(0, len(ids) - size + 1, size)]
        each = sum(met.values()) * size / len(ids)
        # one draw gives no document twice, so the parts are a little more even than those of free draws
        x = sum((n - each) ** 2 / each for n in parts) / (1 - k / len(ids))
        free = len(parts) - 1
        z = (x - free) / math.sqrt(2 * free)
        said.append(f"{z:+.1f}")
        assert abs(z) < 6, f"{name}, {k} at a time: chi-square {x:.0f} with {free} degrees of freedom, seed {seed}"
    print(f"{name}, {k} at a time: even ({', '.join(said)} standard deviations)")


def fill(c, ids):
    c.insert_many([{"_id": i, "v": i, "pad": "x" * R.randrange(100)} for i in ids])


t = db.t
fill(t, range(N))
for k in (1, 7, 300, N // 20 - 1, N // 20):
    even("full", t, k, draws=6000 if k == 1 else 60_000)
said = db.command("explain", {"aggregate": "t", "pipeline": [{"$sample": {"size": 100}}], "cursor": {}}, verbosity="executionStats")
assert said["stages"][0]["$cursor"]["executionStats"]["totalDocsExamined"] < 200, "it reads far more than it gives"
t.delete_many({"_id": {"$mod": [10, 0]}})
even("a tenth deleted", t, 100)
t.update_many({"_id": {"$lt": 3000}}, {"$set": {"pad": "y" * 500}})
even("some moved in the log", t, 100)
t.delete_many({"_id": {"$gte": 2000, "$lt": 17_000}})
even("the middle deleted", t, 50)
t.delete_many({"_id": {"$not": {"$mod": [7, 1]}}})
even("nearly all deleted, spread out", t, 20)
fill(t, range(N, N + 15_000))
even("filled again", t, 100)
even("a filter before it", t, 100, before=[{"$match": {"v": {"$gte": N}}}], ids=[d["_id"] for d in t.find({"v": {"$gte": N}})])

capped = db.create_collection("capped", capped=True, size=1 << 20, max=5000)
for a in range(0, 4 * N, 1000):
    fill(capped, range(a, a + 1000))
even("capped", capped, 100)
series = db.create_collection("series", timeseries={"timeField": "at", "metaField": "m"})
series.insert_many([{"_id": i, "at": datetime.datetime(2026, 1, 1) + datetime.timedelta(seconds=i * 7), "m": i % 9} for i in range(5000)])
even("time series", series, 50)
db.create_collection("shown", viewOn="t", pipeline=[{"$match": {"v": {"$lt": N + 5000}}}])
even("view", db.shown, 100)
db.create_collection("all", viewOn="t", pipeline=[])
even("view of everything", db.all, 100)
db.create_collection("some", viewOn="t", pipeline=[{"$sample": {"size": 30}}])
assert len({d["_id"] for d in db.some.find()}) == 30
own = db.create_collection("clustered", clusteredIndex={"key": {"_id": 1}, "unique": True})
fill(own, R.sample(range(N), 5000))
even("clustered", own, 50)

total = t.count_documents({})
for k in (total - 1, total, total + 1, 10 * total):
    got = [d["_id"] for d in t.aggregate([{"$sample": {"size": k}}])]
    assert len(got) == len(set(got)) == min(k, total)
# one draw for each document, and they differ
fill(db.few, range(50))
rows = list(db.few.aggregate([{"$lookup": {"from": "t", "pipeline": [{"$sample": {"size": 5}}, {"$project": {"_id": 1}}], "as": "j"}}]))
assert all(len({x["_id"] for x in r["j"]}) == 5 for r in rows)
row = list(db.few.aggregate([{"$limit": 1}, {"$unionWith": {"coll": "t", "pipeline": [{"$sample": {"size": 9}}]}}]))
assert len(row) == 10
# the order is random too: the first of a draw is as often from the front as from the back
front = sum(next(t.aggregate([{"$sample": {"size": 20}}]))["_id"] < N + 5000 for _ in range(1000)) / 1000
assert abs(front - t.count_documents({"_id": {"$lt": N + 5000}}) / total) < 0.1, front

if member:
    with client.start_session() as s, s.start_transaction():
        t.insert_many([{"_id": -1 - i, "v": 0} for i in range(2000)], session=s)
        t.delete_many({"_id": {"$gte": N, "$lt": N + 5000}}, session=s)
        even("in a transaction", t, 300, session=s, ids=[d["_id"] for d in t.find({}, {"_id": 1}, session=s)])
        s.abort_transaction()

# while others write, with nothing that is always there left out
stop, errors, draws = time.time() + seconds, [], [0]
fill(db.busy, range(N))


def write():
    r, mine, c = random.Random(R.random()), [], MongoClient("127.0.0.1", port, directConnection=True)[db.name].busy
    at = r.randrange(1 << 40)
    while time.time() < stop and not errors:
        ids = [f"{at}-{len(mine) + i}-{r.random()}" for i in range(500)]
        c.insert_many([{"_id": i} for i in ids])
        mine += ids
        c.delete_many({"_id": {"$in": mine[:400]}})
        mine = mine[400:][-3000:]


def draw():
    c = MongoClient("127.0.0.1", port, directConnection=True)[db.name].busy
    while time.time() < stop:
        k = random.choice([1, 10, 500, 900])
        try:
            got = [d["_id"] for d in c.aggregate([{"$sample": {"size": k}}], batchSize=random.choice([1, 50, 1000]))]
            assert len(got) == len(set(got)) == k, f"{k} asked for, {len(got)} given, {len(set(got))} different, seed {seed}"
        except Exception as e:
            errors.append(repr(e))
            return
        draws[0] += 1


threads = [threading.Thread(target=f) for f in [write] * 3 + [draw] * 3]
[x.start() for x in threads]
[x.join() for x in threads]
assert not errors + thread_errors.failed(), errors + thread_errors.failed()
client.drop_database(db.name)
print(f"{draws[0]} draws beside writers right, seed {seed}")
