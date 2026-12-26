"""Settings and state that outlive a command: plan cache, index filters, query settings, defaults for reads and writes, cluster parameters, locks on writing, sessions, and the commands of a replica set."""
from bson import Binary, Int64, Timestamp

from cases._make import maker, no, taken
from lib import Ref

CASES, case, table = maker("Other commands")
ALONE = {"lane": "locks"}   # servers of their own
SETUP = {"c": {"docs": [{"_id": i, "a": i % 10, "b": i % 4, "s": "x" * (i % 5)} for i in range(200)], "indexes": [{"key": {"a": 1}, "name": "a_1"}, {"key": {"b": 1}, "name": "b_1"}, {"key": {"a": 1, "b": 1}, "name": "a_1_b_1"}]}}
QUERY = {"a": 1, "b": 1}
FIND = {"find": "c", "filter": QUERY, "sort": {"_id": 1}, "projection": {"_id": 1}}


def adm(name, value=1, **more):
    return {name: value, **more, "$db": "admin"}


def outside(cmd, value=1, **more):
    case(cmd, "outside the admin database", no({cmd: value, **more}))


# ---- planCacheClear ----
STATS = {"run": {"aggregate": "c", "pipeline": [{"$planCacheStats": {}}, {"$count": "n"}], "cursor": {}}}
table("planCacheClear", {
    "all": {"planCacheClear": "c"}, "one shape": {"planCacheClear": "c", "query": QUERY}, "one shape with sort and projection": {"planCacheClear": "c", "query": QUERY, "sort": {"_id": 1}, "projection": {"_id": 1}}, "a shape that is not there": {"planCacheClear": "c", "query": {"zz": 1}}, "a collection that does not exist": {"planCacheClear": "nope"}, "comment": {"planCacheClear": "c", "comment": "x"},
    "collation": {"planCacheClear": "c", "query": QUERY, "collation": {"locale": "simple"}},
}, before=[FIND, FIND, FIND], after=[STATS, FIND], setup=SETUP)
table("planCacheClear", {"sort without a query": {"planCacheClear": "c", "sort": {"a": 1}}, "projection without a query": {"planCacheClear": "c", "projection": {"a": 1}}, "query a text": {"planCacheClear": "c", "query": "x"}, "sort a text": {"planCacheClear": "c", "query": {}, "sort": "x"}, "query with an unknown operator": {"planCacheClear": "c", "query": {"a": {"$nope": 1}}},
                         "a number": {"planCacheClear": 1}, "name empty": {"planCacheClear": ""}, "unknown option": {"planCacheClear": "c", "nope": 1}}, setup=SETUP, ok=False)

# ---- index filters ----
SET = lambda indexes=("b_1",), **o: {"planCacheSetFilter": "c", "query": QUERY, "indexes": list(indexes), **o}
SHOW = {"run": {"planCacheListFilters": "c"}, "sets": ["filters"]}
PLAN = {"run": {"explain": {"find": "c", "filter": QUERY}, "verbosity": "queryPlanner"}, "only": ["queryPlanner.indexFilterSet", "queryPlanner.winningPlan.inputStage.indexName", "ok"]}
table("planCacheSetFilter", {
    "by name": SET(), "by key": SET([{"b": 1}]), "several": SET(["a_1", {"b": 1}]), "an index that does not exist": SET(["nope"]), "with sort and projection": SET(sort={"_id": 1}, projection={"_id": 1}), "twice, the second counts": [SET(["a_1"]), SET(["b_1"])], "for an empty query": {"planCacheSetFilter": "c", "query": {}, "indexes": ["a_1"]}, "comment": SET(comment="x"),
    "with collation": SET(collation={"locale": "en"}), "other values, the same shape": [SET(), {"planCacheSetFilter": "c", "query": {"a": 77, "b": 88}, "indexes": ["a_1"]}], "fields in another order": [SET(), {"planCacheSetFilter": "c", "query": {"b": 1, "a": 1}, "indexes": ["a_1"]}], "two shapes": [SET(), {"planCacheSetFilter": "c", "query": {"a": {"$gt": 1}}, "indexes": ["a_1"]}],
}, after=[SHOW, PLAN, FIND], setup=SETUP)
table("planCacheSetFilter", {
    "no query": {"planCacheSetFilter": "c", "indexes": ["a_1"]}, "no indexes": {"planCacheSetFilter": "c", "query": QUERY}, "indexes empty": SET([]), "indexes a text": {"planCacheSetFilter": "c", "query": QUERY, "indexes": "a_1"}, "an index a number": SET([1]), "an index an empty text": taken(SET([""])), "an index an empty key": SET([{}]), "query a text": {"planCacheSetFilter": "c", "query": "x", "indexes": ["a_1"]},
    "query with an unknown operator": {"planCacheSetFilter": "c", "query": {"a": {"$nope": 1}}, "indexes": ["a_1"]}, "a collection that does not exist": {"planCacheSetFilter": "nope", "query": {}, "indexes": ["a_1"]}, "sort a text": SET(sort="x"), "a number for a collection": {"planCacheSetFilter": 1, "query": {}, "indexes": ["a_1"]}, "unknown option": taken(SET(nope=1)),
}, after=[SHOW], setup=SETUP, ok=False)
table("planCacheListFilters", {"none": {"planCacheListFilters": "c"}, "of a collection that does not exist": {"planCacheListFilters": "nope"}, "comment": {"planCacheListFilters": "c", "comment": 1}}, setup=SETUP)
table("planCacheListFilters", {"a number": {"planCacheListFilters": 1}, "name empty": {"planCacheListFilters": ""}}, setup=SETUP, ok=False)
CLEAR = lambda **o: {"planCacheClearFilters": "c", **o}
table("planCacheClearFilters", {"all": CLEAR(), "one": CLEAR(query=QUERY), "one with a sort that was not set": CLEAR(query=QUERY, sort={"a": 1}), "one that is not there": CLEAR(query={"zz": 1}), "twice": [CLEAR(), CLEAR()], "of a collection that does not exist": {"planCacheClearFilters": "nope"}}, before=[SET(), {"planCacheSetFilter": "c", "query": {"a": 1}, "indexes": ["a_1"]}], after=[SHOW, PLAN], setup=SETUP)
table("planCacheClearFilters", {"sort without a query": CLEAR(sort={"a": 1}), "query a text": CLEAR(query="x"), "query with an unknown operator": CLEAR(query={"a": {"$nope": 1}})}, before=[SET()], after=[SHOW], setup=SETUP, ok=False)
case("planCacheSetFilter", "outweighs a hint", SET(), {"run": {"explain": {"find": "c", "filter": QUERY, "hint": "a_1"}, "verbosity": "queryPlanner"}, "only": PLAN["only"]}, setup=SETUP)
case("planCacheSetFilter", "ends with the collection", SET(), {"drop": "c"}, {"create": "c"}, SHOW, setup=SETUP)
case("planCacheSetFilter", "ends when its index is dropped, or not", SET(), {"dropIndexes": "c", "index": "b_1"}, SHOW, {"find": "c", "filter": QUERY, "sort": {"_id": 1}, "projection": {"_id": 1}}, setup=SETUP)
case("planCacheSetFilter", "ends with a restart", SET(), {"restart": "clean"}, SHOW, setup=SETUP, **ALONE)

# ---- setQuerySettings, removeQuerySettings ----
SHAPE = {"find": "c", "filter": QUERY, "$db": "@db"}
QS = lambda settings, **o: adm("setQuerySettings", SHAPE, settings=settings, **o)
HINT = {"indexHints": {"ns": {"db": "@db", "coll": "c"}, "allowedIndexes": ["b_1"]}}
FORGET = {"run": adm("removeQuerySettings", SHAPE), "fails": "maybe"}
LISTED = {"run": adm("aggregate", pipeline=[{"$querySettings": {}}, {"$project": {"queryShapeHash": 0}}], cursor={})}
RSQ = {"setup": SETUP, "on": "replset", "lane": "query settings", "ignore": ["queryShapeHash"]}
table("setQuerySettings", {"index hints": QS(HINT), "index hints in a list": QS({"indexHints": [HINT["indexHints"]]}), "queryFramework": QS({"queryFramework": "classic"}), "queryFramework sbe": QS({"queryFramework": "sbe"}), "comment": QS({"queryFramework": "classic", "comment": "why"}), "twice, both count": [QS(HINT), QS({"queryFramework": "classic"})], "reject false over reject": [QS({"reject": True}), QS({"reject": False, "queryFramework": "classic"})]}, after=[LISTED, PLAN, FORGET, LISTED], **RSQ)
case("setQuerySettings", "reject stops the query", QS({"reject": True}), no({"find": "c", "filter": {"a": 5, "b": 6}}), {"find": "c", "filter": {"a": 5}, "limit": 1}, {"run": {"explain": {"find": "c", "filter": QUERY}}, "only": ["ok"]}, adm("removeQuerySettings", SHAPE), {"count": "c"}, {"find": "c", "filter": {"a": 5, "b": 6}}, **RSQ)
case("setQuerySettings", "by the hash of the shape", {"run": QS({"queryFramework": "classic"}), "as": "q"}, adm("setQuerySettings", Ref("q.queryShapeHash"), settings={"comment": "x"}), LISTED, adm("removeQuerySettings", Ref("q.queryShapeHash")), LISTED, **RSQ)
case("setQuerySettings", "by the hash that explain shows", {"run": {"explain": {"find": "c", "filter": {"a": 5, "b": {"$gt": 6}}}}, "as": "e", "only": ["ok"]}, {"run": adm("setQuerySettings", Ref("e.queryShapeHash"), settings={"reject": True}), "only": ["settings", "ok"]},
     no({"find": "c", "filter": {"a": 7, "b": {"$gt": 8}}}), {"find": "c", "filter": {"a": 7, "b": {"$lt": 8}}}, adm("removeQuerySettings", Ref("e.queryShapeHash")), {"find": "c", "filter": {"a": 7, "b": {"$gt": 8}}}, **RSQ)
table("setQuerySettings", {f"hints {i}": QS({"indexHints": h}) for i, h in enumerate((1, "a", [1], {}, {"ns": 1, "allowedIndexes": ["a"]}, {"ns": {"db": "a", "coll": "b"}, "allowedIndexes": 1}, {"ns": {"db": "a", "coll": "b"}, "allowedIndexes": [1]}, {"ns": {"db": 1, "coll": "b"}, "allowedIndexes": ["a"]}, {"ns": {"db": "a", "coll": "b"}, "allowedIndexes": []}))}, ok=False, **RSQ)
case("setQuerySettings", "aggregate and distinct shapes", adm("setQuerySettings", {"aggregate": "c", "pipeline": [{"$match": {"a": 1}}], "$db": "@db"}, settings={"reject": True}), adm("setQuerySettings", {"distinct": "c", "key": "a", "query": {"b": 1}, "$db": "@db"}, settings={"reject": True}), no({"aggregate": "c", "pipeline": [{"$match": {"a": 9}}], "cursor": {}}), no({"distinct": "c", "key": "a", "query": {"b": 3}}),
     adm("removeQuerySettings", {"aggregate": "c", "pipeline": [{"$match": {"a": 1}}], "$db": "@db"}), adm("removeQuerySettings", {"distinct": "c", "key": "a", "query": {"b": 1}, "$db": "@db"}), **RSQ)
table("setQuerySettings", {"no settings": adm("setQuerySettings", SHAPE), "settings empty": QS({}), "unknown setting": QS({"nope": 1}), "framework unknown": QS({"queryFramework": "x"}), "hints without ns": QS({"indexHints": {"allowedIndexes": ["a"]}}), "hints without a collection": QS({"indexHints": {"ns": {"db": "@db"}, "allowedIndexes": ["a"]}}), "hints without indexes": QS({"indexHints": {"ns": {"db": "@db", "coll": "c"}}}),
                           "no $db in the query": adm("setQuerySettings", {"find": "c", "filter": {}}, settings={"reject": True}), "an insert": adm("setQuerySettings", {"insert": "c", "documents": [], "$db": "@db"}, settings={"reject": True}), "a hash that is no hash": adm("setQuerySettings", "xyz", settings={"reject": True}), "a hash that nobody has": taken(adm("setQuerySettings", "A" * 64, settings={"reject": True})) , "a query by _id": adm("setQuerySettings", {"find": "c", "filter": {"_id": 1}, "$db": "@db"}, settings={"reject": True}),
                           "only reject false": QS({"reject": False}), "a system collection": adm("setQuerySettings", {"find": "system.users", "$db": "admin"}, settings={"reject": True}), "a number": adm("setQuerySettings", 5, settings={"reject": True}), "unknown option": QS({"reject": True}, nope=1)}, after=[LISTED], ok=False, **RSQ)
case("setQuerySettings", "without a replica set", {"run": QS({"queryFramework": "classic"}), "fails": "maybe"}, FORGET, setup=SETUP, ignore=["queryShapeHash"], **ALONE)
table("removeQuerySettings", {"that are not there": taken(adm("removeQuerySettings", SHAPE)), "a hash that nobody has": taken(adm("removeQuerySettings", "A" * 64)), "a number": adm("removeQuerySettings", 5), "a hash that is no hash": adm("removeQuerySettings", "xyz"), "unknown option": adm("removeQuerySettings", SHAPE, nope=1)}, ok=False, **RSQ)
for c in ("setQuerySettings", "removeQuerySettings"):
    case(c, "outside the admin database", no({c: SHAPE, "settings": {"reject": True}}), setup=SETUP, on="replset")

# ---- getDefaultRWConcern, setDefaultRWConcern ----
TIMES = ["updateOpTime", "updateWallClockTime", "localUpdateWallClockTime"]
GET, MEM = adm("getDefaultRWConcern"), adm("getDefaultRWConcern", inMemory=True)
DEF = lambda **o: adm("setDefaultRWConcern", **o)
RS = {"on": "replset", "lane": "defaults", "ignore": TIMES}
BACK = {"run": DEF(defaultWriteConcern={"w": "majority", "wtimeout": 0}, defaultReadConcern={"level": "local"}), "fails": "maybe"}
table("setDefaultRWConcern", {"read local": DEF(defaultReadConcern={"level": "local"}), "read majority": DEF(defaultReadConcern={"level": "majority"}), "read available": DEF(defaultReadConcern={"level": "available"}), "write 1": DEF(defaultWriteConcern={"w": 1}), "write majority with wtimeout": DEF(defaultWriteConcern={"w": "majority", "wtimeout": 500}), "write with j": DEF(defaultWriteConcern={"w": 1, "j": True}), "both": DEF(defaultWriteConcern={"w": 1}, defaultReadConcern={"level": "majority"}), "read taken away": [DEF(defaultReadConcern={"level": "majority"}), DEF(defaultReadConcern={})],
                              "comment and writeConcern": DEF(defaultReadConcern={"level": "local"}, comment="x", writeConcern={"w": 1})}, before=[BACK], after=[GET, MEM, BACK], **RS)
table("setDefaultRWConcern", {"neither": DEF(), "read snapshot": DEF(defaultReadConcern={"level": "snapshot"}), "read linearizable": DEF(defaultReadConcern={"level": "linearizable"}), "read unknown": DEF(defaultReadConcern={"level": "x"}), "write 0": DEF(defaultWriteConcern={"w": 0}), "write empty": DEF(defaultWriteConcern={}), "write a text": DEF(defaultWriteConcern="majority"), "read a text": DEF(defaultReadConcern="local"),
                              "write below zero": DEF(defaultWriteConcern={"w": -1}), "write a tag nobody has": DEF(defaultWriteConcern={"w": "nope"}), "write with an unknown field": DEF(defaultWriteConcern={"w": 1, "x": 1}), "read with a time": DEF(defaultReadConcern={"level": "local", "afterClusterTime": Timestamp(1, 1)}), "unknown option": DEF(defaultReadConcern={"level": "local"}, nope=1)}, before=[BACK], after=[GET], ok=False, **RS)
case("setDefaultRWConcern", "outlives a restart", DEF(defaultWriteConcern={"w": 1}, defaultReadConcern={"level": "majority"}), {"restart": "clean"}, {"run": GET, "until": {"defaultWriteConcern": {"w": 1, "wtimeout": 0}}, "timeout": 20}, {"run": BACK["run"], "until": {"ok": 1.0}, "timeout": 10}, **RS)
case("setDefaultRWConcern", "without a replica set", {"run": DEF(defaultReadConcern={"level": "local"}), "fails": "maybe"}, ignore=TIMES, **ALONE)
case("getDefaultRWConcern", "in a replica set", GET, MEM, adm("getDefaultRWConcern", inMemory=False), adm("getDefaultRWConcern", comment="x"), **RS)
case("getDefaultRWConcern", "without a replica set", {"run": GET, "fails": "maybe"}, ignore=TIMES)
table("getDefaultRWConcern", {"inMemory a text": adm("getDefaultRWConcern", inMemory="x"), "unknown option": adm("getDefaultRWConcern", nope=1), "outside the admin database": {"getDefaultRWConcern": 1}}, ok=False, on="replset")

# ---- getClusterParameter, setClusterParameter ----
CP = lambda **p: adm("setClusterParameter", p)
SEE = lambda n: adm("getClusterParameter", n)
CT = {"ignore": ["clusterParameters.*.clusterParameterTime"], "on": "replset", "lane": "cluster parameters"}
for n, a, b in (("changeStreamOptions", {"preAndPostImages": {"expireAfterSeconds": Int64(100)}}, {"preAndPostImages": {"expireAfterSeconds": "off"}}), ("defaultMaxTimeMS", {"readOperations": Int64(5000)}, {"readOperations": Int64(0)}), ("internalQueryCutoffForSampleFromRandomCursor", {"sampleCutoff": 0.1}, {"sampleCutoff": 0.05}), ("querySettings", {}, {}), ("internalSearchOptions", {"batchSizeOptions": {}}, {})):
    case("getClusterParameter", f"{n}, as it is", {"run": SEE(n), "fails": "maybe"}, **CT)
    if n != "querySettings":
        case("setClusterParameter", f"{n} there and back", {"run": CP(**{n: a}), "fails": "maybe"}, {"run": SEE(n), "fails": "maybe"}, {"run": CP(**{n: b}), "fails": "maybe"}, {"run": SEE(n), "fails": "maybe"}, **CT)
for n, vs in (("changeStreams", (None, "a", [1], 0, 100.7)), ("defaultMaxTimeMS", ("a", None))):
    k = "expireAfterSeconds" if n == "changeStreams" else "readOperations"
    case("setClusterParameter", f"{n}, values of every kind", *({"run": c, "fails": "maybe"} for v in vs for c in (CP(**{n: {k: v}}), SEE(n))), *({"run": CP(**{n: v}), "fails": "maybe"} for v in ({"foo": 1}, {"_id": 1, k: 3}, {"clusterParameterTime": 1}, {"$a": 1}, {})), SEE(n), **CT)
case("setClusterParameter", "changeStreamOptions that are refused", *({"run": CP(changeStreamOptions=v), "fails": "maybe"} for v in ({}, {"foo": 1}, {"preAndPostImages": None}, {"preAndPostImages": 1}, {"preAndPostImages": {}}, {"preAndPostImages": {"expireAfterSeconds": "off"}, "foo": 1})), **CT)
case("setClusterParameter", "a write concern", no(adm("setClusterParameter", {"changeStreams": {"expireAfterSeconds": 3600}}, writeConcern={"w": 1})), **CT)
case("getClusterParameter", "a list", SEE(["changeStreamOptions", "defaultMaxTimeMS"]), **CT)
case("getClusterParameter", "names of *", lambda x: sorted(p["_id"] for p in x.client().admin.command("getClusterParameter", "*")["clusterParameters"]), on="replset")
table("getClusterParameter", {"unknown": SEE("nope"), "a number": SEE(1), "a list with an unknown one": SEE(["changeStreamOptions", "nope"]), "an empty list": SEE([]), "outside the admin database": {"getClusterParameter": "*"}, "unknown option": taken(adm("getClusterParameter", "changeStreamOptions", x=1))}, ok=False, on="replset", ignore=CT["ignore"])
table("setClusterParameter", {"unknown": CP(nope={"a": 1}), "a text": adm("setClusterParameter", "x"), "empty": CP(), "two at once": CP(changeStreamOptions={"preAndPostImages": {"expireAfterSeconds": "off"}}, defaultMaxTimeMS={"readOperations": 0}), "value of the wrong type": CP(changeStreamOptions=5), "expireAfterSeconds below zero": CP(changeStreamOptions={"preAndPostImages": {"expireAfterSeconds": -5}}), "expireAfterSeconds a word": CP(changeStreamOptions={"preAndPostImages": {"expireAfterSeconds": "on"}}),
                              "unknown field": CP(changeStreamOptions={"x": 1}), "readOperations below zero": CP(defaultMaxTimeMS={"readOperations": -5}), "outside the admin database": {"setClusterParameter": {"defaultMaxTimeMS": {"readOperations": 0}}}}, ok=False, **CT)
LONG = {"aggregate": "c", "pipeline": [{"$match": {"$expr": {"$eq": [{"$reduce": {"input": {"$range": [0, 500]}, "initialValue": "$_id", "in": {"$add": ["$$value", 1]}}}, 1]}}}], "cursor": {}}
case("setClusterParameter", "defaultMaxTimeMS ends a long read of an ordinary user", {"insert": "c", "documents": [{"_id": i} for i in range(5000)]}, {"createUser": "u", "pwd": "pw", "roles": ["readWrite"]}, CP(defaultMaxTimeMS={"readOperations": Int64(20)}), {"run": LONG, "client": "a", "user": ("u", "pw", "@db"), "fails": True}, {"run": {**LONG, "maxTimeMS": 60000}, "client": "a"},
     CP(defaultMaxTimeMS={"readOperations": Int64(0)}), {"run": LONG, "client": "a"}, on="auth", alone=True, ignore=CT["ignore"])
case("getClusterParameter", "without a replica set", {"run": SEE("changeStreamOptions"), "fails": "maybe"}, ignore=CT["ignore"])
case("setClusterParameter", "without a replica set", {"run": CP(changeStreamOptions={"preAndPostImages": {"expireAfterSeconds": "off"}}), "fails": "maybe"}, ignore=CT["ignore"], **ALONE)

# ---- stopping writes: setUserWriteBlockMode, fsync ----
BLOCK = lambda on, **o: adm("setUserWriteBlockMode", **{"global": on}, **o)
ONE = {"setup": {"c": [{"_id": 1}]}}
WRITES = [{"insert": "c", "documents": [{"_id": 2}]}, {"update": "c", "updates": [{"q": {"_id": 1}, "u": {"$set": {"a": 1}}}]}, {"delete": "c", "deletes": [{"q": {"_id": 1}, "limit": 1}]}, {"create": "n"}, {"drop": "c"}, {"createIndexes": "c", "indexes": [{"key": {"a": 1}, "name": "a"}]}, {"dropDatabase": 1}, {"findAndModify": "c", "query": {"_id": 1}, "update": {"$set": {"a": 1}}}, {"collMod": "c", "validator": {}}, {"aggregate": "c", "pipeline": [{"$out": "o"}], "cursor": {}}, {"renameCollection": "@db.c", "to": "@db.d", "$db": "admin"}]
case("setUserWriteBlockMode", "refuses writes, not reads", BLOCK(True), *[no(w) for w in WRITES], {"find": "c"}, BLOCK(False), WRITES[0], {"run": {"find": "c"}, "all": True}, on="replset", **ALONE, **ONE)
case("setUserWriteBlockMode", "twice", BLOCK(True), BLOCK(True), BLOCK(False), BLOCK(False), on="replset", **ALONE)
case("setUserWriteBlockMode", "with a reason", {"run": BLOCK(True, reason="DiskUseThresholdExceeded"), "fails": "maybe"}, {"run": BLOCK(False, reason="DiskUseThresholdExceeded"), "fails": "maybe"}, BLOCK(False), on="replset", **ALONE)
case("setUserWriteBlockMode", "without a replica set", no(BLOCK(True)), no(BLOCK(False)), **ALONE)
table("setUserWriteBlockMode", {"no global": adm("setUserWriteBlockMode"), "global a text": BLOCK("x"), "unknown option": BLOCK(False, nope=1), "outside the admin database": taken({"setUserWriteBlockMode": 1, "global": False})}, ok=False, on="replset", **ALONE)
LOCK, UNLOCK = adm("fsync", lock=True), adm("fsyncUnlock")
case("fsync", "plain", adm("fsync"), adm("fsync", comment="x"), adm("fsync", lock=False), {"run": adm("fsync", **{"async": True}), "fails": "maybe"}, **ALONE)
case("fsync", "lock, read, unlock, write", LOCK, {"find": "c"}, UNLOCK, WRITES[0], {"find": "c"}, **ALONE, **ONE)
case("fsync", "a write waits for the unlock", LOCK, {"run": WRITES[0], "client": "b", "background": True, "as": "w"}, {"sleep": 0.3}, {"find": "c"}, UNLOCK, {"join": "w"}, {"find": "c"}, **ALONE, **ONE)
case("fsync", "a write with maxTimeMS gives up", LOCK, {"run": {**WRITES[0], "maxTimeMS": 200}, "client": "b", "fails": True}, UNLOCK, {"find": "c"}, **ALONE, **ONE)
case("fsync", "locks are counted", LOCK, LOCK, UNLOCK, {"run": adm("currentOp", ns="nope"), "only": ["fsyncLock", "ok"]}, UNLOCK, {"run": adm("currentOp", ns="nope"), "only": ["fsyncLock", "ok"]}, WRITES[0], **ALONE, **ONE)
case("fsync", "the lock outlives the connection", {"run": LOCK, "client": "b"}, {"run": UNLOCK, "client": "d"}, WRITES[0], **ALONE, **ONE)
table("fsync", {"lock a text": adm("fsync", lock="x"), "lock with fsync false": taken(adm("fsync", 0)), "unknown option": adm("fsync", nope=1), "outside the admin database": {"fsync": 1}}, ok=False, **ALONE)
table("fsyncUnlock", {"without a lock": UNLOCK, "outside the admin database": {"fsyncUnlock": 1}, "once too often": adm("fsyncUnlock", comment="x")}, ok=False, **ALONE)
case("fsyncUnlock", "after a lock", LOCK, UNLOCK, no(UNLOCK), **ALONE)
case("fsyncUnlock", "counts down", LOCK, LOCK, LOCK, UNLOCK, UNLOCK, UNLOCK, no(UNLOCK), **ALONE)

def idle(cmd):
    """Runs it once an earlier compaction has ended."""
    return {"run": cmd, "until": {"ok": 1.0}, "timeout": 10}


for title, o in {"on": {}, "with a target": {"freeSpaceTargetMB": 10}, "once": {"runOnce": True}}.items():
    case("autoCompact", title, idle(adm("autoCompact", True, **o)), {"sleep": 0.2}, adm("autoCompact", False), **ALONE)
case("autoCompact", "on twice, the same and another", idle(adm("autoCompact", True)), {"run": adm("autoCompact", True), "fails": "maybe"}, {"run": adm("autoCompact", True, freeSpaceTargetMB=99), "fails": "maybe"}, adm("autoCompact", False), adm("autoCompact", False), **ALONE)
table("autoCompact", {"a text": adm("autoCompact", "x"), "target zero": adm("autoCompact", True, freeSpaceTargetMB=0), "target below zero": adm("autoCompact", True, freeSpaceTargetMB=-1), "off with a target": taken(adm("autoCompact", False, freeSpaceTargetMB=5)), "off once": taken(adm("autoCompact", False, runOnce=True)), "unknown option": adm("autoCompact", True, nope=1), "outside the admin database": {"autoCompact": True}}, after=[{"run": adm("autoCompact", False), "fails": "maybe"}], ok=False, **ALONE)

# ---- applyOps ----
OP = lambda op, **o: {"op": op, "ns": "@db.c", **o}
RSC = {"on": "replset", "setup": {"c": [{"_id": 1, "a": 1}]}}
ALL = {"run": {"find": "c", "sort": {"_id": 1}}}
table("applyOps", {
    "insert": {"applyOps": [OP("i", o={"_id": 2})]}, "insert what is there": {"applyOps": [OP("i", o={"_id": 1, "b": 1})]}, "delete": {"applyOps": [OP("d", o={"_id": 1})]}, "delete what is not there": {"applyOps": [OP("d", o={"_id": 9})]}, "replace": {"applyOps": [OP("u", o2={"_id": 1}, o={"_id": 1, "b": 2})]}, "update with a diff": {"applyOps": [OP("u", o2={"_id": 1}, o={"$v": 2, "diff": {"u": {"a": 5}, "i": {"z": 1}}})]},
    "no operation": {"applyOps": [{"op": "n", "ns": "", "o": {"msg": "x"}}]}, "several": {"applyOps": [OP("i", o={"_id": 2}), OP("i", o={"_id": 3}), OP("d", o={"_id": 1})]}, "create a collection": {"applyOps": [{"op": "c", "ns": "@db.$cmd", "o": {"create": "n"}}]}, "drop a collection": {"applyOps": [{"op": "c", "ns": "@db.$cmd", "o": {"drop": "c"}}]}, "empty": {"applyOps": []}, "allowAtomic false": {"applyOps": [OP("i", o={"_id": 2})], "allowAtomic": False}, "comment": {"applyOps": [OP("i", o={"_id": 2})], "comment": "x"},
}, after=[ALL], **RSC)
table("applyOps", {
    "a text": {"applyOps": "x"}, "an operation a number": {"applyOps": [1]}, "no op": {"applyOps": [{"ns": "@db.c", "o": {"_id": 2}}]}, "op unknown": {"applyOps": [OP("z", o={"_id": 2})]}, "no ns": {"applyOps": [{"op": "i", "o": {"_id": 2}}]}, "no o": {"applyOps": [OP("i")]}, "an update without o2": {"applyOps": [OP("u", o={"$v": 2, "diff": {}})]}, "an update of what is not there": {"applyOps": [OP("u", o2={"_id": 9}, o={"$v": 2, "diff": {"u": {"a": 5}}})]}, "an insert without _id": {"applyOps": [OP("i", o={"a": 2})]},
    "one good, one bad": {"applyOps": [OP("i", o={"_id": 2}), OP("z", o={})]}, "an update with operators": taken({"applyOps": [OP("u", o2={"_id": 1}, o={"$set": {"a": 5}})]}), "a collection that does not exist": {"applyOps": [{"op": "i", "ns": "@db.nope", "o": {"_id": 1}}]}, "a database that does not exist": {"applyOps": [{"op": "i", "ns": "@db_nope.c", "o": {"_id": 1}}]},
}, after=[ALL], ok=False, **RSC)

# ---- sessions ----
UUID = lambda b: {"id": Binary(b * 16, 4)}
SET_IDS = {"ignore": ["id.id", "cursor.id"]}
case("startSession", "gives an id and a time", {"startSession": 1}, {"startSession": 1, "$db": "elsewhere"}, {"startSession": 1, "comment": "x"}, **SET_IDS)
case("startSession", "every id is another", lambda x: (lambda a: [len({a.command("startSession")["id"]["id"].hex() if isinstance(a.command("startSession")["id"]["id"], bytes) else str(a.command("startSession")["id"]["id"]) for _ in range(50)}), type(a.command("startSession")["id"]["id"]).__name__])(x.client().admin))
case("startSession", "then used by commands", {"run": {"startSession": 1}, "as": "s"}, {"run": {"find": "c", "batchSize": 1, "lsid": Ref("s.id")}, "as": "f"}, {"getMore": Ref("f.cursor.id"), "collection": "c", "lsid": Ref("s.id"), "batchSize": 1}, no({"getMore": Ref("f.cursor.id"), "collection": "c"}), no({"getMore": Ref("f.cursor.id"), "collection": "c", "lsid": UUID(b"z")}), {"endSessions": [Ref("s.id")]}, setup=SETUP, **SET_IDS)
case("startSession", "unknown option", {"startSession": 1, "nope": 1}, **SET_IDS)
for c in ("endSessions", "refreshSessions", "killSessions"):
    table(c, {"one that is not known": {c: [UUID(b"a")]}, "none": {c: []} if c != "killSessions" else {c: [UUID(b"q")]}, "several": {c: [UUID(b"a"), UUID(b"b"), UUID(b"a")]}, "comment": {c: [UUID(b"a")], "comment": 1}, "in another database": {c: [UUID(b"a")], "$db": "elsewhere"}})
    table(c, {"a number": {c: 1}, "a document": {c: UUID(b"a")}, "a number in the list": {c: [1]}, "without the id": {c: [{}]}, "id a text": {c: [{"id": "x"}]}, "id of another kind of binary": {c: [{"id": Binary(b"a" * 16)}]}, "id of 5 bytes": {c: [{"id": Binary(b"abcde", 4)}]}, "id with an unknown field": {c: [{**UUID(b"a"), "x": 1}]}, "id with another user's digest": taken({c: [{**UUID(b"a"), "uid": Binary(b"0" * 32)}]}), "unknown option": (taken if c == "killSessions" else no)({c: [UUID(b"a")], "nope": 1})}, ok=False)
OPEN = [{"run": {"startSession": 1}, "as": "s"}, {"run": {"find": "c", "batchSize": 1, "lsid": Ref("s.id")}, "as": "f"}]
USE = {"getMore": Ref("f.cursor.id"), "collection": "c", "lsid": Ref("s.id")}
case("killSessions", "ends the session's cursors", *OPEN, {"killSessions": [Ref("s.id")]}, no(USE), setup=SETUP, **SET_IDS)
case("endSessions", "and the session's cursors", *OPEN, {"endSessions": [Ref("s.id")]}, {"run": USE, "fails": "maybe", "only": ["code"]}, setup=SETUP, state=False, **SET_IDS)
case("refreshSessions", "keeps the session's cursors", *OPEN, {"refreshSessions": [Ref("s.id")]}, USE, setup=SETUP, **SET_IDS)
case("killAllSessions", "ends the cursors of all", *OPEN, {"killAllSessions": []}, no(USE), setup=SETUP, **ALONE, **SET_IDS)
case("killAllSessions", "of another user", *OPEN, {"run": {"killAllSessions": [{"user": "nobody", "db": "x"}]}, "fails": "maybe"}, {"run": USE, "fails": "maybe"}, setup=SETUP, **ALONE, **SET_IDS)
table("killAllSessions", {"a number": {"killAllSessions": 1}, "a text in the list": {"killAllSessions": ["u"]}, "a user without a database": {"killAllSessions": [{"user": "u"}]}, "unknown field": {"killAllSessions": [{"user": "u", "db": "d", "x": 1}]}, "unknown option": taken({"killAllSessions": [], "nope": 1})}, ok=False, **ALONE)
case("killAllSessionsByPattern", "ends the session's cursors", *OPEN, {"killAllSessionsByPattern": [{"lsid": {"id": Ref("s.id.id"), "uid": Binary(bytes.fromhex("e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"))}}]}, no(USE), setup=SETUP, **ALONE, **SET_IDS)
case("killAllSessionsByPattern", "of another session", *OPEN, {"killAllSessionsByPattern": [{"lsid": {**UUID(b"k"), "uid": Binary(b"0" * 32)}}]}, USE, setup=SETUP, **ALONE, **SET_IDS)
case("killAllSessionsByPattern", "all", *OPEN, {"killAllSessionsByPattern": []}, no(USE), setup=SETUP, **ALONE, **SET_IDS)
case("killAllSessionsByPattern", "by the digest of the user", *OPEN, {"killAllSessionsByPattern": [{"uid": Binary(bytes.fromhex("e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"))}]}, no(USE), setup=SETUP, **ALONE, **SET_IDS)
table("killAllSessionsByPattern", {"a number": {"killAllSessionsByPattern": 1}, "a text in the list": {"killAllSessionsByPattern": ["u"]}, "lsid without uid": {"killAllSessionsByPattern": [{"lsid": UUID(b"a")}]}, "unknown field": {"killAllSessionsByPattern": [{"x": 1}]}, "unknown option": taken({"killAllSessionsByPattern": [], "nope": 1})}, ok=False, **ALONE)
for title, l in {"a number": 1, "empty": {}, "id a text": {"id": "x"}, "id of 5 bytes": {"id": Binary(b"abcde", 4)}, "unknown field": {**UUID(b"a"), "x": 1}, "another user's digest": {**UUID(b"a"), "uid": Binary(b"0" * 32)}}.items():
    case("startSession", f"a command with an lsid that is wrong: {title}", {"run": {"find": "c", "limit": 1, "lsid": l}, "fails": "maybe"}, setup=SETUP)

# ---- the commands of a replica set; elections and members are tested elsewhere ----
R1 = {"on": "replset", "lane": "cluster parameters"}
case("replSetGetStatus", "facts", {"run": adm("replSetGetStatus"), "only": ["set", "myState", "majorityVoteCount", "writeMajorityCount", "votingMembersCount", "writableVotingMembersCount", "heartbeatIntervalMillis", "syncSourceHost", "syncSourceId", "members.*._id", "members.*.health", "members.*.state", "members.*.stateStr", "members.*.self", "ok"]}, on="replset")
case("replSetGetStatus", "fields of the reply", lambda x: (lambda r: [sorted(k for k in r if k not in ("$clusterTime", "operationTime")), sorted(r["members"][0]), sorted(r["optimes"])])(x.client().admin.command("replSetGetStatus")), on="replset")
case("replSetGetConfig", "facts", {"run": adm("replSetGetConfig"), "ignore": ["config.members.*.host", "config.settings.replicaSetId", "config.term", "config.version"]}, {"run": adm("replSetGetConfig", commitmentStatus=True), "until": {"commitmentStatus": True}, "timeout": 10, "only": ["commitmentStatus", "ok"]}, on="replset")
case("replSetFreeze", "on a primary", {"run": adm("replSetFreeze", 5), "fails": "maybe"}, {"run": adm("replSetFreeze", 0), "fails": "maybe"}, **R1)
case("replSetMaintenance", "on a primary", no(adm("replSetMaintenance", True)), no(adm("replSetMaintenance", False)), **R1)
case("replSetSyncFrom", "itself and nobody", no(adm("replSetSyncFrom", "example.invalid:1")), no(adm("replSetSyncFrom", "x")), no(adm("replSetSyncFrom", 5)), **R1)
case("replSetAbortPrimaryCatchUp", "when not catching up", {"run": adm("replSetAbortPrimaryCatchUp"), "fails": "maybe"}, **R1)
OPLOG = {"run": {"collStats": "oplog.rs", "$db": "local"}, "only": ["maxSize", "capped", "ok"]}
case("replSetResizeOplog", "larger and back", adm("replSetResizeOplog", size=2000.0), OPLOG, adm("replSetResizeOplog", size=990.0), OPLOG, **R1)
case("replSetResizeOplog", "minRetentionHours", adm("replSetResizeOplog", minRetentionHours=1.5), adm("replSetResizeOplog", minRetentionHours=0.0), **R1)
table("replSetResizeOplog", {"too small": adm("replSetResizeOplog", size=10.0), "size an int": taken(adm("replSetResizeOplog", size=990)), "size a text": adm("replSetResizeOplog", size="x"), "neither": taken(adm("replSetResizeOplog")), "minRetentionHours below zero": adm("replSetResizeOplog", minRetentionHours=-1.0), "unknown option": adm("replSetResizeOplog", size=990.0, x=1)}, after=[OPLOG], ok=False, **R1)
case("replSetInitiate", "again", no(adm("replSetInitiate", {"_id": "rs", "members": [{"_id": 0, "host": "127.0.0.1:1"}]})), no(adm("replSetInitiate")), **R1)
WAIT = {"run": adm("hello"), "until": {"isWritablePrimary": True}, "timeout": 40, "only": ["isWritablePrimary"]}
case("replSetStepDown", "with nobody to take over", no(adm("replSetStepDown", 1, secondaryCatchUpPeriodSecs=1)), adm("replSetStepDown", 1, force=True), WAIT, **R1)
table("replSetStepDown", {"below zero": adm("replSetStepDown", -1), "a text": adm("replSetStepDown", "x"), "catch-up longer than the wait": adm("replSetStepDown", 5, secondaryCatchUpPeriodSecs=10), "catch-up below zero": adm("replSetStepDown", 5, secondaryCatchUpPeriodSecs=-1)}, after=[WAIT], ok=False, **R1)


def reconfig(change, force=False):
    """Sends the present configuration with a change, and puts it back afterwards."""
    def run(x):
        a = x.client().admin
        old = a.command("replSetGetConfig")["config"]
        new = {**old, "version": old["version"] + 1, "members": [dict(m) for m in old["members"]], "settings": dict(old["settings"])}
        change(new)
        try:
            out = ["done", a.command({"replSetReconfig": new, **({"force": True} if force else {})})["ok"]]
        except Exception as e:
            out = ["refused", e.code]
        got = a.command("replSetGetConfig")["config"]
        out += [got["version"] - old["version"] if not force else got["version"] > old["version"], [{k: v for k, v in m.items() if k != "host"} for m in got["members"]], {k: v for k, v in got["settings"].items() if k != "replicaSetId"}]
        if got != old:
            a.command({"replSetReconfig": {**{k: v for k, v in old.items() if k != "term"}, "version": got["version"] + 1}})
        return out
    return run


for title, change in {"nothing but the version": lambda c: None, "priority 5": lambda c: c["members"][0].update(priority=5), "tags": lambda c: c["members"][0].update(tags={"dc": "east"}), "a write concern of tags": lambda c: (c["members"][0].update(tags={"dc": "east"}), c["settings"].update(getLastErrorModes={"m": {"dc": 1}})), "electionTimeoutMillis": lambda c: c["settings"].update(electionTimeoutMillis=5000), "heartbeatIntervalMillis": lambda c: c["settings"].update(heartbeatIntervalMillis=1000),
                      "the same version": lambda c: c.update(version=c["version"] - 1), "another name": lambda c: c.update(_id="other"), "no members": lambda c: c.update(members=[]), "priority 0 for the only one": lambda c: c["members"][0].update(priority=0), "priority below zero": lambda c: c["members"][0].update(priority=-1), "votes 2": lambda c: c["members"][0].update(votes=2), "votes 0": lambda c: c["members"][0].update(votes=0), "hidden with a priority": lambda c: c["members"][0].update(hidden=True),
                      "a delay with a priority": lambda c: c["members"][0].update(secondaryDelaySecs=5), "arbiterOnly for a member with data": lambda c: c["members"][0].update(arbiterOnly=True), "unknown member field": lambda c: c["members"][0].update(nope=1), "unknown field": lambda c: c.update(nope=1), "unknown setting": lambda c: c["settings"].update(nope=1), "two members of one id": lambda c: c["members"].append({"_id": 0, "host": "127.0.0.1:1"}), "a host twice": lambda c: c["members"].append({"_id": 1, "host": c["members"][0]["host"]}),
                      "itself left out": lambda c: c["members"].__setitem__(0, {"_id": 1, "host": "127.0.0.1:1"}), "host without a port": lambda c: c["members"].append({"_id": 1, "host": ""})}.items():
    case("replSetReconfig", title, reconfig(change), **R1)
case("replSetReconfig", "by force", reconfig(lambda c: c["members"][0].update(priority=3), force=True), **R1)
for c, v in (("replSetGetStatus", 1), ("replSetGetConfig", 1), ("replSetFreeze", 1), ("replSetReconfig", {}), ("replSetStepDown", 1), ("replSetMaintenance", True), ("replSetSyncFrom", "x:1"), ("replSetAbortPrimaryCatchUp", 1), ("replSetInitiate", {}), ("replSetResizeOplog", 1)):
    outside(c, v)
    case(c, "without --replSet", no(adm(c, v, **({"size": 990.0} if c == "replSetResizeOplog" else {}))), **ALONE)
    if c not in ("replSetInitiate", "replSetReconfig", "replSetResizeOplog", "replSetStepDown"):
        case(c, "option that no command knows", {"run": adm(c, v, nope=1), "fails": "maybe", "only": ["ok", "code"]}, **R1)

# ---- certificates and the cache of users: more in the security cases ----
case("rotateCertificates", "with TLS", adm("rotateCertificates"), adm("rotateCertificates", message="new ones"), adm("ping"), on="auth", **ALONE)
case("rotateCertificates", "without TLS", {"run": adm("rotateCertificates"), "fails": "maybe"}, **ALONE)
table("rotateCertificates", {"message a number": adm("rotateCertificates", message=5), "unknown option": adm("rotateCertificates", nope=1), "outside the admin database": {"rotateCertificates": 1}}, ok=False, on="auth", **ALONE)
USERS = ("Users and security", "invalidateUserCache")
case("invalidateUserCache", "in any database", {"invalidateUserCache": 1}, adm("invalidateUserCache"), adm("invalidateUserCache", comment="x"), {"run": adm("invalidateUserCache", nope=1), "fails": "maybe"}, area=USERS[0], on="auth")
case("invalidateUserCache", "signed-in users stay signed in", {"createUser": "u", "pwd": "pw", "roles": ["read"]}, {"run": {"find": "c"}, "client": "a", "user": ("u", "pw", "@db")}, {"invalidateUserCache": 1}, {"run": {"find": "c"}, "client": "a"}, area=USERS[0], on="auth")
