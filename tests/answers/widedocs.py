"""Reports over large documents read a few of their fields, and the others are left out before the first stage that would copy
them. Runs random pipelines over documents with hundreds of fields and over the same without those that nobody reads, which are
too small for that: the answers and errors must be the same. With a second port they are compared with an older build's too, or shown
where they differ from MongoDB's, which finds the documents to join in another order: $first and $bucketAuto may tell.
python3 tests/answers/widedocs.py <port> <seconds> <seed> [<other port>]"""
import random, sys, time
import pymongo
from bson import Decimal128

port, seconds, seed = int(sys.argv[1]), float(sys.argv[2]), int(sys.argv[3])
R = random.Random(seed)
NAMES = ["a", "b", "c", "g", "l"]
PATHS = ["a", "a", "b", "c", "g", "l", "a.x", "b.x", "b.y", "l.x", "a.0", "_id", "z", "z.x", "j", "j.a", "j.b.x", "i"]


def some(): return R.choice([0, 1, 2, 3, 2.0, None, "p", "q", True, Decimal128("2")])


def value():
    k = R.random()
    return [some() for _ in range(R.randrange(4))] if k < 0.15 else [{"x": some(), "y": some()} for _ in range(R.randrange(3))] if k < 0.25 else {"x": some(), "y": some()} if k < 0.45 else some()


def doc(i):
    """The fields that are read stand anywhere among the others."""
    d = [("_id", i)] + [(n, value()) for n in NAMES if R.random() < 0.9]
    R.shuffle(d)
    pad = [(f"f{k}", R.choice([k, "some text %d" % k, [k], {"x": k}])) for k in range(R.choice([90, 200]))]
    for f in d: pad.insert(R.randrange(len(pad) + 1), f)
    return dict(d), dict(pad)


def f(): return "$" + R.choice(PATHS)
def number(): return {"$ifNull": [{"$convert": {"input": f(), "to": "double", "onError": 1, "onNull": 0}}, 0]}


def expr():
    return R.choice([f, f, f, number, lambda: {"$add": [number(), 1]}, lambda: {"$cond": [{"$gt": [f(), 1]}, f(), f()]}, lambda: {"$mergeObjects": [{"$cond": [{"$eq": [{"$type": p}, "object"]}, p, {}]} for p in (f(), f())]}, lambda: {"x": f(), "y": f()}, lambda: [f(), f()],
                     lambda: {"$getField": R.choice(["a", "b", "z"])}, lambda: {"$getField": {"field": "x", "input": "$" + R.choice(["b", "z"])}}, lambda: {"$setField": {"field": "q", "input": "$$ROOT", "value": 1}}, lambda: {"$let": {"vars": {"v": f()}, "in": {"$concatArrays": [["$$v"], [f()]]}}},
                     lambda: {"$size": {"$objectToArray": "$$ROOT"}}, lambda: "$$ROOT", lambda: "$$CURRENT", lambda: "$$ROOT.a", lambda: "$$CURRENT.b.x", lambda: {"$map": {"input": {"$cond": [{"$isArray": f()}, "$l", ["$a"]]}, "as": "t", "in": {"p": "$$t", "q": f()}}}, lambda: {"$divide": [1, "$c"]}, lambda: {"$toUpper": f()},
                     lambda: {"$reduce": {"input": {"$range": [0, 2]}, "initialValue": f(), "in": {"$ifNull": ["$$value", f()]}}}, lambda: {"$size": f()}])()


def match():
    p = R.choice(PATHS)
    return {"$match": R.choice([{p: {"$gt": 0}}, {p: some()}, {p: {"$ne": 1}}, {p: {"$exists": R.random() < 0.5}}, {p: {"$type": "number"}}, {"$expr": {"$gt": [f(), f()]}}, {"$or": [{p: 1}, {R.choice(PATHS): {"$gte": 1}}]}, {p: {"$elemMatch": {"x": {"$gte": 1}}}}])}


def join():
    j = {"from": "o", "as": R.choice(["j", "j", "j", "a", "b.x", "z"])}
    l, k = R.choice(["a", "b", "b.x", "l", "z", "_id"]), R.random()
    if k < 0.6: j |= {"localField": l, "foreignField": R.choice(["_id", "a"])}
    else: j |= {"let": {"v": R.choice(["$" + l, "$" + l, "$$ROOT", {"$ifNull": ["$" + l, "$g"]}])}, "pipeline": [{"$match": {"$expr": {"$eq": [R.choice(["$_id", "$a"]), R.choice(["$$v", "$$v.a"])]}}}, {"$sort": {"_id": 1}}] + ([{"$set": {"w": "$$v"}}] if R.random() < 0.3 else [])}
    return [{"$lookup": j}] + ([{"$unwind": "$" + j["as"]}] if R.random() < 0.6 else [])


def stage():
    n = R.choice(["z", "z", "z", "y", "a", "b.x", "b.y", "z.x", "l", "f3"])
    return R.choice([lambda: [{"$set": {n: expr()}}], lambda: [{"$set": {n: expr()}}], lambda: [{"$set": {"z": expr(), "g": expr()}}], lambda: [match()], lambda: [match()], lambda: [{"$unset": R.choice([["a"], ["b.x", "f3"], ["z"]])}], lambda: [{"$project": {R.choice(["a", "b.y", "f1"]): 0}}],
                     lambda: [{"$unwind": "$" + R.choice(["l", "a", "b.x", "z"])}], lambda: [{"$unwind": {"path": "$" + R.choice(["l", "a", "z"]), "includeArrayIndex": R.choice(["i", "a", "b.x"]), "preserveNullAndEmptyArrays": True}}], join, join, lambda: [{"$sort": {R.choice(["a", "g", "b.x", "z"]): 1, "_id": 1}}],
                     lambda: [{"$project": {"g": 1, "z": expr(), "b.y": 1}}], lambda: [{"$setWindowFields": {"partitionBy": "$g", "sortBy": {"_id": 1}, "output": {"z": {"$sum": "$a"}}}}], lambda: [{"$replaceRoot": {"newRoot": {"$mergeObjects": ["$$ROOT", {"z": f()}]}}}], lambda: [{"$sort": {"_id": 1}}, {"$limit": 9}]])()


def end_():
    acc = lambda: {R.choice(["$push", "$push", "$addToSet", "$first", "$last", "$max", "$sum", "$mergeObjects"]): expr()}
    group = lambda: {"$group": {"_id": R.choice([None, f(), f(), {"x": f(), "y": f()}, expr()]), "r": acc(), "s": acc()}}
    return R.choice([lambda: [group()]] * 6 + [lambda: [{"$count": "n"}], lambda: [{"$sortByCount": f()}], lambda: [{"$facet": {"p": [match(), group()], "q": [{"$count": "n"}]}}], lambda: [{"$bucketAuto": {"groupBy": f(), "buckets": 3}}], lambda: [{"$group": {"_id": f(), "r": {"$top": {"sortBy": {"a": 1, "_id": 1}, "output": f()}}}}],
                     lambda: [{"$group": {"_id": "$g", "r": {"$accumulator": {"init": "function() { return 0 }", "accumulate": "function(s, x) { return s + (typeof x == 'number' ? x : 1) }", "accumulateArgs": [f()], "merge": "function(a, b) { return a + b }", "lang": "js"}}}}]])()


def whole(p):
    """May it show or count fields that nobody names?"""
    return any(k in str(p) for k in ("$$ROOT'", "$$CURRENT'", "f1'", "f3'", "$replaceRoot"))


def answer(t, p, o):
    try: r = list(t.aggregate(p, **o))
    except pymongo.errors.OperationFailure as e: return e.code
    return r


def same(x, sets):
    """For sets and MongoDB, which changes the order of fields and finds the documents to join in another, without any order."""
    if isinstance(x, dict): return [(k, same(v, sets)) for k, v in (sorted(x.items()) if sets else x.items())]
    if isinstance(x, Decimal128): return float(x.to_decimal())
    if isinstance(x, list) and sets: return sorted((same(v, sets) for v in x), key=repr)
    return [same(v, sets) for v in x] if isinstance(x, list) else float(x) if not isinstance(x, (str, bool, type(None))) else x


def shown(r, p, other=False):
    if isinstance(r, int): return r
    if r and isinstance(r[0].get("p"), list): r[0]["p"].sort(key=lambda d: repr(same(d, True)))
    if "$addToSet" in str(p):
        for d in r:
            for k in "rs":
                if isinstance(d.get(k), list): d[k].sort(key=lambda v: repr(same(v, True)))
    return sorted(repr(same(d, other)) for d in r)


us = pymongo.MongoClient("127.0.0.1", port, directConnection=True)
them = pymongo.MongoClient("127.0.0.1", int(sys.argv[4]), directConnection=True) if len(sys.argv) > 4 else None
alike = them and them.admin.command("buildInfo").get("allocator") == us.admin.command("buildInfo").get("allocator")   # an older build
name = f"widedocs{seed}"
end, runs, bad, odd, refused = time.time() + seconds, 0, 0, 0, 0
while time.time() < end:
    docs, others = [doc(i) for i in range(R.choice([12, 60]))], [doc(i)[0] for i in range(5)]
    if R.random() < 0.1: docs = [doc(i) for i in range(1500)]   # enough for several threads
    index = R.choice([None, None, "a", [("g", 1), ("_id", 1)], "l"])
    for c in filter(None, (us, them)):
        c.drop_database(name)
        c[name].wide.insert_many([w for _, w in docs])
        c[name].o.insert_many(others)
        if index: c[name].wide.create_index(index)
    us[name].small.insert_many([d for d, _ in docs])
    if index: us[name].small.create_index(index)
    for _ in range(20 if len(docs) > 1000 else 80):
        p = [s for _ in range(R.choice([1, 2, 2, 3, 4])) for s in stage()] + end_()
        if R.random() < 0.2: p.insert(0, {"$match": {"a": {"$gte": 1}}})
        if len(docs) > 1000 and any("$lookup" in s for s in p): continue
        o = {"collation": {"locale": "en", "strength": 2}} if R.random() < 0.1 else {}
        a = shown(answer(us[name].wide, p, o), p)
        runs += 1
        refused += isinstance(a, int)
        if not whole(p):
            b = shown(answer(us[name].small, p, o), p)
            if a != b:
                bad += 1
                if bad <= 5: print("DIFFERS", p, o, index, "\n  is       ", a if isinstance(a, int) else a[:4], "\n  should be", b if isinstance(b, int) else b[:4])
        if them:
            a, m = (shown(answer(c[name].wide, p, o), p, not alike) for c in (us, them))
            if a != m and (alike or not (isinstance(a, int) or isinstance(m, int))):
                odd += 1
                if odd <= 5: print("OTHER", p, o, index, "\n  ours ", a if isinstance(a, int) else str(a)[:1500], "\n  other", m if isinstance(m, int) else str(m)[:1500])
for c in filter(None, (us, them)): c.drop_database(name)
print(f"seed {seed}: {'OK' if not bad and not (alike and odd) else 'FAILED'}, {runs} pipelines, {refused} refused, {bad} wrong, {odd} differ from the other")
sys.exit(bool(bad or alike and odd))
