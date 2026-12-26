"""Stages may run in another order than they are written in, which must not change the answer. Runs random pipelines as they are
and with a barrier between the stages that nothing can move across. With a second port the answers are compared with MongoDB's too.
python3 tests/pipeorder.py <port> <seconds> <seed> [<MongoDB port>]"""
import random, sys, time
import pymongo
from bson import Decimal128, Int64, decode, encode

port, seconds, seed = int(sys.argv[1]), float(sys.argv[2]), int(sys.argv[3])
R = random.Random(seed)
NAMES = ["a", "b", "c"]
PATHS = ["a", "b", "c", "a.x", "a.y", "b.x", "b.0", "a.0", "a.1", "a.0.x", "a.x.y", "a.x.0", "b.x.y", "c.0", "g.x", "g", "j", "j.a", "j.b", "j.a.x", "j.0", "j.a.0"]
BARRIER = [{"$group": {"_id": None, "d": {"$push": "$$ROOT"}}}, {"$unwind": "$d"}, {"$replaceRoot": {"newRoot": "$d"}}]


def value(deep=0):
    k = R.random()
    if deep < 3 and k < 0.22: return [value(deep + 1) for _ in range(R.randrange(4))]
    if deep < 3 and k < 0.45: return {n: value(deep + 1) for n in R.sample(["x", "y", "0", "a"], R.randrange(4))}
    return R.choice([0, 1, 2, 3, 1.0, Int64(2), None, "p", "P", "q", True, Decimal128("2"), 2.5])


def doc(i):
    return {"_id": i, **{n: value() for n in NAMES if R.random() < 0.85}}


def test(p):
    v = lambda: value(2)
    return R.choice([
        lambda: {p: v()}, lambda: {p: {R.choice(["$gt", "$gte", "$lt", "$lte", "$ne", "$eq"]): v()}}, lambda: {p: {"$in": [v(), v()]}}, lambda: {p: {"$nin": [v(), None]}}, lambda: {p: {"$exists": R.random() < 0.5}},
        lambda: {p: {"$type": R.choice(["int", "string", "array", "object", "null", "number"])}}, lambda: {p: {"$size": R.randrange(3)}}, lambda: {p: {"$regex": "^p", "$options": R.choice(["", "i"])}}, lambda: {p: {"$not": {"$gt": v()}}},
        lambda: {p: {"$elemMatch": {"x": v()}}}, lambda: {p: {"$elemMatch": {"$gte": v()}}}, lambda: {p: {"$mod": [2, 0]}}, lambda: {"$expr": {R.choice(["$eq", "$gt", "$lte", "$ne"]): ["$" + p, {"$literal": v()}]}}])()


def match():
    k = R.random()
    if k < 0.6: return {"$match": test(R.choice(PATHS))}
    return {"$match": {R.choice(["$and", "$or", "$nor"]) if k > 0.75 else "$and": [test(R.choice(PATHS)) for _ in range(2)]}}


def path(): return R.choice(PATHS[:-10])


def stage(fresh):
    """`fresh`: nothing came before, so that each document has an _id of its own to sort by."""
    f = lambda: "$" + path()
    n = R.choice(NAMES)
    return R.choice([
        lambda: [{"$project": {n: f(), R.choice(["g", "j"]): f()}}], lambda: [{"$project": {n: 1, "g": "$a"}}], lambda: [{"$project": {n: 0}}], lambda: [{"$project": {path(): 0}}], lambda: [{"$project": {"g.x": f(), "a": 1}}],
        lambda: [{"$addFields": {n: f()}}], lambda: [{"$addFields": {path(): f()}}], lambda: [{"$addFields": {n: "$" + R.choice(NAMES), "g": "$a"}}], lambda: [{"$unset": path()}],
        lambda: [{"$group": {"_id": f(), "a": {"$sum": 1}}}, {"$sort": {"_id": 1}}], lambda: [{"$group": {"_id": f()}}], lambda: [{"$group": {"_id": {"x": f(), "y": "$b"}, "c": {"$max": "$c"}}}], lambda: [{"$group": {"_id": {"x": {"y": f()}}}}],
        lambda: [{"$replaceRoot": {"newRoot": {"$cond": [{"$eq": [{"$type": "$a"}, "object"]}, "$a", {"a": f()}]}}}], lambda: [{"$match": {"a": {"$type": "object", "$not": {"$type": "array"}}}}, {"$replaceRoot": {"newRoot": "$a"}}],
        lambda: [{"$redact": {"$cond": [{"$or": [{"$eq": ["$x", R.choice([0, 1, None])]}, {"$eq": ["$y", 1]}]}, "$$PRUNE", R.choice(["$$DESCEND", "$$DESCEND", "$$KEEP"])]}}],
        lambda: [{"$unwind": f()}], lambda: [{"$unwind": {"path": f(), "preserveNullAndEmptyArrays": True}}], lambda: [{"$unwind": {"path": f(), "includeArrayIndex": R.choice(["g", "c", "b.x"])}}],
        lambda: [{"$lookup": {"from": "o", "localField": path(), "foreignField": path(), "as": R.choice(["j", "j", "a", "a.q", "b.x"])}}], lambda: [{"$lookup": {"from": "o", "localField": path(), "foreignField": path(), "as": "j"}}, {"$unwind": "$j"}],
        lambda: [{"$lookup": {"from": "o", "localField": "a", "foreignField": "a", "as": "a.q"}}, {"$unwind": "$a.q"}], lambda: [{"$lookup": {"from": "o", "let": {"v": f()}, "pipeline": [{"$match": {"$expr": {"$eq": ["$a", "$$v"]}}}, {"$sort": {"_id": 1}}, {"$limit": 2}], "as": "j"}}, {"$unwind": "$j"}],
        lambda: [{"$sort": {path(): R.choice([1, -1]), "_id": 1}}], lambda: [{"$sort": {"_id": 1}}, {"$limit": R.randrange(1, 9)}] if fresh else [match()], lambda: [{"$sort": {"_id": 1}}, {"$skip": R.randrange(5)}] if fresh else [match()],
        lambda: [{"$unionWith": {"coll": "o", "pipeline": [{"$limit": 3}]}}], lambda: [{"$setWindowFields": {"sortBy": {"_id": 1}, "output": {"g": {"$sum": 1, "window": {"documents": [-1, 0]}}}}}] if fresh else [match()], lambda: [match()]])()


def answer(c, p, o):
    try:
        return sorted(encode(d) for d in c.aggregate(p, **o)) if not ordered else [encode(d) for d in c.aggregate(p, **o)]
    except pymongo.errors.OperationFailure as e:
        return e.code


def shuffled(d):
    """Without the order of fields, which MongoDB changes when it moves stages."""
    if isinstance(d, dict): return {k: shuffled(d[k]) for k in sorted(d)}
    if isinstance(d, Decimal128): d = d.to_decimal()
    return [shuffled(x) for x in d] if isinstance(d, list) else float(d) if not isinstance(d, (str, bool, type(None))) else d   # equal numbers of a group may lend it any type


us = pymongo.MongoClient("127.0.0.1", port, directConnection=True)
them = pymongo.MongoClient("127.0.0.1", int(sys.argv[4]), directConnection=True) if len(sys.argv) > 4 else None
name = f"order{seed}"
end, runs, bad, odd, refused = time.time() + seconds, 0, 0, 0, 0
while time.time() < end:
    docs = [doc(i) for i in range(14)]
    others = [doc(i) for i in range(6)]
    for c in filter(None, (us, them)):
        c.drop_database(name)
        c[name].t.insert_many(docs)
        c[name].o.insert_many(others)
        if R.random() < 0.4: c[name].t.create_index(R.choice(["a", "b", "a.x"]))
    for _ in range(120):
        first = [s for i in range(R.choice([1, 1, 2])) for s in stage(not i)]
        last = R.choice([lambda: [match()], lambda: [match()], lambda: [{"$sort": {path(): R.choice([1, -1]), "_id": 1}}, {"$limit": 5}], lambda: [{"$sort": {"_id": 1}}, {"$skip": 2}, {"$limit": 4}]])()
        o = {"collation": {"locale": "en", "strength": 2}} if R.random() < 0.15 else {}
        ordered = False
        # an order that leaves ties lets a limit take any of them, but ours keeps the order that $unwind gives
        ties = len(first) == 1 and "$unwind" in first[0] and any("$sort" in s for s in last)
        if not ties and any("$limit" in s or "$skip" in s for s in last) and any(k in s for s in first for k in ("$group", "$unwind", "$replaceRoot", "$unionWith", "$project")) or len(first) > 1 and any(k in s for s in last for k in ("$limit", "$skip", "$sort")): last = [match()]
        t = us[name].t
        a, b = answer(t, first + last, o), answer(t, first + BARRIER + last, o)
        runs += 1
        refused += isinstance(b, int)
        # a filter that comes first may leave out the document that is an error, and a sort that does may meet one that $unwind drops
        if a != b and a != 16746 and not isinstance(b, int):
            bad += 1
            if bad <= 5: print("DIFFERS", first, "|", last, o, "\n  as written", a if isinstance(a, int) else [decode(x) for x in a][:6], "\n  with barrier", [decode(x) for x in b][:6])
        if them and not ties:
            m = answer(them[name].t, first + last, o)
            if type(m) != type(a) and m != 16746 or isinstance(m, list) and isinstance(a, list) and sorted(encode(shuffled(decode(x))) for x in a) != sorted(encode(shuffled(decode(x))) for x in m):
                m2 = answer(them[name].t, [x for s in first for x in [s] + BARRIER] + last, o)   # it filters on old values in some orders
                if m2 != b or m == m2:
                    odd += 1
                    if odd <= 5: print("MONGODB", first, "|", last, o, "\n  ours   ", a if isinstance(a, int) else [decode(x) for x in a][:6], "\n  mongodb", m if isinstance(m, int) else [decode(x) for x in m][:6])
for c in filter(None, (us, them)): c.drop_database(name)
print(f"seed {seed}: {'OK' if not bad and not odd else 'FAILED'}, {runs} pipelines, {refused} refused, {bad} change with the order, {odd} differ from MongoDB")
sys.exit(bool(bad or odd))
