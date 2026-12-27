#!/usr/bin/env python3
"""Sorts and groups that do not fit in memory. Sorts must answer what Python's sort does, groups what they answer without the
disk, to the last digit, and nothing may stay behind on disk.
usage: spill.py <server binary> <free port> [seed]    Build the server with --features tiny-segments: 1 MB is much for a sort then."""
import os, random, shutil, signal, subprocess, sys, tempfile, time
import bson, pymongo
from pymongo.errors import OperationFailure, PyMongoError

exe, port, seed = sys.argv[1], int(sys.argv[2]), int(sys.argv[3]) if len(sys.argv) > 3 else random.randrange(1 << 30)
R = random.Random(seed); data = tempfile.mkdtemp(prefix="spill"); log = open(data + ".log", "w+")
def start():
    p = subprocess.Popen([exe, "--port", str(port), "--dbpath", data], stdout=log, stderr=log)
    c = pymongo.MongoClient("127.0.0.1", port, directConnection=True, retryReads=False, serverSelectionTimeoutMS=15000); c.admin.command("ping"); return p, c
def files(): return {f for f in os.listdir(data) if f.startswith("sort-")}
def held(p): return [l for l in (os.readlink(f"/proc/{p.pid}/fd/{f}") for f in os.listdir(f"/proc/{p.pid}/fd")) if "deleted" in l and data in l]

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
p, c = start(); raw = c.t.get_collection("g", codec_options=bson.codec_options.CodecOptions(document_class=bson.raw_bson.RawBSONDocument))
try:
    seen = groups(120)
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
    assert not files() and not held(p), (files(), held(p))
    c.close(); p.send_signal(signal.SIGKILL); p.wait(); p, c = start(); assert not files() and c.t.c.count_documents({}) == 60000
    log.flush(); log.seek(0); assert "panicked" not in log.read()
    print(f"spill: OK, {n} sorts with limits, groups {seen}, seed {seed}")
except BaseException: print("seed", seed); log.seek(0); print(log.read()[-800:]); raise
finally: p.kill(); p.wait(); shutil.rmtree(data)
