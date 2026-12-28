#!/usr/bin/env python3
"""Index filters, query settings, cluster parameters and the block on writes: what they do, to whom, and what a restart keeps.
usage: state.py <server binary>     needs pymongo"""
import atexit, os, shutil, socket, subprocess, sys, tempfile, time
import pymongo
from pymongo.errors import OperationFailure

d, procs, bad, done = tempfile.mkdtemp(prefix="state-"), [], 0, False
def end():
    for p in procs: p.kill()
    for p in procs: p.wait()
    if done and not bad: shutil.rmtree(d, ignore_errors=True)   # else the files stay, to look into
    else: print("the files are in", d)
atexit.register(end)
s = socket.socket(); s.bind(("127.0.0.1", 0)); port = s.getsockname()[1]; s.close()
def serve(*a):
    # the same port each time, because the configuration of the set names it
    procs.append(subprocess.Popen([sys.argv[1], "--dbpath", d, "--port", str(port), *a], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL))
    for _ in range(100):
        try: socket.create_connection(("127.0.0.1", port)).close(); return port
        except OSError: time.sleep(0.05)
    sys.exit("the server did not start")
def stop(): procs[-1].terminate(); procs[-1].wait()
def check(what, got, want=True):
    global bad
    if got != want: bad += 1; print(f"WRONG {what}: {got!r}, not {want!r}")
def code(f, *a, **k):
    try: f(*a, **k); return 0
    except OperationFailure as e: return e.details["writeErrors"][0]["code"] if e.details and "writeErrors" in e.details else e.code
def plan(cmd):
    p = db.command("explain", cmd, verbosity="queryPlanner")["queryPlanner"]
    w = p["winningPlan"]
    while "inputStage" in w: w = w["inputStage"]
    return w.get("indexName", w["stage"]), p["indexFilterSet"]

port = serve("--replSet", "rs")
c = pymongo.MongoClient("127.0.0.1", port, directConnection=True); c.admin.command("replSetInitiate", {"_id": "rs", "members": [{"_id": 0, "host": f"127.0.0.1:{port}"}]})
while not c.admin.command("hello")["isWritablePrimary"]: time.sleep(0.05)
db = c.shop; t = db.t
t.insert_many([{"_id": i, "a": i % 10, "b": i % 7, "s": "x"} for i in range(500)])
t.create_index("a"); t.create_index("b"); t.create_index([("a", 1), ("b", 1)])
both = {"a": 1, "b": 1}
find, best = {"find": "t", "filter": both}, "a_1_b_1"

# an index filter decides for every command that searches, for its shape only, and never changes an answer
want = sorted(x["_id"] for x in t.find(both))
check("no filter", plan(find), (best, False))
for allow, uses in (["b_1"], "b_1"), ([{"a": 1}], "a_1"), (["nope"], "COLLSCAN"):
    db.command("planCacheSetFilter", "t", query={"b": 5, "a": 5}, indexes=allow)
    check(f"filter {allow}", plan(find), (uses, True))
    check("over a hint", plan({**find, "hint": best}), (uses, True))
    check("$eq is the same shape", plan({"find": "t", "filter": {"b": {"$eq": 3}, "a": 1}}), (uses, True))
    check("another shape", plan({"find": "t", "filter": {"a": 1, "b": {"$gt": 1}}})[1], False)
    check("another projection", plan({**find, "projection": {"a": 1}})[1], False)
    check("in an update", plan({"update": "t", "updates": [{"q": both, "u": {"$set": {"z": 1}}}]}), (uses, True))
    check("answer", sorted(x["_id"] for x in t.find(both)), want)
    check("count", t.count_documents(both), len(want))
    check("update", t.update_many(both, {"$inc": {"n": 1}}).matched_count, len(want))
db.command("planCacheSetFilter", "t", query={"$or": [{"a": 1}, {"b": 1}]}, indexes=["b_1"])
check("$or", sorted(x["_id"] for x in t.find({"$or": [{"b": 2}, {"a": 2}]})), [i for i in range(500) if i % 10 == 2 or i % 7 == 2])
check("listed", len(db.command("planCacheListFilters", "t")["filters"]), 2)
t.rename("u"); check("follow a rename", len(db.command("planCacheListFilters", "u")["filters"]), 2)
db.u.rename("t"); db.command("planCacheClearFilters", "t"); check("cleared", plan(find), (best, False))

# query settings: only a hint, so all indexes are back in play when none of the allowed ones will do
def settings(q, **s): return c.admin.command("setQuerySettings", {**q, "$db": "shop"}, settings=s)
hint = lambda *i: {"ns": {"db": "shop", "coll": "t"}, "allowedIndexes": list(i)}
h = settings(find, indexHints=hint("b_1"))["queryShapeHash"]
check("settings", plan(find)[0], "b_1")
check("text is another shape than a number", plan({"find": "t", "filter": {"a": "x", "b": "y"}})[0], best)
settings(find, indexHints=hint("nope")); check("no usable index", plan(find)[0], best)
settings(find, indexHints=hint({"$natural": 1})); check("$natural", plan(find)[0], "COLLSCAN")
agg = {"aggregate": "t", "pipeline": [{"$match": {"a": 1}}, {"$limit": 5}], "cursor": {}}
settings(agg, reject=True)
check("rejected", code(db.command, {**agg, "pipeline": [{"$match": {"a": 7}}, {"$limit": 9}]}), 411)
check("another pipeline", code(db.command, {**agg, "pipeline": [{"$match": {"a": 7}}, {"$sort": {"b": 1}}]}), 0)
c.admin.command("setClusterParameter", {"defaultMaxTimeMS": {"readOperations": 30}})
c.admin.command("createUser", "root", pwd="p", roles=["root"])
db.command("createUser", "rw", pwd="p", roles=["readWrite"])
c.admin.command("setUserWriteBlockMode", 1, **{"global": True, "reason": "DiskUseThresholdExceeded"})
stop()

# all of it but index filters is there after a restart
key = os.path.join(d, "key")
with open(os.open(key, os.O_CREAT | os.O_WRONLY, 0o600), "w") as f: f.write("c3RhdGU" * 4)
port = serve("--auth", "--keyFile", key, "--replSet", "rs")
c = pymongo.MongoClient("127.0.0.1", port, username="root", password="p", directConnection=True); db = c.shop
rw = pymongo.MongoClient("127.0.0.1", port, username="rw", password="p", authSource="shop", directConnection=True).shop
kept = list(c.admin.aggregate([{"$querySettings": {}}]))
check("settings kept", (len(kept), h in [k["queryShapeHash"] for k in kept]), (2, True))
check("still rejected", code(rw.command, agg), 411)
slow = [{"$match": {"$expr": {"$eq": [{"$reduce": {"input": {"$range": [0, 20000]}, "initialValue": "$_id", "in": {"$add": ["$$value", 1]}}}, 1]}}}]
check("time limit", code(rw.t.aggregate, slow), 50)
check("its own limit", code(rw.t.aggregate, slow, maxTimeMS=9000), 0)
check("not for root", code(db.t.aggregate, [{"$limit": 3}] + slow), 0)
n = db.t.count_documents({})
one = {"_id": 1}
for what, f in {
    "insert": lambda: rw.t.insert_one({}), "into a new collection": lambda: rw.new.insert_one({}), "update": lambda: rw.t.update_one(one, {"$set": {"q": 1}}),
    "update many": lambda: rw.t.update_many({"a": 1}, {"$set": {"q": 1}}), "upsert": lambda: rw.t.update_one({"_id": "new"}, {"$set": {"q": 1}}, upsert=True), "replace": lambda: rw.t.replace_one(one, {}),
    "delete": lambda: rw.t.delete_one(one), "delete many": lambda: rw.t.delete_many({}), "find and modify": lambda: rw.t.find_one_and_delete({"a": 1}), "bulk": lambda: rw.t.bulk_write([pymongo.DeleteOne(one)]),
    "create": lambda: rw.create_collection("x"), "drop": lambda: rw.command("drop", "t"), "index": lambda: rw.t.create_index("zz"), "drop index": lambda: rw.t.drop_index("a_1"),
    "convert": lambda: rw.command("convertToCapped", "t", size=9999), "rename": lambda: rw.t.rename("t2"),
}.items():
    check(f"blocked: {what}", code(f), 371)
check("nothing matched", code(rw.t.delete_many, {"_id": "none"}), 0)
check("an index that is there", code(rw.t.create_index, "a"), 0)
check("unchanged", (rw.t.count_documents({}), rw.list_collection_names()), (n, ["t"]))
check("root may write", code(db.t.insert_one, {"_id": "r"}), 0)
check("users change", code(db.command, "createUser", "x", pwd="p", roles=[]), 0)
check("the wrong reason", code(c.admin.command, "setUserWriteBlockMode", 1, **{"global": False}), 20)
c.admin.command("setUserWriteBlockMode", 1, **{"global": False, "reason": "DiskUseThresholdExceeded"})
check("free again", code(rw.t.insert_one, {}), 0)
check("not for ordinary users", [code(rw.client.admin.command, *x) for x in (("setClusterParameter", {"defaultMaxTimeMS": {"readOperations": 0}}), ("setUserWriteBlockMode", 1), ("removeQuerySettings", h))] + [code(rw.command, "planCacheSetFilter", "t", query={}, indexes=["a_1"]), code(rw.client.admin.aggregate, [{"$querySettings": {}}])], [13] * 5)
for k in kept: c.admin.command("removeQuerySettings", k["queryShapeHash"])
c.admin.command("setClusterParameter", {"defaultMaxTimeMS": {"readOperations": 0}})
stop()
c = pymongo.MongoClient("127.0.0.1", serve())
check("gone after a restart", (list(c.admin.aggregate([{"$querySettings": {}}])), c.admin.command("getClusterParameter", "defaultMaxTimeMS")["clusterParameters"][0]["readOperations"], code(c.shop.t.insert_one, {})), ([], 0, 0))

# what is remembered of clients and their queries
db = c.shop
db.t.insert_many([{"a": i % 9, "b": i % 7} for i in range(200)]); db.t.create_index("a"); db.t.create_index("b")
seen = lambda: [(x["createdFromQuery"]["query"], x["cachedPlan"]["stage"]) for x in db.t.aggregate([{"$planCacheStats": {}}])]
check("no choice of index yet", seen(), [])
for v in 1, 2, 3: list(db.t.find({"a": v, "b": 1}))
check("one shape, as it came first", seen(), [({"a": 1, "b": 1}, "FETCH")])
db.command("planCacheClear", "t", query={"zz": 1}); check("another shape forgotten", len(seen()), 1)
db.command("planCacheClear", "t", query={"b": 5, "a": 5}); check("this shape forgotten", seen(), [])
s = c.start_session(); c.admin.command("ping", session=s); mine = {"$match": {"_id.id": s.session_id["id"]}}
used = lambda: len(list(c.admin.aggregate([{"$listLocalSessions": {}}, mine]))) + len(list(c.config["system.sessions"].aggregate([{"$listSessions": {}}, mine])))
check("a session that was used", used(), 2)
c.admin.command("endSessions", [s.session_id]); check("a session that ended", used(), 0)
for _ in range(1500): db.t.count_documents({"a": 1})
q = [x for x in c.admin.aggregate([{"$queryStats": {}}]) if x["key"]["queryShape"]["command"] == "aggregate"]
check("a sample of the queries", (len(q), q[0]["key"]["queryShape"]["pipeline"][0], 5 <= q[0]["metrics"]["execCount"] <= 40) if q else None, (1, {"$match": {"a": {"$eq": "?number"}}}, True))
check("only in a set", [code(c.admin.command, "setQuerySettings", {**find, "$db": "shop"}, settings={"reject": True}), code(c.admin.command, "removeQuerySettings", h)] + [code(c.admin.command, "setUserWriteBlockMode", 1, **{"global": True})], [20] * 3)
done = True
print("FAILED" if bad else "good"); sys.exit(bool(bad))
