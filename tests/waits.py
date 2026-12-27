#!/usr/bin/env python3
"""What commands wait for must be told: in currentOp while they do, in the list of slow operations and the profiler afterwards, and in
serverStatus for all together, where the server's own work is timed too.
usage: waits.py <server binary> <free port>    The next two ports are used too."""
import shutil, subprocess, sys, tempfile, threading, time
import pymongo
from pymongo.errors import OperationFailure, PyMongoError
from pymongo.write_concern import WriteConcern

exe, port = sys.argv[1], int(sys.argv[2]); running = []
def start(port, *more):
    data = tempfile.mkdtemp(prefix="waits")
    p = subprocess.Popen([exe, "--port", str(port), "--dbpath", data, "--dashboard", "off", *more], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL); running.append((p, data))
    return pymongo.MongoClient("127.0.0.1", port, directConnection=True, retryReads=False, serverSelectionTimeoutMS=15000)
def status(c): return c.admin.command("serverStatus", slowOperations=1)
def waits(c): return status(c)["sandpiperdb"]["waits"]
def slow(c, name): return [d for d in status(c)["slowOperations"]["list"] if name in d["command"]]
def aside(f):
    def run():
        try: f()
        except PyMongoError: pass # it may be ended on purpose
    t = threading.Thread(target=run); t.start(); return t
def waiting(c, reason):
    """What currentOp says of an operation that waits for this, once there is one."""
    end = time.time() + 10
    while time.time() < end:
        for o in c.admin.aggregate([{"$currentOp": {}}]):
            if o.get("waitingFor", {}).get("reason") == reason: return o
        time.sleep(0.01)
    raise AssertionError(f"nothing waits for {reason}")
try:
    c = start(port); c.admin.command("ping")
    s = status(c); assert s["slowOperations"] == {"ms": 100, "list": []}, s["slowOperations"]
    assert "slowOperations" not in c.admin.command("serverStatus"), "shown without being asked for"
    assert all(w["count"] == 0 for k, w in s["sandpiperdb"]["waits"].items() if k != "freeThread"), s["sandpiperdb"]["waits"]
    # writes wait for an unlock
    c.admin.command("fsync", lock=True)
    t = aside(lambda: c.t.a.insert_one({"_id": 1})); time.sleep(0.5); c.admin.command("fsyncUnlock"); t.join()
    w = waits(c)["fsyncLock"]; assert w["count"] == 1 and w["longestMicros"] >= 400_000 and w["totalMicros"] == w["longestMicros"], w
    d, = slow(c, "insert"); assert d["ns"] == "t.a" and d["millis"] >= 400 and d["waits"]["fsyncLock"]["micros"] >= 400_000, d
    # a collection that something large changes; the profiler tells of it too. One statement tells of its own waits, not of those before
    for i in range(8): c.t.big.insert_many([{"a": i % 7, "b": "x" * 80} for i in range(50_000)])
    c.t.command("profile", 0, slowms=20); assert status(c)["slowOperations"]["ms"] == 20, "slowms"
    c.t.command("profile", 2)
    stop, took = [False], []
    def read():
        x = pymongo.MongoClient("127.0.0.1", port, directConnection=True)
        while not stop[0]: a = time.time(); x.t.big.find_one({"_id": 0}); took.append(time.time() - a)
        x.close()
    readers = [aside(read) for _ in range(4)]
    c.t.big.update_many({}, {"$set": {"b": "y" * 90}}); c.t.big.delete_many({"a": {"$lt": 6}}); stop[0] = True; [r.join() for r in readers]
    c.t.command("profile", 0)
    w = waits(c)["collectionLock"]; assert w["count"] > 0 and w["longestMicros"] >= w["totalMicros"] / w["count"], w
    assert w["longestMicros"] < 1e6 * max(took + [x["millis"] / 1000 for x in c.t.system.profile.find({"command.q": {"$exists": True}})]) + 50_000, ("longer than any operation took", w, max(took))
    by = {x["waits"]["collectionLock"].get("by") for x in c.t.system.profile.find({"waits.collectionLock": {"$exists": True}}).limit(10_000)}
    assert by & {"update", "delete"}, by
    blamed = [x["waits"]["collectionLock"].get("by") for x in slow(c, "find") if x["millis"] >= 100 and "waits" in x]; assert "reads" not in blamed, blamed # the clean-up of what they left may be
    # more long commands than there are threads for them
    k = 200; many = pymongo.MongoClient("127.0.0.1", port, directConnection=True, maxPoolSize=k)
    ts = [aside(lambda: many.t.a.find_one({"$where": "(() => { for (const t = Date.now(); Date.now() - t < 60;); return true })()"})) for _ in range(k)]
    [t.join() for t in ts]; w = waits(c)["freeThread"]; assert w["count"] > 0 and w["longestMicros"] >= 1000, w
    # writes that have to be on disk, and the work that takes
    n = status(c)["sandpiperdb"]["internalWork"]["diskFlush"]["runs"]
    for i in range(50): c.t.get_collection("j", write_concern=WriteConcern(1, j=True)).insert_one({"_id": i})
    s = status(c)["sandpiperdb"]; assert s["waits"]["diskFlush"]["count"] >= 50 and s["internalWork"]["diskFlush"]["runs"] >= n + 25, s
    # internal work
    c.t.big.create_index("a")
    k = status(c)["sandpiperdb"]["internalWork"]
    assert k["indexBuild"]["runs"] == 1 and k["indexBuild"]["longestMicros"] == k["indexBuild"]["totalMicros"] == k["indexBuild"]["lastMicros"] > 0, k
    assert k["catalogSave"]["runs"] >= 3 and k["cleaning"]["running"] in (0, 1), k
    # transactions and members
    r = start(port + 1, "--replSet", "r"); r.admin.command("replSetInitiate", {"_id": "r", "members": [{"_id": 0, "host": f"127.0.0.1:{port + 1}"}]})
    while not r.admin.command("hello")["isWritablePrimary"]: time.sleep(0.05)
    r = pymongo.MongoClient("127.0.0.1", port + 1, directConnection=True, retryWrites=False); r.t.a.insert_one({"_id": 1, "n": 0})
    with r.start_session() as x:
        x.start_transaction(); r.t.a.update_one({"_id": 1}, {"$inc": {"n": 1}}, session=x)
        t = aside(lambda: r.t.a.update_one({"_id": 1}, {"$inc": {"n": 1}})); o = waiting(r, "transaction"); assert o["waitingForLock"], o
        time.sleep(0.4); x.commit_transaction(); t.join()
    w = waits(r)["transaction"]; assert w["longestMicros"] >= 400_000 and w["count"] <= 3, w
    d = slow(r, "update")[0]; assert d["waits"]["transaction"]["micros"] >= 400_000, d
    # a member that isn't there: the reply is what waits, and the write is over
    r.admin.command("replSetReconfig", {**r.admin.command("replSetGetConfig")["config"], "version": 9, "members": [{"_id": 0, "host": f"127.0.0.1:{port + 1}"}, {"_id": 1, "host": "127.0.0.1:1", "priority": 0, "votes": 0}]}, force=True)
    while not r.admin.command("hello")["isWritablePrimary"]: time.sleep(0.05)
    try: r.t.get_collection("a", write_concern=WriteConcern(2, wtimeout=500)).insert_one({"_id": 2}); raise AssertionError("two members have it")
    except PyMongoError as e: assert "timed out" in str(e), e
    d = slow(r, "insert")[0]; assert d["ns"] == "t.a" and d["waits"]["otherMembers"]["micros"] >= 450_000 and "127.0.0.1" in d["client"], d
    # who may not see what others run may not see this list either
    a = start(port + 2, "--auth"); a.admin.command("createUser", "root", pwd="p", roles=["root"])
    a = pymongo.MongoClient(f"mongodb://root:p@127.0.0.1:{port + 2}/?directConnection=true"); a.admin.command("serverStatus", slowOperations=1)
    a.admin.command("createRole", "stats", privileges=[{"resource": {"cluster": True}, "actions": ["serverStatus"]}], roles=[]); a.admin.command("createUser", "m", pwd="p", roles=["stats"])
    m = pymongo.MongoClient(f"mongodb://m:p@127.0.0.1:{port + 2}/?directConnection=true"); assert "waits" in m.admin.command("serverStatus")["sandpiperdb"]
    try: m.admin.command("serverStatus", slowOperations=1); raise AssertionError("shown to someone without the right")
    except OperationFailure as e: assert e.code == 13, e
    print("ok")
finally:
    for p, data in running: p.kill(); p.wait(); shutil.rmtree(data, ignore_errors=True)
