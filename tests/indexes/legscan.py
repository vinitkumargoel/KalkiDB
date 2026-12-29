#!/usr/bin/env python3
"""A few values of an index's first fields, sorted by the next one, with a limit: only the first documents of each value are read. The answer
must be what a scan and a sort of all gives, also among equals, in batches, for findAndModify, in transactions, beside writers, and while
the index is dropped and made again with other fields.
usage: legscan.py <port> [seconds] [seed] [<port of MongoDB or another build>]     (transactions only when the server is in a replica set)"""
import datetime, decimal, random, sys, threading, time
import os
sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
from common import threads as thread_errors
thread_errors.watch()
import pymongo
from bson import Decimal128, Int64, ObjectId, encode
from pymongo.errors import OperationFailure
port = int(sys.argv[1]); seconds = float(sys.argv[2]) if len(sys.argv) > 2 else 20; seed = int(sys.argv[3]) if len(sys.argv) > 3 else random.randrange(1 << 30)
R = random.Random(seed)
connect = lambda p: pymongo.MongoClient("127.0.0.1", p, directConnection=True, retryWrites=False)
us = connect(port); them = connect(int(sys.argv[4])) if len(sys.argv) > 4 else None
ours = them is not None and "wiredTiger" not in str(them.admin.command("buildInfo"))
member = "setName" in us.admin.command("hello"); name = f"legscan{seed}"
bad = []; runs = {"random": 0, "early": 0, "transactions": 0, "writers": 0, "batches": 0, "dropped": 0}


def wrong(*a):
    bad.append(a)
    if len(bad) < 6: print("WRONG", *[str(x)[:600] for x in a], sep="\n   ", flush=True)


def outcome(f):
    try: return f()
    except OperationFailure as e: return e.code


def shape(p): return [p.get("stage")] + [s for x in [p.get("inputStage"), *p.get("inputStages", [])] if x for s in shape(x)]


KEYS = [0, 1, 2, 3, 1.0, Int64(2), 2.5, None, "", "a", "A", "b", "a\0b", True, False, ObjectId("0" * 24), datetime.datetime(2020, 1, 1), 2**53]
ODD = [Decimal128("1"), Decimal128("1.5"), {"x": 1}, {}, float("nan"), Int64(2**53 + 1)]


def fill():
    """A collection of a random kind, in each server, and its indexes."""
    n, wide = R.choice([30, 300, 1500]), R.choice([3, 40, 100000])
    firsts = R.sample(KEYS, R.choice([3, 6, 12])) + (R.sample(ODD, 1) if R.random() < .2 else [])
    seconds_ = [lambda: R.randrange(wide)] * 6 + [lambda: R.choice(KEYS), lambda: R.random() * wide, lambda: str(R.randrange(wide))] + ([lambda: R.choice(ODD)] if R.random() < .3 else [])
    docs = []
    for i in range(n):
        d = {"_id": i, "n": i % 7}
        if R.random() < .97: d["a"] = R.choice(firsts)
        if R.random() < .9: d["b"] = R.choice(firsts[:4])
        if R.random() < .95: d["p"] = R.choice(seconds_)()
        if R.random() < .95: d["q"] = {"x": R.randrange(5)}
        docs.append(d)
    if R.random() < .1: R.choice(docs)[R.choice("abp")] = [1, 2]
    if R.random() < .1: R.choice(docs)[R.choice("abp")] = "long" * 400
    made = []
    for keys in R.sample([["a", "p"], ["a", "b", "p"], ["a", "p", "q.x"], ["a", "p", "_id"], ["a", "q.x", "p"], ["q.x", "p"], ["p"], ["a"], ["b", "a", "p", "n"], ["n", "p"]], R.choice([1, 2, 3])):
        o = R.choice([{}] * 6 + [{"sparse": True}, {"partialFilterExpression": {"n": {"$gte": 2}}}, {"collation": {"locale": "en", "strength": 2}}])
        made.append(([(k, R.choice([1, 1, -1])) for k in keys], {"name": "i%d" % len(made), **o}))
    for c in filter(None, (us, them)):
        t = c[name].t; t.drop(); t.insert_many(docs)
        for keys, o in made: t.create_index(keys, **o)
    return firsts, wide, made


def query(firsts, wide, made):
    some = lambda: R.choice([{"$in": R.sample(firsts, min(len(firsts), R.choice([2, 3, 5, 12])))}] * 4 + [R.choice(firsts)])
    keys, o = R.choice(made)
    f = {}
    for k, _ in keys:
        if k == "p":
            if R.random() < .3: f["p"] = R.choice([{R.choice(["$gt", "$gte", "$lt", "$lte"]): R.choice([R.randrange(wide), 2, *KEYS])}, {"$in": R.sample(KEYS, 4)}, {"$type": R.choice(["date", "objectId", "bool", "number", "string"])}, {"$gt": 1, "$lt": 9}, {"$ne": 1}])
            break
        f[k] = {"$in": R.sample(range(7), 3)} if k in ("n", "q.x") else some()
        if R.random() < .05: f[k] = {"$type": R.choice(["date", "objectId", "bool", "number"])}
        if R.random() < .1: break
    if R.random() < .3: f["n"] = R.choice([{"$gte": 2}, {"$in": [2, 3, 5]}, {"$ne": 4}])
    if R.random() < .05: f["$expr"] = {"$gte": ["$n", 1]}
    turn, order = R.choice([1, -1]), keys[len([k for k, _ in keys if k in f and k != "p"]):] or keys[-1:]
    if R.random() < .15: order = keys
    order = [(k, d * turn) for k, d in order[:R.choice([1, 1, 2, 3])]]
    if R.random() < .1: order.append(("_id", 1)) if ("_id", 1) not in order and ("_id", -1) not in order else None
    if R.random() < .05: order[0] = (order[0][0], -order[0][1])
    more = {"collation": o["collation"]} if "collation" in o and R.random() < .7 else {"collation": {"locale": "en", "strength": 2}} if R.random() < .05 else {}
    return f, order, R.choice([0, 0, 0, 1, 7]), R.choice([1, 2, 5, 24, 24, 200, 1000, 1001]), o["name"], more


def ids(t, f, order, skip, limit, **kw): return [d["_id"] for d in t.find(f, sort=order, skip=skip, limit=limit, batch_size=R.choice([0, 0, 2, 10]), **kw)]


def value(d, path):
    for s in path.split("."): d = d.get(s) if isinstance(d, dict) else None
    return d


def values(t, f, order, skip, limit, **kw):
    """What the documents are sorted by, in the order given: other servers may give equals in another order."""
    one = lambda v, turn: (max if turn < 0 else min)(v) if isinstance(v, list) else v.lower() if isinstance(v, str) and "collation" in kw else v
    num = lambda v: v.to_decimal() if isinstance(v, Decimal128) else v if isinstance(v, bool) or not isinstance(v, (int, float)) else decimal.Decimal(v)
    return [str([(v.is_nan() or v == v.to_integral() and int(v) or v.normalize()) if isinstance(v, decimal.Decimal) else v for v in (num(one(value(d, p), turn)) for p, turn in order)]) for d in t.find(f, sort=order, skip=skip, limit=limit, **kw)]


def one_round():
    made = fill(); t = us[name].t
    for _ in range(60):
        f, order, skip, limit, index, more = query(*made)
        kw = {**more, **({"hint": index} if R.random() < .7 else {})}
        e = outcome(lambda: us[name].command("explain", {"find": "t", "filter": f, "sort": dict(order), "skip": skip, "limit": limit, **kw}, verbosity="executionStats"))
        if isinstance(e, int): continue
        plan = shape(e["queryPlanner"]["winningPlan"]); runs["random"] += 1
        # an index with gaps leaves out what it does not have, when it is asked for by name
        gaps = "hint" in kw and any(o["name"] == index and ("sparse" in o or "partialFilterExpression" in o) for _, o in made[2])
        a, b = outcome(lambda: ids(t, f, order, skip, limit, **kw)), outcome(lambda: ids(t, f, order, skip, limit, **more, hint=[("$natural", 1)]))
        if "SORT" in plan and not gaps:
            if a != b: wrong("RANDOM", f, order, skip, limit, kw, a, b)
        elif not gaps:
            x, y = outcome(lambda: values(t, f, order, skip, limit, **kw)), outcome(lambda: values(t, f, order, skip, limit, **more, hint=[("$natural", 1)]))
            if x != y: wrong("VALUES", f, order, skip, limit, kw, next(((i, p) for i, p in enumerate(zip(x, y)) if p[0] != p[1]), (x, y)) if type(x) is type(y) is list else (x, y))
        if them:
            get = ids if ours and "hint" in kw else values
            x, y = outcome(lambda: get(t, f, order, skip, limit, **kw)), outcome(lambda: get(them[name].t, f, order, skip, limit, **kw))
            if x != y and not (isinstance(x, int) and isinstance(y, int)): wrong("OTHER SERVER", f, order, skip, limit, kw, x, y)
        if "SORT" in plan and isinstance(b, list) and not gaps and not more:
            p = [{"$match": f}, {"$sort": dict(order)}, *([{"$skip": skip}] if skip else []), {"$limit": limit}, {"$project": {"_id": 1}}]
            c = outcome(lambda: [d["_id"] for d in t.aggregate(p, **({"hint": index} if "hint" in kw else {}))])
            if c != b: wrong("PIPELINE", p, kw, c, b)
    if member and R.random() < .7: snapshots(*made)


def snapshots(firsts, wide, made):
    """In a transaction the index must find what the scan does, whatever others and the transaction itself have changed since."""
    t = us[name].t
    change = lambda **s: R.choice([lambda i: t.update_one({"_id": i}, {"$set": {"a": R.choice(firsts), "p": R.randrange(wide)}}, **s), lambda i: t.update_one({"_id": i}, {"$inc": {"p": 1}} if not s else {"$set": {"p": R.randrange(wide)}}, **s), lambda i: t.delete_one({"_id": i}, **s),
                                   lambda i: t.insert_one({"_id": 10**6 + R.randrange(10**9), "a": R.choice(firsts), "p": R.randrange(wide), "n": 3}, **s)])
    with us.start_session() as s:
        s.start_transaction()
        t.find_one({}, session=s)
        try:
            for _ in range(12):
                for _ in range(R.randrange(4)): outcome(lambda: change()(R.randrange(1500)))
                if R.random() < .4: change(session=s)(R.randrange(1500))
                f, order, skip, limit, index, more = query(firsts, wide, made)
                if any(o["name"] == index and len(o) > 1 for _, o in made): continue
                if len({k for k, _ in order} | {"_id"}) < len(order) + 1: continue
                order = [x for x in order if x[0] != "_id"] + [("_id", 1)] if R.random() < .5 else order
                kw = {"session": s, **more}
                a, b = values(t, f, order, skip, limit, hint=index, **kw), values(t, f, order, skip, limit, hint=[("$natural", 1)], **kw)
                runs["transactions"] += 1
                if a != b: wrong("TRANSACTION", f, order, skip, limit, index, a, b)
        except OperationFailure as e:
            if not e.has_error_label("TransientTransactionError") and e.code not in (2, 14, 16755): raise
        outcome(s.abort_transaction)


def beside():
    """Documents that keep their place among others that move from value to value, go and come back."""
    n, t = 20000, us[name].w
    t.drop(); price = lambda i: i * 7919 % n
    t.insert_many([{"_id": i, "a": i % 10, "p": price(i), "s": i % 4 > 0} for i in range(n)]); t.create_index([("a", 1), ("p", 1)], name="i")
    stable = sorted((i for i in range(n) if i % 4), key=price); stop = time.time() + max(2, seconds / 5); lock = threading.Lock()

    def write(k):
        r = random.Random(seed + k); c = us[name].w
        while time.time() < stop:
            i = r.randrange(n // 4) * 4
            r.choice([lambda: c.update_one({"_id": i}, {"$set": {"a": r.randrange(10), "p": r.randrange(n)}}), lambda: c.delete_one({"_id": i}), lambda: c.replace_one({"_id": i}, {"a": r.randrange(10), "p": r.randrange(n), "s": False}, upsert=True)])()

    def read(k):
        r = random.Random(seed + 100 + k); c = us[name].w
        while time.time() < stop:
            some, turn, limit = r.sample(range(10), r.choice([2, 5, 9])), r.choice([1, -1]), r.choice([1, 10, 50, 900])
            got = [(d["_id"], d["s"]) for d in c.find({"a": {"$in": some}}, sort=[("p", turn)], limit=limit, batch_size=r.choice([0, 3, 20]))]
            rest = [i for i, s in got if s]; want = [i for i in stable[::turn] if i % 10 in some][:len(rest)]
            # one that moves may be passed over, or be gone when its turn comes
            if rest != want or len(set(got)) != len(got) or len(rest) < limit // 3: wrong("BESIDE WRITERS", some, turn, limit, got, want)
            with lock: runs["writers"] += 1
    th = [threading.Thread(target=write, args=(k,)) for k in range(3)] + [threading.Thread(target=read, args=(k,)) for k in range(3)]
    [x.start() for x in th]; [x.join() for x in th]


def batches():
    """What is changed or deleted between two batches must not come any more, and all others once and in order."""
    t = us[name].w; t.delete_many({}); n = 3000
    t.insert_many([{"_id": i, "a": i % 10, "p": i * 7919 % n} for i in range(n)])
    for _ in range(15):
        some, turn, limit = R.sample(range(10), 4), R.choice([1, -1]), R.choice([50, 300, 1000])
        want = [d["_id"] for d in t.find({"a": {"$in": some}}, sort=[("p", turn)], limit=limit, hint=[("$natural", 1)])]
        cu = t.find({"a": {"$in": some}}, sort=[("p", turn)], limit=limit, batch_size=10); got = [next(cu)["_id"] for _ in range(10)]
        gone = set(R.sample(want[10:], 10)); half = list(gone)[:5]
        t.delete_many({"_id": {"$in": half}}); t.update_many({"_id": {"$in": list(gone)[5:]}}, {"$set": {"a": 77}})
        if R.random() < .3: t.drop_index("i"); t.create_index([("p", 1), ("a", 1)], name="i")
        a = outcome(lambda: got + [d["_id"] for d in cu]); runs["batches"] += 1
        if a != 175 and a != [i for i in want if i not in gone]: wrong("BATCHES", some, turn, limit, a, want)
        t.drop_index("i"); t.create_index([("a", 1), ("p", 1)], name="i")
        t.delete_many({"_id": {"$in": list(gone)}}); t.insert_many([{"_id": i, "a": i % 10, "p": i * 7919 % n} for i in gone])


def dropped():
    """The index gets other fields under the same name all the time."""
    t = us[name].w; t.delete_many({}); n = 6000; p = lambda i: i * 7919 % n
    t.insert_many([{"_id": i, "a": i % 10, "p": p(i), "o": -i} for i in range(n)]); stop = time.time() + max(2, seconds / 5)

    def flip():
        while time.time() < stop:
            for keys in ([("a", 1), ("p", 1)], [("a", 1), ("o", 1), ("p", 1)], [("p", 1)]): t.drop_index("i"); t.create_index(keys, name="i"); time.sleep(.01)
    x = threading.Thread(target=flip); x.start(); r = random.Random(seed)
    while time.time() < stop:
        some, turn, limit = r.sample(range(10), 5), r.choice([1, -1]), r.choice([1, 24, 700])
        a = outcome(lambda: [d["_id"] for d in us[name].w.find({"a": {"$in": some}}, sort=[("p", turn)], limit=limit, batch_size=r.choice([0, 50]))]); runs["dropped"] += 1
        if a != 175 and a != sorted((i for i in range(n) if i % 10 in some), key=p, reverse=turn < 0)[:limit]: wrong("DROPPED", some, turn, limit, a)
    x.join()


def early():
    """How much is read must depend on the limit, not on what matches; and findAndModify must take the first."""
    t = us[name].e; t.drop(); n = 20000; t.insert_many([{"_id": i, "a": i % 10, "b": i % 3, "p": i * 7919 % n, "few": i % 5, "own": i // 10 % 3 if i % 10 == 0 else -i} for i in range(n)])
    t.create_index([("a", 1), ("p", 1)]); t.create_index("a"); t.create_index([("a", 1), ("b", -1), ("p", -1)]); t.create_index("own"); t.create_index([("few", 1), ("p", 1)]); t.create_index([("b", 1), ("few", 1)])
    for f, order, limit, most in [({"a": {"$in": [1, 3, 5, 7, 9]}}, [("p", 1)], 24, 150), ({"a": {"$in": [1, 3, 5, 7, 9]}}, [("p", -1)], 24, 150), ({"a": {"$in": [1, 2]}, "b": {"$in": [0, 2]}}, [("p", 1)], 10, 60), ({"a": {"$in": [1, 2]}, "p": {"$gt": 9000}}, [("p", 1)], 10, 40), ({"a": {"$in": list(range(10))}, "b": 1}, [("p", -1)], 1, 25),
                                  # none of these values is in the 667 documents that another index leads to
                                  ({"a": {"$in": [8, 9]}, "own": 1}, [("p", 1)], 10, 700),
                                  # a third of all has the first value, and another index begins with it
                                  ({"b": {"$in": [0, 1]}, "few": {"$gte": 0}}, [("few", 1)], 1, 50)]:
        s = us[name].command("explain", {"find": "e", "filter": f, "sort": dict(order), "limit": limit}, verbosity="executionStats")["executionStats"]; runs["early"] += 1
        if s["totalDocsExamined"] > most or s["totalKeysExamined"] > most: wrong("READS TOO MUCH", f, order, limit, s["totalKeysExamined"], s["totalDocsExamined"])
    for _ in range(50):
        some, turn = R.sample(range(10), 3), R.choice([1, -1])
        want = t.find_one({"a": {"$in": some}}, sort=[("p", turn)], hint=[("$natural", 1)]); got = t.find_one_and_update({"a": {"$in": some}}, {"$set": {"a": 50}}, sort=[("p", turn)]); runs["early"] += 1
        if want != got: wrong("FINDANDMODIFY", some, turn, got, want)


end = time.time() + seconds * 3 / 5
early()
while time.time() < end: one_round()
beside(); batches(); dropped()
for c in filter(None, (us, them)): c.drop_database(name)
print(f"seed {seed}: {'FAILED' if bad else 'OK'}, {len(bad)} wrong, checked {runs}")
thread_errors.finish(bad)
