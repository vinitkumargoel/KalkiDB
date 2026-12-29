#!/usr/bin/env python3
"""Counts by an index on arrays, and pages far from the start. Counting the keys that lead to different documents must say what a scan
says, and skipping by the keys must leave out exactly the documents that the same query gives first without a skip. Also in batches, in
pipelines, in transactions, for indexes that become ones on arrays, and beside writers.
usage: arrayskip.py <port> [seconds] [seed] [<port of another build or of MongoDB, which gets the same>]
(transactions only when the server is in a replica set)"""
import os, random, sys, threading, time
sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
from common import threads as thread_errors
thread_errors.watch()
import pymongo
from bson import Decimal128, Int64, encode
from pymongo.errors import BulkWriteError, OperationFailure
port = int(sys.argv[1]); seconds = float(sys.argv[2]) if len(sys.argv) > 2 else 20; seed = int(sys.argv[3]) if len(sys.argv) > 3 else random.randrange(1 << 30)
R = random.Random(seed); connect = lambda p: pymongo.MongoClient("127.0.0.1", p, directConnection=True)
us = connect(port); them = connect(int(sys.argv[4])) if len(sys.argv) > 4 else None
exact = them is not None and "wiredTiger" not in str(them.admin.command("buildInfo"))   # another build of ours gives equals in the same order too
member = "setName" in us.admin.command("hello"); name = f"arrayskip{seed}"
bad = []; runs = {"counts": 0, "pages": 0, "by keys": 0, "transactions": 0, "writers": 0}
PLAIN = [[0, 1, 2, 3], ["a", "b", "ab", "", "a\0b"], [1, 2.5, Int64(2), -1], [True, False, 1, "a"]]
ODD = [None, [], [1], [[1, 2]], {"x": 1}, {}, float("nan"), Decimal128("1"), Decimal128("2.5"), "x" * 1500]


def wrong(*a):
    bad.append(a)
    if len(bad) < 6: print("WRONG", *[str(x)[:700] for x in a], sep="\n   ", flush=True)


def ask(c, cmd, **o):
    try: r = c[name].command(cmd, **o)
    except OperationFailure as e: return e.code
    return r["n"] if "n" in r else r["cursor"]["firstBatch"]


def value(pool, odd): return R.choice(ODD) if R.random() < odd else R.choice(pool)
def some(pool, odd): return [value(pool, odd) for _ in range(R.choice([0, 1, 2, 2, 3, 5]))]


def document(i, pool, odd, arrays):
    d = {"_id": i, "n": R.randrange(6), "m": R.randrange(200)}
    if R.random() < .95: d["t"] = some(pool, odd) if R.random() < arrays else value(pool, odd)
    k = R.random()
    item = lambda: {f: value(pool, odd) for f in "xy" if R.random() < .9}
    if k < arrays: d["d"] = [item() if R.random() < .9 else value(pool, odd) for _ in range(R.choice([0, 1, 2, 4]))]
    elif k < .95: d["d"] = item()
    return d


def condition(pool, odd):
    v = lambda: value(pool, odd); k = R.random()
    if k < .3: return v()
    if k < .65: return {"$in": [v() for _ in range(R.choice([1, 2, 3, 3, 9]))]}
    if k < .75: return {R.choice(["$gt", "$gte", "$lt", "$lte"]): v()}
    if k < .82: return {"$gte": v(), "$lte": v()}
    if k < .86: return {"$ne": v()}
    if k < .9: return {"$elemMatch": {"$gte": v(), "$lte": v()}}
    if k < .94: return {"$all": [v(), v()]}
    return R.choice([{"$exists": True}, {"$not": {"$gt": v()}}, {"$nin": [v(), v()]}])


def query(pool, odd):
    q = {}
    for f in R.sample(["t", "d.x", "d.y", "n", "m"], R.choice([0, 1, 1, 1, 2, 2, 3])):
        q[f] = condition(range(6) if f == "n" else range(200) if f == "m" else pool, 0 if f in "nm" else odd)
    return q


def index():
    key = [(f, R.choice([1, 1, -1])) for f in R.sample(["t", "d.x", "d.y", "n", "m"], R.choice([1, 1, 2, 2, 3]))]
    k = R.random()
    return key, {"sparse": True} if k < .1 else {"partialFilterExpression": {"n": {"$gte": 2}}} if k < .2 else {"collation": {"locale": "en", "strength": 2}} if k < .25 else {}


def check(q, specs, session=None):
    o = {"session": session} if session else {}
    hint = {"hint": dict(R.choice(specs)[0])} if R.random() < .5 else {}
    clients = [us] + ([them] if them and not session else [])
    # counts
    skip, limit = R.choice([(0, 0), (0, 0), (0, 7), (3, 0), (40, 30), (5000, 0)])
    scan = {"find": "c", "filter": q, "projection": {"zz": 1, "n": 1}, "batchSize": 100_000}
    want = ask(us, {**scan, **(hint or {"hint": {"$natural": 1}})}, **o)
    if not isinstance(want, int): want = ("n", max(0, min(len(want) - skip, limit or 1 << 30)))
    cut = ([{"$skip": skip}] if skip else []) + ([{"$limit": limit}] if limit else [])
    for cmd in ({"count": "c", "query": q, "skip": skip, "limit": limit}, {"aggregate": "c", "pipeline": [{"$match": q}, *cut, {"$count": "n"}], "cursor": {}}):
        if session and "count" in cmd: continue
        for c in clients:
            r = ask(c, {**cmd, **hint}, **o)
            got = r if isinstance(r, int) and "count" not in cmd else ("n", r if isinstance(r, int) else (r or [{"n": 0}])[0]["n"])
            if got != want and not (isinstance(want, int)): wrong("count", "ours" if c is us else "theirs", got, want, {**cmd, **hint}, specs)
        runs["counts"] += 1
    # pages: with the hint, as another plan may have equals in another order
    key = R.choice(specs)[0]
    sort = R.choice([{}, dict(key), {f: -d for f, d in key}, dict(key[-1:]), {"_id": R.choice([1, -1])}])
    by = {"hint": "_id_" if "_id" in sort else dict(key)}
    skip, limit = R.choice([0, 1, 3, 20, 100, 511, 600, 2000]), R.choice([0, 1, 20, 400])
    find = {"find": "c", "filter": q, **({"sort": sort} if sort else {}), **by}
    if R.random() < .2: find["projection"] = {**{f: 1 for f, _ in key if "." not in f}, "_id": 0}
    all_ = ask(us, {**find, "batchSize": 100_000}, **o)
    page = {**find, "skip": skip, **({"limit": limit} if limit else {}), "batchSize": 100_000}
    got = ask(us, page, **o)
    want = all_ if isinstance(all_, int) else all_[skip:][:limit or None]
    # (a sort in memory that is cut short may have others among the equals)
    ways = us[name].command({"explain": find, "verbosity": "queryPlanner"})["queryPlanner"]["winningPlan"] if not session else {}
    alike = lambda a, b: encode({"a": a}) == encode({"a": b})
    if "'SORT'" not in str(ways) and not session or not sort:
        if not alike(got, want): wrong("page", got, want, page, specs)
        if skip and not session:
            e = us[name].command({"explain": page, "verbosity": "executionStats"}); s = str(e["queryPlanner"]["winningPlan"])
            runs["by keys"] += "'FETCH', 'nss'" in s and "'inputStage': {'stage': 'SKIP'" in s
        if not session and isinstance(want, list):
            r = us[name].command({"find": "c", "filter": q, **({"sort": sort} if sort else {}), **by, "skip": skip, "limit": limit, "batchSize": 3, **({"projection": find["projection"]} if "projection" in find else {})})["cursor"]
            l = r["firstBatch"]
            while r["id"]:
                r = us[name].command({"getMore": r["id"], "collection": "c", "batchSize": R.choice([1, 50, 700])})["cursor"]; l += r["nextBatch"]
            if not alike(l, want): wrong("page in batches", l, want, page, specs)
            l = ask(us, {"aggregate": "c", "pipeline": [{"$match": q}, *([{"$sort": sort}] if sort else []), *([{"$skip": skip}] if skip else []), *([{"$limit": limit}] if limit else []), *([{"$project": find["projection"]}] if "projection" in find else [])], "cursor": {"batchSize": 100_000}, **by})
            if not alike(l, want): wrong("page in a pipeline", l, want, page, specs)
    if exact and not session:
        l = ask(them, page)
        if not alike(got, l): wrong("page, the other build", got, l, page, specs)
    runs["pages"] += 1


def round_():
    pool, odd, arrays, n = R.choice(PLAIN), R.choice([0, 0, 0, .01, .1]), R.choice([0, .01, .5, .9]), R.choice([5, 300, 1500, 1500])
    specs = [index() for _ in range(R.choice([1, 2, 3]))]; clients = [us] + ([them] if them else [])
    late = R.random() < .5   # the indexes are made after the documents
    docs = [document(i, pool, odd, 0 if R.random() < .5 else arrays) for i in range(n)]
    for c in clients:
        t = c[name].c; t.drop()
        def make():
            for key, o in specs:
                try: t.create_index(key, **o)
                except OperationFailure: pass
        if not late: make()
        try: t.insert_many(docs, ordered=False)
        except BulkWriteError: pass
        if late: make()
    have = us[name].c.index_information(); specs = [s for s in specs if any(i["key"] == s[0] for i in have.values())]
    if not specs: return
    for _ in range(3):
        for _ in range(12): check(query(pool, odd or .02), specs)
        for i in range(R.choice([1, 20, n // 3 + 1])):
            i = R.randrange(n + 50); d = document(i, pool, odd, arrays); gone = R.random() < .3
            for c in clients:
                try: c[name].c.delete_one({"_id": i}) if gone else c[name].c.replace_one({"_id": i}, d, upsert=True)
                except OperationFailure: pass
        if member:
            with us.start_session() as s:
                s.start_transaction()
                try:
                    us[name].c.delete_many({"_id": {"$lt": 9}}, session=s); us[name].c.insert_one({"_id": "own", "t": some(pool, 0), "n": 3, "m": 1}, session=s)
                    us[name].c.insert_one({"_id": f"other{time.time()}", "t": some(pool, 0), "n": 3})
                    for _ in range(3): check(query(pool, 0), specs, s); runs["transactions"] += 1
                except OperationFailure as e:
                    if e.code not in (112, 171, 251): raise
                finally: s.abort_transaction()


def busy(length):
    """What nobody changes must be counted once each, and be on its page, amid writers of the values around."""
    t = us[name].busy; t.drop(); N = 3000
    t.create_index("t"); t.create_index([("g", 1), ("m", 1)])
    t.insert_many([{"_id": i, "t": [f"k{i % 3}", f"k{i % 3 + 1}", f"z{i}"], "g": 5, "m": i} for i in range(N)])
    stop = time.time() + length
    def write(k):
        r = random.Random(seed + k); w = connect(port)[name].busy
        while time.time() < stop:
            w.insert_many([{"t": [r.choice(["k", "k0a", "k4", "a"]) for _ in range(3)], "g": r.choice([4, 6]), "m": r.randrange(N), "w": k} for _ in range(60)])
            w.update_many({"w": k, "m": {"$lt": N // 3}}, {"$set": {"g": 7, "t": ["k9", "k00"]}})
            if r.random() < .02: w.insert_one({"g": [4, 6], "m": 1, "w": k})   # from now on that one has arrays too
            if r.random() < .3: w.delete_many({"w": k})
    threads = [threading.Thread(target=write, args=(k,)) for k in range(3)]; [x.start() for x in threads]
    while time.time() < stop:
        if (n := t.count_documents({"t": {"$in": ["k0", "k1", "k2", "k3"]}})) != N: wrong("beside writers", n, N)
        skip, down = R.randrange(N), R.choice([1, -1])
        l = [d["m"] for d in t.find({"g": 5}).sort("m", down).skip(skip).limit(20)]; want = list(range(N))[::down][skip:skip + 20]
        if l != want: wrong("a page beside writers", l, want)
        runs["writers"] += 1
    [x.join() for x in threads]


end, n = time.time() + seconds, 0
while time.time() < end and len(bad) < 6:
    round_(); n += 1
    if n % 6 == 0: busy(1)
for c in [us] + ([them] if them else []): c.drop_database(name)
if not runs["by keys"]: wrong("no page was skipped by keys")
if thread_errors.failed(): wrong("a thread failed", thread_errors.failed())
print(f"seed {seed}: {n} rounds, {runs}, {len(bad)} problems"); sys.exit(bool(bad))
