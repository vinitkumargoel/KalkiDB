"""The differences that the workflow engine found, each alone: python3 repro.py <kalki|mongo> [case ...] [--kalkidb <binary>] [--mongod <binary>]
Each case starts its own server, prints what it saw, and says OK or BUG."""
import argparse, os, signal, sys, tempfile, threading, time
import pymongo
from bson.son import SON
from pymongo import ReadPreference
from pymongo.write_concern import WriteConcern
from servers import Cluster

HERE = os.path.dirname(os.path.abspath(__file__))
a = argparse.ArgumentParser(); a.add_argument("db", choices=["kalki", "mongo"]); a.add_argument("cases", nargs="*")
a.add_argument("--kalkidb", default=f"{HERE}/../../../target/release/kalkidb"); a.add_argument("--mongod", default="mongod"); a.add_argument("--mongos", default="mongos"); a.add_argument("--port", type=int, default=27900)
o = a.parse_args()
cluster = lambda topo: Cluster(o.db, topo, tempfile.mkdtemp(prefix="repro-"), o.port, {"kalki": o.kalkidb, "mongo": o.mongod, "router": o.mongos})
bad = 0
def verdict(name, ok, text):
    global bad; bad += not ok; print(f"{'OK ' if ok else 'BUG'} {name}: {text}", flush=True)

class Writer(threading.Thread):
    def __init__(self, coll): super().__init__(daemon=True); self.c, self.go = coll, True; self.start()
    def run(self):
        while self.go:
            try: self.c.update_one({"_id": 0}, {"$inc": {"n": 1}})
            except pymongo.errors.PyMongoError: time.sleep(0.05)

def timed(f, n, secs):
    out, errors, end = [], [], time.time() + secs
    while len(out) < n and time.time() < end:
        t = time.time()
        try: f()
        except pymongo.errors.PyMongoError as e: errors.append(f"{getattr(e, 'code', '')} {str(e)[:60]}")
        out.append(time.time() - t)
    return out, errors

def secondary_report():
    """An aggregate that only reads, on a secondary, while somebody writes on the primary."""
    k = cluster("set"); c = pymongo.MongoClient(k.uri); c.t.steps.insert_many([{"_id": i, "k": i % 6, "n": 0} for i in range(3000)]); time.sleep(1)
    h, p = sorted(c.secondaries)[0]; t = pymongo.MongoClient(h, p, directConnection=True).t.get_collection("steps", read_preference=ReadPreference.SECONDARY)
    w = Writer(c.t.steps)
    out, errors = timed(lambda: list(t.aggregate([{"$match": {"k": 1}}, {"$count": "n"}])), 300, 25)
    w.go = False; k.stop()
    verdict("secondary_report", max(out) < 1 and not errors, f"{len(out)} reads in {sum(out):.1f} s, slowest {max(out):.2f} s, errors {errors[:2]}")

def primary_report():
    """The same on the primary, with w: 1 writes, while the secondaries stand still for 1.2 seconds."""
    k = cluster("set"); c = pymongo.MongoClient(k.uri); c.t.steps.insert_many([{"_id": i, "k": i % 6, "n": 0} for i in range(3000)]); time.sleep(1)
    w = Writer(c.t.get_collection("steps", write_concern=WriteConcern(1))); f = lambda: list(c.t.steps.aggregate([{"$match": {"k": 1}}, {"$count": "n"}])); g = lambda: list(c.t.steps.find({"k": 1}))
    p = k.primary(); others = [s for s in k.data if s is not p]
    for s in others: s.signal(signal.SIGSTOP)
    threading.Timer(1.2, lambda: [s.signal(signal.SIGCONT) for s in others]).start()
    time.sleep(0.1); find, _ = timed(g, 20, 0.4); agg, _ = timed(f, 20, 0.6)
    time.sleep(1); w.go = False; k.stop()
    verdict("primary_report", max(agg) < 0.3, f"while secondaries are frozen: slowest find {max(find) * 1000:.0f} ms, slowest aggregate {max(agg) * 1000:.0f} ms")

def two_matches():
    """$unwind, a $match on the list, a $match on an indexed field: does the second one reach the index?"""
    k = cluster("single"); c = pymongo.MongoClient(k.uri).t
    c.steps.insert_many([{"_id": i, "r": i % 1000, "log": [{"ms": j * i % 500} for j in range(4)]} for i in range(20000)]); c.steps.create_index("r"); c.runs.insert_many([{"_id": i} for i in range(200)])
    c.command({"create": "slow", "viewOn": "steps", "pipeline": [{"$unwind": "$log"}, {"$match": {"log.ms": {"$gt": 200}}}]})
    best = lambda f: min(timed(f, 3, 30)[0]) * 1000
    one = best(lambda: list(c.steps.aggregate([{"$unwind": "$log"}, {"$match": {"log.ms": {"$gt": 200}, "r": 5}}])))
    two = best(lambda: list(c.steps.aggregate([{"$unwind": "$log"}, {"$match": {"log.ms": {"$gt": 200}}}, {"$match": {"r": 5}}])))
    look = best(lambda: list(c.runs.aggregate([{"$lookup": {"from": "slow", "localField": "_id", "foreignField": "r", "as": "s"}}])))
    n = c.command("explain", {"aggregate": "steps", "pipeline": [{"$unwind": "$log"}, {"$match": {"log.ms": {"$gt": 200}}}, {"$match": {"r": 5}}], "cursor": {}}, verbosity="queryPlanner"); k.stop()
    verdict("two_matches", "IXSCAN" in str(n), f"one $match {one:.1f} ms, the same in two {two:.1f} ms, $lookup of 200 runs in such a view {look:.0f} ms; index used: {'IXSCAN' in str(n)}")

def change_events():
    """What a change stream says of $rename, and of a pipeline update that changes most of a document."""
    k = cluster("single"); c = pymongo.MongoClient(k.uri).t.steps
    def event(doc, u):
        c.delete_many({}); c.insert_one(doc)
        with c.watch(max_await_time_ms=200) as s:
            c.update_one({"_id": doc["_id"]}, u)
            for _ in range(20):
                if e := s.try_next(): return e
    e = event({"_id": 1, "b": 1, "a": 2}, {"$rename": {"a": "z", "b": "y"}}); r = e["updateDescription"]["removedFields"]
    verdict("change_events, $rename", r == ["b", "a"], f"removedFields {r} (MongoDB: in the order of the document, ['b', 'a'])")
    types = {n: event({"_id": "x" * n, "a": 1, "b": 2, "c": 3}, [{"$replaceWith": {"$mergeObjects": [{"k": 1}, "$$ROOT"]}}])["operationType"] for n in (1, 10, 13, 14, 20, 60)}
    k.stop(); verdict("change_events, pipeline", set(types.values()) == {"replace"}, f"a field put in front of all others, by the length of _id: {types} (MongoDB: always replace)")

CASES = {f.__name__: f for f in (secondary_report, primary_report, two_matches, change_events)}
for n in o.cases or CASES: CASES[n]()
sys.exit(bool(bad))
