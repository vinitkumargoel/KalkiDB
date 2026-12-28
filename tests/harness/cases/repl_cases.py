"""Replica set commands, the oplog, members that aren't the primary, change streams and sharding commands."""
import functools
import itertools
import random
import re
import time
import pymongo
from bson import Binary, Int64, Timestamp
from pymongo.errors import NotPrimaryError, OperationFailure
from lib import Ref
from wire import Wire

CASES = []
LARGE, OTHER = "Large features and tools", "Other commands"
C = [{"_id": i, "a": i} for i in range(5)]


def case(feature, name, *steps, area=LARGE, on="replset", setup=None, call=None, **o):
    CASES.append({"area": area, "feature": feature, "name": name, "on": on, **({"call": call} if call else {"setup": {"c": C} if setup is None else setup, "steps": list(steps)}), **o})


def adm(cmd, **step):
    return {"run": {**cmd, "$db": cmd.get("$db", "admin")}, **step}


def no(cmd, **step):
    return {**adm(cmd), "fails": True, **step}


def code(f):
    """The result of f, or the error's code and labels."""
    try:
        return f()
    except (OperationFailure, NotPrimaryError) as e:
        return ["refused", (e.details or {}).get("code"), sorted((e.details or {}).get("errorLabels", []))]


# ---------------------------------------------------------------- replica set commands

def rs(feature, *steps, **o):
    case(feature, o.pop("name"), *steps, area=OTHER, setup={}, state=False, **o)


CFG = Ref("g.config")
GET = adm({"replSetGetConfig": 1}, **{"as": "g"}, only=["config._id", "config.members.*._id", "config.members.*.votes", "config.members.*.priority", "config.members.*.hidden", "config.members.*.arbiterOnly", "config.members.*.buildIndexes", "config.members.*.tags", "config.members.*.secondaryDelaySecs", "config.protocolVersion", "config.writeConcernMajorityJournalDefault", "config.settings.electionTimeoutMillis", "config.settings.heartbeatIntervalMillis", "config.settings.catchUpTimeoutMillis", "config.settings.chainingAllowed", "config.settings.getLastErrorModes", "config.settings.heartbeatTimeoutSecs", "config.settings.catchUpTakeoverDelayMillis"])
rs("replSetGetConfig", GET, no({"replSetGetConfig": 1, "commitmentStatus": "x"}), adm({"replSetGetConfig": 1, "commitmentStatus": True}, only=["commitmentStatus"]), {"run": {"replSetGetConfig": 1}, "fails": True}, name="every field, and what it takes")
rs("replSetGetStatus", adm({"replSetGetStatus": 1}, only=["set", "myState", "syncSourceHost", "syncSourceId", "heartbeatIntervalMillis", "majorityVoteCount", "writeMajorityCount", "votingMembersCount", "writableVotingMembersCount", "members.*._id", "members.*.health", "members.*.state", "members.*.stateStr", "members.*.self", "ok"]), adm({"replSetGetStatus": 1, "initialSync": 1}, only=["set"]), name="one member")
rs("replSetGetStatus", adm({"replSetGetStatus": 1}, only=["members.*.state", "members.*.stateStr", "members.*.health", "myState", "majorityVoteCount", "writeMajorityCount"]), name="three members", on="replset3")
rs("replSetGetStatus", no({"replSetGetStatus": 1}), name="without a replica set", on="single")
for cmd in ({"replSetInitiate": {}}, {"replSetReconfig": {"_id": "x", "version": 2, "members": []}}, {"replSetStepDown": 1}, {"replSetFreeze": 1}, {"replSetGetConfig": 1}, {"replSetMaintenance": True}, {"replSetSyncFrom": "127.0.0.1:1"}, {"replSetAbortPrimaryCatchUp": 1}, {"replSetResizeOplog": 1, "size": 1000.0}):
    rs(next(iter(cmd)), no(cmd), name="without a replica set", on="single")
    rs(next(iter(cmd)), {"run": cmd, "fails": True}, name="not in the admin database")
rs("replSetInitiate", no({"replSetInitiate": {"_id": "rs", "members": [{"_id": 0, "host": "127.0.0.1:1"}]}}), no({"replSetInitiate": {}}), no({"replSetInitiate": 1}), name="a set that exists")
bad = lambda **c: no({"replSetReconfig": {"_id": "rs", "version": 100000, "members": Ref("g.config.members"), "protocolVersion": Int64(1), **c}})
rs("replSetReconfig", GET, bad(version=0), bad(version="x"), bad(_id="other"), bad(members=[]), bad(members=[{"_id": 0}]), bad(members=[{"_id": 0, "host": "a:1"}, {"_id": 0, "host": "b:1"}]), bad(members=[{"_id": 0, "host": "a:1"}, {"_id": 1, "host": "a:1"}]), bad(nonsense=1), bad(protocolVersion=Int64(0)),
   bad(members=[{"_id": 0, "host": "a:1", "priority": 0}]), bad(members=[{"_id": 0, "host": "a:1", "votes": 2}]), bad(members=[{"_id": 0, "host": "a:1", "hidden": True}]), bad(members=[{"_id": 0, "host": "a:1", "secondaryDelaySecs": 5}]), bad(members=[{"_id": 0, "host": "a:1", "priority": 1001}]), bad(members=[{"_id": 256, "host": "a:1"}]), bad(members=[{"_id": 0, "host": "a:1", "nonsense": 1}]),
   bad(members=[{"_id": 0, "host": "a:1", "arbiterOnly": True}]), bad(members=[{"_id": 0, "host": "a:1", "buildIndexes": False}]), bad(settings={"electionTimeoutMillis": 0}), bad(settings={"nonsense": 1}), no({"replSetReconfig": 1}), GET, name="configurations that can't be", alone=True, fails="maybe")
rs("replSetReconfig", adm({"replSetGetConfig": 1}, **{"as": "g"}, only=["ok"]), adm({"replSetReconfig": {"_id": "rs", "version": 200000, "protocolVersion": Int64(1), "members": Ref("g.config.members"), "settings": {"electionTimeoutMillis": 5000, "getLastErrorModes": {"both": {"dc": 1}}}}}, fails="maybe"), GET, name="settings change", alone=True, fails="maybe")
rs("replSetStepDown", no({"replSetStepDown": -1}), no({"replSetStepDown": "x"}), no({"replSetStepDown": 1, "secondaryCatchUpPeriodSecs": 5}), no({"replSetStepDown": 1}), adm({"hello": 1}, only=["isWritablePrimary"], until={"isWritablePrimary": True}), name="mistakes and a set of one", alone=True, fails="maybe")
rs("replSetStepDown", adm({"replSetStepDown": 2, "force": True}, fails="maybe"), {"run": {"insert": "c", "documents": [{"_id": 1}]}, "fails": "maybe", "only": []}, adm({"hello": 1}, only=["isWritablePrimary"], until={"isWritablePrimary": True}), {"insert": "c", "documents": [{"_id": 2}]}, name="forced, and back again", alone=True, fails="maybe")
rs("replSetFreeze", no({"replSetFreeze": 1}), no({"replSetFreeze": -1}), no({"replSetFreeze": "x"}), adm({"replSetFreeze": 0}, fails="maybe"), name="on a primary", fails="maybe")
rs("replSetMaintenance", no({"replSetMaintenance": True}), adm({"replSetMaintenance": False}, fails="maybe"), name="on a primary", fails="maybe")
rs("replSetSyncFrom", no({"replSetSyncFrom": "127.0.0.1:1"}), no({"replSetSyncFrom": "x"}), no({"replSetSyncFrom": 1}), name="on a primary", fails="maybe")
rs("replSetResizeOplog", *[adm({"replSetResizeOplog": 1, **o}, fails="maybe") for o in ({"size": 990.0}, {"size": 1000}, {"size": 100.0}, {"size": -1.0}, {"size": "x"}, {}, {"minRetentionHours": 1.5}, {"minRetentionHours": -1.0}, {"minRetentionHours": 0.0}, {"size": 990.0, "nonsense": 1})], {"run": {"collStats": "oplog.rs", "$db": "local"}, "only": ["maxSize", "capped"]}, name="sizes and times", alone=True, fails="maybe")
rs("replSetAbortPrimaryCatchUp", adm({"replSetAbortPrimaryCatchUp": 1}, fails="maybe"), name="nothing to abort", fails="maybe")
rs("hello", adm({"hello": 1}, only=["setName", "setVersion", "isWritablePrimary", "secondary", "passive", "hidden", "arbiterOnly", "maxWireVersion", "minWireVersion", "readOnly", "logicalSessionTimeoutMinutes"]), adm({"isMaster": 1}, only=["ismaster", "setName", "secondary"]), adm({"hello": 1, "topologyVersion": 1}, fails="maybe"), adm({"hello": 1, "maxAwaitTimeMS": 100}, fails="maybe"), name="of a primary", fails="maybe")


# ---------------------------------------------------------------- the other members

def members(x):
    """Clients for the primary and the secondaries."""
    h = x.client().admin.command("hello")
    out = []
    for a in [h["me"], *[a for a in h["hosts"] if a != h["me"]]]:
        host, port = a.rsplit(":", 1)
        c = x.client() if a == h["me"] else pymongo.MongoClient(host, int(port), directConnection=True, serverSelectionTimeoutMS=5000, socketTimeoutMS=20000)
        x.clients.append(c)
        out.append(c)
    return out


def on_secondary(f):
    def call(x):
        p, s, *_ = members(x)
        p[x.name].c.with_options(write_concern=pymongo.WriteConcern(3, wtimeout=10000)).insert_many(C)
        return f(x, p, s)
    return call


ASKS = {
    "insert": {"insert": "c", "documents": [{"_id": 9}]}, "update": {"update": "c", "updates": [{"q": {}, "u": {"$set": {"a": 1}}}]}, "delete": {"delete": "c", "deletes": [{"q": {}, "limit": 0}]}, "findAndModify": {"findAndModify": "c", "remove": True}, "create": {"create": "n"}, "drop": {"drop": "c"}, "createIndexes": {"createIndexes": "c", "indexes": [{"key": {"a": 1}, "name": "a"}]}, "dropDatabase": {"dropDatabase": 1},
    "find": {"find": "c"}, "find, secondaryPreferred": {"find": "c", "$readPreference": {"mode": "secondaryPreferred"}}, "find, primary": {"find": "c", "$readPreference": {"mode": "primary"}}, "find, tags": {"find": "c", "$readPreference": {"mode": "secondary", "tags": [{"dc": "x"}]}}, "count": {"count": "c"}, "aggregate": {"aggregate": "c", "pipeline": [], "cursor": {}, "$readPreference": {"mode": "secondary"}}, "$out": {"aggregate": "c", "pipeline": [{"$out": "o"}], "cursor": {}, "$readPreference": {"mode": "secondary"}},
    "linearizable": {"find": "c", "readConcern": {"level": "linearizable"}, "$readPreference": {"mode": "secondary"}}, "majority": {"find": "c", "readConcern": {"level": "majority"}, "$readPreference": {"mode": "secondary"}}, "snapshot": {"find": "c", "readConcern": {"level": "snapshot"}, "$readPreference": {"mode": "secondary"}}, "available": {"find": "c", "readConcern": {"level": "available"}, "$readPreference": {"mode": "secondary"}}, "listCollections": {"listCollections": 1, "nameOnly": True}, "listIndexes": {"listIndexes": "c"}, "distinct": {"distinct": "c", "key": "a"}, "ping": {"ping": 1}, "a local database": {"insert": "mine", "documents": [{"_id": 1}], "$db": "local"},
}


def ask(w, db, cmd):
    r = w.run({"$db": db, **cmd})
    return [r["ok"], r.get("code"), r.get("codeName"), sorted(r.get("errorLabels", [])), len(r["cursor"]["firstBatch"]) if "cursor" in r else r.get("n"), "topologyVersion" in r]


for name, cmd in ASKS.items():
    def f(x, p, s, cmd=cmd):
        w = Wire(s.address[1])
        try:
            return ask(w, x.name, cmd)
        finally:
            w.run({"delete": "mine", "deletes": [{"q": {}, "limit": 0}], "$db": "local"})
            w.close()
    case("Replication", f"asked at a secondary: {name}", on="replset3", call=on_secondary(f))


def cloned(x, p, s):
    """All that can be made is made on the secondary too."""
    d = p[x.name]
    d.create_collection("cap", capped=True, size=8192, max=3)
    d.cap.insert_many([{"_id": i} for i in range(5)])
    d.create_collection("val", validator={"a": {"$gt": 0}}, collation={"locale": "en", "strength": 2})
    d.c.create_index([("a", -1)], name="ix", unique=True)
    d.create_collection("tmp")
    d.tmp.rename("moved")
    d.command("collMod", "c", index={"name": "ix", "hidden": True})
    d.c.update_many({}, [{"$set": {"b": {"$add": ["$a", 1]}, "r": "$$NOW"}}])
    d.c.update_many({}, {"$unset": {"r": 1}, "$currentDate": {"d": True}})
    d.c.delete_one({"_id": 3})
    d.gone.insert_one({})
    d.gone.drop()
    d.command("insert", "last", documents=[{"_id": 1}], writeConcern={"w": 3, "wtimeout": 10000})
    out = []
    for c in (p, s):
        e = c.get_database(x.name, read_preference=pymongo.ReadPreference.SECONDARY_PREFERRED)
        out.append([sorted((i["name"], str(i["options"])) for i in e.list_collections()), sorted(e.c.index_information().items()), list(e.c.find().sort("_id", 1)), list(e.cap.find().sort("$natural", 1))])
    return [out[0] == out[1], out[1][0], [{k: v for k, v in y.items() if k != "d"} for y in out[1][2]], out[1][3]]


case("Replication", "everything arrives at a secondary", on="replset3", call=on_secondary(cloned))
W = lambda wc: lambda x: [(r["ok"], r.get("n"), r.get("writeConcernError", {}).get("code")) for r in [x.run({"insert": "c", "documents": [{"a": 1}], "writeConcern": wc})]]
for wc in ({"w": 2, "wtimeout": 10000}, {"w": 3, "wtimeout": 10000}, {"w": 4, "wtimeout": 500}, {"w": "majority", "j": True}, {"w": "majority", "j": False}, {"w": 3, "j": True, "wtimeout": 10000}, {"w": {"dc": 1}, "wtimeout": 500}, {"w": 51}):
    case("Read and write concerns", f"write concern {wc} on three members", on="replset3", call=W(wc))
case("Replication", "a secondary's status and hello", on="replset3", call=on_secondary(lambda x, p, s: [{k: s.admin.command("hello").get(k) for k in ("isWritablePrimary", "secondary", "setName", "passive", "hidden")}, s.admin.command("hello")["primary"] == "%s:%s" % p.address, s.admin.command("replSetGetStatus")["myState"],
                                                                                     code(lambda: s.admin.command("replSetFreeze", 0)), code(lambda: s.admin.command("replSetStepDown", 1)), code(lambda: s.admin.command("replSetSyncFrom", "127.0.0.1:1")).__class__.__name__, code(lambda: s.admin.command("replSetMaintenance", False))]))
case("Replication", "maintenance mode", on="replset3", alone=True, call=on_secondary(lambda x, p, s: [s.admin.command("replSetMaintenance", True)["ok"], s.admin.command("replSetGetStatus")["myState"], code(lambda: s.get_database(x.name, read_preference=pymongo.ReadPreference.SECONDARY).c.count_documents({})), s.admin.command("replSetMaintenance", False)["ok"], [time.sleep(1), s.admin.command("replSetGetStatus")["myState"]][1]]))


def hashes(x, p, s):
    d = p[x.name]
    d.command("insert", "e", documents=[{"_id": 1}], writeConcern={"w": 3, "wtimeout": 10000})
    a, b = (c.get_database(x.name, read_preference=pymongo.ReadPreference.SECONDARY_PREFERRED).command("dbHash") for c in (p, s))
    return [a["md5"] == b["md5"], a["collections"] == b["collections"], sorted(a["collections"])]


case("Replication", "dbHash is the same on all members", on="replset3", call=on_secondary(hashes))


# ---------------------------------------------------------------- the oplog

def oplog(x, change, before=lambda d: d.c.insert_many(C)):
    """What a change leaves in the log, as programs that follow it (Debezium, Meteor, mongodump --oplog) read it.
    Left out is what only MongoDB's own members use: how an index is built step by step, storage names and format versions."""
    d, log = x.db, x.client().local["oplog.rs"]
    before(d)
    d.c.insert_one({"_id": "mark"})
    since = log.find_one({"ns": f"{x.name}.c", "o._id": "mark"}, sort=[("$natural", -1)])["ts"]
    code(lambda: change(d))
    out = []
    for e in log.find({"ts": {"$gt": since}, "$or": [{"ns": {"$regex": f"^{x.name}\\."}}, {"ns": "admin.$cmd", "o.applyOps.ns": {"$regex": f"^{x.name}\\."}}]}).sort("$natural", 1):
        e = {k: v for k, v in e.items() if k not in ("ts", "t", "wall", "ui", "lsid", "stmtId", "prevOpTime", "versionContext", *(["o2"] if e["op"] == "c" else []))}
        if e["op"] == "c" and {"startIndexBuild", "commitIndexBuild"} & set(e["o"]):
            continue
        for a in e["o"].get("applyOps", []) if isinstance(e["o"], dict) else []:
            a.pop("ui", None)
        out.append(str(e).replace(x.name, "@db"))
    return [o.split("'ts'")[0] if "idIndex" not in o else o[:60] for o in out]


for name, f in {
    "insert": lambda d: d.c.insert_one({"_id": 9, "x": 1}), "insert of many": lambda d: d.c.insert_many([{"_id": 9}, {"_id": 10}]), "$set": lambda d: d.c.update_one({"_id": 1}, {"$set": {"a": 5, "n.m": 1}}), "$inc of many": lambda d: d.c.update_many({"_id": {"$lt": 2}}, {"$inc": {"a": 5}}), "$unset": lambda d: d.c.update_one({"_id": 1}, {"$unset": {"a": 1}}), "no effect": lambda d: d.c.update_one({"_id": 1}, {"$set": {"a": 1}}),
    "$push": lambda d: [d.c.update_one({"_id": 1}, {"$set": {"l": [1, 2, 3]}}), d.c.update_one({"_id": 1}, {"$push": {"l": 4}}), d.c.update_one({"_id": 1}, {"$pop": {"l": -1}}), d.c.update_one({"_id": 1}, {"$set": {"l.1": 9}})], "replacement": lambda d: d.c.replace_one({"_id": 1}, {"z": 1}), "upsert": lambda d: d.c.update_one({"_id": 9}, {"$set": {"a": 1}}, upsert=True), "pipeline": lambda d: d.c.update_one({"_id": 1}, [{"$set": {"b": "$a"}}, {"$unset": "a"}]),
    "delete": lambda d: d.c.delete_many({"_id": {"$lt": 2}}), "findAndModify": lambda d: d.c.find_one_and_update({"_id": 1}, {"$inc": {"a": 1}}), "drop": lambda d: d.c.drop(), "rename": lambda d: d.c.rename("r"), "createIndexes": lambda d: d.fresh.create_index("a"), "dropIndexes": lambda d: [d.c.create_index("a"), d.c.drop_index("a_1")][:0], "collMod": lambda d: d.command("collMod", "c", validationLevel="moderate"), "dropDatabase": lambda d: d.client.drop_database(d.name),
    "transaction": lambda d: txn(d, lambda s: [d.c.insert_one({"_id": 9}, session=s), d.c.update_one({"_id": 1}, {"$inc": {"a": 1}}, session=s), d.c.delete_one({"_id": 2}, session=s)]), "aborted transaction": lambda d: txn(d, lambda s: d.c.insert_one({"_id": 9}, session=s), False),
}.items():
    case("Replication", f"in the oplog: {name}", call=lambda x, f=f: oplog(x, f))
case("Replication", "a tailable cursor on the oplog", call=lambda x: tail(x))
case("Replication", "the oplog can't be written", {"run": {"insert": "oplog.rs", "documents": [{"_id": 1}], "$db": "local"}, "fails": "maybe"}, {"run": {"drop": "oplog.rs", "$db": "local"}, "fails": True}, {"run": {"delete": "oplog.rs", "deletes": [{"q": {}, "limit": 0}], "$db": "local"}, "fails": "maybe"}, fails="maybe")
case("Replication", "local.system.replset holds the configuration", {"run": {"find": "system.replset", "$db": "local"}, "only": ["cursor.firstBatch.*._id", "cursor.firstBatch.*.members.*._id"]})


def txn(d, f, commit=True):
    with d.client.start_session() as s:
        s.start_transaction()
        f(s)
        (s.commit_transaction if commit else s.abort_transaction)()


def tail(x):
    log = x.client().local["oplog.rs"]
    last = log.find_one(sort=[("$natural", -1)])["ts"]
    c = log.find({"ts": {"$gte": last}}, cursor_type=pymongo.CursorType.TAILABLE_AWAIT).max_await_time_ms(500)
    for i in range(3):  # one by one: many at once are a single entry
        x.db.c.insert_one({"_id": i})
    out, end = [], time.time() + 10
    while len(out) < 3 and time.time() < end and c.alive:
        out += [e["o"]["_id"] for e in c if e["op"] == "i" and e["ns"] == f"{x.name}.c"]
    return out


# ---------------------------------------------------------------- change streams

CS = "Change streams"


UUID = re.compile(r"\b[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}\b")


def tidy(e, names, first):
    """An event without what differs from run to run; times become their order, databases @db."""
    e = {k: (v if k not in ("lsid", "collectionUUID", "wallTime", "_id") else type(v).__name__) for k, v in e.items()}
    if "clusterTime" in e:
        e["clusterTime"] = first.setdefault(e["clusterTime"], len(first))
    return plain(e, names)


def plain(v, names):
    if isinstance(v, dict):
        return {k: plain(x, names) for k, x in v.items() if k != "collectionUUID"}
    if isinstance(v, list):
        return [plain(x, names) for x in v]
    if isinstance(v, Binary) and v.subtype == 4:
        return "UUID"
    return UUID.sub("UUID", v.replace(names, "@db")) if isinstance(v, str) else v


def events(s, secs=30):
    """The stream's events as they come. next() on a stream waits for ever, and the whole run with it."""
    end = time.time() + secs
    while s.alive:
        e = s.try_next()
        if e is not None:
            yield e
        elif time.time() > end:
            raise RuntimeError("an awaited event did not come")


def one(s):
    return next(events(s))


def follow(x, change, pipeline=(), scope="c", before=lambda d: d.c.insert_many(C), wait=15, **o):
    """The events that change makes, until the one for a last insert, or the end of the stream."""
    d = x.db
    before(d)
    target = {"c": d.c, "db": d, "all": x.clients[0]}[scope]
    if scope == "all":
        pipeline = [{"$match": {"ns.db": x.name}}, *pipeline]
    out, first = [], {}
    with target.watch(list(pipeline), max_await_time_ms=300, **o) as s:
        s.try_next()
        change(d)
        code(lambda: d.c.insert_one({"_id": "the end"}))
        end = time.time() + wait
        while s.alive and time.time() < end:
            e = s.try_next()
            if e is None:
                continue
            if "the end" in str(e):
                break
            out.append(tidy(e, x.name, first))
        else:
            if s.alive:
                out.append("the last event is missing")
    return out


U = lambda q, u, **o: lambda d: d.c.update_one(q, u, **o)
CHANGES = {
    "insert": lambda d: d.c.insert_many([{"_id": 9, "x": [1, {"y": 2}]}, {"_id": 10}]), "update": U({"_id": 1}, {"$set": {"a": 5, "n": {"m": 1}}, "$unset": {"zz": 1}}), "update of nothing": U({"_id": 1}, {"$set": {"a": 1}}), "unset": U({"_id": 1}, {"$unset": {"a": 1}}), "update of many": lambda d: d.c.update_many({}, {"$inc": {"a": 1}}), "replace": lambda d: d.c.replace_one({"_id": 1}, {"z": 1}), "upsert": U({"_id": 9}, {"$set": {"a": 1}}, upsert=True),
    "delete": lambda d: d.c.delete_many({"_id": {"$lt": 2}}), "findAndModify": lambda d: [d.c.find_one_and_update({"_id": 1}, {"$inc": {"a": 1}}), d.c.find_one_and_delete({"_id": 1}), d.c.find_one_and_replace({"_id": 2}, {"q": 1})],
    "arrays": lambda d: [d.c.update_one({"_id": 1}, u) for u in ({"$set": {"l": [1, 2, 3, 4, {"k": 1}]}}, {"$push": {"l": 5}}, {"$set": {"l.1": "x"}}, {"$set": {"l.4.k": 2}}, {"$pop": {"l": 1}}, {"$push": {"l": {"$each": [], "$slice": 2}}}, {"$pull": {"l": 1}}, {"$set": {"l.9": 1}})],
    "names with dots and numbers": lambda d: [d.c.insert_one({"_id": 9, "n": {"1": 1}, "l": [1]}), d.c.update_one({"_id": 9}, {"$set": {"n.1": 2, "l.0": 2}}), d.c.update_one({"_id": 9}, [{"$set": {"n": {"$setField": {"field": "x.y", "input": "$n", "value": 1}}}}])],
    "a pipeline that changes most of the document": lambda d: [d.c.update_one({"_id": 1}, [{"$replaceWith": {"_id": 1, "a": 0, "b": None, "l": v}}]) for v in (None, 1, "", "x" * 9, [], {"x": 1}, [1, 2, 3])],
    "fields added and taken by a pipeline": lambda d: [d.c.update_one({"_id": 1}, [{"$replaceWith": {"_id": 1, **{k: "long " * 9 + k for k in o}}}]) for o in ("abc", "abcd", "acd")],
    "the same document again": lambda d: [d.c.replace_one({"_id": 9}, {"z": 1}, upsert=True), d.c.replace_one({"_id": 9}, {"z": 1}), d.c.find_one_and_replace({"_id": 9}, {"z": 1}), d.c.update_one({"_id": 9}, {"$set": {"z": 1}}), d.c.update_one({"_id": 9}, [{"$set": {"z": 1}}]), d.c.update_one({"_id": 9}, [{"$replaceWith": {"z": 1}}])],
    "update by pipeline": lambda d: [d.c.update_one({"_id": 1}, [{"$set": {"b": "$a"}}, {"$unset": "a"}]), d.c.update_one({"_id": 1}, [{"$replaceWith": {"_id": 1, "all": "new"}}])], "a transaction": lambda d: txn(d, lambda s: [d.c.insert_one({"_id": 9}, session=s), d.c.update_one({"_id": 9}, {"$set": {"a": 1}}, session=s), d.d.insert_one({"_id": 1}, session=s), d.c.delete_one({"_id": 1}, session=s)]),
    "an aborted transaction": lambda d: txn(d, lambda s: d.c.insert_one({"_id": 9}, session=s), False), "bulk write": lambda d: d.c.bulk_write([pymongo.InsertOne({"_id": 9}), pymongo.UpdateOne({"_id": 9}, {"$set": {"a": 1}}), pymongo.DeleteOne({"_id": 9})]), "another collection": lambda d: d.other.insert_one({"_id": 1}),
    "drop": lambda d: d.c.drop(), "rename": lambda d: d.c.rename("r"), "rename onto it": lambda d: [d.o.insert_one({"_id": 1}), d.o.rename("c", dropTarget=True)], "dropDatabase": lambda d: d.client.drop_database(d.name), "$out": lambda d: list(d.c.aggregate([{"$match": {"_id": 1}}, {"$out": "o"}])),
}
for name, f in CHANGES.items():
    for scope in ("c", "db", "all"):
        case(CS, f"{name}, on {({'c': 'a collection', 'db': 'a database', 'all': 'everything'})[scope]}", call=lambda x, f=f, scope=scope: follow(x, f, scope=scope))
    case(CS, f"{name}, with full documents", call=lambda x, f=f: follow(x, f, full_document="updateLookup"))
    case(CS, f"{name}, with expanded events", call=lambda x, f=f: follow(x, f, scope="db", show_expanded_events=True))
    case(CS, f"{name}, with images from before and after", call=lambda x, f=f: follow(x, f, before=images, full_document="whenAvailable", full_document_before_change="whenAvailable"))


def images(d):
    d.create_collection("c", changeStreamPreAndPostImages={"enabled": True})
    d.c.insert_many(C)


for name, f in {"create": lambda d: [d.create_collection("n"), d.create_collection("cap", capped=True, size=4096), d.create_collection("val", validator={"a": 1})], "createIndexes": lambda d: [d.c.create_index([("a", 1)], unique=True), d.fresh.create_index("b")], "dropIndexes": lambda d: [d.c.create_index("a"), d.c.drop_index("a_1")], "collMod": lambda d: d.command("collMod", "c", validator={"a": {"$ne": 77}}), "views": lambda d: [d.create_collection("v", viewOn="c", pipeline=[]), d.v.drop()]}.items():
    case(CS, f"expanded events: {name}", call=lambda x, f=f: follow(x, f, scope="db", show_expanded_events=True))
    case(CS, f"not shown: {name}", call=lambda x, f=f: follow(x, f, scope="db"))
for mode in ("default", "updateLookup", "whenAvailable", "required", "off", "nonsense"):
    for b in (None, "off", "whenAvailable", "required"):
        o = {"full_document": mode, **({"full_document_before_change": b} if b else {})}
        for how, setup in (("without images", lambda d: d.c.insert_many(C)), ("with images", images)):
            case(CS, f"fullDocument {mode}, before {b}, {how}", call=lambda x, o=o, setup=setup: code(lambda: follow(x, lambda d: [d.c.update_one({"_id": 1}, {"$inc": {"a": 1}}), d.c.delete_one({"_id": 1})], before=setup, **o)))
case(CS, "a looked-up document that is gone or newer", call=lambda x: [(e["operationType"], e.get("fullDocument")) for e in late(x)])


def late(x):
    d = x.db
    d.c.insert_many(C)
    t = d.command("ping")["operationTime"]
    d.c.update_one({"_id": 1}, {"$set": {"a": 100}})
    d.c.update_one({"_id": 1}, {"$set": {"a": 200}})
    d.c.update_one({"_id": 2}, {"$set": {"a": 100}})
    d.c.delete_one({"_id": 2})
    with d.c.watch(start_at_operation_time=Timestamp(t.time, t.inc + 1), full_document="updateLookup", max_await_time_ms=500) as s:
        return [one(s) for _ in range(4)]


M = [lambda d: d.c.insert_one({"_id": 9, "a": 1}), lambda d: d.c.update_one({"_id": 1}, {"$set": {"a": 50}}), lambda d: d.c.delete_one({"_id": 2})]
for name, p in {
    "$match on the kind": [{"$match": {"operationType": "update"}}], "$match on the document": [{"$match": {"fullDocument.a": 1}}], "$match on updated fields": [{"$match": {"updateDescription.updatedFields.a": {"$exists": True}}}], "$project": [{"$project": {"operationType": 1, "documentKey": 1}}], "$addFields": [{"$addFields": {"k": "$documentKey._id"}}], "$set and $unset": [{"$set": {"z": 1}}, {"$unset": ["ns", "wallTime"]}], "$replaceRoot": [{"$replaceRoot": {"newRoot": {"_id": "$_id", "op": "$operationType"}}}], "$replaceWith": [{"$replaceWith": {"_id": "$_id", "o": "$operationType"}}], "$redact": [{"$redact": {"$cond": [{"$eq": ["$operationType", "delete"]}, "$$PRUNE", "$$KEEP"]}}],
    "without _id": [{"$project": {"_id": 0}}], "with another _id": [{"$set": {"_id": 1}}], "$group": [{"$group": {"_id": 1}}], "$sort": [{"$sort": {"a": 1}}], "$limit": [{"$limit": 1}], "$skip": [{"$skip": 1}], "$lookup": [{"$lookup": {"from": "c", "localField": "a", "foreignField": "a", "as": "b"}}], "$unwind": [{"$unwind": "$a"}], "$out": [{"$out": "o"}], "$count": [{"$count": "n"}], "$facet": [{"$facet": {"a": []}}], "$changeStreamSplitLargeEvent": [{"$changeStreamSplitLargeEvent": {}}], "split not last": [{"$changeStreamSplitLargeEvent": {}}, {"$match": {}}],
}.items():
    case(CS, f"pipeline: {name}", call=lambda x, p=p: code(lambda: follow(x, lambda d: [f(d) for f in M], p, wait=4)))
AGG = lambda pipe, **o: {"aggregate": o.pop("c", "c"), "pipeline": pipe, "cursor": {}, **o}
Z = {"$changeStream": {}}
for name, cmd in {
    "not first": AGG([{"$match": {}}, Z]), "twice": AGG([Z, Z]), "on a view": AGG([Z], c="v"), "on a collection that doesn't exist": AGG([Z], c="nowhere"), "on all, not in admin": AGG([{"$changeStream": {"allChangesForCluster": True}}], c=1), "on all, on a collection": AGG([{"$changeStream": {"allChangesForCluster": True}}], **{"$db": "admin"}), "on admin": AGG([Z], c=1, **{"$db": "admin"}), "on config": AGG([Z], c=1, **{"$db": "config"}), "on local": AGG([Z], c="oplog.rs", **{"$db": "local"}),
    "on a system collection": AGG([Z], c="system.views"), "unknown option": AGG([{"$changeStream": {"nonsense": 1}}]), "not a document": AGG([{"$changeStream": 1}]), "read concern local": AGG([Z], readConcern={"level": "local"}), "read concern majority": AGG([Z], readConcern={"level": "majority"}), "read concern snapshot": AGG([Z], readConcern={"level": "snapshot"}), "a token that isn't one": AGG([{"$changeStream": {"resumeAfter": {"_data": "00"}}}]), "a token of another shape": AGG([{"$changeStream": {"resumeAfter": {"x": 1}}}]), "a token of another type": AGG([{"$changeStream": {"resumeAfter": 5}}]),
    "a broken token": AGG([{"$changeStream": {"startAfter": {"_data": "8263ZZ"}}}]), "from a time long ago": AGG([{"$changeStream": {"startAtOperationTime": Timestamp(1, 1)}}]), "from a time to come": AGG([{"$changeStream": {"startAtOperationTime": Timestamp(4000000000, 1)}}]), "from a time of another type": AGG([{"$changeStream": {"startAtOperationTime": 5}}]), "explain": {"explain": AGG([Z]), "verbosity": "queryPlanner"}, "with a collation": AGG([Z], collation={"locale": "en", "strength": 2}), "batchSize 0": {**AGG([Z]), "cursor": {"batchSize": 0}}, "without a cursor": {"aggregate": "c", "pipeline": [Z]},
}.items():
    case(CS, f"opening: {name}", {"create": "v", "viewOn": "c", "pipeline": []}, {"run": cmd, "only": ["ok", "cursor.ns", *(["cursor.firstBatch"] if "long ago" not in name else [])], "fails": "maybe"}, fails="maybe")
case(CS, "without a replica set", {"run": AGG([Z]), "fails": True}, on="single")
case(CS, "a field of another name in getMore", {"run": AGG([Z]), "as": "s", "only": ["ok"]}, {"run": {"getMore": Ref("s.cursor.id"), "collection": "c", "maxTimeMS": 100}, "only": ["cursor.nextBatch", "cursor.ns"]}, {"run": {"getMore": Ref("s.cursor.id"), "collection": "other"}, "fails": True}, {"run": {"killCursors": "c", "cursors": [Ref("s.cursor.id")]}, "ignore": ["cursorsKilled"]}, {"run": {"getMore": Ref("s.cursor.id"), "collection": "c"}, "fails": True})


def resume(x, how, act=lambda d: None, at=1, skip=0):
    """Takes some events, leaves, does act, and comes back with a token or time."""
    d = x.db
    d.c.insert_many(C)
    got, first = [], {}
    with d.c.watch(max_await_time_ms=500) as s:
        s.try_next()
        for i in range(3):
            d.c.insert_one({"_id": 10 + i})
        for _ in range(at):
            got.append(one(s))
    act(d)
    d.c.insert_one({"_id": "late"})
    out = []
    with d.c.watch(max_await_time_ms=500, **how(got[-1])) as s:
        end = time.time() + 10
        while s.alive and time.time() < end:
            e = s.try_next()
            if e:
                out.append(tidy(e, x.name, first))
                if e.get("documentKey", {}).get("_id") == "late":
                    break
    return out


BY = {"resumeAfter": lambda e: {"resume_after": e["_id"]}, "startAfter": lambda e: {"start_after": e["_id"]}, "startAtOperationTime": lambda e: {"start_at_operation_time": e["clusterTime"]}}
for name, how in BY.items():
    for n in (1, 2, 3):
        case(CS, f"{name}, after {n} events", call=lambda x, how=how, n=n: code(lambda: resume(x, how, at=n)))
    case(CS, f"{name}, after the collection was dropped", call=lambda x, how=how: code(lambda: resume(x, how, lambda d: d.c.drop())))
    case(CS, f"{name}, after it was renamed", call=lambda x, how=how: code(lambda: resume(x, how, lambda d: d.c.rename("r"))))
    case(CS, f"{name}, after the database was dropped", call=lambda x, how=how: code(lambda: resume(x, how, lambda d: d.client.drop_database(d.name))))
case(CS, "two ways to resume at once", call=lambda x: code(lambda: list(x.db.c.aggregate([{"$changeStream": {"startAtOperationTime": x.db.command("ping")["operationTime"], "resumeAfter": {"_data": "00"}}}]))))


def after_the_end(x, option):
    """A collection stream ends when the collection goes. startAfter goes on behind that point, resumeAfter doesn't."""
    d = x.db
    d.c.insert_many(C)
    seen = []
    with d.c.watch(max_await_time_ms=500) as s:
        s.try_next()
        d.c.drop()
        end = time.time() + 10
        while s.alive and time.time() < end:
            e = s.try_next()
            if e:
                seen.append(e)
    d.c.insert_one({"_id": "new"})
    with d.c.watch(max_await_time_ms=500, **{option: seen[-1]["_id"]}) as s:
        e = one(s)
    return [[e["operationType"] for e in seen], e["operationType"], e["documentKey"]]


for option in ("resume_after", "start_after"):
    case(CS, f"{option} behind an invalidate", call=lambda x, option=option: code(lambda: after_the_end(x, option)))
case(CS, "a token from the middle of a transaction", call=lambda x: middle(x))


def middle(x):
    d = x.db
    d.c.insert_many(C)
    with d.c.watch(max_await_time_ms=500) as s:
        s.try_next()
        txn(d, lambda t: [d.c.insert_one({"_id": 100 + i}, session=t) for i in range(5)])
        one(s)
        k = one(s)["_id"]
    with d.c.watch(max_await_time_ms=500, resume_after=k, batch_size=1) as s:
        return [one(s)["documentKey"]["_id"] for _ in range(3)]


def large(x, split, n):
    d = x.db
    images(d)
    d.c.insert_one({"_id": "big", "p": "x" * n, "q": "y" * n})
    with d.c.watch([{"$changeStreamSplitLargeEvent": {}}] if split else [], full_document="required", full_document_before_change="required", max_await_time_ms=1000) as s:
        s.try_next()
        d.c.update_one({"_id": "big"}, {"$set": {"z": 1}})
        out = [one(s)]
        while out[-1].get("splitEvent") and out[-1]["splitEvent"]["fragment"] < out[-1]["splitEvent"]["of"]:
            out.append(one(s))
    return [[e.get("splitEvent"), {k: len(str(v)) if k in ("fullDocument", "fullDocumentBeforeChange") else "" for k, v in e.items()}] for e in out]


for split in (True, False):
    for n in (1000, 5_000_000):
        case("$changeStreamSplitLargeEvent", f"images of {2 * n} bytes, {'split' if split else 'whole'}", area="Aggregation stages", call=lambda x, split=split, n=n: code(lambda: large(x, split, n)))
case(CS, "tokens go forward while nothing happens here", call=lambda x: idle(x))


def idle(x):
    d = x.db
    d.c.insert_one({"_id": 1})
    with d.c.watch(max_await_time_ms=200) as s:
        s.try_next()
        a = s.resume_token
        for i in range(5):
            d.elsewhere.insert_one({})
        end = time.time() + 15
        while s.resume_token == a and time.time() < end:
            s.try_next()
        b = s.resume_token
    with d.c.watch(max_await_time_ms=500, resume_after=b) as s:
        s.try_next()
        d.c.insert_one({"_id": 2})
        return [b["_data"] > a["_data"], one(s)["documentKey"]]


# ---------------------------------------------------------------- sharding

SH = "Sharding"


def sh(name, *steps, **o):
    """A shard takes part in one move at a time, so cases that move anything run alone."""
    moves = any(w in repr(steps) for w in ("move", "reshard", "unshard"))
    case(SH, name, *steps, on="sharded", **{"fails": "maybe", "ignore": ["raw", "shards"], "alone": moves, **o})


DOCS = [{"_id": i, "k": i % 50, "g": i % 7, "v": i} for i in range(200)]
HOME = adm({"movePrimary": "@db", "to": "shard0"}, only=["ok"])  # MongoDB puts a new database on any shard
SPLIT = [HOME, adm({"shardCollection": "@db.s", "key": {"k": 1}}, only=["ok", "collectionsharded"]), adm({"split": "@db.s", "middle": {"k": 25}}, only=["ok"]), adm({"split": "@db.s", "middle": {"k": 10}}, only=["ok"])]
MOVE = [adm({"moveChunk": "@db.s", "find": {"k": 30}, "to": "shard1"}, only=["ok"])]
IX = {"key": {"k": 1}, "name": "k_1"}
S = {"s": {"docs": DOCS, "indexes": [IX]}}
READS = {
    "find on the shard key": {"find": "s", "filter": {"k": 30}, "sort": {"_id": 1}}, "find on all shards, sorted": {"find": "s", "filter": {"g": 3}, "sort": {"v": -1}, "limit": 9, "skip": 2}, "find sorted by the shard key": {"find": "s", "sort": {"k": 1, "_id": 1}, "limit": 60}, "count": {"count": "s", "query": {"g": 2}}, "distinct": {"distinct": "s", "key": "k", "query": {"v": {"$lt": 40}}}, "group": {"aggregate": "s", "pipeline": [{"$group": {"_id": "$g", "n": {"$sum": 1}, "a": {"$avg": "$v"}, "m": {"$max": "$v"}, "f": {"$push": {"$mod": ["$v", 2]}}}}, {"$sort": {"_id": 1}}, {"$unset": "f"}], "cursor": {}},
    "lookup": {"aggregate": "s", "pipeline": [{"$match": {"v": {"$lt": 5}}}, {"$lookup": {"from": "s", "localField": "g", "foreignField": "k", "as": "x"}}, {"$project": {"n": {"$size": "$x"}}}, {"$sort": {"_id": 1}}], "cursor": {}}, "facet": {"aggregate": "s", "pipeline": [{"$facet": {"a": [{"$count": "n"}], "b": [{"$sortByCount": "$g"}, {"$sort": {"_id": 1}}]}}], "cursor": {}}, "limit after sort": {"aggregate": "s", "pipeline": [{"$sort": {"v": 1}}, {"$skip": 10}, {"$limit": 5}], "cursor": {}}, "window": {"aggregate": "s", "pipeline": [{"$setWindowFields": {"partitionBy": "$g", "sortBy": {"v": 1}, "output": {"r": {"$sum": "$v", "window": {"documents": ["unbounded", "current"]}}}}}, {"$sort": {"_id": 1}}, {"$limit": 20}], "cursor": {}},
    "out": {"aggregate": "s", "pipeline": [{"$match": {"g": 1}}, {"$out": "o"}], "cursor": {}}, "merge": {"aggregate": "s", "pipeline": [{"$match": {"g": 1}}, {"$merge": "o"}], "cursor": {}},
}
for name, cmd in READS.items():
    sh(f"over two shards: {name}", *SPLIT, *MOVE, cmd, setup=S)
WRITES = {
    "update with the shard key": {"update": "s", "updates": [{"q": {"k": 30}, "u": {"$inc": {"v": 1}}, "multi": True}]}, "update one without it": {"update": "s", "updates": [{"q": {"v": 30}, "u": {"$inc": {"v": 1000}}}]}, "update one by _id": {"update": "s", "updates": [{"q": {"_id": 30}, "u": {"$set": {"z": 1}}}]}, "delete one without it": {"delete": "s", "deletes": [{"q": {"v": 30}, "limit": 1}]}, "delete on all": {"delete": "s", "deletes": [{"q": {"g": 1}, "limit": 0}]}, "change the shard key": {"update": "s", "updates": [{"q": {"_id": 5, "k": 5}, "u": {"$set": {"k": 45}}}]}, "insert without the shard key": {"insert": "s", "documents": [{"_id": 1000}]}, "insert an array as key": {"insert": "s", "documents": [{"_id": 1000, "k": [1, 2]}]},
    "insert to both": {"insert": "s", "documents": [{"_id": 1000 + i, "k": i} for i in range(50)]}, "upsert without the shard key": {"update": "s", "updates": [{"q": {"v": 5000}, "u": {"$set": {"z": 1}}, "upsert": True}]}, "upsert with it": {"update": "s", "updates": [{"q": {"k": 333}, "u": {"$set": {"_id": 5000, "v": 5000}}, "upsert": True}]}, "findAndModify without it": {"findAndModify": "s", "query": {"v": 77}, "update": {"$set": {"z": 1}}}, "findAndModify with it": {"findAndModify": "s", "query": {"k": 7, "v": 7}, "remove": True}, "the same _id on two shards": {"insert": "s", "documents": [{"_id": 5, "k": 45}]},
}
for name, cmd in WRITES.items():
    sh(f"over two shards: {name}", *SPLIT, *MOVE, cmd, {"run": {"find": "s"}, "all": True, "unordered": True}, setup=S)
WORDS = {**S, "s": {**S["s"], "docs": [{**d, "t": "cat dog" if d["k"] % 3 else "cat"} for d in S["s"]["docs"]], "indexes": [*S["s"].get("indexes", []), {"key": {"t": "text"}, "name": "t"}]}}
CAT, SCORE = {"$text": {"$search": "cat dog"}}, {"$meta": "textScore"}
MR = {"mapReduce": "s", "map": "function() { emit(this.g, this.v) }", "reduce": "function(k, v) { return Array.sum(v) }"}
for name, cmds in {
    "find sorted by text score": [{"find": "s", "filter": CAT, "projection": {"s": SCORE}, "sort": {"x": SCORE, "_id": 1}, "limit": 40}], "the values it is sorted by": [{"find": "s", "projection": {"k": {"$meta": "sortKey"}}, "sort": {"g": 1, "_id": -1}, "limit": 20}],
    "text score after a sort": [{"aggregate": "s", "pipeline": [{"$match": CAT}, {"$sort": {"x": SCORE, "_id": 1}}, {"$limit": 40}, {"$project": {"s": SCORE, "k": {"$meta": "sortKey"}}}], "cursor": {}}], "groups by text score": [{"aggregate": "s", "pipeline": [{"$match": CAT}, {"$group": {"_id": SCORE, "n": {"$sum": 1}}}, {"$sort": {"_id": 1}}], "cursor": {}}], "$bucketAuto of text scores": [{"aggregate": "s", "pipeline": [{"$match": CAT}, {"$bucketAuto": {"groupBy": "$_id", "buckets": 2, "output": {"n": {"$max": SCORE}}}}], "cursor": {}}],
    "mapReduce": [{**MR, "query": {"g": 1}, "out": {"inline": 1}}], "mapReduce to a collection": [{**MR, "out": "o"}, {**MR, "out": {"reduce": "o"}}, {"run": {"find": "o"}, "all": True, "unordered": True}],
}.items():
    sh(f"over two shards: {name}", *SPLIT, *MOVE, *cmds, setup=WORDS, state=False)
sh("hashed shard key", adm({"shardCollection": "@db.s", "key": {"_id": "hashed"}, "numInitialChunks": 4}, only=["ok", "collectionsharded"]), {"insert": "s", "documents": DOCS}, {"run": {"find": "s"}, "all": True, "unordered": True}, {"find": "s", "filter": {"_id": 17}}, setup={}, state=False)
sh("compound and unique shard keys", adm({"shardCollection": "@db.s", "key": {"g": 1, "k": 1}, "unique": True}, only=["ok"]), {"insert": "s", "documents": [{"_id": 1, "g": 1, "k": 1}, {"_id": 2, "g": 1, "k": 1}]}, {"createIndexes": "s", "indexes": [{"key": {"v": 1}, "name": "v", "unique": True}]}, {"createIndexes": "s", "indexes": [{"key": {"g": 1, "k": 1, "v": 1}, "name": "gkv", "unique": True}]}, setup={}, state=False)
for name, cmd in {
    "a key without an index": {"shardCollection": "@db.s", "key": {"v": 1}}, "the same key again": {"shardCollection": "@db.t", "key": {"k": 1}}, "an empty key": {"shardCollection": "@db.s", "key": {}}, "a descending key": {"shardCollection": "@db.s", "key": {"k": -1}}, "no database": {"shardCollection": "s", "key": {"k": 1}}, "two hashed fields": {"shardCollection": "@db.n", "key": {"a": "hashed", "b": "hashed"}}, "unique and hashed": {"shardCollection": "@db.n", "key": {"a": "hashed"}, "unique": True}, "config": {"shardCollection": "config.x", "key": {"k": 1}}, "unknown option": {"shardCollection": "@db.s", "key": {"k": 1}, "nonsense": 1},
    "split without sharding": {"split": "@db.s", "middle": {"k": 5}}, "moveChunk without sharding": {"moveChunk": "@db.s", "find": {"k": 5}, "to": "shard0"}, "moveChunk to nowhere": {"moveChunk": "@db.t", "find": {"k": 5}, "to": "nowhere"}, "refine to another prefix": {"refineCollectionShardKey": "@db.t", "key": {"g": 1}}, "addShard of nobody": {"addShard": "x/127.0.0.1:1", "maxTimeMS": 2000}, "removeShard of nobody": {"removeShard": "nowhere"}, "movePrimary to nowhere": {"movePrimary": "@db", "to": "nowhere"}, "enableSharding of config": {"enableSharding": "config"},
}.items():
    sh(f"mistakes: {name}", adm({"shardCollection": "@db.t", "key": {"k": 1}}, only=["ok"]), adm(cmd, fails="maybe", only=["ok"]), setup={**S, "t": {"docs": DOCS[:20], "indexes": [IX]}}, state=False)
for name, cmd, only in [("listShards", {"listShards": 1}, ["shards.*._id", "shards.*.state"]), ("isdbgrid", {"isdbgrid": 1}, ["isdbgrid"]), ("balancerStatus", {"balancerStatus": 1}, ["mode", "inBalancerRound"]), ("balancerStop and Start", {"balancerStop": 1}, ["ok"]), ("balancerStart", {"balancerStart": 1}, ["ok"]), ("getShardMap", {"getShardMap": 1}, ["ok"]), ("enableSharding", {"enableSharding": "@db"}, ["ok"]), ("flushRouterConfig", {"flushRouterConfig": 1}, ["flushed"]), ("netstat", {"netstat": 1}, ["ok"]), ("hello", {"hello": 1}, ["msg", "isWritablePrimary", "setName"]), ("getDefaultRWConcern", {"getDefaultRWConcern": 1}, ["defaultWriteConcern", "defaultReadConcern"]),
                       ("balancerCollectionStatus", {"balancerCollectionStatus": "@db.s"}, ["balancerCompliant"]), ("analyzeShardKey", {"analyzeShardKey": "@db.s", "key": {"k": 1}, "readWriteDistribution": False}, ["keyCharacteristics.isUnique", "keyCharacteristics.numDistinctValues"]), ("replSetGetStatus", {"replSetGetStatus": 1}, ["ok"]), ("getShardVersion", {"getShardVersion": "@db.s"}, ["ok"]), ("checkMetadataConsistency", {"checkMetadataConsistency": 1, "$db": "@db"}, ["cursor.firstBatch"])]:
    sh(f"command: {name}", *SPLIT, adm(cmd, only=only, fails="maybe"), setup=S, state=False)
sh("chunks in config", *SPLIT, {"run": {"aggregate": "collections", "$db": "config", "pipeline": [{"$match": {"_id": "@db.s"}}, {"$lookup": {"from": "chunks", "localField": "uuid", "foreignField": "uuid", "as": "c"}}, {"$unwind": "$c"}, {"$sort": {"c.min": 1}}, {"$project": {"_id": 0, "key": 1, "c.min": 1, "c.max": 1}}], "cursor": {}}}, adm({"mergeChunks": "@db.s", "bounds": [{"k": 10}, {"k": 25}]}, fails="maybe", only=["ok"]), setup=S, state=False)
sh("zones", adm({"shardCollection": "@db.s", "key": {"k": 1}}, only=["ok"]), adm({"addShardToZone": "shard1", "zone": "@db"}), adm({"updateZoneKeyRange": "@db.s", "min": {"k": 0}, "max": {"k": 10}, "zone": "@db"}, only=["ok"]), adm({"updateZoneKeyRange": "@db.s", "min": {"k": 5}, "max": {"k": 15}, "zone": "@db"}, fails=True), {"run": {"find": "tags", "filter": {"ns": "@db.s"}, "$db": "config"}}, adm({"updateZoneKeyRange": "@db.s", "min": {"k": 0}, "max": {"k": 10}, "zone": None}, only=["ok"]), adm({"removeShardFromZone": "shard1", "zone": "@db"}), setup=S, state=False)
sh("refineCollectionShardKey", *SPLIT, {"createIndexes": "s", "indexes": [{"key": {"k": 1, "v": 1}, "name": "kv"}]}, adm({"refineCollectionShardKey": "@db.s", "key": {"k": 1, "v": 1}}, only=["ok"]), {"run": {"find": "collections", "filter": {"_id": "@db.s"}, "projection": {"key": 1, "_id": 0}, "$db": "config"}}, {"count": "s", "query": {"k": 30, "v": 30}}, setup=S, state=False)
sh("reshardCollection", *SPLIT, *MOVE, adm({"reshardCollection": "@db.s", "key": {"g": 1}, "numInitialChunks": 2}, only=["ok"]), {"run": {"find": "collections", "filter": {"_id": "@db.s"}, "projection": {"key": 1, "_id": 0}, "$db": "config"}}, {"run": {"find": "s"}, "all": True, "unordered": True}, setup=S, state=False, timeout=120)
sh("unshardCollection", *SPLIT, *MOVE, adm({"unshardCollection": "@db.s"}, only=["ok"]), {"run": {"find": "s"}, "all": True, "unordered": True}, setup=S, state=False, timeout=120)
sh("moveCollection", HOME, *[adm({"moveCollection": "@db.s", "toShard": s}, only=["ok"], fails="maybe") for s in ("shard1", "shard0")], {"run": {"find": "s"}, "all": True, "unordered": True}, setup=S, state=False, timeout=120)
sh("indexes, drop and rename over two shards", *SPLIT, *MOVE, {"run": {"createIndexes": "s", "indexes": [{"key": {"v": 1}, "name": "v"}]}, "only": ["ok"]}, {"listIndexes": "s"}, {"dropIndexes": "s", "index": "k_1"}, adm({"renameCollection": "@db.s", "to": "@db.r"}, only=["ok"]), {"count": "r"}, {"run": {"drop": "r"}, "only": ["ok", "ns"]}, {"listCollections": 1, "nameOnly": True}, setup=S, state=False)


def crossing(x, end):
    """A transaction that changes both shards."""
    d, a = x.db, x.client().admin
    d.s.insert_many([{"_id": i, "k": i} for i in range(50)])
    d.s.create_index("k")
    a.command("movePrimary", x.name, to="shard0")
    a.command("shardCollection", f"{x.name}.s", key={"k": 1})
    a.command("split", f"{x.name}.s", middle={"k": 25})
    a.command("moveChunk", f"{x.name}.s", find={"k": 30}, to="shard1")
    with x.client().start_session() as s:
        t = s.client[x.name].s
        s.start_transaction()
        t.update_one({"k": 1}, {"$set": {"v": 1}}, session=s)
        t.update_one({"k": 40}, {"$set": {"v": 1}}, session=s)
        inside, outside = t.count_documents({"v": 1}, session=s), t.count_documents({"v": 1})
        getattr(s, end)()
    return [inside, outside, d.s.count_documents({"v": 1}), d.s.count_documents({})]


for end in ("commit_transaction", "abort_transaction"):
    case(SH, f"a transaction over two shards: {end}", on="sharded", alone=True, call=lambda x, end=end: crossing(x, end))
case(SH, "a change stream over two shards", on="sharded", call=lambda x: [e if isinstance(e, str) else (e["operationType"], e["documentKey"]) for e in follow(x, lambda d: [d.s.insert_one({"_id": i, "k": i}) for i in range(20)], scope="db", before=lambda d: d.client.admin.command("shardCollection", f"{d.name}.s", key={"_id": "hashed"}), wait=30)])


def after(x, docs):
    """The moment after a collection c with these documents was made."""
    x.db.c.insert_many(docs)
    t = x.db.command("ping")["operationTime"]
    return Timestamp(t.time, t.inc + 1)


# what a random story found first
LONG = [{"_id": 1, "l": list(range(12))}]
for name, change, start in (
    ("an array of which every element changes", lambda d: d.c.update_one({"_id": 1}, {"$set": {"l.$[]": "s"}}), LONG),
    ("an array of which most elements change", lambda d: d.c.update_one({"_id": 1}, {"$set": {"l.$[x]": "s"}}, array_filters=[{"x": {"$gt": 1}}]), LONG),
    ("every element incremented", lambda d: d.c.update_one({"_id": 1}, {"$inc": {"l.$[]": 1}}), LONG),
    ("a pipeline that turns an array round", lambda d: d.c.update_one({"_id": 1}, [{"$set": {"l": {"$reverseArray": "$l"}}}]), LONG),
    ("a pipeline that changes much of a small document", lambda d: d.c.update_one({"_id": 1}, [{"$set": {"a": "0123456789", "b": "0123456789"}}]), [{"_id": 1, "x": 1}]),
    ("a pipeline that changes little of a large document", lambda d: d.c.update_one({"_id": 1}, [{"$set": {"a": 1}}]), [{"_id": 1, "x": "x" * 100}]),
    ("a pipeline that cuts an array", lambda d: d.c.update_one({"_id": 1}, [{"$set": {"l": {"$slice": ["$l", 9]}}}]), LONG),
    ("a pipeline that cuts an array and changes the rest", lambda d: d.c.update_one({"_id": 1}, [{"$set": {"l": {"$concatArrays": [["n"], {"$slice": ["$l", 1, 8]}]}}}]), LONG),
    ("update of many in the order of the index", lambda d: d.c.update_many({"_id": {"$gte": 0}}, {"$inc": {"m": 1}}), [{"_id": i} for i in (3, 1, 2)]),
    ("a collection made in the middle of a transaction", lambda d: txn(d, lambda s: [d.c.insert_one({"_id": 9}, session=s), d.new.insert_one({"_id": 1}, session=s), d.c.insert_one({"_id": 10}, session=s), d.newer.insert_one({"_id": 1}, session=s)]), LONG),
    ("dropDatabase after its last collection", lambda d: [d.client[d.name + "_2"].c.insert_one({"_id": 1}), d.client[d.name + "_2"].c.drop(), d.client.drop_database(d.name + "_2")], LONG),
):
    for o in {}, {"show_expanded_events": True}:
        def f(x, change=change, start=start, o=o):
            begin = after(x, start)
            with x.clients[0].watch([{"$match": {"ns.db": {"$in": [x.name, x.name + "_2"]}}}], max_await_time_ms=300, start_at_operation_time=begin, **o) as s:
                change(x.db)
                x.db.c.insert_one({"_id": "the end"})
                out = []
                for e in events(s):
                    if e.get("documentKey") == {"_id": "the end"}:
                        return out
                    out.append({k: v for k, v in tidy(e, x.name, {}).items() if k != "clusterTime"})
        case(CS, f"{name}{', expanded' if o else ''}", call=f)


# ---------------------------------------------------------------- random stories, read back in many ways
def value(R, deep=0):
    return R.choice([1, 2, 2.5, "s", "", None, True, [1, 2], [], {}, {"x": 1}, {"x": 1, "y": [1, {"z": 2}]}, [{"k": 1}, {"k": 2}], [[1, 2], [3]], "long " * 20] + ([] if deep else [[value(R, 1) for _ in range(R.randrange(6))], {k: value(R, 1) for k in R.sample("abcxyz", 3)}, list(range(R.randrange(12)))]))


FIELDS = ["l", "l", "l", "a", "b", "a.b", "b.x", "a.0", "l", "l.1", "l.3.k", "l.0.k", "x.y.z", "12", "l.12", "n.1", "n.1.2"]


def modification(R):
    f, g = R.choice(FIELDS), R.choice(["a", "b", "q", "l.2.k"])
    v = value(R)
    many = [value(R, 1) for _ in range(R.randrange(4))]
    return R.choice([
        {"$set": {f: v}}, {"$set": {f: v, g: value(R)}}, {"$unset": {f: 1}}, {"$inc": {f: R.choice([0, 1])}}, {"$rename": {f: "r"}}, {"$min": {f: v}}, {"$bit": {f: {"or": 4}}}, {"$setOnInsert": {f: v}},
        {"$push": {f: v}}, {"$push": {f: {"$each": many, "$position": R.randrange(4)}}}, {"$push": {f: {"$each": many, "$slice": R.choice([-3, 0, 2, 4, 6])}}}, {"$push": {f: {"$each": [3, 1], "$sort": R.choice([1, -1])}}},
        {"$pop": {f: R.choice([1, -1])}}, {"$pull": {f: R.choice([1, {"k": 1}, {"$gte": 2}])}}, {"$addToSet": {f: v}}, {"$set": {"l.$[]": v}}, {"$unset": {"l.1": 1, "l.0.k": 1}}, {"$set": {"l.0.k": v, "l.2": 1}, "$unset": {"b": 1}},
        *[[{"$set": {"l": {"$cond": [{"$isArray": "$l"}, {"$slice": ["$l", n]}, "$l"]}}}] for n in (1, 3, 6)], [{"$set": {g: "$a"}}, {"$unset": "b"}], [{"$set": {"l": {"$reverseArray": {"$cond": [{"$isArray": "$l"}, "$l", [1, 2]]}}}}], [{"$set": {"l": {"$concatArrays": [{"$cond": [{"$isArray": "$l"}, "$l", []]}, many]}}}], [{"$replaceWith": {"_id": "$_id", "l": "$l", "q": v}}], [{"$set": {"n": {"$setField": {"field": "p.q", "input": {}, "value": v}}}}]])


def act(R, c, dbs, session=None):
    """One random change, or a whole transaction."""
    k, s = R.random(), {"session": session}
    d = dbs[0] if R.random() < 0.85 else dbs[1]
    t = d[R.choice("ccde")]
    i, j = R.randrange(6), R.randrange(1, 4)
    if k < 0.12:
        return t.insert_one({"_id": R.choice([i, R.randrange(6, 1000)]), "a": value(R), "l": value(R)}, **s)
    if k < 0.55:
        return t.update_one({"_id": i}, modification(R), upsert=R.random() < 0.3, **s)
    if k < 0.6:
        return t.update_many({"_id": {"$lte": 5}}, {"$inc": {"m": 1}}, **s)
    if k < 0.67:
        return t.replace_one({"_id": i}, {"a": value(R), "l": value(R)}, upsert=R.random() < 0.5, **s)
    if k < 0.73:
        return t.delete_one({"_id": i}, **s)
    if k < 0.78:
        return t.find_one_and_update({"_id": i}, modification(R), **s)
    if session:
        return t.find_one({"_id": i}, **s)
    if k < 0.88:
        n, end = R.randrange(1, 7), R.random() < 0.8
        return txn(dbs[0], lambda s: [act(R, c, dbs, s) for _ in range(n)], end)
    if k < 0.90:
        return t.drop()
    if k < 0.93:
        return t.rename(R.choice("cdef"), dropTarget=R.random() < 0.6)
    if k < 0.95:
        return d.create_collection(R.choice("cdef"), **R.choice([{}, {"changeStreamPreAndPostImages": {"enabled": True}}]))
    if k < 0.97:
        return d.command("collMod", t.name, changeStreamPreAndPostImages={"enabled": R.random() < 0.7})
    if k < 0.99:
        return t.create_index([(R.choice("abl"), 1)]) if R.random() < 0.7 else t.drop_indexes()
    return c.drop_database(dbs[1].name)


def attempt(f):
    try:
        f()
        return "ok"
    except pymongo.errors.PyMongoError as e:
        return code_of(e)


def code_of(e):
    return getattr(e, "code", None) or type(e).__name__


def reading(R, x, c, dbs, start):
    """Reads the whole story once, with random options, leaving and coming back at random points."""
    scope = R.choice(["c", "d", "db", "db", "all"])
    target = {"db": dbs[0], "all": c}.get(scope) if scope in ("db", "all") else dbs[0][scope]
    o = {**R.choice([{}, {"full_document": "updateLookup"}, {"full_document": "whenAvailable", "full_document_before_change": "whenAvailable"}, {"full_document_before_change": "whenAvailable"}]), **({"show_expanded_events": True} if R.random() < 0.4 else {})}
    wanted = R.choice([None, None, None, {"operationType": {"$in": R.sample(["insert", "update", "replace", "delete", "drop", "rename", "create"], 3)}}, {"ns.coll": R.choice("cde")}, {"documentKey._id": {"$lt": R.randrange(1, 6)}}, {"fullDocument.a": {"$exists": True}}, {"updateDescription.updatedFields.l": {"$exists": True}}, {"updateDescription.removedFields": {"$ne": []}}, {"$expr": {"$gt": [{"$size": {"$ifNull": ["$updateDescription.truncatedArrays", []]}}, 0]}}, {"ns.db": dbs[1].name}, {"to.coll": "c"}])
    pipeline = [{"$match": {"$or": [{"documentKey._id": "the end"}, {"operationType": "invalidate"}, wanted]}}] if wanted else []
    if scope == "all":
        pipeline.insert(0, {"$match": {"ns.db": {"$in": [d.name for d in dbs]}}})
    pipeline += R.choice([[], [], [], [{"$project": {"fullDocument.l": 0}}], [{"$project": {"operationType": 1, "documentKey": 1, "ns": 1, "changed": {"$objectToArray": "$updateDescription.updatedFields"}}}], [{"$addFields": {"kind": {"$toUpper": "$operationType"}}}], [{"$unset": ["updateDescription", "wallTime"]}]])
    out, at, end, breaks = [], {"start_at_operation_time": start}, time.time() + 12, R.choice([0, 0, 0.2, 0.5])
    how = f"{scope} {sorted(o.items())} {pipeline} breaks={breaks}"
    while time.time() < end:
        try:
            with target.watch(pipeline, max_await_time_ms=100, batch_size=R.choice([1, 2, 5, 100]), **o, **at) as s:
                while time.time() < end:
                    e = s.try_next()
                    if e is None:
                        if not s.alive:
                            return how, out + ["ended by itself"]
                        continue
                    at = {"start_after": e["_id"]}
                    if (e.get("documentKey") or {}).get("_id") == "the end":
                        return how, out
                    out.append({k: v for k, v in tidy(e, x.name, {}).items() if k != "clusterTime"})
                    if e["operationType"] == "invalidate" or R.random() < breaks:
                        break
        except pymongo.errors.PyMongoError as e:
            return how, out + [f"stopped: {code_of(e)}"]
    return how, out + ["the last event is missing"]


def settled(out):
    """dropDatabase drops its collections in no fixed order, so drops that follow each other are sorted."""
    done = []
    for is_drop, run in itertools.groupby(out, lambda e: isinstance(e, dict) and e.get("operationType") == "drop"):
        done += sorted(run, key=str) if is_drop else run
    return done


def story(x, seed):
    """Random changes, then the streams that tell them. What each change answered is compared as well."""
    R = random.Random(seed)
    x.db.c.insert_many([{"_id": i, "a": i, "l": [i, {"k": i}, *range(i * 4)]} for i in range(4)])
    c = x.clients[0]
    dbs = [x.db, c[f"{x.name}_2"]]
    try:
        for d, n in (dbs[0], "d"), (dbs[1], "c"):
            d.create_collection(n, changeStreamPreAndPostImages={"enabled": True})
        t = x.db.command("ping")["operationTime"]
        start = Timestamp(t.time, t.inc + 1)
        did = [attempt(lambda: act(R, c, dbs)) for _ in range(R.randrange(5, 40))]
        for n in "cd":
            attempt(lambda: dbs[0][n].insert_one({"_id": "the end"}))
        return [did, *([how, settled(out)] for how, out in (reading(R, x, c, dbs, start) for _ in range(4)))]
    finally:
        c.drop_database(dbs[1].name)


def generate(seed):
    """The number in the name repeats a story: story(x, number)."""
    R = random.Random(seed)
    while True:
        n = R.randrange(10**9)
        yield {"area": LARGE, "feature": CS, "name": f"random story {n}", "random": True, "on": "replset", "call": functools.partial(story, seed=n)}
