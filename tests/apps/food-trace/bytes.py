"""bytes.py [seed] [seconds]: ledger entries of every shape are stored, changed in every way and read back through every door. What is stored,
its field order and its types must be the same to the byte, or the hash of a chain breaks."""
import datetime, random, struct, sys, time
import bson
from bson import Binary, Code, DBRef, Decimal128 as Dec, Int64, MaxKey, MinKey, ObjectId, Regex, Timestamp
from bson.raw_bson import RawBSONDocument
from both import *

NAMES = ["a", "b", "c", "10", "2", "0", "z", "ünï", "A", "a b", "hash", "prev"]
UTC = datetime.timezone.utc
def scalar(r):
    return r.choice([lambda: r.choice([0, 1, -1, 2**31 - 1]), lambda: Int64(r.choice([0, 1, 2**31, 2**53 + 1, 2**63 - 1, -2**63])), lambda: r.choice([0.0, -0.0, 1.0, 0.1, 1e308, 5e-324, float("inf"), float("-inf"), float("nan"), 2.0**53]),
        lambda: Dec(r.choice(["0", "-0", "0E+3", "0.00", "1", "1.0", "1.00", "1E+3", "1000", "NaN", "Infinity", "-Infinity", "9.999999999999999999999999999999999E+6144", "1E-6176", "0.1"])),
        lambda: r.choice(["", "a", "e\u0301", "é", "\U0001F9C0", "a\0b", "10", "Z" * 200]), lambda: r.choice([True, False, None]), lambda: ObjectId(r.randbytes(12)), lambda: Binary(r.randbytes(r.choice([0, 1, 16])), r.choice([0, 2, 4, 5, 6, 128])),
        lambda: datetime.datetime(r.choice([1, 1969, 2026, 9999]), 2, 28, 23, 59, 59, 999000, tzinfo=UTC), lambda: Timestamp(r.choice([1, 2**31, 2**32 - 1]), r.choice([1, 7])), lambda: Regex(r.choice(["^a", "x/y"]), r.choice(["", "i", "imsx"])), lambda: Code("x"), lambda: Code("x", {"b": 1, "a": Int64(2)}),
        lambda: MinKey(), lambda: MaxKey(), lambda: DBRef("lots", 1, "db")])()
def value(r, depth=3):
    p = r.random()
    if depth and p < .2: return {k: value(r, depth - 1) for k in r.sample(NAMES, r.randint(0, 4))}
    if depth and p < .4: return [value(r, depth - 1) for _ in range(r.randint(0, 4))]
    return scalar(r)
def small(r): return r.choice([1, 2.5, Int64(3), Dec("1.50"), -1, 0, -0.0, Dec("-0")])
def path(r):
    p = r.choice(NAMES[:7]); 
    while r.random() < .4: p += "." + r.choice(["a", "b", "0", "1", "3", "10", "c"])
    return p
def update(r):
    ops = {}
    for _ in range(r.randint(1, 3)):
        op = r.choice(["$set", "$set", "$unset", "$inc", "$mul", "$min", "$max", "$rename", "$push", "$addToSet", "$pull", "$pullAll", "$pop", "$bit", "$setOnInsert", "$push+"])
        v = {"$set": lambda: value(r, 2), "$unset": lambda: "", "$inc": lambda: small(r), "$mul": lambda: small(r), "$min": lambda: scalar(r), "$max": lambda: scalar(r), "$rename": lambda: path(r), "$push": lambda: value(r, 1), "$addToSet": lambda: r.choice([value(r, 1), {"$each": [value(r, 1) for _ in range(3)]}]),
             "$pull": lambda: r.choice([scalar(r), {"$gt": 0}, {"a": 1}, {"$in": [1, None, "a"]}]), "$pullAll": lambda: [scalar(r), 1], "$pop": lambda: r.choice([1, -1]), "$bit": lambda: {r.choice(["and", "or", "xor"]): r.choice([5, Int64(6)])}, "$setOnInsert": lambda: value(r, 1),
             "$push+": lambda: {"$each": [value(r, 1) for _ in range(r.randint(0, 3))], **({"$position": r.choice([0, 1, -1])} if r.random() < .5 else {}), **({"$sort": r.choice([1, -1, {"a": 1}, {"b": -1, "a": 1}])} if r.random() < .5 else {}), **({"$slice": r.choice([0, 2, -2, 5])} if r.random() < .5 else {})}}[op]()
        p = path(r) if r.random() < .85 else r.choice(["a.$[]", "b.$[].a", "c.$[e]", "a.$[e].b"])
        ops.setdefault(op.rstrip("+"), {})[p] = v
    return ops
def pipeline(r):
    F = lambda: "$" + path(r)
    lit = lambda v: {"$literal": v}
    e = lambda: r.choice([F, F, lambda: lit(value(r, 2)), lambda: {"$mergeObjects": [F(), lit({"b": 1, "a": 2}), F()]}, lambda: {"$objectToArray": F()}, lambda: {"$setField": {"field": r.choice(NAMES), "input": r.choice(["$$ROOT", F()]), "value": F()}}, lambda: {"$unsetField": {"field": r.choice(NAMES), "input": "$$ROOT"}}, lambda: [F(), lit(scalar(r)), "$$REMOVE"], lambda: {"x": F(), "a": {"y": "$$REMOVE", "z": F()}},
        lambda: {"$ifNull": [F(), F(), "none"]}, lambda: {"$cond": [{"$isArray": F()}, "$$REMOVE", F()]}, lambda: {"$arrayToObject": [[["b", F()], ["a", 1], ["b", 2]]]}, lambda: {"$map": {"input": {"$cond": [{"$isArray": "$a"}, "$a", []]}, "in": {"v": "$$this", "i": 1}}}, lambda: {"$bsonSize": "$$ROOT"}, lambda: {"$serializeEJSON": {"input": F(), "relaxed": r.random() < .5, "onError": None}}, lambda: {"$toString": {"$ifNull": [F(), 1]}},
        lambda: {"$deserializeEJSON": {"input": {"$serializeEJSON": {"input": F(), "relaxed": False}}}}, lambda: {"$sortArray": {"input": {"$cond": [{"$isArray": "$b"}, "$b", []]}, "sortBy": r.choice([1, {"a": 1}])}}, lambda: {"$setUnion": [{"$cond": [{"$isArray": "$b"}, "$b", []]}, [1, "a"]]}, lambda: {"$getField": {"field": "a b", "input": "$$ROOT"}}, lambda: {"$add": [lit(small(r)), lit(small(r))]}, lambda: {"$hexHash": {"input": {"$ifNull": [{"$convert": {"input": F(), "to": "string", "onError": "x"}}, "n"]}, "algorithm": r.choice(["sha256", "md5"])}}])()
    out = []
    for _ in range(r.randint(1, 3)):
        out.append(r.choice([lambda: {"$set": {path(r): e() for _ in range(r.randint(1, 3))}}, lambda: {"$set": {path(r): e()}}, lambda: {"$unset": path(r)}, lambda: {"$project": {path(r): r.choice([1, e()]) for _ in range(2)}}, lambda: {"$project": {path(r): 0}}, lambda: {"$replaceWith": {"$mergeObjects": [{"_id": "$_id"}, lit({"z": 1}), r.choice(["$$ROOT", F()]), {"a": "$b"}]}}])())
    return out
def doors(r, w):
    """Ways to read the same documents."""
    f = {"_id": {"$in": w}}; s = {"_id": 1}
    return r.choice([{"find": "l", "filter": f, "sort": s}, {"aggregate": "l", "pipeline": [{"$match": f}, {"$sort": s}, {"$replaceWith": {"$arrayToObject": {"$objectToArray": "$$ROOT"}}}], "cursor": {}},
        {"aggregate": "l", "pipeline": [{"$match": f}, {"$sort": s}, {"$project": {"e": {"$serializeEJSON": {"input": "$$ROOT", "relaxed": r.random() < .5, "onError": "no"}}, "n": {"$bsonSize": "$$ROOT"}, "h": {"$toHashedIndexKey": "$a"}}}], "cursor": {}},
        {"aggregate": "l", "pipeline": [{"$match": f}, {"$sort": s}, *pipeline(r)], "cursor": {}}, {"find": "l", "filter": f, "sort": s, "projection": {path(r): r.choice([1, {"$slice": 1}, {"$elemMatch": {"a": 1}}, {"$ifNull": ["$a", "$$REMOVE"]}]), r.choice(NAMES): 1}}, {"find": "l", "filter": f, "sort": s, "projection": {path(r): 0, path(r): 0}},
        {"aggregate": "l", "pipeline": [{"$match": f}, {"$sort": s}, {"$group": {"_id": None, "all": {"$push": "$$ROOT"}, "m": {"$mergeObjects": "$$ROOT"}}}], "cursor": {}}, {"aggregate": "l", "pipeline": [{"$match": f}, {"$lookup": {"from": "l", "localField": "_id", "foreignField": "_id", "as": "me"}}, {"$sort": s}, {"$replaceWith": {"$mergeObjects": [{"$first": "$me"}, {"a": 1}]}}], "cursor": {}},
        {"find": "l", "filter": {r.choice(NAMES[:4]): scalar(r) if r.random() < .5 else {r.choice(["$gt", "$lte", "$ne", "$type"]): r.choice([1, 2, 0, 19])}}, "sort": s}, {"find": "l", "sort": {r.choice(NAMES[:4]): r.choice([1, -1]), "_id": 1}, "projection": {"_id": 1, "k": {"$meta": "sortKey"}}}])
def main(seed, secs):
    b = Both(f"bytes{seed}", f"/tmp/ft-bytes-{seed}.jsonl"); b.each(lambda d: d.client.drop_database(d.name)); r = random.Random(seed); end = time.time() + secs; ids = []; n = 0; small_ones = []
    ix = r.sample([{"a": 1}, {"b": -1, "a": 1}, {"$**": 1}, {"c.a": 1}, {"a.b": 1}, {"z": "hashed"}], 2); b("create", {"create": "l"}); [b("index", {"createIndexes": "l", "indexes": [{"key": k, "name": f"i{i}"}]}) for i, k in enumerate(ix)]
    def noted(name, cmd):
        """Runs a write on one document; if both then differ, makes it small and puts KalkiDB's side right."""
        q = cmd["updates"][0]["q"] if "updates" in cmd else cmd["query"]; was = list(b.a.c[b.db].l.find(q)); k = len(b.diffs)
        b(name, cmd); b("after " + name, {"find": "l", "filter": q})
        if len(b.diffs) > k:
            kind = b.diffs[-1][2][0], isinstance(cmd["updates"][0]["u"] if "updates" in cmd else cmd["update"], list)
            if len(small_ones) < 25 and (kind != ("form", True) or not small_ones):              # form in a pipeline: known, repro.py 1
                small_ones.append(1); print("DIFF", name, show(was, 700), show(cmd, 900), *[show(x, 500) for x in b.diffs[-1][2]], sep="\n    ", flush=True)
            for s in (b.a, b.b): s.run(b.db, {"delete": "l", "deletes": [{"q": q, "limit": 0}]})
    while time.time() < end:
        n += 1
        d = {k: value(r) for k in r.sample(NAMES, r.randint(1, 7))}; i = r.choice([n, n, {"n": n, "a": -0.0}, f"id{n}", Dec(f"{n}.50")]); d = {"_id": i, **d} if r.random() < .8 else {**d, "_id": i}
        b("insert", {"insert": "l", "documents": [d]}, words=False); ids.append(i)
        for _ in range(4):
            i = r.choice(ids[-40:]); k = r.random(); u = update(r) if r.random() < .5 else pipeline(r)
            if "e]" in str(u): af = {"arrayFilters": [{"e": r.choice([1, {"$gt": 0}, {"$type": "string"}])}] if "a.$[e].b" not in str(u) or r.random() < .5 else [{"e.b": {"$exists": True}}]}
            else: af = {}
            if k < .7: noted("update", {"update": "l", "updates": [{"q": {"_id": i}, "u": u, "upsert": r.random() < .1, **af}]})
            elif k < .9: noted("findAndModify", {"findAndModify": "l", "query": {"_id": i}, "update": u, "new": r.random() < .7, **af})
            else: noted("replace", {"update": "l", "updates": [{"q": {"_id": i}, "u": {k: value(r) for k in r.sample(NAMES, 4)}}]})
        b("read", doors(r, ids[-6:]))
    b("all", {"find": "l", "sort": {"_id": 1}}); return b.report()
if __name__ == "__main__": sys.exit(1 if main(int(sys.argv[1]) if len(sys.argv) > 1 else 1, float(sys.argv[2]) if len(sys.argv) > 2 else 40) else 0)
