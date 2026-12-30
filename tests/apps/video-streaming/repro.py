"""repro.py [numbers]: each difference as small as it gets, with both answers. Ends with 1 while one is there. Needs servers.sh start."""
import datetime as dt, sys, time
import pymongo
from bson import Int64
from bson.son import SON
from pair import KALKIDB, MONGODB, client

CASES = []


def case(text):
    def add(f): CASES.append((text, f)); return f
    return add


def log(d, n=6, **o):
    d.drop_collection("log"); d.create_collection("log", capped=True, **{"size": 100_000, **o})
    if n: d.log.insert_many([{"_id": i} for i in range(n)])


def tail(d, *steps, batch=None, **find):
    """The batches of a tailing reader; a step is a size for getMore or something to do in between."""
    with d.client.start_session() as s:
        r = d.command(SON([("find", "log"), ("tailable", True), *([("batchSize", batch)] if batch is not None else []), *find.items()]), session=s, check=False); out = []
        c = r["cursor"]; out.append([x["_id"] for x in c["firstBatch"]])
        for x in steps:
            if callable(x): x(); continue
            if not c["id"]: return out + ["the cursor is closed"]
            r = d.command(SON([("getMore", Int64(c["id"])), ("collection", "log"), ("batchSize", x)]), session=s, check=False)
            if not r["ok"]: return out + [f"error {r['code']}: {r['errmsg'][:40]}"]
            c = {"id": r["cursor"]["id"]}; out.append([x["_id"] for x in r["cursor"]["nextBatch"]])
    return out


@case("A tailable cursor with readConcern majority (or snapshot) is closed as soon as it has caught up")
def f(d): log(d, 3); return tail(d, lambda: d.log.insert_one({"_id": "new"}), 10, readConcern={"level": "majority"})
@case("The same when majority is the server's default read concern: no reader can tail anything")
def f(d):
    log(d, 3); d.client.admin.command("setDefaultRWConcern", 1, defaultReadConcern={"level": "majority"})
    try: return tail(d, lambda: d.log.insert_one({"_id": "new"}), 10)
    finally: d.client.admin.command("setDefaultRWConcern", 1, defaultReadConcern={"level": "local"})
@case("collMod with cappedSize or cappedMax ends all tailing readers with 'collection dropped'")
def f(d): log(d, 3); return [tail(d, lambda: (d.command("collMod", "log", **o), d.log.insert_one({"_id": "new"})), 10) for o in ({"cappedSize": 200_000}, {"cappedMax": 50}) if not log(d, 3)]
@case("Documents that a capped collection lets go of give no 'delete' event, so a copy fed by a change stream keeps them for ever")
def f(d):
    log(d, 0, max=2); out = []
    with d.log.watch(max_await_time_ms=300) as w:
        for i in range(4): d.log.insert_one({"_id": i})
        while e := w.try_next(): out.append(f"{e['operationType']} {e['documentKey']['_id']}")
    return out
@case("convertToCapped and cloneCollectionAsCapped of a capped collection lose its 'max'")
def f(d):
    log(d, 3, max=3); d.drop_collection("log2"); d.command("cloneCollectionAsCapped", "log", toCollection="log2", size=9000); d.command("convertToCapped", "log", size=9000); d.log.insert_many([{"_id": i} for i in range(3, 9)])
    return [d.log.options(), d.log2.options(), [x["_id"] for x in d.log.find()]]
@case("cloneCollectionAsCapped leaves out a document that is larger than the new size by itself")
def f(d): d.drop_collection("a"); d.drop_collection("b"); d.a.insert_one({"_id": 1, "p": "x" * 6000}); d.command("cloneCollectionAsCapped", "a", toCollection="b", size=4096); return [x["_id"] for x in d.b.find()]
@case("A tailable cursor ignores hint {$natural: -1}")
def f(d): log(d); return tail(d, 2, 2, batch=2, hint={"$natural": -1})


def queue(d, n=100_000):
    if "jobs" not in d.list_collection_names():
        for i in range(0, n, 10_000): d.jobs.insert_many([{"_id": j, "state": "queued", "prio": j % 3} for j in range(i, i + 10_000)])
        d.jobs.create_index([("state", 1), ("prio", -1), ("_id", 1)])


def cost(d, coll, q, sort=None, limit=0):
    e = d.command("explain", SON([("find", coll), ("filter", q), *([("sort", SON(sort))] if sort else []), ("limit", limit)]), verbosity="executionStats"); ts = []
    for _ in range(5): t = time.perf_counter(); list(d[coll].find(q, sort=sort, limit=limit)); ts.append(time.perf_counter() - t)
    s = e["executionStats"]; return SON([("documents read", s["totalDocsExamined"]), ("keys", s["totalKeysExamined"]), ("ms", round(sorted(ts)[2] * 1000, 2))])


NOW = dt.datetime(2026, 12, 1)
@case("$or whose branches each have an index with the order of the sort: all matches are read and sorted for the first one. This is how a queue of jobs with leases takes the next job")
def f(d): queue(d); return cost(d, "jobs", {"$or": [{"state": "queued"}, {"state": "running", "lease": {"$lt": NOW}}]}, [("prio", -1), ("_id", 1)], 1)
@case("A narrower condition on an array that all branches of $or share is not used for its index")
def f(d):
    if "views" not in d.list_collection_names(): d.views.insert_many([{"_id": i, "buf": [{"ms": i % 10_000}, {"ms": 5}], "dev": i % 4, "s": i % 7} for i in range(100_000)]); d.views.create_index("buf.ms")
    return cost(d, "views", {"buf.ms": {"$gt": 10}, "$or": [{"buf.ms": {"$gt": 9900}, "dev": 1}, {"buf.ms": {"$gt": 9900}, "s": 2}]}, [("s", 1)], 10)
@case("$score, $rankFusion and $scoreFusion in the definition of a view, which MongoDB refuses with 167")
def f(d): d.drop_collection("v"); r = d.command("create", "v", viewOn="views", pipeline=[{"$score": {"score": "$s"}}], check=False); return [r["ok"], r.get("code")]
@case("killCursors on a cursor that waits in a getMore: 237 CursorKilled there, 43 CursorNotFound here")
def f(d):
    import threading
    log(d, 1)
    with d.client.start_session() as s:
        i = d.command(SON([("find", "log"), ("tailable", True), ("awaitData", True)]), session=s)["cursor"]["id"]; t = threading.Timer(.3, lambda: d.command("killCursors", "log", cursors=[Int64(i)])); t.start()
        r = d.command(SON([("getMore", Int64(i)), ("collection", "log"), ("maxTimeMS", 2000)]), session=s, check=False); t.join(); return r.get("code")
@case("Small: find with $_requestResumeToken is an unknown field here")
def f(d): log(d, 2); r = d.command(SON([("find", "log"), ("hint", {"$natural": 1}), ("$_requestResumeToken", True)]), check=False); return [r["ok"], r.get("code"), "postBatchResumeToken" in r.get("cursor", {})]
@case("Small: a tailable find with batchSize 0 on an empty capped collection leaves a cursor open here, MongoDB gives a finished one")
def f(d): log(d, 0); return "open" if d.command(SON([("find", "log"), ("tailable", True), ("batchSize", 0)]))["cursor"]["id"] else "finished"


want = [int(x) for x in sys.argv[1:]]; left = 0
dbs = [client(u).vs_repro for u in (MONGODB, KALKIDB)]
for i, (text, f) in enumerate(CASES, 1):
    if want and i not in want: continue
    a, b = [f(d) for d in dbs]
    same = a == b if not isinstance(a, dict) else b["documents read"] + b["keys"] <= 3 * (a["documents read"] + a["keys"]) + 10
    left += not same; show = lambda x: ", ".join(f"{k} {v}" for k, v in x.items()) if isinstance(x, dict) else x
    print(f"{i}. {text}\n     MongoDB  {show(a)}\n     KalkiDB  {show(b)}\n     {'same' if same else 'DIFFERENT'}")
print(left, "differ"); sys.exit(bool(left))
