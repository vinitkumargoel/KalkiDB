"""Commands about the server itself: what it says of itself, its settings, and what is running."""
import re
import threading
import time

from bson import Int64, Timestamp

from cases._make import maker, no, taken
from lib import Ref

CASES, case, table = maker("Other commands")
ALONE = {"lane": "server settings"}   # servers of their own


def adm(name, value=1, **more):
    return {name: value, **more, "$db": "admin"}


def kinds(v, deep=2):
    """The names of all fields down to a depth, each with its kind of value: numbers of any type count as one."""
    if isinstance(v, dict):
        return {k: kinds(x, deep - 1) for k, x in v.items()} if deep else "document"
    return "number" if isinstance(v, (int, float)) and not isinstance(v, bool) else type(v).__name__


def shape(feature, name, cmd, deep=2, leave=(), **more):
    """Compares the fields of a reply and their kinds, for replies whose values differ from machine to machine."""
    def run(x):
        r = x.client().admin.command({k: v for k, v in cmd.items() if k != "$db"})
        return {k: v for k, v in kinds(dict(r), deep).items() if k not in leave}
    case(feature, name, run, **more)


def outside(cmd, value=1, **more):
    """A command that only the admin database takes."""
    case(cmd, "outside the admin database", no({cmd: value, **more}))


def unknown(cmd, value=1, ignored=False, **more):
    case(cmd, "option that no command knows", (taken if ignored else no)({cmd: value, **more, "nope": 1, "$db": "admin"}))


# ---- hello and friends ----
VARY = ["topologyVersion", "localTime", "connectionId", "me", "hosts", "primary", "setVersion", "electionId", "lastWrite"]
for cmd in ("hello", "isMaster", "ismaster"):
    F = "hello" if cmd == "hello" else "isMaster"
    T = "" if cmd != "ismaster" else ", in small letters"
    case(F, "alone" + T, {"run": {cmd: 1}, "ignore": VARY})
    case(F, "in another database" + T, {"run": {cmd: 1, "$db": "elsewhere"}, "ignore": VARY})
    case(F, "in a replica set" + T, {"run": {cmd: 1}, "ignore": VARY}, on="replset")
    case(F, "fields in a replica set" + T, lambda x, cmd=cmd: sorted(k for k in x.client().admin.command(cmd) if k not in ("$clusterTime", "operationTime")), on="replset")
case("hello", "helloOk", {"run": {"isMaster": 1, "helloOk": True}, "ignore": VARY}, {"run": {"isMaster": 1, "helloOk": False}, "ignore": VARY}, {"run": {"hello": 1, "helloOk": True}, "ignore": VARY})
case("hello", "client data", {"run": {"hello": 1, "client": {"driver": {"name": "t", "version": "1"}, "os": {"type": "Linux"}, "application": {"name": "harness"}}}, "client": "n", "ignore": VARY}, {"run": {"hello": 1, "client": {"driver": {"name": "t", "version": "1"}, "os": {"type": "Linux"}}}, "client": "n", "fails": True})
CLIENT = {"driver": {"name": "t", "version": "1"}, "os": {"type": "Linux"}}
for title, c in {"without a driver": {"os": {"type": "Linux"}}, "without a system": {"driver": {"name": "t", "version": "1"}}, "a number": 1, "of 600 bytes": {**CLIENT, "platform": "x" * 600}, "application name of 200 bytes": {**CLIENT, "application": {"name": "x" * 200}}, "driver a text": {**CLIENT, "driver": "x"}}.items():
    case("hello", f"client data {title}", {"run": {"hello": 1, "client": c}, "client": "n", "fails": True})
for title, c in {"compression snappy and zlib": {"compression": ["snappy", "zlib"]}, "compression zstd": {"compression": ["zstd"]}, "compression unknown": {"compression": ["x"]}, "compression empty": {"compression": []}, "saslSupportedMechs of nobody": {"saslSupportedMechs": "admin.nobody"}, "loadBalanced": {"loadBalanced": False}, "comment": {"comment": "x"}}.items():
    case("hello", title, {"run": {"hello": 1, **c}, "client": "n", "ignore": VARY, "sets": ["saslSupportedMechs"]})
case("hello", "wait for a change", {"run": {"hello": 1}, "as": "h", "ignore": VARY}, {"run": {"hello": 1, "topologyVersion": Ref("h.topologyVersion"), "maxAwaitTimeMS": 200}, "ignore": VARY})
case("hello", "wait takes as long as asked", lambda x: (lambda a, h, t: [a.command("hello", topologyVersion=h["topologyVersion"], maxAwaitTimeMS=400)["ok"], .35 < time.time() - t < 3])(x.client().admin, x.client().admin.command("hello"), time.time()))
table("hello", {"maxAwaitTimeMS alone": {"hello": 1, "maxAwaitTimeMS": 100}, "topologyVersion alone": {"hello": 1, "topologyVersion": {"processId": Ref("h.topologyVersion.processId"), "counter": Int64(0)}}, "maxAwaitTimeMS below zero": {"hello": 1, "topologyVersion": Ref("h.topologyVersion"), "maxAwaitTimeMS": -1}, "topologyVersion a text": {"hello": 1, "topologyVersion": "x", "maxAwaitTimeMS": 5}, "unknown option": taken({"hello": 1, "nope": 1})},
      before=[{"run": {"hello": 1}, "as": "h", "ignore": VARY}], ok=False, ignore=VARY)
for F, C in (("ping", "ping"), ("whatsmyuri", "whatsmyuri"), ("buildInfo", "buildInfo"), ("features", "features")):
    V = {"ignore": ["you", "gitVersion", "openssl", "buildEnvironment", "allocator", "javascriptEngine", "sysInfo", "storageEngines", "modules", "debug", "oidMachine", "loaderFlags", "compilerFlags"]}
    case(F, "in any database", {"run": {C: 1}, **V}, {"run": {C: 1, "$db": "elsewhere"}, **V})
    case(F, "argument of another type", {"run": {C: "x"}, **V}, {"run": {C: None}, **V}, {"run": {C: {}}, **V})
    case(F, "comment and maxTimeMS", {"run": {C: 1, "comment": {"a": 1}, "maxTimeMS": 1000}, **V})
shape("buildInfo", "fields of the reply", adm("buildInfo"), 1)
shape("features", "fields of the reply", adm("features"), 2)
case("features", "oidReset", lambda x: (lambda r: [sorted(r), r.get("oidOld") is not None])(x.client().admin.command("features", oidReset=1)))
case("ping", "a thousand on one connection", lambda x: (lambda a: sum(a.command("ping")["ok"] for _ in range(1000)))(x.client().admin))
case("whatsmyuri", "is the address of the connection", lambda x: bool(re.fullmatch(r"127\.0\.0\.1:\d+", x.client().admin.command("whatsmyuri")["you"])))

# ---- listCommands ----
WANT = ("find", "insert", "update", "delete", "aggregate", "count", "distinct", "findAndModify", "getMore", "killCursors", "create", "drop", "dropDatabase", "createIndexes", "dropIndexes", "listIndexes", "listCollections", "listDatabases", "collMod", "collStats", "dbStats", "dataSize", "validate", "compact", "reIndex", "renameCollection", "convertToCapped",
        "cloneCollectionAsCapped", "dbHash", "filemd5", "explain", "ping", "hello", "isMaster", "buildInfo", "hostInfo", "serverStatus", "top", "lockInfo", "features", "connPoolStats", "whatsmyuri", "listCommands", "getParameter", "setParameter", "getCmdLineOpts", "getLog", "logRotate", "shutdown", "fsync", "fsyncUnlock", "currentOp", "killOp", "profile", "startSession",
        "refreshSessions", "endSessions", "killSessions", "killAllSessions", "killAllSessionsByPattern", "createUser", "updateUser", "dropUser", "dropAllUsersFromDatabase", "grantRolesToUser", "revokeRolesFromUser", "usersInfo", "createRole", "updateRole", "dropRole", "dropAllRolesFromDatabase", "grantPrivilegesToRole", "revokePrivilegesFromRole", "grantRolesToRole",
        "revokeRolesFromRole", "rolesInfo", "invalidateUserCache", "logout", "connectionStatus", "saslStart", "saslContinue", "authenticate", "planCacheClear", "planCacheSetFilter", "planCacheListFilters", "planCacheClearFilters", "setQuerySettings", "removeQuerySettings", "getDefaultRWConcern", "setDefaultRWConcern", "getClusterParameter", "setClusterParameter",
        "setUserWriteBlockMode", "autoCompact", "validateDBMetadata", "dbCheck", "rotateCertificates", "applyOps", "setFeatureCompatibilityVersion", "dropConnections", "bulkWrite", "mapReduce", "abortTransaction", "commitTransaction", "replSetGetStatus", "replSetGetConfig", "replSetFreeze", "replSetInitiate", "replSetReconfig", "replSetStepDown", "replSetMaintenance",
        "replSetSyncFrom", "replSetResizeOplog", "replSetAbortPrimaryCatchUp")
for c in WANT:
    case("listCommands", f"says of {c}", lambda x, c=c: {k: v for k, v in x.client().admin.command("listCommands")["commands"].get(c, {"missing": True}).items() if k != "help"})
case("listCommands", "option that no command knows", {"run": {"listCommands": 1, "nope": 1}, "only": ["ok"]})
case("listCommands", "in any database", {"run": {"listCommands": 1}, "only": ["ok"]}, {"run": {"listCommands": "x", "$db": "elsewhere"}, "only": ["ok"]})

# ---- the machine and the process ----
shape("hostInfo", "fields of the reply", adm("hostInfo"), 2, leave=("extra",))
shape("hostInfo", "fields under extra", adm("hostInfo"), 3)
case("hostInfo", "facts that both must agree on", lambda x: (lambda r: [r["system"][k] for k in ("numCores", "cpuArch", "cpuAddrSize", "memSizeMB")] + [r["os"]["type"]])(x.client().admin.command("hostInfo")))
unknown("hostInfo")
shape("getCmdLineOpts", "fields of the reply", adm("getCmdLineOpts"), 1)
case("getCmdLineOpts", "names the port and the directory", lambda x: (lambda r: [type(r["argv"]).__name__, r["parsed"]["net"]["port"] == x.port, "dbPath" in r["parsed"]["storage"]])(x.client().admin.command("getCmdLineOpts")))
outside("getCmdLineOpts")
unknown("getCmdLineOpts")
SECTIONS = ("asserts", "catalogStats", "connections", "electionMetrics", "extra_info", "flowControl", "globalLock", "indexBuilds", "indexBulkBuilder", "indexStats", "locks", "logicalSessionRecordCache", "network", "opLatencies", "opcounters", "opcountersRepl", "queues", "readConcernCounters", "readPreferenceCounters", "scramCache", "security", "storageEngine", "tcmalloc",
            "transactions", "transportSecurity", "twoPhaseCommitCoordinator", "wiredTiger", "writeBacksQueued", "mem", "metrics", "defaultRWConcern", "featureCompatibilityVersion", "querySettings", "queryStats", "changeStreamPreImages", "service", "process", "pid", "uptime", "uptimeMillis", "uptimeEstimate", "localTime", "host", "version")
for s in SECTIONS:
    case("serverStatus", f"section {s}", lambda x, s=s: kinds(x.client().admin.command("serverStatus").get(s, "missing"), 1))
case("serverStatus", "metrics.apiVersions by application", lambda x: (lambda c: (c.admin.command("ping"), c.admin.command("ping", apiVersion="1"), sorted(c.admin.command("serverStatus")["metrics"]["apiVersions"]["versions of " + x.name]))[2])(x.client(appname="versions of " + x.name)))
for s in ("commands", "cursor", "document", "operation", "queryExecutor", "record", "ttl", "getLastError", "aggStageCounters", "operatorCounters", "query", "repl", "abortExpiredTransactions", "changeStreams", "dotsAndDollarsFields", "mongos", "network"):
    case("serverStatus", f"metrics.{s}", lambda x, s=s: kinds(x.client().admin.command("serverStatus")["metrics"].get(s, "missing"), 1 if s not in ("commands", "aggStageCounters", "operatorCounters") else 0))
case("serverStatus", "sections left out", {"run": {"serverStatus": 1, "metrics": 0, "locks": 0, "wiredTiger": 0, "asserts": 0, "opcounters": 0}, "only": ["metrics", "locks", "wiredTiger", "asserts", "opcounters", "ok"]})
case("serverStatus", "sections asked for", lambda x: [k in x.client().admin.command("serverStatus", latchAnalysis=1, mirroredReads=1, tenantMigrations=1) for k in ("mirroredReads",)])
case("serverStatus", "only some sections", lambda x: sorted(k for k in x.client().admin.command("serverStatus", none=1, opcounters=1) if k not in ("$clusterTime", "operationTime")))
case("serverStatus", "in another database", {"run": {"serverStatus": 1}, "only": ["process", "ok"]})


def counted(x):
    """Counters must grow by what was done."""
    a, c = x.client().admin, x.db.c
    def now():
        s = a.command("serverStatus")
        return [s["opcounters"][k] for k in ("insert", "query", "update", "delete", "getmore")] + [s["metrics"]["document"][k] for k in ("inserted", "updated", "deleted", "returned")] + [s["metrics"]["commands"]["count"][k] for k in ("total", "failed")]
    before = now()
    c.insert_many([{"_id": i} for i in range(10)])
    c.update_many({"_id": {"$lt": 4}}, {"$set": {"a": 1}})
    c.delete_many({"_id": {"$gt": 7}})
    list(c.find({}, batch_size=3))
    c.count_documents({})
    for q in (5, "x"):
        try:
            x.db.command("count", "c", query=q)
        except Exception:
            pass
    return [b - a for a, b in zip(before, now())]


case("serverStatus", "counters grow by what was done", counted, **ALONE)
def connections(x):
    """Five more clients must show in the count."""
    a = x.client().admin
    was = a.command("serverStatus")["connections"]["current"]
    more = [x.client(maxPoolSize=1, serverMonitoringMode="poll", heartbeatFrequencyMS=60000) for _ in range(5)]
    for c in more:
        c.admin.command("ping")
    grown = a.command("serverStatus")["connections"]["current"] - was
    for c in more:
        c.close()
    return grown >= 5   # not the exact number: a driver may open more than one each


case("serverStatus", "connections are counted", connections, **ALONE)
shape("top", "fields of the reply", adm("top"), 1)
case("top", "fields and counts of one collection", lambda x: (x.db.c.insert_one({"_id": 1}), list(x.db.c.find()), list(x.db.c.find()), x.db.c.update_one({"_id": 1}, {"$set": {"a": 1}}), x.db.c.delete_one({"_id": 1}), {k: v["count"] for k, v in x.client().admin.command("top")["totals"][f"{x.db.name}.c"].items()})[-1])
case("top", "a dropped collection is gone", lambda x: (x.db.c.insert_one({"_id": 1}), x.db.c.drop(), f"{x.db.name}.c" in x.client().admin.command("top")["totals"])[-1])
outside("top")
case("top", "option that no command knows", {"run": adm("top", nope=1), "only": ["ok"]})
shape("connPoolStats", "fields of the reply", adm("connPoolStats"), 1)
case("connPoolStats", "in another database", {"run": {"connPoolStats": 1}, "only": ["totalInUse", "totalAvailable", "numClientConnections", "ok"]})
case("connPoolStats", "option that no command knows", {"run": adm("connPoolStats", nope=1), "only": ["ok"]})
case("dropConnections", "of a host that nobody uses", adm("dropConnections", hostAndPort=["example.invalid:27017"]))
case("dropConnections", "none", adm("dropConnections", hostAndPort=[]))
table("dropConnections", {"no hosts": adm("dropConnections"), "a text": adm("dropConnections", hostAndPort="a:1"), "a host without a port": taken(adm("dropConnections", hostAndPort=["a"])), "an empty host": adm("dropConnections", hostAndPort=[""]), "a port that is no number": adm("dropConnections", hostAndPort=["a:b"]), "a number": adm("dropConnections", hostAndPort=[1])}, ok=False)
outside("dropConnections", hostAndPort=["a:1"])
shape("lockInfo", "fields of the reply", adm("lockInfo"), 1)
outside("lockInfo")
unknown("lockInfo")

# ---- the log ----
case("getLog", "names", {"getLog": "*", "$db": "admin"})
shape("getLog", "global", {"getLog": "global"}, 1)
shape("getLog", "startupWarnings", {"getLog": "startupWarnings"}, 1)
case("getLog", "lines are JSON with the usual fields", lambda x: (lambda r: [set(__import__("json").loads(l)) >= {"t", "s", "c", "id", "ctx", "msg"} for l in r["log"][-3:]] + [r["totalLinesWritten"] >= len(r["log"])])(x.client().admin.command("getLog", "global")))
table("getLog", {"unknown": adm("getLog", "nope"), "a number": adm("getLog", 1), "empty": adm("getLog", ""), "null": adm("getLog", None)}, ok=False)
outside("getLog", "global")
unknown("getLog", "global")
case("logRotate", "a word for the log", adm("logRotate", comment="harness"), **ALONE)
case("logRotate", "only the server's log", adm("logRotate", "server"), **ALONE)
case("logRotate", "then the log goes on", adm("logRotate"), adm("ping"), {"run": adm("getLog", "global"), "only": ["ok"]}, **ALONE)
table("logRotate", {"unknown log": adm("logRotate", "nope"), "false": taken(adm("logRotate", False)), "null": adm("logRotate", None)}, ok=False, **ALONE)
outside("logRotate")
unknown("logRotate")

# ---- getParameter, setParameter ----
PARAMS = ("logLevel", "quiet", "notablescan", "ttlMonitorEnabled", "ttlMonitorSleepSecs", "cursorTimeoutMillis", "maxTransactionLockRequestTimeoutMillis", "transactionLifetimeLimitSeconds", "internalQueryMaxBlockingSortMemoryUsageBytes", "internalQueryFacetBufferSizeBytes", "internalDocumentSourceGroupMaxMemoryBytes", "internalQueryPlannerMaxIndexedSolutions",
          "maxIndexBuildMemoryUsageMegabytes", "authenticationMechanisms", "scramIterationCount", "scramSHA256IterationCount", "saslauthdPath", "enableLocalhostAuthBypass", "maxNumActiveUserIndexBuilds", "localLogicalSessionTimeoutMinutes", "logicalSessionRefreshMillis", "maxSessions", "requireApiVersion", "syncdelay", "journalCommitInterval", "tlsMode", "clusterAuthMode",
          "featureCompatibilityVersion", "logComponentVerbosity", "allowDiskUseByDefault", "opensslCipherConfig", "disableJavaScriptJIT", "connPoolMaxConnsPerHost", "tcmallocReleaseRate", "minSnapshotHistoryWindowInSeconds", "supportCompatibilityFormPrivateRangeQueries", "redactClientLogData", "wiredTigerConcurrentReadTransactions", "indexMaxNumGeneratedKeysPerDocument",
          "changeStreamOptions", "auditAuthorizationSuccess", "diagnosticDataCollectionEnabled", "tlsWithholdClientCertificate", "KeysRotationIntervalSec", "watchdogPeriodSeconds")
for p in PARAMS:
    case("getParameter", f"{p}", {"run": adm("getParameter", **{p: 1}), "fails": "maybe"})
    case("getParameter", f"{p}, with showDetails", {"run": adm("getParameter", {"showDetails": True}, **{p: 1}), "fails": "maybe"})
case("getParameter", "several at once", adm("getParameter", logLevel=1, quiet=1, notablescan=1))
case("getParameter", "one good, one unknown", adm("getParameter", logLevel=1, nope=1))
case("getParameter", "all names that everyone needs are in *", lambda x: (lambda r: {p: p in r for p in PARAMS})(x.client().admin.command("getParameter", "*")))
case("getParameter", "comment", adm("getParameter", logLevel=1, comment="x"))
for title, d in {"allParameters": {"allParameters": True}, "allParameters and showDetails": {"allParameters": True, "showDetails": True}, "setAt startup": {"allParameters": True, "setAt": "startup"}, "setAt runtime": {"allParameters": True, "setAt": "runtime"}}.items():
    case("getParameter", f"{title}: logLevel and tlsMode", lambda x, d=d: (lambda r: [r.get("logLevel"), "tlsMode" in r])(x.client().admin.command("getParameter", d)))
table("getParameter", {"unknown name": adm("getParameter", nope=1), "no name": adm("getParameter"), "setAt unknown": adm("getParameter", {"setAt": "x"}, logLevel=1), "unknown detail": adm("getParameter", {"x": 1}, logLevel=1), "name in other capitals": adm("getParameter", LOGLEVEL=1)}, ok=False)
outside("getParameter", logLevel=1)
SET = lambda **p: adm("setParameter", **p)
for p, new, old in (("logLevel", 1, 0), ("quiet", True, False), ("notablescan", True, False), ("ttlMonitorEnabled", False, True), ("cursorTimeoutMillis", 5000, 600000), ("ttlMonitorSleepSecs", 2, 1), ("maxTransactionLockRequestTimeoutMillis", 10, 5), ("transactionLifetimeLimitSeconds", 30, 60), ("internalQueryMaxBlockingSortMemoryUsageBytes", 1000000, 104857600), ("scramIterationCount", 5000, 10000),
                    ("scramSHA256IterationCount", 5000, 15000), ("syncdelay", 30.0, 60.0), ("journalCommitInterval", 50, 100), ("allowDiskUseByDefault", False, True), ("redactClientLogData", False, False), ("logicalSessionRefreshMillis", 1, 1), ("maxIndexBuildMemoryUsageMegabytes", 300, 200), ("requireApiVersion", False, False), ("disableJavaScriptJIT", True, True)):
    case("setParameter", f"{p} there and back", {"run": SET(**{p: new}), "fails": "maybe"}, {"run": adm("getParameter", **{p: 1}), "fails": "maybe"}, {"run": SET(**{p: old}), "fails": "maybe"}, {"run": adm("getParameter", **{p: 1}), "fails": "maybe"}, **ALONE)
case("setParameter", "logComponentVerbosity", {"run": SET(logComponentVerbosity={"command": {"verbosity": 1}, "storage": {"journal": {"verbosity": 2}}})}, adm("getParameter", logComponentVerbosity=1), {"run": SET(logComponentVerbosity={"verbosity": 0, "command": {"verbosity": -1}, "storage": {"verbosity": -1, "journal": {"verbosity": -1}}})}, adm("getParameter", logComponentVerbosity=1), **ALONE)
case("setParameter", "notablescan stops scans", {"insert": "c", "documents": [{"_id": 1, "a": 1}]}, SET(notablescan=True), no({"find": "c", "filter": {"a": 1}}), {"find": "c", "filter": {"_id": 1}},  {"find": "c", "filter": {"_id": {"$gte": 0}}},
     {"createIndexes": "c", "indexes": [{"key": {"a": 1}, "name": "a_1"}]}, {"find": "c", "filter": {"a": 1}}, no({"update": "c", "updates": [{"q": {"b": 1}, "u": {"$set": {"x": 1}}}]}), no({"aggregate": "c", "pipeline": [{"$match": {"b": 1}}], "cursor": {}}), no({"count": "c", "query": {"b": 1}}), SET(notablescan=False), {"find": "c", "filter": {"b": 1}}, **ALONE)
case("setParameter", "ttlMonitorEnabled false keeps documents", {"createIndexes": "c", "indexes": [{"key": {"t": 1}, "name": "t", "expireAfterSeconds": 0}]}, SET(ttlMonitorEnabled=False), {"sleep": 1.2}, {"insert": "c", "documents": [{"_id": 1, "t": __import__("datetime").datetime(2020, 1, 1)}]}, {"sleep": 2.5}, {"count": "c"}, SET(ttlMonitorEnabled=True), {"run": {"count": "c"}, "until": {"n": 0}, "timeout": 20}, **ALONE)
table("setParameter", {"unknown name": SET(nope=1), "none": SET(), "two at once": taken(SET(logLevel=0, quiet=False)), "logLevel a text": SET(logLevel="x"), "logLevel below zero": SET(logLevel=-1), "logLevel 6": taken(SET(logLevel=6)), "only at startup": SET(enableLocalhostAuthBypass=False), "only at startup too": SET(authenticationMechanisms=["SCRAM-SHA-256"]), "cursorTimeoutMillis a text": SET(cursorTimeoutMillis="x"),
                       "ttlMonitorSleepSecs 0": SET(ttlMonitorSleepSecs=0), "ttlMonitorSleepSecs below zero": SET(ttlMonitorSleepSecs=-1), "component unknown": SET(logComponentVerbosity={"nope": {"verbosity": 1}}), "scramIterationCount too small": SET(scramIterationCount=10), "read-only": SET(featureCompatibilityVersion="9.0"), "syncdelay below zero": SET(syncdelay=-5)}, after=[adm("getParameter", logLevel=1, quiet=1), SET(logLevel=0)], ok=False, **ALONE)
outside("setParameter", logLevel=0)

# ---- setFeatureCompatibilityVersion ----
FCV = lambda v, **o: adm("setFeatureCompatibilityVersion", v, **o)
case("setFeatureCompatibilityVersion", "to what it is", FCV("9.0", confirm=True), adm("getParameter", featureCompatibilityVersion=1), **ALONE)
table("setFeatureCompatibilityVersion", {"without confirm": FCV("9.0"), "confirm false": FCV("9.0", confirm=False), "too old": FCV("4.0", confirm=True), "too new": FCV("99.0", confirm=True), "a number": FCV(9.0, confirm=True), "nonsense": FCV("x", confirm=True), "empty": FCV("", confirm=True), "unknown option": FCV("9.0", confirm=True, x=1)}, after=[adm("getParameter", featureCompatibilityVersion=1)], ok=False, **ALONE)
outside("setFeatureCompatibilityVersion", "9.0", confirm=True)

# ---- currentOp, killOp ----
SLOW = {"aggregate": "c", "pipeline": [{"$match": {"$expr": {"$eq": [{"$reduce": {"input": {"$range": [0, 200000]}, "initialValue": "$_id", "in": {"$add": ["$$value", 1]}}}, 1]}}}], "cursor": {}, "comment": "slow one"}
BUSY = {"c": [{"_id": i} for i in range(200)]}
MINE = {"command.comment": "slow one", "ns": "@db.c"}
RUNNING = {"run": SLOW, "client": "b", "background": True, "as": "slow", "fails": True}
SEEN = {"run": adm("currentOp", **MINE), "until": {"inprog.0.op": "command"}, "timeout": 20, "as": "op"}
KILL = {"run": adm("killOp", op=Ref("op.inprog.0.opid"))}
case("currentOp", "shows and killOp ends a running command", RUNNING, {**SEEN, "only": ["inprog.*.op", "inprog.*.ns", "inprog.*.type", "inprog.*.active", "inprog.*.command.aggregate", "inprog.*.command.comment", "ok"]}, KILL, {"join": "slow", "fails": True}, {**SEEN, "until": {"inprog": []}, "timeout": 10, "only": ["ok", "inprog.*.ns"]}, setup=BUSY)
case("currentOp", "fields of a running command", lambda x: running(x, lambda a, op: {k: v for k, v in kinds(op, 1).items() if k not in ("planSummary", "queryFramework", "numYields", "locks", "waitingForFlowControl", "flowControlStats", "waitingForLatch", "currentOpTime", "cursor", "lsid", "transaction")}))
case("killOp", "a command that runs", RUNNING, {**SEEN, "only": ["ok"]}, KILL, {"join": "slow", "fails": True}, setup=BUSY)
case("killOp", "one that does not exist", adm("killOp", op=987654321), adm("killOp", op=0), adm("killOp", op=-5), adm("killOp", op=5.0), adm("killOp", op=5, comment="x"))
table("killOp", {"no op": adm("killOp"), "a text": adm("killOp", op="x"), "null": adm("killOp", op=None), "too large": adm("killOp", op=Int64(1 << 40)), "a fraction": adm("killOp", op=5.5)}, ok=False)
outside("killOp", op=1)
for title, o in {"plain": {}, "$all": {"$all": True}, "$ownOps": {"$ownOps": True}, "a filter that finds none": {"ns": "nope.nope"}, "comment": {"comment": "x"}}.items():
    case("currentOp", title, {"run": adm("currentOp", **o), "only": ["ok"]})
case("currentOp", "a filter that finds none gives an empty list", adm("currentOp", ns="nope.nope"))
case("currentOp", "$all shows idle connections", lambda x: (lambda keep: any(o.get("type") == "idleSession" or not o["active"] for o in x.client().admin.command({"currentOp": 1, "$all": True})["inprog"]))(x.client().admin.command("ping")))
case("currentOp", "finds itself", lambda x: [(o["op"], list(o["command"])[0], o["ns"], o["active"]) for o in x.client(appname="me").admin.command({"currentOp": 1, "appName": "me", "active": True, "command.currentOp": 1})["inprog"]])
case("currentOp", "unknown operator in the filter", no(adm("currentOp", ns={"$nope": 1})))
outside("currentOp")


def running(x, look):
    """Gives look the entry of a slow command while it runs, then ends it."""
    c = x.db.c
    c.insert_many([{"_id": i} for i in range(200)])

    def slow():
        try:
            x.client().get_database(x.db.name).command({k: v for k, v in SLOW.items()})
        except Exception:
            pass
    t = threading.Thread(target=slow)
    t.start()
    a = x.client().admin
    end = time.time() + 20
    while time.time() < end:
        ops = a.command({"currentOp": 1, "command.comment": "slow one", "ns": f"{x.db.name}.c"})["inprog"]
        if ops:
            out = look(a, ops[0])
            a.command("killOp", op=ops[0]["opid"])
            t.join()
            return out
        time.sleep(.02)
    return "never seen"


# ---- profile ----
PROF = {"run": {"profile": -1}, "only": ["was", "slowms", "sampleRate", "filter", "note", "ok"]}
table("profile", {"level 1": {"profile": 1}, "level 2": {"profile": 2}, "level 0": [{"profile": 2}, {"profile": 0}], "level a double": {"profile": 2.0}}, after=[PROF, {"profile": 0}], setup={"c": [{"_id": 1}]}, state=False, **ALONE)
case("profile", "slowms and sampleRate", {"profile": 1, "slowms": 5, "sampleRate": 0.5}, PROF, {"profile": 0, "slowms": 100, "sampleRate": 1.0}, PROF, state=False, **ALONE)
case("profile", "filter", {"profile": 1, "filter": {"op": "query", "millis": {"$gte": 0}}}, PROF, {"find": "c"}, {"insert": "c", "documents": [{"_id": 5}]}, {"run": {"find": "system.profile", "projection": {"op": 1, "ns": 1, "_id": 0}}, "all": True}, {"profile": 0, "filter": "unset"}, PROF, setup={"c": [{"_id": 1}]}, state=False, **ALONE)
case("profile", "level 2 records every kind of command", {"profile": 2}, {"insert": "c", "documents": [{"_id": 5}]}, {"find": "c"}, {"update": "c", "updates": [{"q": {"_id": 5}, "u": {"$set": {"a": 1}}}]}, {"count": "c"}, {"aggregate": "c", "pipeline": [], "cursor": {}}, {"delete": "c", "deletes": [{"q": {"_id": 5}, "limit": 1}]}, {"profile": 0},
     {"run": {"find": "system.profile", "sort": {"$natural": 1}, "projection": {"op": 1, "ns": 1, "_id": 0, "nreturned": 1, "docsExamined": 1, "keysExamined": 1, "ninserted": 1, "ndeleted": 1, "nModified": 1, "nMatched": 1, "planSummary": 1}}, "all": True}, setup={"c": [{"_id": 1}]}, state=False, **ALONE)
case("profile", "fields of a recorded find", lambda x: (x.db.c.insert_one({"_id": 1}), x.db.command("profile", 2), list(x.db.c.find({"_id": 1})), x.db.command("profile", 0), {k: v for k, v in kinds(x.db["system.profile"].find_one({"op": "query"}), 1).items() if k not in ("locks", "flowControl", "storage", "queryHash", "planCacheKey", "queryShapeHash", "planCacheShapeHash")})[-1], **ALONE)
case("profile", "the collection of records", {"profile": 1}, {"profile": 0}, {"run": {"listCollections": 1}, "ignore": ["cursor.firstBatch.*.info.uuid"]}, {"drop": "system.profile"}, no({"insert": "system.profile", "documents": [{"_id": 1}]}), state=False, **ALONE)
table("profile", {"level 3": taken({"profile": 3}), "level -2": taken({"profile": -2}), "level a text": {"profile": "x"}, "slowms a text": {"profile": 0, "slowms": "x"}, "sampleRate 2": {"profile": 0, "sampleRate": 2.0}, "sampleRate below zero": {"profile": 0, "sampleRate": -1.0}, "filter with an unknown operator": {"profile": 0, "filter": {"op": {"$nope": 1}}}, "filter another word": {"profile": 0, "filter": "x"}, "unknown option": {"profile": 0, "nope": 1}}, after=[PROF], ok=False, **ALONE)
case("profile", "dropping the records while it runs", {"profile": 2}, no({"drop": "system.profile"}), {"profile": 0}, {"drop": "system.profile"}, state=False, **ALONE)

# ---- shutdown ----
for title, cmd in {"comment": {"comment": "bye"}, "force": {"force": True}, "timeoutSecs": {"timeoutSecs": 1}}.items():
    case("shutdown", title, {"insert": "c", "documents": [{"_id": 1}]}, {"run": adm("shutdown", **cmd), "client": "b", "fails": "lost"}, {"restart": "clean"}, {"find": "c"}, alone=True)
table("shutdown", {"force a text": adm("shutdown", force="x"), "timeoutSecs a text": adm("shutdown", timeoutSecs="x"), "unknown option": adm("shutdown", x=1)}, after=[adm("ping")], ok=False, alone=True)
case("shutdown", "outside the admin database", no({"shutdown": 1}), alone=True)
