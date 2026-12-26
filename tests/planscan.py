#!/usr/bin/env python3
"""Where the documents lie that a filter finds must change how much is read, never the answer. Matches that are few or many,
spread out or all at one end of the order asked for; each query is answered with and without its indexes, and explain has to
say that no plan reads far more than the best one.

Usage: planscan.py <port> [seconds] [seed]; with transactions too when the server is in a replica set
"""
import random
import sys
import threading
import time

from pymongo import MongoClient

port = int(sys.argv[1])
seconds = float(sys.argv[2]) if len(sys.argv) > 2 else 20
seed = int(sys.argv[3]) if len(sys.argv) > 3 else random.randrange(1 << 30)
R = random.Random(seed)
client = MongoClient("127.0.0.1", port)
db = client[f"planscan{seed}"]
member = "setName" in client.admin.command("hello")
N = 30_000
FIELDS = {
    "few": lambda i: i % (N // 40) == 0, "part": lambda i: i % 25 == 0, "half": lambda i: i % 2, "first": lambda i: i < 1500, "last": lambda i: i >= N - 1500,
    "ends": lambda i: i < 5 or i >= N - 2000, "early": lambda i: 4000 <= i < 5200,
}


def doc(i):
    d = {"_id": i, "ts": i, "mix": i * 7919 % N, "any": R.randrange(10), "st": "new" if i >= N - 1300 else "done", "list": [i % 40, i % 7]}
    d.update({k: int(f(i)) for k, f in FIELDS.items() if f(i) or i % 3})  # some lack the field
    return d


def condition():
    k = R.choice(list(FIELDS))
    return R.choice([{k: 1}, {k: 1}, {k: {"$gte": 1}}, {k: {"$nin": [0, None]}}, {"st": {"$ne": "done"}}, {k: 1, "any": R.randrange(10)}, {k: 1, R.choice(list(FIELDS)): 1}, {k: 1, "ts": {"$gte": R.randrange(N)}}, {"list": R.randrange(40)},
                     {"$or": [{k: 1}, {R.choice(list(FIELDS)): 1}]}, {"$or": [{k: 1}, {"st": "new", "any": 3}]}])


def find(c, f, sort, skip, limit, **kw):
    return list(c.find(f, sort=sort, skip=skip, limit=limit, **kw))


def stats(c, f, sort, limit):
    e = db.command("explain", {"find": c.name, "filter": f, "sort": dict(sort), "limit": limit}, verbosity="executionStats")
    return e["executionStats"]["totalDocsExamined"], e["queryPlanner"]["winningPlan"]


def stages(p):
    return [p.get("stage")] + [s for x in [p.get("inputStage")] + p.get("inputStages", []) if x for s in stages(x)]


t, plain = db.t, db.plain
docs = [doc(i) for i in range(N)]
for c in (t, plain):
    c.insert_many(docs)
for k in [*FIELDS, "ts", "mix", "st", "list"]:
    t.create_index(k)
t.create_index([("part", 1), ("mix", -1)])

# what is read must depend on the matches, not on the collection
for f, sort, limit, most in [
    ({"few": 1}, [("_id", -1)], 10, 40), ({"few": 1}, [("mix", 1)], 1, 40), ({"last": 1}, [("ts", 1)], 10, 1500), ({"last": 1}, [("ts", -1)], 10, 10), ({"st": "new"}, [("_id", 1)], 1, 1300),
    ({"st": {"$ne": "done"}}, [("_id", 1)], 1, 1300), ({"early": 1}, [("ts", 1)], 5, 1200), ({"$or": [{"part": 1}, {"few": 1}]}, [("ts", -1)], 10, 300), ({"$or": [{"last": 1}, {"few": 1}]}, [("ts", 1)], 100, 1540),
]:
    read, plan = stats(t, f, sort, limit)
    assert read <= most * 1.1 + 5, (f, sort, limit, read, plan)
    # a plan that sorts has to say so, one that needn't must not
    found = stages(plan)
    assert ("SORT" in found) == (read >= 40 and "last" in str(f) or read in (40, 1200, 1300)), (f, sort, limit, read, plan)
for f, most in [({"st": {"$ne": "done"}}, 10), ({"st": {"$nin": ["done", None]}}, 10)]:
    read, plan = stats(t, f, [], 10)
    assert read <= most, (f, read, plan)
read = db.command("explain", {"count": "t", "query": {"half": 1, "early": 1}}, verbosity="executionStats")["executionStats"]["totalDocsExamined"]
assert read <= 1200, read

n, end = 0, time.time() + seconds
while time.time() < end:
    f, k = condition(), R.choice(["_id", "ts", "mix", "list"])
    sort, skip, limit = [(k, R.choice([1, -1]))], R.choice([0, 0, 0, 3, 200]), R.choice([0, 1, 10, 150, 1000, 5000])
    way = R.randrange(5)
    said = f"seed {seed}: {f} {sort} skip {skip} limit {limit} way {way}"
    if way == 0:  # index keys alone may answer, and nothing shows for a missing field unless it did before
        keep = {k: 1, "_id": 0}
        a, b = find(t, f, sort, skip, limit, projection=keep), find(plain, f, sort, skip, limit, projection=keep)
    elif way == 1 and member:  # a snapshot, and one in which a document differs from what others see
        with client.start_session() as s, s.start_transaction():
            if R.random() < .5:
                t.update_one({"_id": R.randrange(N)}, {"$inc": {"seen": 1}}, session=s)
            a = list(t.aggregate([{"$match": f}, {"$sort": dict(sort)}, {"$skip": skip}, *([{"$limit": limit}] if limit else [])], session=s, batchSize=R.choice([1, 7, 1000])))
            s.abort_transaction()
        a, b = [[{x: v for x, v in d.items() if x != "seen"} for d in y] for y in (a, find(plain, f, sort, skip, limit))]
    elif way == 2:  # the keys that were met, which hold the field of the order or not
        a, b = find(t, f, sort, skip, limit, return_key=True), find(plain, f, sort, skip, limit)
        assert len(a) == len(b) and (k == "list" or all(x.get(k, y[k]) == y[k] for x, y in zip(a, b))), said
        a = b
    elif way == 3 and k != "list":
        a, b = [[c.find_one_and_update(f, {"$inc": {"turn": 1}}, sort=sort, projection=["_id"])] for c in (t, plain)]
    else:
        a, b = find(t, f, sort, skip, limit, batch_size=R.choice([0, 2, 30])), find(plain, f, sort, skip, limit)
    if k == "list" and way != 2:  # many are equal in this order, and any of them may come first
        assert len(a) == len(b) and [min(d["list"]) if sort[0][1] > 0 else max(d["list"]) for d in a] == [min(d["list"]) if sort[0][1] > 0 else max(d["list"]) for d in b], said
        if not limit and not skip and way != 0:
            assert sorted(d["_id"] for d in a) == sorted(d["_id"] for d in b), said
    else:
        assert a == b, f"{said}: {len(a)} and {len(b)}, {a[:3]} and {b[:3]}"
    n += 1

# a queue: every job goes to one worker, the oldest first, although the finished ones stay
db.jobs.insert_many([{"_id": i, "st": "done" if i < 20_000 else "new"} for i in range(22_000)])
db.jobs.create_index("st")
got, lock = [], threading.Lock()


def work():
    while (j := db.jobs.find_one_and_update({"st": "new"}, {"$set": {"st": "done"}}, sort=[("_id", 1)])):
        with lock:
            got.append(j["_id"])


th = [threading.Thread(target=work) for _ in range(8)]
[x.start() for x in th]
[x.join() for x in th]
assert sorted(got) == list(range(20_000, 22_000)), f"{len(got)} jobs, {len(set(got))} different"
client.drop_database(db)
print(f"{n} queries and {len(got)} jobs right, seed {seed}")
