"""Situations of a ticket sale, one by one, on KalkiDB and MongoDB: what each answers, side by side. python probes.py [part of a name]"""
import os, sys, threading, time, uuid
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "repro"))
from both import start, servers
import bson, pymongo
from bson.binary import Binary
from bson.int64 import Int64
from pymongo.errors import PyMongoError
from pymongo.read_concern import ReadConcern
from pymongo.write_concern import WriteConcern

HIDE = {"$clusterTime", "operationTime", "opTime", "electionId", "atClusterTime", "cursorsClosed", "recoveryToken"}
def clean(x):
    if isinstance(x, dict): return {k: clean(v) for k, v in x.items() if k not in HIDE}
    if isinstance(x, (list, tuple)): return [clean(v) for v in x]
    return round(x, 6) if isinstance(x, float) else x
def tell(f):
    try: return clean(f())
    except PyMongoError as e:
        d = getattr(e, "details", None) or {}
        w = (d.get("writeErrors") or [{}])[0]
        return f"{type(e).__name__} {w.get('code', d.get('code'))} {d.get('codeName', '')} {sorted(e._error_labels) or ''} {(w.get('errmsg') or d.get('errmsg') or str(e))[:170]}"
def ids(x):
    import re; return re.sub(r"ObjectId\('\w+'\)", "ObjectId", re.sub(r"[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}", "uuid", str(x)))
class Raw:
    """Commands as they are, with a session and a number of our own, so that they can be sent twice."""
    def __init__(self, c): self.c, self.id, self.n = c, {"id": Binary(uuid.uuid4().bytes, 4)}, 0
    def next(self): self.n += 1; return self
    def __call__(self, cmd, db="box", **more):
        from raw import send
        return clean({k: v for k, v in send(self.c.PORT, db, {**cmd, "lsid": self.id, "txnNumber": Int64(self.n), **more}).items() if k != "errorLabels"} )
PROBES = []
def probe(f): PROBES.append(f); return f
def later(f):
    r = {}; t0 = time.time()
    def go(): r["is"] = tell(f); r["after"] = time.time() - t0
    t = threading.Thread(target=go); t.start(); r["wait"] = lambda s=30: (t.join(s), "still waiting" if t.is_alive() else r["is"])[1]; return r

@probe
def writes_sent_again_after_a_kill(v):
    c = v.c; db = c.box; db.seats.insert_many([{"_id": i, "v": 0} for i in range(6)]); s = Raw(c); cmds = [
        {"insert": "seats", "documents": [{"_id": 100}, {"_id": 101}]}, {"update": "seats", "updates": [{"q": {"_id": 0}, "u": {"$inc": {"v": 1}}}, {"q": {"_id": 1}, "u": {"$inc": {"v": 1}}}]},
        {"findAndModify": "seats", "query": {"_id": 2}, "update": {"$inc": {"v": 1}}, "new": True}, {"findAndModify": "seats", "query": {"_id": 3}, "update": {"$inc": {"v": 1}}}, {"findAndModify": "seats", "query": {"_id": 4}, "remove": True},
        {"update": "seats", "updates": [{"q": {"k": 7}, "u": {"$set": {"v": 1}}, "upsert": True}]}, {"delete": "seats", "deletes": [{"q": {"_id": 5}, "limit": 1}]}]
    all = []
    for x in cmds: r = Raw(c).next(); all.append((x, r, r(x, writeConcern={"w": "majority"})))
    v.kill()
    for x, r, first in all: r.c = v.c; again = r(x, writeConcern={"w": "majority"}); yield f"{list(x)[0]} {x.get('new', '')}{x.get('remove', '')}", "same answer" if str(first) == str(again) else [ids(first), ids(again)]
    yield "stored", [str(d.get("_id"))[:3] + ":" + str(d.get("v")) for d in v.c.box.seats.find().sort("_id", 1)][:6], v.c.box.seats.count_documents({})

@probe
def commit_sent_again_after_a_kill(v):
    s = Raw(v.c); v.c.box.create_collection("orders"); s.next(); yield "in", s({"insert": "orders", "documents": [{"_id": 1}], "startTransaction": True, "autocommit": False})
    yield "commit", s({"commitTransaction": 1, "autocommit": False, "writeConcern": {"w": "majority"}}, "admin")
    t = Raw(v.c); t.next(); t({"insert": "orders", "documents": [{"_id": 2}], "startTransaction": True, "autocommit": False})
    v.kill(); s.c = t.c = v.c
    yield "again", s({"commitTransaction": 1, "autocommit": False, "writeConcern": {"w": "majority"}}, "admin"); yield "abort of a committed one", s({"abortTransaction": 1, "autocommit": False}, "admin")
    yield "an open one is gone", t({"commitTransaction": 1, "autocommit": False}, "admin"); yield "a statement of it", t({"insert": "orders", "documents": [{"_id": 3}], "autocommit": False})
    yield "stored", v.c.box.orders.count_documents({})

@probe
def a_write_that_waits_for_a_transaction(v):
    db = v.c.box; db.seats.insert_one({"_id": 1, "v": 0, "status": "free"})
    for end in ("commit", "abort"):
        s = v.c.start_session(); s.start_transaction(); db.seats.update_one({"_id": 1}, {"$set": {"status": end}, "$inc": {"v": 10}}, session=s)
        r = later(lambda: db.seats.update_one({"_id": 1, "status": "free"}, {"$inc": {"v": 1}}).raw_result); f = later(lambda: db.seats.find_one_and_update({"_id": 1}, {"$inc": {"v": 100}}, return_document=True)); time.sleep(.4)
        yield f"{end}: waits", r["wait"](0), f["wait"](0); (s.commit_transaction if end == "commit" else s.abort_transaction)(); s.end_session()
        r["wait"](); f["wait"](); yield f"{end}: stored", db.seats.find_one(); db.seats.update_one({}, {"$set": {"v": 0, "status": "free"}})

@probe
def the_customer_hangs_up_while_waiting(v):
    import socket; from raw import message
    db = v.c.box; db.seats.insert_many([{"_id": i, "v": 0} for i in range(5)]); s = v.c.start_session(); s.start_transaction(); db.seats.update_many({}, {"$inc": {"v": 10}}, session=s)
    for i, cmd in enumerate([{"update": "seats", "updates": [{"q": {"_id": 0}, "u": {"$inc": {"v": 1}}}]}, {"findAndModify": "seats", "query": {"_id": 1}, "update": {"$inc": {"v": 1}}}, {"delete": "seats", "deletes": [{"q": {"_id": 2}, "limit": 1}]}, {"update": "seats", "updates": [{"q": {"_id": {"$gte": 3}}, "u": {"$inc": {"v": 1}}, "multi": True}]}]):
        k = socket.create_connection(("127.0.0.1", v.c.PORT)); k.sendall(message("box", cmd)); time.sleep(.2); k.close()
    time.sleep(1.5); s.commit_transaction(); time.sleep(.7); yield "stored", list(db.seats.find().sort("_id", 1))

@probe
def a_transaction_runs_out(v):
    v.c.admin.command("setParameter", 1, transactionLifetimeLimitSeconds=1); db = v.c.box; db.seats.insert_one({"_id": 1, "v": 0}); s = v.c.start_session(); s.start_transaction(); db.seats.update_one({"_id": 1}, {"$inc": {"v": 1}}, session=s)
    r = later(lambda: db.seats.update_one({"_id": 1}, {"$inc": {"v": 10}}).raw_result); yield "the one that waited", r["wait"](8); yield "waited 1 to 4 s", 0.7 < r["after"] < 4
    yield "next statement", tell(lambda: db.seats.find_one({}, session=s)); yield "stored", db.seats.find_one()
    s = v.c.start_session(); s.start_transaction(); db.seats.update_one({"_id": 1}, {"$inc": {"v": 1}}, session=s); time.sleep(3); yield "commit too late", tell(s.commit_transaction)

@probe
def many_upserts_of_one_key(v):
    db = v.c.box; db.jobs.create_index("dedupe", unique=True); out = []
    def go(n):
        for i in range(150):
            try: db.jobs.update_one({"dedupe": i}, {"$setOnInsert": {"by": n}, "$inc": {"tries": 1}}, upsert=True)
            except PyMongoError as e: out.append(tell(lambda: (_ for _ in ()).throw(e)))
    t = [threading.Thread(target=go, args=(n,)) for n in range(24)]; [x.start() for x in t]; [x.join() for x in t]
    yield "errors", len(out), sorted(set(out))[:2]; yield "documents", db.jobs.count_documents({}); yield "tries", list(db.jobs.aggregate([{"$group": {"_id": None, "n": {"$sum": "$tries"}}}]))

@probe
def workers_take_jobs_from_one_queue(v):
    db = v.c.box; db.jobs.create_index([("state", 1), ("priority", -1), ("runAt", 1)]); N = 3000; db.jobs.insert_many([{"_id": i, "state": "ready", "priority": i % 3, "runAt": i} for i in range(N)]); got, early = [], []
    def go(n):
        while True:
            j = db.jobs.find_one_and_update({"state": "ready"}, {"$set": {"state": "running", "by": n}}, sort=[("priority", -1), ("runAt", 1)])
            if j: got.append(j["_id"])
            elif db.jobs.find_one({"state": "ready"}): early.append(1)
            else: return
    t = [threading.Thread(target=go, args=(n,)) for n in range(32)]; [x.start() for x in t]; [x.join() for x in t]
    yield "taken", len(got), "each once" if len(set(got)) == N else "TWICE"; yield "said empty while jobs were left", bool(early), "" 

@probe
def a_sale_seen_through_change_streams(v):
    db = v.c.box; db.create_collection("seats", changeStreamPreAndPostImages={"enabled": True}); db.create_collection("orders"); show = lambda e: clean({k: x for k, x in e.items() if k not in ("_id", "clusterTime", "wallTime", "lsid", "collectionUUID")})
    w = db.watch(full_document="updateLookup", full_document_before_change="whenAvailable", max_await_time_ms=300)
    with v.c.start_session() as s, s.start_transaction():
        db.seats.insert_many([{"_id": i, "log": [1, 2, 3], "a": {"b": 1}} for i in range(3)], session=s); db.seats.update_one({"_id": 0}, {"$push": {"log": {"$each": [], "$slice": 1}}, "$unset": {"a.b": 1}, "$set": {"c.d": 1}}, session=s); db.seats.update_one({"_id": 0}, {"$set": {"c.d": 2}}, session=s)
        db.orders.insert_one({"_id": 1}, session=s); db.seats.delete_one({"_id": 2}, session=s); db.seats.replace_one({"_id": 1}, {"z": 1}, session=s)
    ev = []
    while (e := w.try_next()): ev.append(e)
    for i, e in enumerate(ev): yield i, show(e)
    v.kill(); db = v.c.box
    for i in (0, 3, len(ev) - 1):
        w = db.watch(resume_after=ev[i]["_id"], max_await_time_ms=300); rest = []
        while (e := w.try_next()): rest.append(e)
        yield f"resumed after {i}", [x["operationType"] for x in rest], [x["_id"] for x in rest] == [x["_id"] for x in ev[i + 1:]]
    w = db.seats.watch([{"$match": {"operationType": {"$in": ["update", "drop", "rename", "invalidate"]}}}], max_await_time_ms=300); db.seats.update_many({}, [{"$set": {"n": {"$size": {"$ifNull": ["$log", []]}}}}]); db.seats.rename("places"); rest = []
    while w.alive and (e := w.try_next()): rest.append(e)
    yield "renamed", [show(e) for e in rest]; yield "resumed after invalidate", tell(lambda: db.seats.watch(resume_after=rest[-1]["_id"])._cursor is not None), tell(lambda: db.seats.watch(start_after=rest[-1]["_id"])._cursor is not None)

@probe
def changing_the_schema_during_a_sale(v):
    v.c.admin.command("setParameter", 1, maxTransactionLockRequestTimeoutMillis=50); db = v.c.box; db.seats.insert_many([{"_id": i, "k": i % 3} for i in range(9)])
    s = v.c.start_session(); s.start_transaction(); db.seats.update_one({"_id": 1}, {"$set": {"x": 1}}, session=s)
    r = {n: later(f) for n, f in {"index": lambda: db.command("createIndexes", "seats", indexes=[{"key": {"x": 1}, "name": "x"}], maxTimeMS=700), "collMod": lambda: db.command("collMod", "seats", validator={"k": {"$gte": 0}}, maxTimeMS=700), "drop": lambda: db.command("drop", "seats", maxTimeMS=700)}.items()}
    for n, x in r.items(): yield f"{n} beside an open transaction", x["wait"]()
    yield "transaction", tell(lambda: db.seats.update_one({"_id": 2}, {"$set": {"x": 1}}, session=s).raw_result), tell(s.commit_transaction)
    s.start_transaction(); db.other.insert_one({"_id": 1}); yield "read", tell(lambda: db.other.count_documents({}, session=s)); db.seats.create_index("late"); yield "a collection with an index made since", tell(lambda: db.seats.count_documents({}, session=s)); 
    if s.in_transaction: s.abort_transaction()
    s.start_transaction(read_concern=ReadConcern("snapshot")); yield "read", tell(lambda: db.other.count_documents({}, session=s)); db.create_collection("newer"); yield "a collection made since", tell(lambda: db.newer.insert_one({"_id": 1}, session=s).acknowledged)
    if s.in_transaction: s.abort_transaction()
    s.start_transaction(read_concern=ReadConcern("snapshot")); yield "read", tell(lambda: db.other.count_documents({}, session=s)); db.newer.drop(); yield "a collection dropped since", tell(lambda: db.newer.count_documents({}, session=s)); 
    if s.in_transaction: s.abort_transaction()
    s.start_transaction(); yield "made inside", tell(lambda: db.create_collection("inside", session=s).name), tell(lambda: db.inside.create_index("k", unique=True, session=s)), tell(lambda: db.inside.insert_many([{"k": 1}, {"k": 2}], session=s).acknowledged), tell(s.commit_transaction), db.inside.count_documents({})

@probe
def old_moments(v):
    db = v.c.box; db.seats.insert_many([{"_id": i, "s": "free"} for i in range(5)], ); t = v.c.admin.command("ping")["operationTime"]
    with v.c.start_session(snapshot=True) as s:
        yield "before", db.seats.count_documents({"s": "free"}, session=s); db.seats.update_many({"_id": {"$lt": 3}}, {"$set": {"s": "sold"}}); db.seats.delete_one({"_id": 4}); yield "after", db.seats.count_documents({"s": "free"}, session=s), len(list(db.seats.find({}, session=s))), db.seats.distinct("s", session=s)
        db.seats.create_index("s"); yield "after an index was made", tell(lambda: db.seats.count_documents({"s": "free"}, session=s))
    yield "at a time", tell(lambda: db.command("find", "seats", readConcern={"level": "snapshot", "atClusterTime": t})["cursor"]["firstBatch"])
    yield "in the future", tell(lambda: db.command("find", "seats", readConcern={"level": "snapshot", "atClusterTime": bson.Timestamp(t.time + 1000, 1)}))[:40]; yield "long ago", tell(lambda: db.command("find", "seats", readConcern={"level": "snapshot", "atClusterTime": bson.Timestamp(t.time - 4000, 1)}))[:40]

@probe
def what_the_operator_sees(v):
    db = v.c.box; db.seats.insert_one({"_id": 1}); s = v.c.start_session(); s.start_transaction(); db.seats.update_one({"_id": 1}, {"$set": {"x": 1}}, session=s); r = later(lambda: db.seats.update_one({"_id": 1}, {"$set": {"x": 2}}, comment="waits").raw_result); time.sleep(.5)
    ops = list(v.c.admin.aggregate([{"$currentOp": {"allUsers": True, "idleSessions": True}}])); idle = [o for o in ops if o.get("type") == "idleSession" and "transaction" in o]; busy = [o for o in ops if o.get("command", {}).get("comment") == "waits" or o.get("command", {}).get("q") == {"_id": 1}]
    yield "open transactions", len(idle), sorted(idle[0]["transaction"]) if idle else None; yield "waiting write", len(busy), [o.get("op") for o in busy], [o.get("ns") for o in busy]
    if busy: yield "killOp", tell(lambda: v.c.admin.command("killOp", 1, op=busy[0]["opid"])), r["wait"](3)
    t = v.c.admin.command("serverStatus")["transactions"]; yield "serverStatus", {k: int(t[k]) for k in ("currentActive", "currentInactive", "currentOpen", "totalStarted", "totalCommitted", "totalAborted")}
    v.c.admin.command("killSessions", [s.session_id]); yield "after killSessions", tell(lambda: db.seats.find_one({}, session=s)), tell(s.commit_transaction) if s.in_transaction else "", db.seats.find_one()

@probe
def holds_that_expire_by_themselves(v):
    v.c.admin.command("setParameter", 1, ttlMonitorSleepSecs=1); db = v.c.box; import datetime as D; now = D.datetime.now(D.timezone.utc); db.holds.create_index("until", expireAfterSeconds=0); db.holds.create_index("made", expireAfterSeconds=1, partialFilterExpression={"kind": "x"})
    db.holds.insert_many([{"_id": "past", "until": now}, {"_id": "future", "until": now + D.timedelta(hours=1)}, {"_id": "array", "until": [now + D.timedelta(hours=1), now]}, {"_id": "text", "until": "2020"}, {"_id": "none"}, {"_id": "partial", "made": now, "kind": "x"}, {"_id": "other", "made": now, "kind": "y"}, {"_id": "taken", "until": now + D.timedelta(seconds=1)}])
    s = v.c.start_session(); s.start_transaction(); db.holds.update_one({"_id": "taken"}, {"$set": {"until": now + D.timedelta(hours=1)}}, session=s); time.sleep(4); yield "left", sorted(d["_id"] for d in db.holds.find()); yield "kept in time", tell(s.commit_transaction); time.sleep(2); yield "left", sorted(d["_id"] for d in db.holds.find())

@probe
def merging_into_the_job_queue_beside_writers(v):
    db = v.c.box; db.jobs.create_index("dedupe", unique=True); db.orders.insert_many([{"_id": i, "n": i % 5} for i in range(2000)]); bad = []
    def go(): bad.append(tell(lambda: list(db.orders.aggregate([{"$project": {"_id": 0, "dedupe": {"$concat": ["v", {"$toString": "$_id"}]}, "c": {"$literal": 1}}}, {"$merge": {"into": "jobs", "on": "dedupe", "whenMatched": [{"$set": {"c": {"$add": ["$c", "$$new.c"]}}}], "whenNotMatched": "insert"}}]))))
    t = [threading.Thread(target=go) for _ in range(6)]; [x.start() for x in t]; [x.join() for x in t]
    yield "answers", sorted(map(str, bad)); yield "stored", list(db.jobs.aggregate([{"$group": {"_id": "$c", "n": {"$sum": 1}}}]))

@probe
def a_normal_stop_with_open_transactions(v):
    db = v.c.box; db.seats.insert_one({"_id": 1, "v": 0}); s = v.c.start_session(); s.start_transaction(); db.seats.update_one({"_id": 1}, {"$inc": {"v": 1}}, session=s); r = later(lambda: db.command("update", "seats", updates=[{"q": {"_id": 1}, "u": {"$inc": {"v": 10}}}])); time.sleep(.3)
    t = time.time(); v.p.terminate(); code = v.p.wait(60); yield "ended", code, "in time" if time.time() - t < 20 else f"slowly: {time.time() - t:.0f} s"; r["wait"](); v.again(); yield "stored", v.c.box.seats.find_one()

@probe
def small_differences(v):
    from raw import send
    db = v.c.box; db.seats.insert_many([{"_id": 1, "v": 0}, {"_id": 2, "v": 0}]); s = v.c.start_session(); s.start_transaction(); db.seats.update_one({"_id": 2}, {"$inc": {"v": 1}}, session=s)
    yield "fields of the answer when a write runs out of time", sorted(k for k in send(v.c.PORT, "box", {"update": "seats", "updates": [{"q": {"_id": 2}, "u": {"$inc": {"v": 1}}}], "maxTimeMS": 200}) if k not in HIDE)
    db.seats.delete_one({"_id": 1}, session=s); db.seats.insert_one({"_id": 1, "v": 5}, session=s)
    yield "insert of an _id that is there, and that an open transaction has deleted and put back", send(v.c.PORT, "box", {"insert": "seats", "documents": [{"_id": 1}], "maxTimeMS": 500}).get("codeName", "refused at once as a duplicate"); s.abort_transaction()

class Server:
    def __init__(self, kind): self.kind = kind; self.p, self.c = start(kind); self.c.PORT = self.p.port
    def again(self): self.p, self.c = start(self.kind, port=self.p.port, folder=self.p.folder); self.c.PORT = self.p.port
    def kill(self): self.p.kill(); self.p.wait(); self.again()
def rows(kind, f):
    v = Server(kind); out = {}
    try:
        for name, *x in f(v): out[str(name)] = ids(x[0] if len(x) == 1 else x)
    except Exception as e: out["THE PROBE FAILED"] = f"{type(e).__name__} {e}"[:600]
    finally: v.p.kill(); v.p.wait()
    return out
if __name__ == "__main__":
    from concurrent.futures import ThreadPoolExecutor
    chosen = [f for f in PROBES if len(sys.argv) < 2 or sys.argv[1] in f.__name__]
    with ThreadPoolExecutor(4) as pool: done = [(f, pool.submit(rows, "kalkidb", f), pool.submit(rows, "mongodb", f)) for f in chosen]
    n = 0
    for f, a, b in done:
        a, b = a.result(), b.result(); bad = [k for k in {**a, **b} if a.get(k) != b.get(k)]; n += len(bad); print(f"{'!!' if bad else 'ok'} {f.__name__} ({len(a)} answers)" + ("  PROBE FAILED ON BOTH " + a["THE PROBE FAILED"] if "THE PROBE FAILED" in a and not bad else ""))
        for k in bad: print(f"     {k}\n       KalkiDB: {a.get(k)}\n       MongoDB: {b.get(k)}")
    sys.exit(1 if n else 0)
