#!/usr/bin/env python3
"""Sorts, groups and other stages that do not fit in memory. Sorts must answer what Python's sort does, the others what they answer
without the disk, to the last digit, and nothing may stay behind on disk.
usage: spill.py <server binary> <free port> [seed]    Build the server with --features tiny-segments: 1 MB is much for a sort then."""
import os, random, sys
import bson
from pymongo.errors import OperationFailure, PyMongoError
sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
from common.servers import Server

exe, port, seed = sys.argv[1], int(sys.argv[2]), int(sys.argv[3]) if len(sys.argv) > 3 else random.randrange(1 << 30)
R = random.Random(seed); s = Server(exe, port=port)
def files(): return {f for f in os.listdir(s.dir) if f.startswith("sort-")}
def held(): return [l for l in (os.readlink(f"/proc/{s.p.pid}/fd/{f}") for f in os.listdir(f"/proc/{s.p.pid}/fd")) if "deleted" in l and s.dir in l]

def key(): return R.choice([None, R.randrange(3000), float(R.randrange(3000)), str(R.randrange(3000)), "sS"[R.randrange(2)] + str(R.randrange(900)), [R.randrange(60), R.randrange(60)], {"a": R.randrange(3000)}, float("nan"), bson.Decimal128(str(R.randrange(3000)))])
def grouped(i): return {"_id": i, "v": R.choice([None, R.randrange(1000), R.random() * 10 ** R.randrange(-9, 9), bson.Int64(1 << 60), bson.Decimal128("0.1"), "s%d" % R.randrange(99)]), "n": R.randrange(1000), "a": [R.randrange(9)] * R.randrange(3), "x": R.random() * 1e9, "p": "z" * R.randrange(300), "t": R.choice(["one", "one two", "two one one"]), **({"k": key()} if R.random() < .95 else {})}
JS = {"$accumulator": {"init": "function() { return {n: 0, last: null} }", "accumulate": "function(s, v) { return {n: s.n + 1, last: v} }", "accumulateArgs": ["$n"], "merge": "function(a, b) { throw 'not asked for' }", "lang": "js"}}
ACCS = [{"$first": "$v"}, {"$last": "$v"}, {"$push": "$n"}, {"$push": {"p": "$p", "i": "$_id"}}, {"$push": "$nothing"}, {"$addToSet": "$n"}, {"$setUnion": "$a"}, {"$concatArrays": "$a"}, {"$sum": "$v"}, {"$sum": "$x"}, {"$avg": "$v"}, {"$avg": "$x"}, {"$min": "$v"}, {"$max": "$v"},
        {"$stdDevPop": "$x"}, {"$stdDevSamp": "$n"}, {"$firstN": {"input": "$n", "n": 3}}, {"$lastN": {"input": "$p", "n": 2}}, {"$minN": {"input": "$v", "n": 2}}, {"$maxN": {"input": "$n", "n": 4}}, {"$top": {"output": "$_id", "sortBy": {"n": 1}}}, {"$topN": {"n": 3, "output": ["$p", "$n"], "sortBy": {"n": -1, "v": 1}}},
        {"$bottom": {"output": "$v", "sortBy": {"n": 1}}}, {"$bottomN": {"n": 2, "output": "$_id", "sortBy": {"v": 1}}}, {"$mergeObjects": {"a": "$n", "b": "$v"}}, {"$count": {}}, {"$median": {"input": "$x", "method": "approximate"}}, {"$percentile": {"input": "$x", "p": [.1, .99], "method": "approximate"}},
        {"$first": "$$ROOT"}, {"$first": {"$divide": [1, "$n"]}}, {"$sum": {"$divide": [1, "$n"]}}, {"$min": {"$meta": "textScore"}}, JS]
def one(p, disk, **more):
    """The groups in the order of their keys, each as its bytes, or the error."""
    try: return sorted(bytes(d.raw) for d in raw.aggregate(p, allowDiskUse=disk, **more))
    except OperationFailure as e: return e.code, e.details["errmsg"]
def groups(rounds):
    keys = ["$k", {"a": "$k"}, {"a": "$n", "b": "$v"}, {"$mod": ["$_id", 9000]}, {"$mod": ["$_id", 7]}, "$_id", "$p", None]
    seen = {"on disk": 0, "refused": 0}; many = [grouped(i) for i in range(20000)]; c.t.g.insert_many(many); c.t.g.create_index([("t", "text")]); c.t.g.create_index([("n", 1), ("_id", 1)]); c.t.command("profile", 2)
    def both(p, **more):
        a = one(p, True, **more); seen["on disk"] += bool(c.t["system.profile"].find_one({"op": "command", "command.aggregate": "g"}, sort=[("$natural", -1)]).get("usedDisk"))
        b = one(p, False, **more); assert a == b, (p, more, "with and without the disk", str(a)[:300], str(b)[:300]); seen["refused"] += isinstance(a, tuple); return a
    # every accumulator in groups that only have to wait, and in groups that go on growing after they went to disk
    for a in ACCS:
        for k in ("$_id", {"$mod": ["$_id", 3000]}): both([{"$match": {"$text": {"$search": "one"}, "n": {"$gt": 0}}}, {"$group": {"_id": k, "a": a, "q": {"$push": {"p": "$p"}}}}])
    for _ in range(rounds):
        p = [{"$match": {"$text": {"$search": "one"}, "n": {"$gte": R.choice([0, 1, 1, 1, 400])}}}]
        accs = ACCS
        if R.random() < .3: d = R.choice([1, -1]); p = [{"$match": {"n": p[0]["$match"]["n"]}}, {"$sort": {"n": d, "_id": d}}]; accs = [a for a in ACCS if "$meta" not in str(a)]  # an index has this order
        if R.random() < .3: p.append({"$set": {"n": {"$add": ["$n", 1]}, "w": {"$multiply": ["$n", 2]}}})
        if R.random() < .2: p.append({"$unwind": {"path": "$a", "preserveNullAndEmptyArrays": True}})
        g = {"$group": {"_id": R.choice(keys), **{f"f{i}": a for i, a in enumerate(R.sample(accs, R.randrange(1, 5)))}}}
        p.append({"$facet": {"x": [{"$group": {"_id": R.choice(keys[3:5]), "n": {"$push": "$x"}}}, {"$sort": {"_id": 1}}], "y": [{"$group": {"_id": "$_id", "n": {"$sum": "$x"}}}, {"$sort": {"n": 1, "_id": 1}}, {"$limit": 9}]}} if R.random() < .1 else g)
        both(p, **({"collation": {"locale": "en", "strength": 2}} if accs is ACCS and R.random() < .2 else {}))
    # a key that is another one each time it is computed
    d = list(c.t.g.aggregate([{"$group": {"_id": {"$floor": {"$multiply": [{"$rand": {}}, 9000]}}, "i": {"$push": "$_id"}, "p": {"$push": "$p"}}}])); assert len({x["_id"] for x in d}) == len(d) and sorted(i for x in d for i in x["i"]) == list(range(20000)), "$rand"
    # few of many groups are asked for, and a cursor reads the rest a few at a time
    assert len(list(c.t.g.aggregate([{"$group": {"_id": "$_id", "p": {"$push": "$p"}}}, {"$limit": 15000}], batchSize=1000))) == 15000, "$limit"
    c.t.command("profile", 0); assert seen["on disk"] > len(ACCS) and seen["refused"] < rounds, seen; return seen
def used_disk(coll): return bool(c.t["system.profile"].find_one({"op": "command", "command.aggregate": coll}, sort=[("$natural", -1)]).get("usedDisk"))
FUNCTIONS = [{"$sum": "$x", "window": {"documents": ["unbounded", "current"]}}, {"$avg": "$n", "window": {"documents": [-3, 5]}}, {"$push": "$n", "window": {"documents": [-2, 1]}}, {"$sum": "$n", "window": {"range": [-40, 25]}}, {"$min": "$x", "window": {"range": [-200, "current"]}}, {"$max": "$n"}, {"$count": {}},
             {"$first": "$p", "window": {"documents": [-2, 2]}}, {"$last": "$_id"}, {"$shift": {"output": "$x", "by": -1}}, {"$shift": {"output": "$n", "by": 700, "default": "none"}}, {"$documentNumber": {}}, {"$rank": {}}, {"$denseRank": {}}, {"$locf": "$v"}, {"$linearFill": "$h"}, {"$expMovingAvg": {"input": "$n", "N": 5}},
             {"$expMovingAvg": {"input": "$d", "alpha": 0.3}}, {"$derivative": {"input": "$x", }, "window": {"documents": [-1, 0]}}, {"$integral": {"input": "$n"}, "window": {"range": [-90, 0]}}, {"$addToSet": "$q", "window": {"documents": [-9, 0]}}, {"$topN": {"n": 2, "output": "$_id", "sortBy": {"x": 1}}, "window": {"documents": [-9, 9]}}, {"$sum": {"$meta": "textScore"}, "window": {"documents": [-1, 0]}}]
def holding(rounds):
    """Stages that hold all documents: with the disk and without, and $sample as it must be."""
    n, order = 16000, list(range(16000)); R.shuffle(order)
    c.t.w.insert_many([{"_id": i, "o": i * 3 + (i % 2), "d": bson.Decimal128("0.5") if i % 5 == 0 else i, "h": i if i % 7 == 0 else None, "q": i % 4, "t": R.choice(["one", "one two", "one one two"]), **{k: v for k, v in grouped(i).items() if k in ("v", "n", "x", "p", "k") and not (k == "k" and isinstance(v, list))}} for i in order]); c.t.w.create_index([("t", "text")]); c.t.command("profile", 2)
    first = {"$match": {"$text": {"$search": "one"}}}; parts = [None, "$k", {"$mod": ["$_id", 3]}, {"$mod": ["$_id", 4000]}, "$_id", "$nothing", "all", {"a": "$q"}]
    seen = {"windows": 0, "on disk": 0, "buckets": 0}
    def same(p):
        def run(disk):
            try: return [bytes(d.raw) for d in c.t.get_collection("w", codec_options=raw.codec_options).aggregate(p, allowDiskUse=disk)]
            except OperationFailure as e: return e.code, e.details["errmsg"]
        a = run(True); disk = used_disk("w"); b = run(False); assert not used_disk("w") and a == b, (p, "with and without the disk", next(((x, y) for x, y in zip(a, b) if x != y), (len(a), len(b)))); seen["on disk"] += disk; return a, disk
    jobs = [(f, k) for f in FUNCTIONS for k in (None, {"$mod": ["$_id", 90]})] + [(None, None)] * rounds
    for f, k in jobs:
        fs = [f] if f else R.sample(FUNCTIONS, R.randrange(1, 4)); k = k if f else R.choice(parts)
        p = [first, {"$setWindowFields": {**({"partitionBy": k} if k is not None else {}), "sortBy": {"o": 1 if any("range" in str(x) or "Fill" in str(x) for x in fs) else R.choice([1, -1])}, "output": {f"f{i}": x for i, x in enumerate(fs)}}}]
        if R.random() < .2: p.append({"$limit": R.randrange(1, 9000)})
        a, disk = same(p); assert disk or isinstance(a, tuple), ("not on disk", p, str(a)[:300]); seen["windows"] += not isinstance(a, tuple)
    for k in (None, "$q", {"$mod": ["$_id", 50]}): same([{"$fill": {**({"partitionBy": {"k": k}} if k else {}), "sortBy": {"o": 1}, "output": {"h": {"method": "linear"}, "v": {"method": "locf"}, "k": {"value": 0}}}}])
    # (of equal values of two types, 1 and 1.0, either one can be the end of a bucket, so there are none here)
    for _ in range(rounds):
        by, more = R.choice([("$p", {}), ("$n", {}), ("$nothing", {}), ("$x", {}), ("$n", {"granularity": R.choice(["R5", "1-2-5", "POWERSOF2"])}), ({"$mod": ["$n", 3]}, {})]); out = R.choice([None, {"c": {"$sum": 1}, "s": {"$sum": "$x"}, "l": {"$last": "$p"}}, {"w": {"$push": "$$ROOT"}}, {"m": {"$max": {"$meta": "textScore"}}, "i": {"$push": "$_id"}}])
        a, _ = same([first, {"$bucketAuto": {"groupBy": by, "buckets": R.choice([1, 3, 20, 3000]), **({"output": out} if out else {}), **more}}]); seen["buckets"] += not isinstance(a, tuple)
    # a lock is held while the stage takes the documents straight from the collection, and none behind an $unwind
    for before in ([], [{"$unwind": {"path": "$p", "preserveNullAndEmptyArrays": True}}]):
        for size in (1, 9000, n, 3 * n):
            for disk in (True, False): d = [x["_id"] for x in c.t.w.aggregate([*before, {"$sample": {"size": size}}], allowDiskUse=disk)]; assert len(set(d)) == len(d) == min(n, size) and (size < 9 or d != sorted(d)), ("$sample", size, len(d))
    assert len(list(c.t.w.aggregate([{"$unwind": "$p"}, {"$sample": {"size": n}}]))) == n and used_disk("w"), "$sample on disk"
    c.t.command("profile", 0); return seen
c = s.client(); raw = c.t.get_collection("g", codec_options=bson.codec_options.CodecOptions(document_class=bson.raw_bson.RawBSONDocument))
try:
    held_too = holding(60); seen = groups(120)
    # keys repeat, so that the order of equal ones shows, and a few documents are larger than the buffer of a run
    docs = [{"_id": i, "k": R.randrange(9000), "s": "x" * R.choice([0, 5, 60, R.randrange(900)]), "a": [1, 2]} for i in range(60000)]
    for i in R.sample(range(len(docs)), 12): docs[i]["s"] = "y" * 700_000
    c.t.c.insert_many(docs); n = 0
    for down in (1, -1):
        by = sorted(docs, key=lambda d: (d["k"] * down, d["_id"]))
        assert list(c.t.c.find().sort([("k", down), ("_id", 1)])) == by, "find"
        for skip, limit in ((0, 0), (R.randrange(60000), 0), (R.randrange(9000), R.randrange(1, 50000)), (59990, 100)):
            want = [d["_id"] for d in by[skip:skip + limit if limit else None]]
            assert [d["_id"] for d in c.t.c.find({}, {"_id": 1}).sort([("k", down), ("_id", 1)]).skip(skip).limit(limit)] == want, ("find", skip, limit)
            # after $unwind the stage sorts whole documents
            stages = [{"$unwind": "$a"}, {"$match": {"a": 2}}, {"$set": {"q": {"$add": ["$k", 1]}}}, {"$sort": {"q": down, "_id": 1}}, {"$skip": skip}, *([{"$limit": limit}] if limit else []), {"$project": {"n": {"$strLenCP": "$s"}}}]
            assert [(d["_id"], d["n"]) for d in c.t.c.aggregate(stages)] == [(d["_id"], len(d["s"])) for d in by[skip:skip + limit if limit else None]], ("aggregate", skip, limit)
            n += 2
        # the same without a stage that has the documents set aside for it, and behind a $group
        assert [d["_id"] for d in c.t.c.aggregate([{"$set": {"q": {"$add": ["$k", 1]}}}, {"$sort": {"q": down, "_id": 1}}, {"$project": {"_id": 1}}])] == [d["_id"] for d in by], "$set, $sort"
        assert [d["_id"] for d in c.t.c.aggregate([{"$group": {"_id": "$_id", "k": {"$first": "$k"}}}, {"$sort": {"k": down, "_id": 1}}])] == [d["_id"] for d in by], "$group, $sort"
        # equal keys come out in the order they went in
        assert [d["_id"] for d in c.t.c.aggregate([{"$unwind": "$a"}, {"$match": {"a": 1}}, {"$set": {"q": {"$add": ["$k", 1]}}}, {"$sort": {"q": down}}, {"$project": {"_id": 1}}])] == [d["_id"] for d in by], "equal keys"
    try: list(c.t.c.find({}, {"_id": 1}).sort("k", 1).allow_disk_use(False)); assert False, "allowDiskUse: false went to disk"
    except OperationFailure as e: assert e.code == 292, e
    x = c.t.command("explain", {"find": "c", "sort": {"k": 1}}, verbosity="executionStats"); assert "'usedDisk': True" in str(x), x
    x = c.t.command("explain", {"find": "c", "sort": {"k": 1}, "limit": 5}, verbosity="executionStats"); assert "'usedDisk': False" in str(x), x
    for i in range(40):
        try: list(c.t.c.find({}, {"_id": 1}).sort("k", 1).max_time_ms(R.randrange(1, 60)) if i % 2 else c.t.c.aggregate([{"$group": {"_id": "$_id", "s": {"$push": "$s"}}}], maxTimeMS=R.randrange(1, 90)))
        except PyMongoError as e: assert getattr(e, "code", 0) == 50, e
    assert not files() and not held(), (files(), held())
    c.close(); s.kill(); s.start(); c = s.client(); assert not files() and c.t.c.count_documents({}) == 60000
    s.finish()
    print(f"spill: OK, {n} sorts with limits, groups {seen}, others {held_too}, seed {seed}")
except BaseException: print("seed", seed, s.log()[-800:]); raise
