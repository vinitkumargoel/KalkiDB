#!/usr/bin/env python3
"""Sorts that do not fit in memory: the answers must be those of Python's sort, and nothing may stay behind on disk.
usage: spill.py <server binary> <free port> [seed]    Build the server with --features tiny-segments: 1 MB is much for a sort then."""
import os, random, shutil, signal, subprocess, sys, tempfile, time
import pymongo
from pymongo.errors import OperationFailure, PyMongoError

exe, port, seed = sys.argv[1], int(sys.argv[2]), int(sys.argv[3]) if len(sys.argv) > 3 else random.randrange(1 << 30)
R = random.Random(seed); data = tempfile.mkdtemp(prefix="spill"); log = open(data + ".log", "w+")
def start():
    p = subprocess.Popen([exe, "--port", str(port), "--dbpath", data], stdout=log, stderr=log)
    c = pymongo.MongoClient("127.0.0.1", port, directConnection=True, retryReads=False, serverSelectionTimeoutMS=15000); c.admin.command("ping"); return p, c
def files(): return {f for f in os.listdir(data) if f.startswith("sort-")}
def held(p): return [l for l in (os.readlink(f"/proc/{p.pid}/fd/{f}") for f in os.listdir(f"/proc/{p.pid}/fd")) if "deleted" in l and data in l]
p, c = start()
try:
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
    for _ in range(20):
        try: list(c.t.c.find({}, {"_id": 1}).sort("k", 1).max_time_ms(R.randrange(1, 60)))
        except PyMongoError as e: assert getattr(e, "code", 0) == 50, e
    assert not files() and not held(p), (files(), held(p))
    c.close(); p.send_signal(signal.SIGKILL); p.wait(); p, c = start(); assert not files() and c.t.c.count_documents({}) == 60000
    log.flush(); log.seek(0); assert "panicked" not in log.read()
    print(f"spill: OK, {n} sorts with limits, seed {seed}")
except BaseException: print("seed", seed); log.seek(0); print(log.read()[-800:]); raise
finally: p.kill(); p.wait(); shutil.rmtree(data)
