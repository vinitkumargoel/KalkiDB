#!/usr/bin/env python3
"""Tries MongoDB's features one by one on this server and on a real MongoDB, and counts how many give the same answer.
usage: parity.py <our port> <mongodb port> [options]
  --replset <port>             a MongoDB started with --replSet and initiated, for what a single server refuses (transactions,
                               change streams...), for commands that change server-wide settings and for users. A spare one.
  --auth <ours> <mongodb>      two empty servers started with --auth, for sign-in and roles. The last probe shuts them down.
  --tls <ca.pem> <client.pem>  certificates for the --auth servers (MongoDB with --tlsMode preferTLS), for TLS and x.509
  --tools <prefix>             where MongoDB's tools are: a directory with a / at the end, or a command to start
                               them with, then a space and that directory
  --json <file>  --area <text>  --only <feature>  --verbose     write every result; run a part; show every answer
A feature works if every probe gives MongoDB's answer (values, types, field order and error codes; numbers to 13 digits),
is partial if it answers but not always the same, and is pending if it is refused or has no effect. Without an option, the
features that need it are reported as not tested. Databases named parity_* are dropped before and after."""
import argparse, collections, datetime, hashlib, json, math, re, shlex, socket, struct, subprocess, threading, time, uuid, zlib
import bson, gridfs, pymongo
from bson import Binary, Code, DBRef, Decimal128, Int64, MaxKey, MinKey, ObjectId, Regex, Timestamp, json_util
from bson.raw_bson import RawBSONDocument
from pymongo.errors import AutoReconnect, NetworkTimeout, PyMongoError

P = argparse.ArgumentParser(usage=__doc__)
P.add_argument("ours", type=int); P.add_argument("real", type=int)
P.add_argument("--replset", type=int); P.add_argument("--auth", type=int, nargs=2); P.add_argument("--tls", nargs=2)
P.add_argument("--tools"); P.add_argument("--json"); P.add_argument("--area", default=""); P.add_argument("--only"); P.add_argument("--verbose", action="store_true")
args = P.parse_args()
D = lambda *a: datetime.datetime(*a)
O = lambda n: ObjectId(b"%012d" % n)

# ---------------------------------------------------------------- servers and data

BIG = {"_id": 1, "i": 5, "j": 3, "n": -7.5, "f": 0.5, "l": Int64(9007199254740993), "s": "Hello World", "s2": "  pad  ", "num": "42", "t": D(2024, 2, 29, 13, 45, 30, 123000),
       "a": [3, 1, 2], "a2": [2, 9], "words": ["x", "y", "x"], "o": {"x": 1, "y": "b"}, "kv": [{"k": "p", "v": 1}, {"k": "q", "v": [2]}], "b": True, "z": None, "id": O(1),
       "u": Binary(bytes(range(16)), 4), "bin": Binary(b"abc"), "ts": Timestamp(1700000000, 7), "docs": [{"g": 1, "h": "b"}, {"g": 3, "h": "a"}, {"g": 2, "h": "a"}]}
TWO = {**BIG, "_id": 2, "i": -12, "j": 7, "n": 2.25, "f": 0.0, "l": Int64(-3), "s": "crème brûlée 日本", "s2": "\tq\n", "num": "7", "t": D(1969, 12, 28, 23, 59, 59, 999000),
       "a": [], "a2": [3], "words": ["y"], "o": {}, "kv": [], "b": False, "id": O(2), "bin": Binary(b""), "docs": []}
DATA = {
    "v": [BIG, TWO, {"_id": 3}],
    "items": [
        {"_id": 1, "name": "apple", "qty": 10, "price": 1.5, "tags": ["red", "fruit"], "dim": {"w": 7, "h": 7}, "bits": 20, "lots": [{"wh": "A", "n": 5}, {"wh": "B", "n": 15}]},
        {"_id": 2, "name": "Banana", "qty": 0, "price": 0.25, "tags": ["yellow", "fruit", "soft"], "dim": {"w": 3, "h": 20}, "bits": 54, "lots": [{"wh": "A", "n": 0}]},
        {"_id": 3, "name": "carrot", "qty": 25, "price": 0.1, "tags": [], "dim": None, "bits": 0, "lots": []},
        {"_id": 4, "name": "date", "qty": 10, "price": 6, "tags": "brown", "bits": 255},
        {"_id": 5, "name": "éclair", "qty": None, "price": Int64(3), "tags": ["brown", "sweet"], "dim": {"h": 4}, "bits": Binary(b"\x14\x01"), "lots": [{"wh": "C", "n": 15}]},
        {"_id": 6, "name": "fig\nleaf", "price": 2.75, "tags": [["red", "fruit"], "x"], "dim": {"w": 7, "h": 7, "z": 1}, "bits": 1.0, "lots": [{"wh": "B", "n": 7}, {"wh": "B", "n": 2}]}],
    "orders": [{"_id": i, "cust": "abc"[i % 3], "item": i % 7 + 1, "qty": i * 7 % 11, "price": (i * 13 % 17) / 4, "day": D(2024, 1, 1) + datetime.timedelta(days=i * 5 % 60, hours=i), "ok": i % 4 != 0} for i in range(1, 41)],
    "emp": [{"_id": 1, "name": "Dev"}, {"_id": 2, "name": "Eliot", "boss": "Dev"}, {"_id": 3, "name": "Ron", "boss": "Eliot"}, {"_id": 4, "name": "Andrew", "boss": "Eliot"}, {"_id": 5, "name": "Asya", "boss": "Ron"}, {"_id": 6, "name": "Dan", "boss": "Andrew"}],
    "sales": [{"_id": i, "st": "CA" if i % 2 else "WA", "day": D(2024, 1, 1) + datetime.timedelta(days=i), "qty": i * 5 % 7, "p": i * 1.5} for i in range(1, 13)],
    "gaps": [{"_id": 1, "t": D(2024, 1, 1), "x": 1, "k": "a", "v": 10}, {"_id": 2, "t": D(2024, 1, 2), "x": 2, "k": "a", "v": None}, {"_id": 3, "t": D(2024, 1, 5), "x": 5, "k": "a", "v": 40}, {"_id": 4, "t": D(2024, 1, 3), "x": 3, "k": "b"}, {"_id": 5, "t": D(2024, 1, 4), "x": 7, "k": "b", "v": 8}],
    "places": [{"_id": 1, "loc": {"type": "Point", "coordinates": [-73.97, 40.77]}, "xy": [1, 1]}, {"_id": 2, "loc": {"type": "Point", "coordinates": [-73.99, 40.75]}, "xy": [3, 4]}, {"_id": 3, "loc": {"type": "Point", "coordinates": [2.35, 48.85]}, "xy": [9, 9]},
               {"_id": 4, "loc": {"type": "Polygon", "coordinates": [[[-74, 40.7], [-73.9, 40.7], [-73.9, 40.8], [-74, 40.8], [-74, 40.7]]]}, "xy": [5, 5]}],
}

class Server:
    """One server a probe runs on. new() makes a fresh collection, named the same on both servers."""
    def __init__(self, port, data=True, **opts):
        self.port, self.n = port, 0
        self.c = self.client(**opts)
        self.wipe()
        self.db, self.work = self.c.parity_data, self.c.parity_work
        if data:
            for k, docs in DATA.items(): self.db[k].insert_many(docs)
    def client(self, **opts): return pymongo.MongoClient("127.0.0.1", self.port, **{"directConnection": True, "serverSelectionTimeoutMS": 5000, "socketTimeoutMS": 60000, "tz_aware": False, **opts})
    def wipe(self):
        for n in self.c.list_database_names():
            if n.startswith("parity_"): self.c.drop_database(n)
    def new(self, docs=(), **create):
        self.n += 1
        t = self.work[f"t{self.n}"]
        if create: self.work.command({"create": t.name, **create})
        if docs: t.insert_many([dict(d) for d in docs])
        return t
    def all(self, t): return list(t.find().sort("_id", 1))
    def adm(self, *a, **k): return self.c.admin.command(*a, **k)

def norm(v):
    """A value as text that keeps types and field order, without a double's last digits."""
    if isinstance(v, RawBSONDocument): return v.raw.hex()
    if isinstance(v, float) and math.isfinite(v): return "%r~" % float("%.13g" % v)
    if isinstance(v, dict): return "{" + ", ".join(f"{k}: {norm(x)}" for k, x in v.items() if k not in ("$clusterTime", "operationTime")) + "}"
    if isinstance(v, (list, tuple)): return "[" + ", ".join(map(norm, v)) + "]"
    if isinstance(v, set): return norm(sorted(v, key=str))
    try: return json_util.dumps(v, json_options=json_util.CANONICAL_JSON_OPTIONS)
    except TypeError: return f"({type(v).__name__})"
def pick(d, *keys): return {k: d.get(k, "(missing)") for k in keys}
def kinds(d, *keys): return {k: type(d[k]).__name__.replace("Int64", "int") if k in d else "(missing)" for k in keys}
def code_of(e): return getattr(e, "code", None) or ((getattr(e, "details", None) or {}).get("writeErrors") or [{}])[0].get("code") or type(e).__name__
def caught(f):
    """The code of the error that f ends with. An unknown command is never a right answer."""
    try: f(); return "no error"
    except PyMongoError as e:
        if code_of(e) == 59: raise
        return code_of(e)
def attempt(f, s):
    try: v = f(s); return "ok", v if isinstance(v, Rights) else norm(v)
    except NetworkTimeout: return "error", "no answer in time"
    except AutoReconnect as e: return "error", f"connection lost: {e}"[:200]
    except PyMongoError as e: return "error", f"{code_of(e)}: {str(e).split(', full error')[0]}"
    except Exception as e: return "error", f"{type(e).__name__}: {e}"   # an answer without its fields, a tool that fails

FEATURES = collections.OrderedDict()   # (area, name) -> [(label, function, where, may fail)]
AREA, WHERE = "", "real"
def area(a, on="real"): global AREA, WHERE; AREA, WHERE = a, on
def F(name, *probes, on=None, fails=False):
    """Adds probes to a feature. A probe is a function of a Server, or (label, function). fails: MongoDB refuses it too."""
    for p in probes:
        label, f = p if isinstance(p, tuple) else ("basic use", p)
        FEATURES.setdefault((AREA, name), []).append((label, f, on or WHERE, fails))
def Bad(name, *probes, on=None): F(name, *probes, on=on, fails=True)
short = lambda x: re.sub(r"\s+", " ", json_util.dumps(x, ensure_ascii=False))[:110]

def ids(f, coll="items", **k): return lambda s: [d["_id"] for d in s.db[coll].find(f, **k).sort("_id", 1)]
def Q(name, *filters, coll="items"):
    for f in filters: F(name, (short(f), ids(f, coll)))
def agg(pipe, coll="orders", **k): return lambda s: list(s.db[coll].aggregate(pipe, **k))
def by_id(pipe, coll="orders", **k): return lambda s: sorted(s.db[coll].aggregate(pipe, **k), key=lambda d: norm(d["_id"]))
def E(name, *exprs):
    """An expression on two full documents, and on one without fields."""
    for e in exprs:
        F(name, (short(e), agg([{"$match": {"_id": {"$lt": 3}}}, {"$sort": {"_id": 1}}, {"$project": {"r": e}}], "v")))
        Bad(name, (short(e) + " on missing fields", agg([{"$match": {"_id": 3}}, {"$project": {"r": e}}], "v")))
def U(name, before, *updates, **k):
    for u in updates:
        def f(s, u=u):
            t = s.new([before] if isinstance(before, dict) else before)
            r = t.update_one({"_id": 1, **k.get("q", {})}, u, upsert=k.get("upsert", False), array_filters=k.get("af"))
            return [r.matched_count, r.modified_count, s.all(t)]
        F(name, (short(u), f))
def run(cmd, *keys, db="parity_data"): return lambda s: (lambda r: pick(r, *keys) if keys else r)(s.c[db].command(cmd))
def stages(p):
    """The names of a plan's stages, outermost first."""
    out = [p["stage"]] if "stage" in p else []
    for k in ("inputStage", "inputStages", "queryPlan", "winningPlan"):
        for x in (p.get(k) if isinstance(p.get(k), list) else [p.get(k)]): out += stages(x) if x else []
    return out
def uses(t, f, **k):
    """Whether a query reads an index, and which."""
    p = str(t.find(f, **k).explain()["queryPlanner"]["winningPlan"])
    m = re.search(r"'indexName': '([^']+)'", p)
    return m.group(1) if m else "COLLSCAN" if "COLLSCAN" in p else "other"

# ---------------------------------------------------------------- reading and writing

area("Reading and writing")
items = lambda **k: lambda s: list(s.db.items.find(**k))
F("find", ("sort, skip, limit", items(filter={"price": {"$gt": .2}}, sort=[("qty", -1), ("_id", 1)], skip=1, limit=3)), ("include fields", items(filter={}, projection={"name": 1, "dim.w": 1, "lots.n": 1}, sort=[("_id", 1)])),
  ("exclude fields", items(filter={}, projection={"lots.n": 0, "tags": 0, "dim": 0}, sort=[("_id", 1)])), ("computed fields", items(filter={"_id": 1}, projection={"_id": 0, "up": {"$toUpper": "$name"}, "k": {"$literal": 1}, "dim": {"tot": {"$add": ["$dim.w", 1]}}})),
  ("sort by array and mixed types", items(filter={}, projection=["_id"], sort=[("tags", 1), ("bits", -1), ("_id", 1)])), ("let", lambda s: s.db.command("find", "items", filter={"$expr": {"$eq": ["$qty", "$$q"]}}, let={"q": 10}, sort={"_id": 1})["cursor"]["firstBatch"]),
  ("maxTimeMS, comment, readConcern, allowDiskUse, noCursorTimeout", lambda s: len(s.db.command("find", "items", maxTimeMS=5000, comment={"a": 1}, readConcern={"level": "local"}, allowDiskUse=True, noCursorTimeout=False)["cursor"]["firstBatch"])),
  ("singleBatch", lambda s: s.db.command("find", "items", batchSize=2, singleBatch=True, projection={"_id": 1}, sort={"_id": 1})["cursor"]), ("sort by $natural", items(filter={}, projection=["_id"], sort=[("$natural", -1)])),
  ("collation strength 2", items(filter={"name": "BANANA"}, collation={"locale": "en", "strength": 2})), ("returnKey", lambda s: (lambda t: (t.create_index("a"), list(t.find({"a": 1}, return_key=True)))[1])(s.new([{"_id": 1, "a": 1, "b": 2}]))),
  ("showRecordId", lambda s: [sorted(d) for d in s.db.items.find({"_id": 1}, show_record_id=True)]), ("hint, min and max", lambda s: (lambda t: (t.create_index("a"), [d["_id"] for d in t.find({}, hint=[("a", 1)], min={"a": 3}, max={"a": 6})])[1])(s.new([{"_id": i, "a": i} for i in range(9)]))))
Bad("find", ("unknown option", run({"find": "items", "nope": 1})), ("unknown operator", run({"find": "items", "filter": {"a": {"$nope": 1}}})), ("mixed projection", run({"find": "items", "projection": {"a": 1, "b": 0}})), ("limit below 0", run({"find": "items", "limit": -1})), ("hint of a missing index", run({"find": "items", "hint": "nope"})))

def ins(s):
    t = s.new(); r = s.work.command("insert", t.name, documents=[{"_id": 1}, {"_id": 1}, {"_id": 2}], ordered=False)
    return [r["n"], [pick(e, "index", "code", "keyPattern", "keyValue") for e in r["writeErrors"]], s.all(t)]
def ins2(s):
    t = s.new(); r = s.work.command("insert", t.name, documents=[{"_id": 1}, {"_id": 1}, {"_id": 2}])
    return [r["n"], len(r["writeErrors"]), s.all(t)]
def noid(s):
    t = s.new(); s.work.command("insert", t.name, documents=[{"a": 1}]); d = t.find_one()
    return [list(d), type(d["_id"]).__name__]
F("insert", ("unordered with a duplicate", ins), ("ordered with a duplicate", ins2), ("adds _id first", noid), ("writeConcern j", lambda s: s.work.command("insert", s.new().name, documents=[{"_id": 1}], writeConcern={"w": 1, "j": True})["n"]),
  ("fields with . and $", lambda s: s.all(s.new([{"_id": 1, "a.b": 1, "c": {"$d": 2}}]))), ("20,000 documents", lambda s: s.new([{"_id": i, "x": "y" * 100} for i in range(20000)]).count_documents({})))
Bad("insert", ("array as _id", lambda s: s.work.command("insert", s.new().name, documents=[{"_id": [1]}])["writeErrors"][0]["code"]), ("empty batch", lambda s: s.work.command("insert", s.new().name, documents=[])))

rows = [{"_id": i, "a": i % 3, "s": "aAb"[i % 3], "arr": [{"k": 1, "v": i}, {"k": 2, "v": i}]} for i in range(6)]
def up(u, **k):
    def f(s):
        t = s.new(rows); t.create_index("a", name="ix"); r = s.work.command("update", t.name, updates=[{**{"q": {"a": 1}, "u": u}, **{x: y for x, y in k.items() if x != "let"}}], **{x: y for x, y in k.items() if x == "let"})
        return [pick(r, "n", "nModified", "upserted", "writeErrors"), s.all(t)]
    return f
F("update", ("one", up({"$set": {"z": 1}})), ("multi", up({"$inc": {"a": 5}}, multi=True)), ("replace", up({"new": True})), ("upsert", up({"$set": {"z": 1}}, q={"_id": 99, "a": {"$gt": 5}, "b.c": 7}, upsert=True)),
  ("arrayFilters", up({"$set": {"arr.$[e].v": 100}}, arrayFilters=[{"e.k": 2}], multi=True)), ("pipeline", up([{"$set": {"sum": {"$sum": "$arr.v"}}}, {"$unset": "arr"}], multi=True)), ("pipeline with c", up([{"$set": {"z": "$$x"}}], c={"x": 5})),
  ("hint", up({"$set": {"z": 1}}, hint={"a": 1})), ("collation", up({"$set": {"z": 1}}, q={"s": "A"}, collation={"locale": "en", "strength": 2}, multi=True)), ("sort", up({"$set": {"z": 1}}, q={}, sort={"_id": -1})), ("let", up({"$set": {"z": 1}}, q={"$expr": {"$eq": ["$a", "$$v"]}}, let={"v": 2})))
Bad("update", ("change _id", lambda s: up({"$set": {"_id": 50}})(s)[0]["writeErrors"][0]["code"]), ("conflicting paths", lambda s: up({"$set": {"x": 1}, "$inc": {"x": 1}})(s)[0]["writeErrors"][0]["code"]), ("sort with multi", up({"$set": {"z": 1}}, sort={"_id": 1}, multi=True)))
def dele(d, **k): return lambda s: (lambda t: (t.create_index("a"), s.work.command("delete", t.name, deletes=[d], **k)["n"], s.all(t))[1:])(s.new(rows))
F("delete", ("one", dele({"q": {"a": 1}, "limit": 1})), ("many", dele({"q": {"a": 1}, "limit": 0})), ("hint", dele({"q": {"a": 1}, "limit": 0, "hint": {"a": 1}})), ("collation", dele({"q": {"s": "A"}, "limit": 0, "collation": {"locale": "en", "strength": 2}})), ("let", dele({"q": {"$expr": {"$eq": ["$a", "$$v"]}}, "limit": 0}, let={"v": 2})))
def fam(**k): return lambda s: (lambda t: (t.create_index("a"), pick(s.work.command("findAndModify", t.name, **k), "value", "lastErrorObject"), s.all(t))[1:])(s.new(rows))
F("findAndModify", ("sort and update", fam(query={"a": 1}, sort={"_id": -1}, update={"$set": {"z": 1}})), ("new and fields", fam(query={"a": 1}, update={"$inc": {"a": 1}}, new=True, fields={"a": 1})), ("remove", fam(query={"a": 2}, sort={"_id": -1}, remove=True)), ("upsert", fam(query={"_id": 77}, update={"$set": {"z": 1}}, upsert=True, new=True)),
  ("replace", fam(query={"_id": 1}, update={"r": 1}, new=True)), ("arrayFilters", fam(query={"_id": 1}, update={"$inc": {"arr.$[e].v": 9}}, arrayFilters=[{"e.k": 1}], new=True)), ("pipeline", fam(query={"_id": 1}, update=[{"$set": {"q": {"$add": ["$a", 1]}}}], new=True)), ("no match", fam(query={"_id": 77}, update={"$set": {"z": 1}})),
  ("collation", fam(query={"s": "A"}, sort={"_id": 1}, update={"$set": {"z": 1}}, collation={"locale": "en", "strength": 2})), ("hint", fam(query={"a": 1}, sort={"_id": 1}, hint={"a": 1}, update={"$set": {"z": 1}})), ("let", fam(query={"$expr": {"$eq": ["$a", "$$v"]}}, sort={"_id": 1}, let={"v": 2}, update={"$set": {"z": 1}})))
Bad("findAndModify", ("remove with new", fam(query={}, remove=True, new=True)))
F("aggregate", ("batches", lambda s: [d["_id"] for d in s.db.orders.aggregate([{"$sort": {"_id": 1}}], batchSize=7)]), ("let, comment, maxTimeMS, allowDiskUse", agg([{"$match": {"$expr": {"$eq": ["$item", "$$i"]}}}, {"$sort": {"_id": 1}}], let={"i": 3}, comment="c", maxTimeMS=9000, allowDiskUse=True)),
  ("hint", lambda s: (lambda t: (t.create_index("a"), list(t.aggregate([{"$match": {"a": 1}}, {"$sort": {"_id": 1}}], hint={"a": 1})))[1])(s.new(rows))), ("collation", agg([{"$match": {"name": {"$in": ["APPLE", "BANANA"]}}}, {"$sort": {"name": -1}}, {"$project": {"name": 1}}], "items", collation={"locale": "en", "strength": 2})),
  ("on a missing collection", agg([{"$match": {}}], "nothing")), ("whole database", lambda s: list(s.db.aggregate([{"$documents": [{"a": 1}, {"a": 2}]}]))), ("explain", lambda s: "stages" in (r := s.db.command("aggregate", "orders", pipeline=[{"$match": {"_id": 1}}, {"$lookup": {"from": "emp", "as": "x", "pipeline": []}}], explain=True)) or "queryPlanner" in r))
Bad("aggregate", ("unknown stage", run({"aggregate": "orders", "pipeline": [{"$nope": 1}], "cursor": {}})), ("no cursor", run({"aggregate": "orders", "pipeline": []})))
F("count", ("query, skip, limit", run({"count": "orders", "query": {"ok": True}, "skip": 3, "limit": 9})), ("all", run({"count": "orders"}, "n")), ("missing collection", run({"count": "nothing"}, "n")), ("hint and collation", run({"count": "items", "query": {"name": "BANANA"}, "hint": "_id_", "collation": {"locale": "en", "strength": 2}}, "n")))
F("distinct", ("nested in arrays", run({"distinct": "items", "key": "lots.wh"})), ("with a query", run({"distinct": "items", "key": "tags", "query": {"qty": 10}}, "values")), ("collation", lambda s: len(s.new([{"a": "x"}, {"a": "X"}, {"a": "y"}]).distinct("a", collation={"locale": "en", "strength": 1}))), ("missing collection", run({"distinct": "nothing", "key": "a"}, "values")))
def more(s):
    r = s.db.command("find", "orders", batchSize=5, sort={"_id": 1}, projection={"_id": 1}); i = r["cursor"]["id"]
    a = s.db.command("getMore", i, collection="orders", batchSize=10)["cursor"]; b = s.db.command("getMore", i, collection="orders")["cursor"]
    return [bool(i), [d["_id"] for d in a["nextBatch"]], a["id"] == i, [d["_id"] for d in b["nextBatch"]], b["id"], b["ns"]]
F("getMore", ("three batches", more)); Bad("getMore", ("unknown cursor", run({"getMore": Int64(12345), "collection": "orders"})))
def kill(s):
    i = s.db.command("find", "orders", batchSize=2)["cursor"]["id"]; r = s.db.command("killCursors", "orders", cursors=[i, Int64(5)])
    return [r["cursorsKilled"] == [i], r["cursorsNotFound"], caught(lambda: s.db.command("getMore", i, collection="orders"))]
F("killCursors", kill)
def bulk(s, **k):
    a, b = s.new([{"_id": 1, "a": 1}]), s.new()
    r = s.adm({"bulkWrite": 1, "ops": [{"insert": 0, "document": {"_id": 2}}, {"insert": 1, "document": {"_id": 9}}, {"insert": 0, "document": {"_id": 1}}, {"update": 0, "filter": {"_id": 1}, "updateMods": {"$inc": {"a": 1}}}, {"delete": 0, "filter": {"_id": 2}}], "nsInfo": [{"ns": f"parity_work.{t.name}"} for t in (a, b)], "ordered": False, **k})
    return [pick(r, "nErrors", "nInserted", "nMatched", "nModified", "nUpserted", "nDeleted"), [pick(x, "ok", "idx", "code", "n") for x in r["cursor"]["firstBatch"]], s.all(a), s.all(b)]
F("bulkWrite", ("several collections, unordered", bulk), ("errorsOnly", lambda s: bulk(s, errorsOnly=True)))
F("mapReduce", ("inline", lambda s: sorted(s.db.command("mapReduce", "orders", map=Code("function(){emit(this.cust,this.qty)}"), reduce=Code("function(k,v){return Array.sum(v)}"), out={"inline": 1})["results"], key=str)))
def expl(cmd, v="executionStats", db="db"): return lambda s: (lambda r: [stages(r["queryPlanner"]["winningPlan"]), pick(r.get("executionStats", {}), "nReturned", "totalKeysExamined", "totalDocsExamined")])(getattr(s, db).command("explain", cmd, verbosity=v))
F("explain", ("range of _id", lambda s: expl({"find": s.new([{"_id": i} for i in range(20000)]).name, "filter": {"_id": {"$gte": 19990}}}, db="work")(s)), ("find without an index", expl({"find": "orders", "filter": {"qty": 3}})), ("queryPlanner only", expl({"find": "orders", "filter": {"qty": 3}}, "queryPlanner")), ("sort and limit", expl({"find": "orders", "filter": {}, "sort": {"qty": 1}, "limit": 3})),
  ("count", expl({"count": "orders", "query": {"_id": {"$lt": 5}}})), ("distinct", expl({"distinct": "orders", "key": "cust"})), ("update", expl({"update": "orders", "updates": [{"q": {"qty": 3}, "u": {"$set": {"z": 1}}}]})), ("delete", expl({"delete": "orders", "deletes": [{"q": {"qty": 3}, "limit": 0}]})), ("findAndModify", expl({"findAndModify": "orders", "query": {"qty": 3}, "remove": True})), ("aggregate", expl({"aggregate": "orders", "pipeline": [{"$match": {"qty": 3}}], "cursor": {}})))

# ---------------------------------------------------------------- other commands

area("Other commands")
F("buildInfo", lambda s: [kinds(r := s.adm("buildInfo"), "version", "versionArray", "gitVersion", "maxBsonObjectSize", "bits", "debug", "modules", "javascriptEngine", "storageEngines"), r["maxBsonObjectSize"], r["versionArray"][:2]])
hi = lambda c: lambda s: [pick(r := s.adm(c), "maxBsonObjectSize", "maxMessageSizeBytes", "maxWriteBatchSize", "logicalSessionTimeoutMinutes", "minWireVersion", "maxWireVersion", "readOnly", "isWritablePrimary", "ismaster", "ok"), kinds(r, "localTime", "connectionId", "topologyVersion")]
F("hello", hi("hello")); F("isMaster", hi("isMaster"))
F("ping", run("ping", db="admin")); F("whatsmyuri", lambda s: s.adm("whatsmyuri")["you"].split(":")[0]); F("connectionStatus", run({"connectionStatus": 1, "showPrivileges": True}, "authInfo", "ok"))
F("collMod", ("index expiry", lambda s: (lambda t: (t.create_index("d", expireAfterSeconds=100), pick(s.work.command("collMod", t.name, index={"keyPattern": {"d": 1}, "expireAfterSeconds": 50}), "expireAfterSeconds_old", "expireAfterSeconds_new"), t.index_information()["d_1"])[1:])(s.new())), ("hide an index", lambda s: (lambda t: (t.create_index("d"), pick(s.work.command("collMod", t.name, index={"name": "d_1", "hidden": True}), "hidden_old", "hidden_new"), t.index_information()["d_1"])[1:])(s.new())),
  ("validator", lambda s: (lambda t: (s.work.command("collMod", t.name, validator={"a": {"$gt": 1}}, validationLevel="moderate"), caught(lambda: t.insert_one({"a": 0})))[1])(s.new([{"_id": 1}]))), ("change to unique", lambda s: (lambda t: (t.create_index("d"), s.work.command("collMod", t.name, index={"name": "d_1", "prepareUnique": True}), s.work.command("collMod", t.name, index={"name": "d_1", "unique": True}), t.index_information()["d_1"])[3])(s.new())),
  ("capped size", lambda s: (lambda t: (s.work.command("collMod", t.name, cappedSize=8192, cappedMax=5), pick(t.options(), "size", "max"))[1])(s.new(capped=True, size=4096))))
cs = lambda s: s.work.command("collStats", (lambda t: (t.create_index("a"), t.name)[1])(s.new(rows)))
F("collStats", ("counts", lambda s: pick(cs(s), "count", "size", "avgObjSize", "nindexes", "capped", "scaleFactor")), ("sizes by index", lambda s: [sorted((r := cs(s))["indexSizes"]), kinds(r, "ns", "storageSize", "totalIndexSize", "totalSize", "freeStorageSize", "indexBuilds")]))
F("dbStats", ("counts", run({"dbStats": 1}, "db", "collections", "views", "objects", "avgObjSize", "dataSize", "indexes", "scaleFactor", "ok")), ("sizes", lambda s: kinds(s.db.command("dbStats", freeStorage=1), "storageSize", "indexSize", "totalSize", "fsUsedSize", "fsTotalSize", "freeStorageSize")))
F("dataSize", ("collection", run({"dataSize": "parity_data.items"}, "size", "numObjects", "ok")), ("part of it", run({"dataSize": "parity_data.items", "keyPattern": {"_id": 1}, "min": {"_id": 2}, "max": {"_id": 4}}, "size", "numObjects")))
F("create", lambda s: [s.work.command("create", "made"), "made" in s.work.list_collection_names()]); Bad("create", ("exists already with other options", lambda s: (s.new(capped=True, size=4096), s.work.command("create", f"t{s.n}"))), ("bad name", lambda s: s.work.command("create", "a$b")))
F("drop", lambda s: [s.work.command("drop", (t := s.new(rows)).name), t.name in s.work.list_collection_names(), s.work.command("drop", "nothing")])
F("dropDatabase", lambda s: [s.c.parity_gone.t.insert_one({}) and None, s.c.parity_gone.command("dropDatabase")["ok"], "parity_gone" in s.c.list_database_names(), s.c.parity_gone.command("dropDatabase")["ok"]])
F("createIndexes", ("two at once", lambda s: s.work.command("createIndexes", s.new(rows).name, indexes=[{"key": {"a": 1}, "name": "x"}, {"key": {"s": -1, "a": 1}, "name": "y"}])), ("already there", lambda s: (lambda t: (t.create_index("a"), pick(s.work.command("createIndexes", t.name, indexes=[{"key": {"a": 1}, "name": "a_1"}]), "numIndexesBefore", "numIndexesAfter", "ok"))[1])(s.new(rows))))
Bad("createIndexes", ("same name, other key", lambda s: (lambda t: (t.create_index("a", name="x"), t.create_index("b", name="x")))(s.new(rows))), ("same key, other options", lambda s: (lambda t: (t.create_index("a"), t.create_index("a", unique=True)))(s.new())), ("bad key value", lambda s: s.new().create_index([("a", 0)])))
di = lambda x: lambda s: (lambda t: (t.create_index("a"), t.create_index("s"), pick(s.work.command("dropIndexes", t.name, index=x), "nIndexesWas", "ok"), sorted(t.index_information()))[2:])(s.new(rows))
F("dropIndexes", ("by name", di("a_1")), ("by key", di({"s": 1})), ("several", di(["a_1", "s_1"])), ("all", di("*"))); Bad("dropIndexes", ("missing", di("zz")), ("the _id index", di("_id_")))
F("listCollections", lambda s: sorted([(d["name"], d["type"], d["options"], sorted(d["info"]), d.get("idIndex")) for d in s.db.list_collections()]), ("nameOnly and filter", lambda s: list(s.db.list_collections(nameOnly=True, filter={"name": "items"}))))
F("listIndexes", lambda s: (lambda t: (t.create_index([("a", 1), ("b", -1)], unique=True), [dict(x) for x in t.list_indexes()])[1])(s.new()))
F("listDatabases", lambda s: [kinds(r := s.adm("listDatabases", filter={"name": "parity_data"}), "databases", "totalSize", "totalSizeMb"), [(d["name"], d["empty"]) for d in r["databases"]]], ("nameOnly", lambda s: s.adm("listDatabases", nameOnly=True, filter={"name": "parity_data"})["databases"]))
F("listCommands", ("same format", lambda s: kinds(s.adm("listCommands")["commands"]["find"], "help", "requiresAuth", "secondaryOk", "adminOnly", "apiVersions")))
F("renameCollection", lambda s: [s.adm("renameCollection", f"parity_work.{(t := s.new(rows)).name}", to="parity_work.ren"), s.all(s.work.ren)[:1], t.name in s.work.list_collection_names()], ("dropTarget", lambda s: (lambda a, b: (a.rename(b.name, dropTarget=True), s.all(b)[:1])[1])(s.new(rows), s.new([{"_id": 9}]))), ("to another database", lambda s: (s.adm("renameCollection", f"parity_work.{s.new(rows).name}", to="parity_other.x"), s.c.parity_other.x.count_documents({}))[1]))
Bad("renameCollection", ("onto an existing one", lambda s: s.new(rows).rename(s.new(rows).name)), ("missing source", lambda s: s.work.nothing.rename("x")))
F("validate", lambda s: pick(s.db.command("validate", "items"), "ns", "nInvalidDocuments", "nrecords", "nIndexes", "keysPerIndex", "valid", "errors", "warnings", "ok"), ("full", lambda s: pick(s.db.command("validate", "items", full=True), "valid", "nrecords", "extraIndexEntries", "missingIndexEntries", "corruptRecords")))
F("compact", lambda s: kinds(s.work.command("compact", s.new(rows).name), "bytesFreed", "ok")); F("reIndex", lambda s: (lambda t: (t.create_index("a"), pick(s.work.command("reIndex", t.name), "nIndexesWas", "nIndexes", "ok"))[1])(s.new(rows)))
F("convertToCapped", lambda s: [s.work.command("convertToCapped", (t := s.new(rows)).name, size=8192), t.options().get("capped"), s.all(t)]); F("cloneCollectionAsCapped", lambda s: [s.work.command("cloneCollectionAsCapped", s.new(rows).name, toCollection="cl", size=8192), s.work.cl.options().get("capped"), s.all(s.work.cl)])
F("dbHash", lambda s: pick(s.db.command("dbHash"), "numCollections", "collections", "md5", "ok"))
F("currentOp", lambda s: [type(x := s.adm("currentOp", **{"$all": True})["inprog"]).__name__, kinds(next(o for o in x if "currentOp" in str(o.get("command")) or "aggregate" in str(o.get("command"))), "type", "host", "desc", "connectionId", "client", "active", "opid", "op", "ns", "command", "secs_running", "microsecs_running", "currentOpTime", "numYields", "locks", "waitingForLock", "lockStats")], ("filter", lambda s: [len(s.adm("currentOp", ns="no.such")["inprog"]), len(s.adm("currentOp", active=True, ns={"$regex": "^admin"})["inprog"]) > 0]))
def killop(s):
    t = s.new([{"_id": i, "a": list(range(60))} for i in range(500)]); out = []
    slow = [{"$unwind": "$a"}, {"$lookup": {"from": t.name, "let": {"x": "$a"}, "pipeline": [{"$match": {"$expr": {"$lt": [{"$add": ["$_id", "$$x"]}, 0]}}}], "as": "z"}}, {"$unionWith": {"coll": t.name, "pipeline": [{"$unwind": "$a"}, {"$lookup": {"from": t.name, "let": {"x": "$a"}, "pipeline": [{"$match": {"$expr": {"$lt": [{"$multiply": ["$_id", "$$x", -1]}, -1e9]}}}], "as": "z"}}]}}, {"$group": {"_id": None, "n": {"$sum": 1}}}]
    th = threading.Thread(target=lambda: out.append(caught(lambda: list(t.aggregate(slow))))); th.start(); o = []
    while th.is_alive() and not o: o = [x["opid"] for x in s.adm("currentOp")["inprog"] if x.get("command", {}).get("aggregate") == t.name]
    r = s.adm("killOp", op=o[0]); th.join(50); return [r["ok"], out]
F("killOp", ("stops a running operation", killop))
F("serverStatus", ("main sections", lambda s: kinds(s.adm("serverStatus"), "host", "version", "process", "pid", "uptime", "uptimeMillis", "localTime", "asserts", "connections", "network", "opcounters", "mem", "metrics", "globalLock", "extra_info")), ("connections and opcounters", lambda s: [kinds(s.adm("serverStatus")["connections"], "current", "available", "totalCreated", "active"), kinds(s.adm("serverStatus")["opcounters"], "insert", "query", "update", "delete", "getmore", "command")]),
  ("every section MongoDB documents", lambda s: [k for k in ("asserts", "bucketCatalog", "catalogStats", "connections", "defaultRWConcern", "electionMetrics", "extra_info", "flowControl", "globalLock", "indexBuilds", "indexBulkBuilder", "indexStats", "locks", "logicalSessionRecordCache", "mem", "metrics", "network", "opLatencies", "opcounters", "opcountersRepl", "queryAnalyzers", "readConcernCounters", "readPreferenceCounters", "security", "storageEngine", "tcmalloc", "transactions", "transportSecurity", "twoPhaseCommitCoordinator") if k in s.adm("serverStatus")]))
F("top", lambda s: sorted(s.adm("top")["totals"]["parity_data.items"])); F("hostInfo", lambda s: [kinds(r := s.adm("hostInfo"), "system", "os", "extra"), kinds(r["system"], "currentTime", "hostname", "cpuAddrSize", "memSizeMB", "memLimitMB", "numCores", "cpuArch", "numaEnabled")])
F("getLog", lambda s: [s.adm("getLog", "*")["names"], kinds(s.adm("getLog", "global"), "totalLinesWritten", "log")], ("startupWarnings", lambda s: type(s.adm("getLog", "startupWarnings")["log"]).__name__))
F("getCmdLineOpts", lambda s: [kinds(r := s.adm("getCmdLineOpts"), "argv", "parsed"), kinds(r["parsed"], "net", "storage")]); F("connPoolStats", lambda s: kinds(s.adm("connPoolStats"), "numClientConnections", "numAScopedConnections", "totalInUse", "totalAvailable", "totalCreated", "pools", "hosts")); F("dropConnections", run({"dropConnections": 1, "hostAndPort": ["nowhere.invalid:1"]}, db="admin"), on="rs")
F("features", lambda s: kinds(s.adm("features"), "js", "oidMachine")); F("lockInfo", lambda s: kinds(s.adm("lockInfo"), "lockInfo")); F("filemd5", lambda s: (lambda g: (g.put(b"hello", _id=1), s.work.command("filemd5", 1, root="fs"))[1])(gridfs.GridFS(s.work)))
F("fsync", lambda s: s.adm("fsync")["ok"], ("lock and unlock", lambda s: [s.adm("fsync", lock=True)["lockCount"], s.adm("fsyncUnlock")["lockCount"]]), on="rs"); F("fsyncUnlock", ("after a lock", lambda s: (s.adm("fsync", lock=True), s.adm("fsyncUnlock")["ok"])[1]), on="rs")
def prof(s):
    d = s.c.parity_prof; d.t.insert_one({"_id": 1}); a = d.command("profile", 2, slowms=50); d.t.find_one({"_id": 1}); b = d.command("profile", 0); l = [pick(x, "op", "ns", "nreturned") for x in d["system.profile"].find({"op": "query"}, limit=1)]
    return [pick(a, "was", "ok"), pick(b, "was", "slowms"), l]
F("profile", ("level", lambda s: kinds(s.db.command("profile", -1), "was", "slowms", "sampleRate")), on="rs"); F("profile", ("records operations", prof), on="rs")
F("getParameter", ("one", lambda s: s.adm("getParameter", 1, cursorTimeoutMillis=1)["cursorTimeoutMillis"]), ("featureCompatibilityVersion", lambda s: s.adm("getParameter", 1, featureCompatibilityVersion=1)["featureCompatibilityVersion"]["version"]), ("showDetails", lambda s: s.adm("getParameter", {"showDetails": True}, logLevel=1)["logLevel"]), ("all", lambda s: all(k in s.adm("getParameter", "*") for k in ("logLevel", "ttlMonitorSleepSecs", "notablescan", "authenticationMechanisms"))), on="rs")
F("setParameter", ("logLevel", lambda s: [s.adm("setParameter", 1, logLevel=1)["was"], s.adm("getParameter", 1, logLevel=1)["logLevel"], s.adm("setParameter", 1, logLevel=0)["was"]]), ("notablescan takes effect", lambda s: (s.adm("setParameter", 1, notablescan=True), caught(lambda: s.db.items.find_one({"qty": 1})), s.adm("setParameter", 1, notablescan=False))[1]), on="rs")
F("logRotate", run("logRotate", db="admin"), on="rs"); F("setFeatureCompatibilityVersion", run({"setFeatureCompatibilityVersion": "9.0", "confirm": True}, "ok", db="admin"), on="rs")
F("planCacheClear", run({"planCacheClear": "items"}))
F("planCacheSetFilter", run({"planCacheSetFilter": "orders", "query": {"qty": 1}, "indexes": ["_id_"]})); F("planCacheListFilters", run({"planCacheListFilters": "emp"})); F("planCacheClearFilters", run({"planCacheClearFilters": "emp"}))
qs = {"find": "items", "filter": {"qty": 1}, "$db": "parity_data"}
F("setQuerySettings", lambda s: pick(s.adm("setQuerySettings", qs, settings={"queryFramework": "classic", "comment": "x"}), "settings", "ok"), on="rs"); F("removeQuerySettings", lambda s: s.adm("removeQuerySettings", qs), on="rs")
F("getDefaultRWConcern", lambda s: pick(s.adm("getDefaultRWConcern"), "defaultReadConcern", "defaultWriteConcern", "ok"), on="rs"); F("setDefaultRWConcern", lambda s: pick(s.adm("setDefaultRWConcern", 1, defaultReadConcern={"level": "majority"}, writeConcern={"w": "majority"}), "defaultReadConcern", "ok"), on="rs")
F("getClusterParameter", lambda s: [x["_id"] for x in s.adm("getClusterParameter", "changeStreamOptions")["clusterParameters"]], on="rs"); F("setClusterParameter", lambda s: (s.adm("setClusterParameter", {"changeStreamOptions": {"preAndPostImages": {"expireAfterSeconds": 100}}}), s.adm("getClusterParameter", "changeStreamOptions")["clusterParameters"][0]["preAndPostImages"])[1], on="rs")
F("setUserWriteBlockMode", lambda s: [s.adm("setUserWriteBlockMode", 1, **{"global": False})["ok"]], on="rs"); F("autoCompact", lambda s: s.adm("autoCompact", True)["ok"], on="rs")
F("validateDBMetadata", run({"validateDBMetadata": 1, "apiParameters": {"version": "1", "strict": False}, "db": "parity_data"}, "apiVersionErrors", "ok", db="admin"))
F("dbCheck", lambda s: s.db.command("dbCheck", "items")["ok"], on="rs"); F("rotateCertificates", lambda s: boss(s).admin.command("rotateCertificates")["ok"], on="tls"); F("applyOps", lambda s: (lambda t: [pick(s.adm("applyOps", [{"op": "i", "ns": f"parity_work.{t.name}", "o": {"_id": 5}}]), "applied", "results"), s.all(t)])(s.new([{"_id": 1}])), on="rs")
F("startSession", ("gives a session", lambda s: kinds(s.adm("startSession"), "id", "timeoutMinutes", "ok"))); lsid = {"id": Binary(b"0123456789abcdef", 4)}
F("endSessions", run({"endSessions": [lsid]}, db="admin")); F("refreshSessions", run({"refreshSessions": [lsid]}, db="admin"))
def wire(s, *cmds):
    """Sends commands as they are, without the session that a driver adds to each."""
    k = socket.create_connection(("127.0.0.1", s.port), 5); out = []
    for c in cmds:
        m = b"\0" * 5 + bson.encode({**c, "$db": c.get("$db", "parity_work")}); k.sendall(struct.pack("<iiii", 16 + len(m), 1, 0, 2013) + m)
        out.append(bson.decode(read(k)[1][5:]))
    k.close(); return out
def read(k):
    b = b""
    while len(b) < 16 or len(b) < struct.unpack("<i", b[:4])[0]:
        d = k.recv(1 << 16)
        if not d: raise OSError("the server closed the connection")
        b += d
    return struct.unpack("<i", b[12:16])[0], b[16:]
def killsess(cmd):
    def f(s):
        l = {"id": Binary(uuid.uuid4().bytes, 4)}; t = s.new(rows); me = Binary(hashlib.sha256(b"").digest())
        i = wire(s, {"find": t.name, "batchSize": 2, "lsid": l})[0]["cursor"]["id"]; r = wire(s, {cmd: {"killSessions": [l], "killAllSessions": [], "killAllSessionsByPattern": [{"lsid": {**l, "uid": me}}]}[cmd], "$db": "admin"})[0]
        if r.get("code") == 59: raise PyMongoError("59: no such command")
        time.sleep(.5); return [r["ok"], wire(s, {"getMore": i, "collection": t.name, "lsid": l})[0].get("code")]
    return f
for x in ("killSessions", "killAllSessions", "killAllSessionsByPattern"): F(x, ("ends the session's cursors", killsess(x)), on="rs")
F("replSetGetStatus", lambda s: s.adm("replSetGetStatus")["myState"], on="rs"); F("replSetGetConfig", lambda s: sorted(s.adm("replSetGetConfig")["config"]), on="rs"); F("replSetFreeze", lambda s: caught(lambda: s.adm("replSetFreeze", 0)), on="rs"); F("replSetResizeOplog", lambda s: s.adm("replSetResizeOplog", 1, size=1000.0)["ok"], on="rs")
F("replSetInitiate", lambda s: caught(lambda: s.adm("replSetInitiate")), on="rs"); F("replSetReconfig", lambda s: (lambda c: s.adm("replSetReconfig", {**c, "version": c["version"] + 1})["ok"])(s.adm("replSetGetConfig")["config"]), on="rs")
F("replSetStepDown", lambda s: caught(lambda: s.adm("replSetStepDown", 1)), on="rs"); F("replSetMaintenance", lambda s: caught(lambda: s.adm("replSetMaintenance", False)), on="rs"); F("replSetSyncFrom", lambda s: caught(lambda: s.adm("replSetSyncFrom", "nowhere.invalid:1")), on="rs"); F("replSetAbortPrimaryCatchUp", lambda s: caught(lambda: s.adm("replSetAbortPrimaryCatchUp")), on="rs")
def stop(s):
    c = s.client(username="boss", password="pw", authSource="admin", serverSelectionTimeoutMS=1500)
    try: c.admin.command("shutdown", timeoutSecs=1)
    except AutoReconnect: pass
    for _ in range(100):
        try: socket.create_connection(("127.0.0.1", s.port), 1).close(); time.sleep(.2)
        except OSError: return "stopped"
    return "still running"
F("shutdown", stop, on="last")

# ---------------------------------------------------------------- query operators

area("Query and projection operators")
Q("$eq", {"qty": {"$eq": 10}}, {"dim": {"$eq": {"w": 7, "h": 7}}}, {"tags": ["red", "fruit"]}, {"dim": None}, {"lots.0.wh": "A"}); Q("$ne", {"qty": {"$ne": 10}}, {"tags": {"$ne": "red"}}); Q("$gt", {"qty": {"$gt": 5}}, {"name": {"$gt": "b"}}, {"dim": {"$gt": {"w": 3}}}); Q("$gte", {"price": {"$gte": 1.5}}, {"qty": {"$gte": None}}); Q("$lt", {"price": {"$lt": 1.5}}, {"lots.n": {"$lt": 3}}); Q("$lte", {"price": {"$lte": 3}}, {"tags": {"$lte": ["red", "fruit"]}})
Q("$in", {"qty": {"$in": [0, 25, None]}}, {"name": {"$in": [re.compile("^a"), "date"]}}, {"tags": {"$in": [[], "sweet"]}}); Q("$nin", {"qty": {"$nin": [10, None]}}, {"tags": {"$nin": ["fruit"]}}); Q("$and", {"$and": [{"qty": 10}, {"price": {"$gt": 2}}]}); Q("$or", {"$or": [{"qty": 25}, {"tags": "sweet"}]}); Q("$nor", {"$nor": [{"qty": 10}, {"tags": "sweet"}]}); Q("$not", {"qty": {"$not": {"$gt": 5}}}, {"name": {"$not": re.compile("a")}})
Q("$exists", {"dim": {"$exists": True}}, {"qty": {"$exists": False}}, {"dim.z": {"$exists": True}}); Q("$type", {"price": {"$type": "int"}}, {"price": {"$type": ["double", 18]}}, {"tags": {"$type": "array"}}, {"tags": {"$type": "string"}}, {"qty": {"$type": "number"}}, {"dim": {"$type": 10}})
Q("$expr", {"$expr": {"$gt": ["$qty", "$price"]}}, {"$expr": {"$eq": [{"$size": {"$ifNull": ["$lots", []]}}, 2]}}, {"qty": 10, "$expr": {"$in": ["fruit", {"$cond": [{"$isArray": "$tags"}, "$tags", []]}]}})
Q("$jsonSchema", {"$jsonSchema": {"required": ["qty", "dim"], "properties": {"qty": {"bsonType": "int", "minimum": 1}, "name": {"pattern": "^a"}}}}, {"$jsonSchema": {"properties": {"tags": {"type": "array", "minItems": 1, "uniqueItems": True, "items": {"type": "string", "maxLength": 6}}}}}, {"$jsonSchema": {"anyOf": [{"properties": {"qty": {"enum": [0, 25]}}, "required": ["qty"]}, {"not": {"required": ["qty"]}}]}}, {"$jsonSchema": {"properties": {"dim": {"bsonType": "object", "additionalProperties": False, "properties": {"w": {}, "h": {}}}}}}, {"$jsonSchema": {"properties": {"dim": {"patternProperties": {"^z": {"type": "string"}}, "maxProperties": 2, "dependencies": {"w": ["h"]}}, "price": {"multipleOf": 0.25, "exclusiveMaximum": True, "maximum": 6}}}})
Q("$mod", {"qty": {"$mod": [5, 0]}}, {"price": {"$mod": [2, 1]}}); Q("$regex", {"name": {"$regex": "an"}}, {"name": {"$regex": "^b", "$options": "i"}}, {"name": {"$regex": "g$", "$options": "m"}}, {"name": {"$regex": "g.l", "$options": "s"}}, {"name": {"$regex": " a p+ (?=le) # x", "$options": "x"}}, {"name": Regex(r"(\w)\1")}, {"name": {"$regex": r"^\p{L}+$"}})
F("$text", *[(short(q), (lambda q: lambda s: (lambda t: (t.create_index([("t", "text")]), [d["_id"] for d in t.find({"$text": q}).sort("_id", 1)])[1])(s.new([{"_id": 1, "t": "Running shoes for runners"}, {"_id": 2, "t": "coffee and cake"}, {"_id": 3, "t": "a coffee shop"}])))(q)) for q in ({"$search": "run"}, {"$search": '"coffee shop"'}, {"$search": "coffee -shop"})])
Q("$where", {"$where": "this.qty > 5"}, {"$where": Code("function(){return this.name.length==4}")}); Q("$comment", {"qty": 10, "$comment": "why"}); Q("$all", {"tags": {"$all": ["fruit", "red"]}}, {"tags": {"$all": ["brown"]}}, {"lots": {"$all": [{"$elemMatch": {"wh": "A", "n": 5}}, {"$elemMatch": {"wh": "B"}}]}})
Q("$elemMatch", {"lots": {"$elemMatch": {"wh": "B", "n": {"$gt": 5}}}}, {"tags": {"$elemMatch": {"$gt": "s", "$lt": "y"}}}); Q("$size", {"tags": {"$size": 2}}, {"lots": {"$size": 0}})
for n, a in (("$bitsAllClear", [35, [0, 3], Binary(b"\x01")]), ("$bitsAllSet", [20, [2, 4], Binary(b"\x14")]), ("$bitsAnyClear", [54, [1, 2]]), ("$bitsAnySet", [3, [1, 5]])): Q(n, *[{"bits": {n: x}} for x in a])
F("$sampleRate", lambda s: [s.db.orders.count_documents({"$sampleRate": 0}), s.db.orders.count_documents({"$sampleRate": 1.0}), 0 < s.db.orders.count_documents({"$or": [{"$sampleRate": .5}]}) < 40])
square = {"type": "Polygon", "coordinates": [[[-74.1, 40.6], [-73.8, 40.6], [-73.8, 40.9], [-74.1, 40.9], [-74.1, 40.6]]]}; pt = {"type": "Point", "coordinates": [-73.98, 40.76]}
Q("$geoWithin", {"loc": {"$geoWithin": {"$geometry": square}}}, {"xy": {"$geoWithin": {"$box": [[0, 0], [4, 4]]}}}, {"xy": {"$geoWithin": {"$center": [[1, 1], 5]}}}, {"xy": {"$geoWithin": {"$polygon": [[0, 0], [10, 0], [0, 10]]}}}, {"loc": {"$geoWithin": {"$centerSphere": [[-73.98, 40.76], 0.01]}}}, coll="places"); Q("$geoIntersects", {"loc": {"$geoIntersects": {"$geometry": pt}}}, {"loc": {"$geoIntersects": {"$geometry": square}}}, coll="places")
near = lambda f: lambda s: (lambda t: (t.create_index([("loc", "2dsphere")]), t.create_index([("xy", "2d")]), [d["_id"] for d in t.find(f)])[2])(s.new(DATA["places"]))
F("$near", ("GeoJSON with distances", near({"loc": {"$near": {"$geometry": {"type": "Point", "coordinates": [-73.99, 40.75]}, "$minDistance": 10, "$maxDistance": 9000}}})), ("flat", near({"xy": {"$near": [2, 2], "$maxDistance": 5}}))); F("$nearSphere", ("GeoJSON", near({"loc": {"$nearSphere": {"$geometry": {"type": "Point", "coordinates": [2, 48]}}}})), ("flat", near({"xy": {"$nearSphere": [9, 9]}})))
one = lambda f, p, **k: lambda s: list(s.db.items.find(f, p, **k).sort("_id", 1))
F("$ (projection)", ("first match", one({"lots.n": {"$gt": 5}}, {"lots.$": 1})), ("with $elemMatch", one({"lots": {"$elemMatch": {"wh": "B"}}}, {"lots.$": 1, "name": 1}))); F("$elemMatch (projection)", one({}, {"lots": {"$elemMatch": {"wh": "B", "n": {"$lt": 10}}}})); F("$slice (projection)", ("first", one({}, {"tags": {"$slice": 1}})), ("last", one({}, {"tags": {"$slice": -1}, "name": 1})), ("skip and limit", one({}, {"tags": {"$slice": [1, 1]}, "lots": 0})))
F("$meta (projection)", ("textScore", lambda s: (lambda t: (t.create_index([("t", "text")]), list(t.find({"$text": {"$search": "a cat"}}, {"score": {"$meta": "textScore"}}).sort([("score", {"$meta": "textScore"})])))[1])(s.new([{"_id": 1, "t": "cat cat"}, {"_id": 2, "t": "one cat here"}]))), ("indexKey", lambda s: (lambda t: (t.create_index("a"), list(t.find({"a": 1}, {"k": {"$meta": "indexKey"}}).hint("a_1")))[1])(s.new([{"_id": 1, "a": 1}]))), ("recordId", lambda s: len(list(s.db.items.find({}, {"_id": 0, "r": {"$meta": "recordId"}})))))

# ---------------------------------------------------------------- update operators

area("Update operators")
base = {"_id": 1, "n": 5, "f": 1.5, "s": "a", "o": {"x": 1, "y": 2}, "a": [3, 1, 2, 3], "d": [{"k": 1, "v": 5}, {"k": 2, "v": 3}, {"k": 1, "v": 9}], "l": Int64(2**62)}
def cur(s):
    t = s.new([{"_id": 1}]); t.update_one({"_id": 1}, {"$currentDate": {"a": True, "b": {"$type": "timestamp"}, "c.d": {"$type": "date"}}}); d = t.find_one()
    return [type(d["a"]).__name__, type(d["b"]).__name__, type(d["c"]["d"]).__name__, abs((d["a"] - D(1970, 1, 1)).total_seconds() - time.time()) < 5]
F("$currentDate", cur)
U("$inc", base, {"$inc": {"n": 2, "f": 1, "new": -3, "o.x": .5}}, {"$inc": {"n": 2**31 - 1}}, {"$inc": {"d.1.v": 4}}); U("$mul", base, {"$mul": {"n": 2, "f": 3, "new": 5}}, {"$mul": {"n": Int64(3)}}); U("$min", base, {"$min": {"n": 3, "f": 9, "s": 1, "new": 1}}); U("$max", base, {"$max": {"n": 30, "f": 1, "s": 1, "new": None}})
U("$rename", base, {"$rename": {"n": "m", "o.x": "z.x", "nope": "q"}}); U("$set", base, {"$set": {"o.z": 1, "a.6": 9, "new.deep.x": [1], "n": "s"}}, {"$set": {"d.0.k": 7, "o": {"b": 1, "a": 2}}}); U("$unset", base, {"$unset": {"n": "", "o.x": 1, "a.1": "", "nope": 1}})
def soi(s): t = s.new([{"_id": 1}]); u = {"$set": {"a": 1}, "$setOnInsert": {"b.c": 2}}; t.update_one({"_id": 1}, u, upsert=True); t.update_one({"_id": 2, "k": {"$eq": 4}}, u, upsert=True); return s.all(t)
F("$setOnInsert", soi)
U("$ (positional)", base, {"$set": {"d.$.v": 0}}, q={"d.k": 2}); U("$ (positional)", base, {"$inc": {"a.$": 10}}, q={"a": {"$lt": 3}}); U("$[] (all elements)", base, {"$inc": {"a.$[]": 1, "d.$[].v": 1}}); U("$[name] (filtered)", base, {"$set": {"d.$[e].v": 0}, "$mul": {"a.$[g]": 2}}, af=[{"e.k": 1, "e.v": {"$gt": 5}}, {"g": {"$gte": 3}}]); U("$[name] (filtered)", {"_id": 1, "g": [{"m": [{"q": 1}, {"q": 2}]}, {"m": [{"q": 2}]}]}, {"$set": {"g.$[].m.$[x].q": 9}}, af=[{"x.q": 2}])
U("$addToSet", base, {"$addToSet": {"a": 3, "new": 1}}, {"$addToSet": {"a": [7]}}, {"$addToSet": {"d": {"k": 2, "v": 3}}}, {"$addToSet": {"a": {"$each": [1, 8, 8]}}}); U("$pop", base, {"$pop": {"a": 1, "d": -1}}); U("$pull", base, {"$pull": {"a": 3, "d": {"k": 1, "v": {"$gt": 6}}}}, {"$pull": {"a": {"$gte": 2}}}, {"$pull": {"a": {"$in": [1, 2]}}}); U("$pullAll", base, {"$pullAll": {"a": [3, 2], "d": [{"k": 2, "v": 3}]}}); U("$push", base, {"$push": {"a": 9, "new": [1]}})
U("$each", base, {"$push": {"a": {"$each": [7, 8]}}}); U("$position", base, {"$push": {"a": {"$each": [7, 8], "$position": 1}}}, {"$push": {"a": {"$each": [7], "$position": -2}}}); U("$slice", base, {"$push": {"a": {"$each": [7, 8], "$slice": -3}}}, {"$push": {"a": {"$each": [], "$slice": 2}}}); U("$sort", base, {"$push": {"a": {"$each": [0], "$sort": -1}}}, {"$push": {"d": {"$each": [{"k": 0, "v": 4}], "$sort": {"v": 1}, "$slice": 3}}})
U("$bit", {"_id": 1, "x": 13, "l": Int64(13)}, {"$bit": {"x": {"and": 10}}}, {"$bit": {"x": {"or": 32}, "l": {"xor": 5}}}); U("Update with a pipeline", base, [{"$set": {"t": {"$sum": "$a"}, "o.x": "$n"}}, {"$unset": ["d", "f"]}], [{"$replaceWith": {"$mergeObjects": [{"_id": "$_id", "q": 1}, "$o"]}}], [{"$set": {"a": {"$map": {"input": "$a", "in": {"$multiply": ["$$this", 2]}}}}}, {"$project": {"d": 0}}])
Bad("$inc", ("on a string", lambda s: s.new([base]).update_one({}, {"$inc": {"s": 1}})), ("overflow", lambda s: s.new([base]).update_one({}, {"$inc": {"l": Int64(2**62)}}))); Bad("$push", ("on a number", lambda s: s.new([base]).update_one({}, {"$push": {"n": 1}}))); Bad("$pop", ("other value", lambda s: s.new([base]).update_one({}, {"$pop": {"a": 2}}))); Bad("$set", ("through a number", lambda s: s.new([base]).update_one({}, {"$set": {"n.x": 1}}))); Bad("$[name] (filtered)", ("unused filter", lambda s: s.new([base]).update_one({}, {"$set": {"n": 1}}, array_filters=[{"z": 1}])))

# ---------------------------------------------------------------- aggregation stages

area("Aggregation stages")
def S(name, *pipes, coll="orders", sort=True):
    for p in pipes: F(name, (short(p), by_id(p, coll) if sort else agg(p, coll)))
S("$addFields", [{"$addFields": {"total": {"$multiply": ["$qty", "$price"]}, "x.y": 1, "cust": "$$REMOVE"}}], [{"$addFields": {"lots.z": 1, "dim.w": "$qty"}}]); S("$set", [{"$set": {"dim.new": "$name", "lots.n": 0}}], coll="items"); S("$unset", [{"$unset": ["lots.n", "tags", "dim.w"]}], [{"$unset": "qty"}], coll="items")
S("$bucket", [{"$bucket": {"groupBy": "$qty", "boundaries": [0, 3, 7, 100], "output": {"n": {"$sum": 1}, "avg": {"$avg": "$price"}}}}], [{"$bucket": {"groupBy": "$qty", "boundaries": [2, 4], "default": "rest"}}]); S("$bucketAuto", [{"$bucketAuto": {"groupBy": "$price", "buckets": 4}}], [{"$bucketAuto": {"groupBy": "$qty", "buckets": 3, "granularity": "R5", "output": {"n": {"$sum": 1}}}}])
S("$count", [{"$match": {"ok": True}}, {"$count": "n"}], [{"$match": {"_id": -1}}, {"$count": "n"}], sort=False); S("$facet", [{"$facet": {"a": [{"$match": {"qty": 3}}, {"$sort": {"_id": 1}}, {"$project": {"qty": 1}}], "b": [{"$sortByCount": "$cust"}, {"$count": "k"}], "c": [{"$match": {"_id": -1}}]}}], sort=False)
S("$densify", [{"$densify": {"field": "x", "range": {"step": 1, "bounds": "full"}}}, {"$sort": {"x": 1, "_id": 1}}], [{"$densify": {"field": "t", "partitionByFields": ["k"], "range": {"step": 1, "unit": "day", "bounds": "partition"}}}, {"$sort": {"k": 1, "t": 1}}], [{"$densify": {"field": "x", "range": {"step": 2, "bounds": [0, 9]}}}, {"$sort": {"x": 1, "_id": 1}}], coll="gaps", sort=False)
S("$fill", [{"$fill": {"sortBy": {"x": 1}, "output": {"v": {"method": "linear"}}}}, {"$sort": {"_id": 1}}], [{"$fill": {"sortBy": {"x": 1}, "partitionByFields": ["k"], "output": {"v": {"method": "locf"}}}}, {"$sort": {"_id": 1}}], [{"$fill": {"output": {"v": {"value": "none"}}}}, {"$sort": {"_id": 1}}], coll="gaps", sort=False)
F("$documents", lambda s: list(s.db.aggregate([{"$documents": [{"a": 1}, {"a": {"$add": [1, 2]}}]}, {"$match": {"a": 3}}])), ("in $lookup", agg([{"$match": {"_id": 1}}, {"$lookup": {"as": "d", "let": {"q": "$item"}, "pipeline": [{"$documents": [{"i": 2}, {"i": 3}]}, {"$match": {"$expr": {"$eq": ["$i", "$$q"]}}}]}}])))
geo = lambda spec: lambda s: (lambda t: (t.create_index([("loc", "2dsphere")]), list(t.aggregate([{"$geoNear": spec}, {"$project": {"d": 1, "at": 1}}])))[1])(s.new(DATA["places"]))
F("$geoNear", ("distance in metres", geo({"near": pt, "distanceField": "d", "spherical": True, "key": "loc"})), ("query, limits, multiplier", geo({"near": pt, "distanceField": "d", "maxDistance": 5000, "query": {"_id": {"$ne": 4}}, "distanceMultiplier": .001, "includeLocs": "at"})))
S("$graphLookup", [{"$graphLookup": {"from": "emp", "startWith": "$boss", "connectFromField": "boss", "connectToField": "name", "as": "chain", "depthField": "d"}}, {"$project": {"n": {"$size": "$chain"}, "c": {"$sortArray": {"input": "$chain", "sortBy": {"d": 1, "_id": 1}}}}}], [{"$graphLookup": {"from": "emp", "startWith": "$name", "connectFromField": "name", "connectToField": "boss", "as": "under", "maxDepth": 0, "restrictSearchWithMatch": {"_id": {"$gt": 2}}}}, {"$project": {"c": {"$sortArray": {"input": "$under._id", "sortBy": 1}}}}], coll="emp")
S("$group", [{"$group": {"_id": "$cust", "n": {"$sum": 1}, "q": {"$sum": "$qty"}, "avg": {"$avg": "$price"}, "min": {"$min": "$day"}, "max": {"$max": "$price"}, "big": {"$sum": {"$cond": [{"$gt": ["$qty", 5]}, 1, 0]}}}}], [{"$group": {"_id": {"c": "$cust", "m": {"$month": "$day"}}, "n": {"$sum": 1}}}], [{"$group": {"_id": None, "t": {"$sum": {"$multiply": ["$qty", "$price"]}}}}], [{"$group": {"_id": "$nope"}}])
F("$indexStats", lambda s: sorted([(x["name"], x["key"], kinds(x, "accesses", "host", "spec")) for x in s.db.items.aggregate([{"$indexStats": {}}])], key=str)); F("$collStats", lambda s: [kinds(r := list(s.db.items.aggregate([{"$collStats": {"count": {}, "storageStats": {}}}]))[0], "ns", "host", "localTime", "storageStats", "count"), r["count"], r["storageStats"]["count"]], ("latencyStats", lambda s: sorted(list(s.db.items.aggregate([{"$collStats": {"latencyStats": {}}}]))[0]["latencyStats"])))
F("$planCacheStats", lambda s: (lambda t: (t.create_index("a"), t.create_index("s"), [list(t.find({"a": 1, "s": "A"})) for _ in range(3)], [kinds(x, "isActive", "createdFromQuery", "planCacheKey", "works") for x in t.aggregate([{"$planCacheStats": {}}])])[3])(s.new(rows * 1)))
S("$limit", [{"$sort": {"_id": 1}}, {"$limit": 3}]); S("$skip", [{"$sort": {"_id": 1}}, {"$skip": 37}]); S("$match", [{"$match": {"qty": {"$gt": 5}, "$or": [{"cust": "a"}, {"ok": False}]}}], [{"$group": {"_id": "$cust", "n": {"$sum": "$qty"}}}, {"$match": {"n": {"$gt": 60}}}]); S("$sort", [{"$sort": {"cust": -1, "qty": 1, "_id": 1}}], [{"$sort": {"price": -1, "_id": -1}}, {"$limit": 5}], sort=False); S("$sortByCount", [{"$sortByCount": "$cust"}], [{"$sortByCount": {"$gt": ["$qty", 5]}}])
S("$lookup", [{"$lookup": {"from": "items", "localField": "item", "foreignField": "_id", "as": "it"}}], [{"$lookup": {"from": "items", "let": {"i": "$item", "q": "$qty"}, "pipeline": [{"$match": {"$expr": {"$and": [{"$eq": ["$_id", "$$i"]}, {"$gt": ["$qty", "$$q"]}]}}}, {"$project": {"name": 1}}], "as": "it"}}], [{"$lookup": {"from": "items", "localField": "item", "foreignField": "_id", "pipeline": [{"$match": {"price": {"$gt": 1}}}, {"$project": {"_id": 0, "name": 1}}], "as": "it"}}, {"$unwind": {"path": "$it", "preserveNullAndEmptyArrays": True}}], [{"$match": {"_id": {"$lt": 4}}}, {"$lookup": {"from": "nothing", "localField": "x", "foreignField": "y", "as": "z"}}])
def outs(pipe, target, before=()):
    def f(s):
        t = s.c.parity_out[target]; t.drop()
        if before: t.insert_many([dict(d) for d in before])
        r = list(s.db.orders.aggregate(pipe)); return [r, s.all(t)]
    return f
grp = {"$group": {"_id": "$cust", "n": {"$sum": "$qty"}}}; m = lambda **k: [grp, {"$merge": {"into": {"db": "parity_out", "coll": "m"}, **k}}]
F("$out", ("new collection", outs([grp, {"$out": {"db": "parity_out", "coll": "o"}}], "o")), ("replaces what was there", outs([grp, {"$out": {"db": "parity_out", "coll": "o"}}], "o", [{"_id": "zz"}])), ("same database", lambda s: (list(s.db.orders.aggregate([grp, {"$out": "made"}])), s.all(s.db.made), s.db.made.drop())[1]), ("time series", lambda s: (list(s.db.orders.aggregate([{"$project": {"day": 1, "cust": 1}}, {"$out": {"db": "parity_out", "coll": "ts", "timeseries": {"timeField": "day", "metaField": "cust"}}}])), s.c.parity_out.ts.count_documents({}))[1]))
F("$merge", ("insert", outs(m(), "m")), ("merge into existing", outs(m(), "m", [{"_id": "a", "old": 1}, {"_id": "zz"}])), ("replace", outs(m(whenMatched="replace"), "m", [{"_id": "a", "old": 1}])), ("keepExisting", outs(m(whenMatched="keepExisting"), "m", [{"_id": "a", "old": 1}])), ("pipeline and discard", outs(m(whenMatched=[{"$set": {"n": {"$add": ["$n", "$$new.n"]}}}], whenNotMatched="discard"), "m", [{"_id": "a", "n": 1000}])), ("on a unique field", lambda s: (lambda t: (t.create_index("k", unique=True), list(s.db.orders.aggregate([grp, {"$project": {"_id": 0, "k": "$_id", "n": 1}}, {"$merge": {"into": {"db": "parity_work", "coll": t.name}, "on": "k"}}])), sorted([(d["k"], d["n"]) for d in t.find()]))[2])(s.new([{"k": "a", "n": 0}]))))
Bad("$merge", ("whenMatched fail", outs(m(whenMatched="fail"), "m", [{"_id": "a"}])))
S("$project", [{"$project": {"cust": 1, "v": {"$round": [{"$multiply": ["$qty", "$price"]}, 1]}, "d": {"y": {"$year": "$day"}}}}], [{"$project": {"_id": 1, "x": ["$qty", "$nope"], "price": {"$cond": ["$ok", "$price", "$$REMOVE"]}}}]); S("$project", [{"$project": {"lots.wh": 1, "dim": {"w": 1}}}], [{"$project": {"lots": 0, "dim.w": 0}}], coll="items")
S("$redact", [{"$redact": {"$cond": [{"$eq": [{"$ifNull": ["$wh", "A"]}, "A"]}, "$$DESCEND", "$$PRUNE"]}}], [{"$redact": {"$cond": ["$qty", "$$KEEP", "$$PRUNE"]}}], coll="items"); S("$replaceRoot", [{"$match": {"dim.w": 7}}, {"$replaceRoot": {"newRoot": {"$mergeObjects": [{"_id": "$_id"}, "$dim"]}}}], coll="items"); S("$replaceWith", [{"$replaceWith": {"_id": "$_id", "k": "$tags"}}], coll="items")
F("$sample", lambda s: [len(set(d["_id"] for d in s.db.orders.aggregate([{"$sample": {"size": n}}]))) for n in (5, 100)])
S("$setWindowFields", [{"$setWindowFields": {"partitionBy": "$st", "sortBy": {"day": 1}, "output": {"run": {"$sum": "$qty", "window": {"documents": ["unbounded", "current"]}}, "near": {"$avg": "$p", "window": {"documents": [-1, 1]}}}}}], [{"$setWindowFields": {"sortBy": {"day": 1}, "output": {"w": {"$sum": "$qty", "window": {"range": [-2, 0], "unit": "day"}}}}}], [{"$setWindowFields": {"partitionBy": "$st", "sortBy": {"p": 1}, "output": {"w": {"$push": "$_id", "window": {"range": [-3, 3]}}}}}], coll="sales")
S("$unionWith", [{"$match": {"_id": {"$lt": 3}}}, {"$unionWith": {"coll": "emp", "pipeline": [{"$match": {"_id": {"$gt": 4}}}]}}], [{"$project": {"_id": 1}}, {"$unionWith": "emp"}]); S("$unwind", [{"$unwind": "$lots"}], [{"$unwind": {"path": "$tags", "includeArrayIndex": "i", "preserveNullAndEmptyArrays": True}}], coll="items")
F("$currentOp", lambda s: [kinds(r := list(s.c.admin.aggregate([{"$currentOp": {"allUsers": True, "idleConnections": True}}]))[0], "type", "host", "active", "connectionId", "desc")]); F("$listLocalSessions", lambda s: kinds(list(s.c.admin.aggregate([{"$listLocalSessions": {"allUsers": True}}]))[0], "_id", "lastUse"), on="rs")
F("$listSessions", lambda s: type(list(s.c.config["system.sessions"].aggregate([{"$listSessions": {"allUsers": True}}]))).__name__, on="rs")
F("$listClusterCatalog", lambda s: sorted((d["ns"], d["type"]) for d in s.db.aggregate([{"$listClusterCatalog": {}}])), on="rs"); F("$querySettings", lambda s: type(list(s.c.admin.aggregate([{"$querySettings": {}}]))).__name__, on="rs"); F("$queryStats", lambda s: type(list(s.c.admin.aggregate([{"$queryStats": {}}]))).__name__, on="rs")
def watch(s, do, pipe=(), **k):
    t = s.new([{"_id": 1, "a": 1}])
    with t.watch(list(pipe), max_await_time_ms=300, **k) as cs:
        do(t); out = []
        for _ in range(12):
            e = cs.try_next()
            if e: out.append(pick(e, "operationType", "documentKey", "fullDocument", "updateDescription", "fullDocumentBeforeChange"))
            elif out: break
    return out
def writes(t): t.insert_one({"_id": 2}); t.update_one({"_id": 1}, {"$set": {"a": 2}}); t.delete_one({"_id": 2})
F("$changeStream", ("insert, update, delete", lambda s: watch(s, writes)), ("fullDocument and $match", lambda s: watch(s, writes, [{"$match": {"operationType": "update"}}], full_document="updateLookup")), on="rs"); F("$changeStreamSplitLargeEvent", lambda s: watch(s, writes, [{"$changeStreamSplitLargeEvent": {}}]), on="rs")
S("$rankFusion", [{"$rankFusion": {"input": {"pipelines": {"q": [{"$sort": {"qty": -1, "_id": 1}}, {"$limit": 5}], "p": [{"$sort": {"price": -1, "_id": 1}}, {"$limit": 5}]}}, "combination": {"weights": {"q": 2}}}}, {"$project": {"s": {"$meta": "score"}}}]); S("$score", [{"$score": {"score": {"$divide": ["$qty", 10]}, "normalization": "none"}}, {"$project": {"s": {"$meta": "score"}}}]); S("$scoreFusion", [{"$scoreFusion": {"input": {"pipelines": {"q": [{"$score": {"score": "$qty", "normalization": "sigmoid"}}], "p": [{"$score": {"score": "$price", "normalization": "sigmoid"}}]}, "normalization": "none"}}}, {"$project": {"s": {"$meta": "score"}}}])

# ---------------------------------------------------------------- accumulators and window functions

area("Accumulators")
def A(name, *specs, coll="orders", sort={"_id": 1}):
    for a in specs: F(name, (short(a), by_id([{"$sort": sort}, {"$group": {"_id": "$cust" if coll == "orders" else "$st", "r": a}}], coll)))
    F(name, ("missing and mixed values", by_id([{"$sort": {"_id": 1}}, {"$group": {"_id": None, "r": json.loads(json.dumps(specs[0]).replace("$qty", "$tags"))}}], "items"))) if '"$qty"' in json.dumps(specs[0]) else None
two = lambda k: {"output": ["$qty", "$_id"], "sortBy": {"qty": 1, "_id": -1}, **({"n": 2} if k else {})}
A("$sum", {"$sum": "$qty"}, {"$sum": {"$multiply": ["$qty", "$price"]}}); A("$avg", {"$avg": "$qty"}); A("$min", {"$min": "$qty"}, {"$min": "$day"}); A("$max", {"$max": "$qty"}); A("$count", {"$count": {}}); A("$first", {"$first": "$qty"}); A("$last", {"$last": "$qty"}); A("$push", {"$push": "$qty"}, {"$push": {"q": "$qty", "n": "$nope"}})
F("$addToSet", ("values", lambda s: [sorted(d["r"]) for d in by_id([{"$group": {"_id": "$cust", "r": {"$addToSet": "$qty"}}}])(s)])); F("$setUnion", ("arrays", lambda s: sorted(next(iter(s.db.items.aggregate([{"$match": {"_id": {"$lt": 4}}}, {"$group": {"_id": None, "r": {"$setUnion": "$tags"}}}])))["r"]))); F("$concatArrays", ("arrays", agg([{"$match": {"_id": {"$lt": 4}}}, {"$sort": {"_id": 1}}, {"$group": {"_id": None, "r": {"$concatArrays": "$tags"}}}], "items"))); F("$mergeObjects", ("objects", agg([{"$sort": {"_id": 1}}, {"$group": {"_id": None, "r": {"$mergeObjects": "$dim"}}}], "items")))
A("$stdDevPop", {"$stdDevPop": "$qty"}); A("$stdDevSamp", {"$stdDevSamp": "$qty"}); A("$top", {"$top": two(0)}); A("$topN", {"$topN": two(1)}); A("$bottom", {"$bottom": two(0)}); A("$bottomN", {"$bottomN": two(1)}); A("$firstN", {"$firstN": {"input": "$qty", "n": 2}}); A("$lastN", {"$lastN": {"input": "$qty", "n": 2}}); A("$minN", {"$minN": {"input": "$qty", "n": 3}}); A("$maxN", {"$maxN": {"input": "$qty", "n": 3}})
A("$median", {"$median": {"input": "$qty", "method": "approximate"}}); A("$percentile", {"$percentile": {"input": "$price", "p": [.5, .9], "method": "approximate"}}); A("$accumulator", {"$accumulator": {"init": "function(){return 0}", "accumulate": "function(s,q){return s+q}", "accumulateArgs": ["$qty"], "merge": "function(a,b){return a+b}", "lang": "js"}})
area("Window functions")
def W(name, *outs, sort={"day": 1}):
    for o in outs: F(name, (short(o), by_id([{"$setWindowFields": {"partitionBy": "$st", "sortBy": sort, "output": {"r": o}}}, {"$project": {"r": 1}}], "sales")))
win = {"window": {"documents": [-2, 0]}}; day3 = {"window": {"range": [-3, 0], "unit": "day"}}
for x in ("$sum", "$avg", "$min", "$max", "$push", "$first", "$last", "$stdDevPop", "$stdDevSamp"): W(x, {x: "$qty", **win}, {x: "$qty", **day3}, {x: "$qty"})
W("$count", {"$count": {}, **win}); W("$covariancePop", {"$covariancePop": ["$qty", "$p"], **win}); W("$covarianceSamp", {"$covarianceSamp": ["$qty", "$p"], **win})
F("$addToSet", ("window", lambda s: [sorted(d["r"]) for d in by_id([{"$setWindowFields": {"partitionBy": "$st", "sortBy": {"day": 1}, "output": {"r": {"$addToSet": "$qty", **win}}}}], "sales")(s)])); F("$setUnion", ("window", lambda s: [sorted(d["r"]) for d in by_id([{"$set": {"q": ["$qty"]}}, {"$setWindowFields": {"sortBy": {"day": 1}, "output": {"r": {"$setUnion": "$q", **win}}}}], "sales")(s)])); F("$concatArrays", ("window", by_id([{"$set": {"q": ["$qty"]}}, {"$setWindowFields": {"sortBy": {"day": 1}, "output": {"r": {"$concatArrays": "$q", **win}}}}], "sales"))); mo = lambda w: by_id([{"$set": {"q": {"a": "$qty"}}}, {"$setWindowFields": {"sortBy": {"day": 1}, "output": {"r": {"$mergeObjects": "$q", "window": {"documents": ["unbounded", w]}}}}}], "sales"); F("$mergeObjects", ("up to this document", mo("current")), ("whole partition", mo("unbounded")))
W("$rank", {"$rank": {}}, sort={"qty": 1}); W("$denseRank", {"$denseRank": {}}, sort={"qty": 1}); W("$documentNumber", {"$documentNumber": {}}); W("$shift", {"$shift": {"output": "$qty", "by": 1, "default": "none"}}, {"$shift": {"output": "$qty", "by": -2}}); W("$derivative", {"$derivative": {"input": "$p", "unit": "day"}, "window": {"documents": [-1, 0]}}); W("$integral", {"$integral": {"input": "$p", "unit": "hour"}, "window": {"documents": ["unbounded", "current"]}}); W("$expMovingAvg", {"$expMovingAvg": {"input": "$p", "N": 3}}, {"$expMovingAvg": {"input": "$p", "alpha": .6}})
F("$locf", by_id([{"$setWindowFields": {"sortBy": {"x": 1}, "output": {"r": {"$locf": "$v"}}}}], "gaps")); F("$linearFill", by_id([{"$setWindowFields": {"sortBy": {"x": 1}, "output": {"r": {"$linearFill": "$v"}}}}], "gaps")); W("$minMaxScaler", {"$minMaxScaler": {"input": "$p"}}, {"$minMaxScaler": {"input": "$p", "min": 0, "max": 10}})
W("$top", {"$top": two(0), **win}); W("$topN", {"$topN": two(1), **win}); W("$bottom", {"$bottom": two(0), **win}); W("$bottomN", {"$bottomN": two(1), **win}); W("$firstN", {"$firstN": {"input": "$qty", "n": 2}, **win}); W("$lastN", {"$lastN": {"input": "$qty", "n": 2}, **win}); W("$minN", {"$minN": {"input": "$qty", "n": 2}, **win}); W("$maxN", {"$maxN": {"input": "$qty", "n": 2}, **win}); W("$median", {"$median": {"input": "$qty", "method": "approximate"}, **win}); W("$percentile", {"$percentile": {"input": "$qty", "p": [.25, 1], "method": "approximate"}, **win})

# ---------------------------------------------------------------- expression operators

area("Expression operators")
E("$abs", {"$abs": "$i"}, {"$abs": "$n"}); E("$add", {"$add": ["$i", "$n", 1]}, {"$add": ["$t", 86400000]}, {"$add": ["$l", 1]}); E("$subtract", {"$subtract": ["$i", "$j"]}, {"$subtract": ["$t", D(2024, 1, 1)]}, {"$subtract": ["$t", 1000]}); E("$multiply", {"$multiply": ["$i", "$n"]}, {"$multiply": ["$i", 2**30]}); E("$divide", {"$divide": ["$i", "$j"]}, {"$divide": [10, "$n"]}); E("$mod", {"$mod": ["$i", "$j"]}, {"$mod": ["$n", 2]})
for x in ("$ceil", "$floor"): E(x, {x: "$n"}, {x: "$i"})
for x in ("$round", "$trunc"): E(x, {x: ["$n", 0]}, {x: [{"$divide": ["$i", 7]}, 2]}, {x: [{"$multiply": ["$i", 111]}, -2]}, {x: "$n"})
E("$exp", {"$exp": "$f"}); E("$ln", {"$ln": "$j"}); E("$log", {"$log": ["$j", 2]}); E("$log10", {"$log10": "$j"}); E("$pow", {"$pow": ["$i", 2]}, {"$pow": ["$i", 40]}, {"$pow": ["$i", -1]}); E("$sqrt", {"$sqrt": "$j"}); E("$sigmoid", {"$sigmoid": "$i"}); Bad("$divide", ("by zero", agg([{"$project": {"r": {"$divide": [1, 0]}}}], "v")))
for x in ("$sin", "$cos", "$tan", "$asin", "$acos", "$atan", "$sinh", "$cosh", "$tanh", "$asinh", "$atanh", "$degreesToRadians", "$radiansToDegrees"): E(x, {x: "$f"})
E("$acosh", {"$acosh": "$j"}); E("$atan2", {"$atan2": ["$i", "$j"]}); F("$rand", lambda s: (lambda r: [len(set(r)) == len(r), all(0 <= x < 1 for x in r)])([d["r"] for d in s.db.orders.aggregate([{"$project": {"r": {"$rand": {}}}}])]))
for x in ("$bitAnd", "$bitOr", "$bitXor"): E(x, {x: ["$i", "$j"]}, {x: ["$l", 6]})
E("$bitNot", {"$bitNot": "$i"}, {"$bitNot": "$l"}); E("$and", {"$and": ["$i", "$b"]}, {"$and": []}); E("$or", {"$or": ["$f", "$b"]}); E("$not", {"$not": ["$b"]}); E("$cmp", {"$cmp": ["$i", "$j"]}, {"$cmp": ["$s", "$i"]}); 
for x in ("$eq", "$ne", "$gt", "$gte", "$lt", "$lte"): E(x, {x: ["$i", 5]}, {x: ["$i", "$s"]}, {x: ["$a", [3, 1, 2]]})
E("$cond", {"$cond": ["$b", "yes", "no"]}, {"$cond": {"if": {"$gt": ["$i", 0]}, "then": "$i", "else": "$n"}}); E("$ifNull", {"$ifNull": ["$z", "$nope", "$i", 1]}); E("$switch", {"$switch": {"branches": [{"case": {"$lt": ["$i", 0]}, "then": "neg"}, {"case": {"$gt": ["$i", 100]}, "then": "big"}], "default": "mid"}})
E("$arrayElemAt", {"$arrayElemAt": ["$a", 0]}, {"$arrayElemAt": ["$a", -1]}, {"$arrayElemAt": ["$a", 9]}); E("$arrayToObject", {"$arrayToObject": "$kv"}, {"$arrayToObject": {"$map": {"input": "$kv", "in": ["$$this.k", "$$this.v"]}}}); E("$objectToArray", {"$objectToArray": "$o"}); E("$concatArrays", {"$concatArrays": ["$a", "$a2"]}); E("$filter", {"$filter": {"input": "$a", "as": "x", "cond": {"$gt": ["$$x", 1]}}}, {"$filter": {"input": "$a", "cond": {"$gt": ["$$this", 1]}, "limit": 1}}); E("$in", {"$in": [2, "$a"]}); E("$indexOfArray", {"$indexOfArray": ["$a", 2]}, {"$indexOfArray": ["$a", 3, 1]}); E("$isArray", {"$isArray": "$a"}, {"$isArray": ["$i"]})
E("$map", {"$map": {"input": "$a", "as": "x", "in": {"$multiply": ["$$x", "$i"]}}}, {"$map": {"input": "$docs", "in": "$$this.h"}}, {"$map": {"input": "$a", "arrayIndexAs": "k", "in": "$$k"}}); E("$range", {"$range": [0, "$j", 2]}, {"$range": [5, 0, -2]}); E("$reduce", {"$reduce": {"input": "$a", "initialValue": 0, "in": {"$add": ["$$value", "$$this"]}}}); E("$reverseArray", {"$reverseArray": "$a"}); E("$size", {"$size": "$a"}); E("$slice", {"$slice": ["$a", 2]}, {"$slice": ["$a", -1]}, {"$slice": ["$a", 1, 5]}); E("$sortArray", {"$sortArray": {"input": "$a", "sortBy": 1}}, {"$sortArray": {"input": "$docs", "sortBy": {"h": 1, "g": -1}}}); E("$zip", {"$zip": {"inputs": ["$a", "$a2"]}}, {"$zip": {"inputs": ["$a", "$a2"], "useLongestLength": True, "defaults": [0, "-"]}})
for x in ("$firstN", "$lastN", "$minN", "$maxN"): E(x, {x: {"input": "$a", "n": 2}})
for x in ("$first", "$last"): E(x, {x: "$a"})
for x in ("$sum", "$avg", "$min", "$max", "$stdDevPop", "$stdDevSamp"): E(x, {x: "$a"}, {x: ["$i", "$n", "$s"]})
E("$median", {"$median": {"input": "$a", "method": "approximate"}}); E("$percentile", {"$percentile": {"input": "$a", "p": [.5, 1], "method": "approximate"}}); 
for x in ("$top", "$bottom"): E(x, {x: {"input": "$docs", "sortBy": {"g": 1}}}); E(x + "N", {x + "N": {"input": "$docs", "n": 2, "sortBy": {"g": 1}}})
E("$setDifference", {"$setDifference": ["$words", ["x"]]}); E("$setEquals", {"$setEquals": ["$words", ["y", "x"]]}); E("$setIntersection", {"$setIntersection": ["$words", ["y", "q"]]}); E("$setIsSubset", {"$setIsSubset": [["y"], "$words"]}); E("$setUnion", {"$sortArray": {"input": {"$setUnion": ["$words", ["a"]]}, "sortBy": 1}}); E("$allElementsTrue", {"$allElementsTrue": ["$a"]}); E("$anyElementTrue", {"$anyElementTrue": [["$b", False]]})
E("$concat", {"$concat": ["$s", "-", "$num"]}); E("$split", {"$split": ["$s", " "]}, {"$split": ["$s", "o"]}, {"$split": ["$s", Regex("[ o]")]}); E("$strLenBytes", {"$strLenBytes": "$s"}); E("$strLenCP", {"$strLenCP": "$s"}); E("$strcasecmp", {"$strcasecmp": ["$s", "HELLO world"]}); E("$substr", {"$substr": ["$s", 0, 2]}); E("$substrBytes", {"$substrBytes": ["$num", 0, 1]}); E("$substrCP", {"$substrCP": ["$s", 2, 5]}); E("$toLower", {"$toLower": "$s"}); E("$toUpper", {"$toUpper": "$s"}); E("$indexOfBytes", {"$indexOfBytes": ["$s", "l"]}); E("$indexOfCP", {"$indexOfCP": ["$s", "l", 4]})
for x in ("$trim", "$ltrim", "$rtrim"): E(x, {x: {"input": "$s2"}}, {x: {"input": "$s", "chars": "Hdcé"}})
E("$replaceOne", {"$replaceOne": {"input": "$s", "find": "l", "replacement": "_"}}, {"$replaceOne": {"input": "$s", "find": Regex("[aeiou]"), "replacement": "_"}}); E("$replaceAll", {"$replaceAll": {"input": "$s", "find": "l", "replacement": "_"}}, {"$replaceAll": {"input": "$s", "find": Regex("[aeiou]"), "replacement": "_"}})
for x in ("$regexFind", "$regexFindAll", "$regexMatch"): E(x, {x: {"input": "$s", "regex": "(l+)(o)?"}}, {x: {"input": "$s", "regex": "HELLO|é", "options": "i"}})
E("$dateAdd", {"$dateAdd": {"startDate": "$t", "unit": "month", "amount": 1}}, {"$dateAdd": {"startDate": "$t", "unit": "day", "amount": 40, "timezone": "Europe/Paris"}}); E("$dateSubtract", {"$dateSubtract": {"startDate": "$t", "unit": "year", "amount": 1}}); E("$dateDiff", {"$dateDiff": {"startDate": "$t", "endDate": D(2025, 3, 1), "unit": "week"}}, {"$dateDiff": {"startDate": "$t", "endDate": D(2025, 3, 1), "unit": "day", "timezone": "America/New_York"}}, {"$dateDiff": {"startDate": "$t", "endDate": D(2025, 3, 1), "unit": "week", "startOfWeek": "friday"}}); E("$dateTrunc", {"$dateTrunc": {"date": "$t", "unit": "week", "startOfWeek": "monday"}}, {"$dateTrunc": {"date": "$t", "unit": "hour", "binSize": 6, "timezone": "+02:00"}}, {"$dateTrunc": {"date": "$t", "unit": "quarter"}})
E("$dateFromParts", {"$dateFromParts": {"year": 2024, "month": "$j", "day": 31, "hour": 25}}, {"$dateFromParts": {"isoWeekYear": 2024, "isoWeek": 9, "timezone": "Asia/Tokyo"}}); E("$dateToParts", {"$dateToParts": {"date": "$t"}}, {"$dateToParts": {"date": "$t", "iso8601": True, "timezone": "America/New_York"}}); E("$dateFromString", {"$dateFromString": {"dateString": "2024-03-05T10:20:30.5+02:00"}}, {"$dateFromString": {"dateString": "05/03/2024", "format": "%d/%m/%Y", "timezone": "Europe/Rome"}}, {"$dateFromString": {"dateString": "$s", "onError": "bad", "onNull": "none"}}); E("$dateToString", {"$dateToString": {"date": "$t"}}, {"$dateToString": {"date": "$t", "format": "%Y/%m/%d %H:%M:%S.%L %j %u %U %V %G %z %Z %b %B %%", "timezone": "America/New_York"}}, {"$dateToString": {"date": "$z", "onNull": "none"}})
for x in ("$year", "$month", "$week", "$dayOfMonth", "$dayOfWeek", "$dayOfYear", "$hour", "$minute", "$second", "$millisecond", "$isoDayOfWeek", "$isoWeek", "$isoWeekYear"): E(x, {x: "$t"}, {x: {"date": "$t", "timezone": "Australia/Sydney"}})
E("$tsSecond", {"$tsSecond": "$ts"}); E("$tsIncrement", {"$tsIncrement": "$ts"})
E("$convert", {"$convert": {"input": "$num", "to": "int"}}, {"$convert": {"input": "$s", "to": "double", "onError": "bad", "onNull": "none"}}, {"$convert": {"input": "$bin", "to": "string", "format": "base64"}}, {"$convert": {"input": "$s", "to": {"type": "binData", "subtype": 0}, "format": "utf8"}}, {"$convert": {"input": "ff", "to": "int", "base": 16}}, {"$convert": {"input": "$i", "to": {"type": "binData"}, "byteOrder": "little"}}); E("$toBool", {"$toBool": "$i"}, {"$toBool": "$s"}); E("$toDate", {"$toDate": "$id"}, {"$toDate": {"$multiply": ["$j", 1000000000000]}}, {"$toDate": "2024-01-02"}); E("$toDecimal", {"$toDecimal": "$i"}, {"$toDecimal": "$num"}); E("$toDouble", {"$toDouble": "$num"}, {"$toDouble": "$i"}, {"$toDouble": "$b"}); E("$toInt", {"$toInt": "$num"}, {"$toInt": "$n"}); E("$toLong", {"$toLong": "$t"}, {"$toLong": "$num"}); E("$toObjectId", {"$toObjectId": "0123456789abcdef01234567"}); E("$toString", {"$toString": "$i"}, {"$toString": "$n"}, {"$toString": "$t"}, {"$toString": "$id"}, {"$toString": "$b"}, {"$toString": "$u"}); E("$toUUID", {"$toUUID": "01234567-89ab-cdef-0123-456789abcdef"}); E("$toArray", {"$toArray": "[1, {\"a\": 2}]"}); E("$toObject", {"$toObject": "{\"a\": [1, 2.5]}"})
E("$type", {"$type": "$l"}, {"$type": "$a"}, {"$type": "$z"}, {"$type": "$bin"}); E("$isNumber", {"$isNumber": "$n"}, {"$isNumber": "$s"}); E("$subtype", {"$subtype": "$u"}); E("$bsonSize", {"$bsonSize": "$o"}, {"$bsonSize": "$$ROOT"}); E("$binarySize", {"$binarySize": "$s"}, {"$binarySize": "$bin"}); E("$serializeEJSON", {"$serializeEJSON": {"input": "$t"}}, {"$serializeEJSON": {"input": "$o", "relaxed": False}}); E("$deserializeEJSON", {"$deserializeEJSON": {"input": {"a": {"$literal": {"$numberInt": "5"}}}}})
E("$getField", {"$getField": "i"}, {"$getField": {"field": "x", "input": "$o"}}, {"$getField": {"field": {"$concat": ["", "y"]}, "input": "$o"}}); E("$setField", {"$setField": {"field": "a.b", "input": "$o", "value": "$i"}}, {"$setField": {"field": "x", "input": "$o", "value": "$$REMOVE"}}); E("$unsetField", {"$unsetField": {"field": "x", "input": "$o"}}); E("$mergeObjects", {"$mergeObjects": ["$o", {"x": 2, "q": "$i"}]}, {"$mergeObjects": "$docs"}); E("$let", {"$let": {"vars": {"p": "$i", "q": {"$add": ["$j", 1]}}, "in": {"$multiply": ["$$p", "$$q"]}}}); E("$literal", {"$literal": "$i"}, {"$literal": {"$add": [1, 2]}})
F("$meta", ("textScore", lambda s: (lambda t: (t.create_index([("t", "text")]), list(t.aggregate([{"$match": {"$text": {"$search": "cat"}}}, {"$project": {"s": {"$meta": "textScore"}}}, {"$sort": {"_id": 1}}])))[1])(s.new([{"_id": 1, "t": "cat cat"}, {"_id": 2, "t": "one cat here"}]))), ("indexKey", lambda s: (lambda t: (t.create_index("a"), list(t.aggregate([{"$match": {"a": 1}}, {"$project": {"s": {"$meta": "indexKey"}}}], hint="a_1")))[1])(s.new([{"_id": 1, "a": 1}]))))
E("$function", {"$function": {"body": "function(a,b){return a*b}", "args": ["$i", "$j"], "lang": "js"}}); E("$toHashedIndexKey", {"$toHashedIndexKey": "$i"}, {"$toHashedIndexKey": "$s"}); E("$hash", {"$hash": {"input": "$s", "algorithm": "sha256"}}, {"$hash": {"input": "$s", "algorithm": "md5"}}); E("$hexHash", {"$hexHash": {"input": "$s", "algorithm": "sha256"}})
for x in ("$similarityCosine", "$similarityDotProduct", "$similarityEuclidean"): F(x, (x, by_id([{"$match": {"_id": 1}}, {"$project": {"r": {x: ["$a", [1, 2, 3]]}}}], "v")), ("score", by_id([{"$match": {"_id": 1}}, {"$project": {"r": {x: {"vectors": ["$a", [1, 2, 3]], "score": True}}}}], "v")))
kindof = lambda e: lambda s: (lambda r: [len(set(map(str, r))) == len(r), type(r[0]).__name__, getattr(r[0], "subtype", None)])([d["r"] for d in s.db.orders.aggregate([{"$project": {"r": e}}])])
F("$createObjectId", kindof({"$createObjectId": {}})); F("$createUUID", kindof({"$createUUID": {}})); F("$currentDate", lambda s: type(list(s.db.v.aggregate([{"$project": {"r": {"$currentDate": {}}}}]))[0]["r"]).__name__)
area("Aggregation variables")
F("$$ROOT", agg([{"$sort": {"_id": 1}}, {"$project": {"r": "$$ROOT"}}], "emp")); F("$$CURRENT", agg([{"$sort": {"_id": 1}}, {"$project": {"r": "$$CURRENT.name"}}], "emp")); F("$$REMOVE", agg([{"$sort": {"_id": 1}}, {"$project": {"r": {"$cond": [{"$gt": ["$_id", 3]}, "$name", "$$REMOVE"]}}}], "emp")); F("$$KEEP, $$DESCEND, $$PRUNE", agg([{"$sort": {"_id": 1}}, {"$redact": {"$switch": {"branches": [{"case": {"$eq": ["$_id", 1]}, "then": "$$KEEP"}, {"case": {"$eq": ["$_id", 2]}, "then": "$$PRUNE"}], "default": "$$DESCEND"}}}], "emp"))
F("$$NOW", lambda s: (lambda r: [abs((r[0] - D(1970, 1, 1)).total_seconds() - time.time()) < 5, len(set(r))])([d["r"] for d in s.db.emp.aggregate([{"$project": {"r": "$$NOW"}}])])); F("$$CLUSTER_TIME", lambda s: type(list(s.db.emp.aggregate([{"$project": {"r": "$$CLUSTER_TIME"}}]))[0]["r"]).__name__, on="rs"); F("$$USER_ROLES", lambda s: list(s.db.emp.aggregate([{"$match": {"_id": 1}}, {"$project": {"r": "$$USER_ROLES"}}])))

# ---------------------------------------------------------------- indexes

area("Index types and options")
many = [{"_id": i, "a": i % 20, "b": i % 7, "s": "k%02d" % (i % 13), "tags": [i % 5, "t%d" % (i % 3)], "o": {"x": i % 11, "y": {"z": i % 4}}, **({"opt": i} if i % 3 == 0 else {})} for i in range(200)]
def ix(keys, *filters, docs=many, sort=None, **o):
    def f(s):
        t = s.new(docs); n = t.create_index(keys, **o); out = [n, {k: v for k, v in t.index_information()[n].items() if k not in ("v", "2dsphereIndexVersion", "textIndexVersion")}]
        for q in filters: out.append([uses(t, q), sorted(d["_id"] for d in t.find(q))])
        if sort: out.append([d["_id"] for d in t.find({}, sort=sort, limit=15)])
        return out
    return f
F("Single field", ix("a", {"a": 3}, {"a": {"$gt": 17}}, sort=[("a", -1), ("_id", 1)]), ("descending", ix([("a", -1)], {"a": {"$in": [1, 5]}})), ("embedded field", ix("o.y.z", {"o.y.z": 3})), ("whole object", ix("o", {"o": {"x": 1, "y": {"z": 1}}}))); F("Compound", ix([("a", 1), ("b", -1)], {"a": 3, "b": {"$lt": 3}}, {"a": 4}, {"b": 3}, sort=[("a", 1), ("b", -1), ("_id", 1)])); F("Multikey (arrays)", ix("tags", {"tags": "t1"}, {"tags": {"$all": [1, "t0"]}}, {"tags": {"$gt": 3}}), ("array of objects", ix("l.k", {"l.k": 2}, {"l": {"$elemMatch": {"k": 2, "v": 2}}}, docs=[{"_id": i, "l": [{"k": i % 3, "v": 1}, {"k": 2, "v": i}]} for i in range(9)])))
Bad("Multikey (arrays)", ("two arrays in one compound index", lambda s: (lambda t: (t.create_index([("a", 1), ("b", 1)]), t.insert_one({"a": [1], "b": [2]})))(s.new())))
F("Hashed", ix([("s", "hashed")], {"s": "k03"}, {"s": {"$in": ["k01", "k02"]}}), ("compound", ix([("a", 1), ("s", "hashed")], {"a": 1, "s": "k01"}))); F("Wildcard", ix([("$**", 1)], {"s": "k03"}, {"o.x": 3}), ("under a field", ix([("o.$**", 1)], {"o.y.z": 2}, {"a": 1})), ("wildcardProjection", ix([("$**", 1)], {"a": 2}, {"s": "k01"}, wildcardProjection={"a": 1}))); F("Compound wildcard", ix([("a", 1), ("o.$**", 1)], {"a": 1, "o.x": 3}))
words = [{"_id": 1, "t": "The quick brown fox jumps", "h": "fox"}, {"_id": 2, "t": "Lazy dogs sleeping", "h": "dog fox"}, {"_id": 3, "t": "nothing here", "h": "x"}]
def text(keys, q, **o): return lambda s: (lambda t: (t.create_index(keys, **o), list(t.find({"$text": q}, {"s": {"$meta": "textScore"}}).sort("_id", 1)))[1])(s.new(words))
F("Text", text([("t", "text")], {"$search": "dog jumping"}), ("two fields with weights", text([("t", "text"), ("h", "text")], {"$search": "fox"}, weights={"h": 10})), ("all fields, no language", text([("$**", "text")], {"$search": "the"}, default_language="none")), ("case and diacritics", text([("t", "text")], {"$search": "Lazy", "$caseSensitive": True, "$diacriticSensitive": True})))
F("2dsphere", ("index use and answer", lambda s: (lambda t: (t.create_index([("loc", "2dsphere")]), uses(t, q := {"loc": {"$geoWithin": {"$geometry": square}}}), sorted(d["_id"] for d in t.find(q)))[1:])(s.new(DATA["places"])))); Bad("2dsphere", ("refuses a wrong shape", lambda s: (lambda t: (t.create_index([("loc", "2dsphere")]), t.insert_one({"loc": {"type": "Point", "coordinates": [500, 1]}})))(s.new()))); F("2d", ("index use and answer", lambda s: (lambda t: (t.create_index([("xy", "2d")], min=-10, max=20), uses(t, q := {"xy": {"$geoWithin": {"$box": [[0, 0], [4, 5]]}}}), sorted(d["_id"] for d in t.find(q)))[1:])(s.new(DATA["places"]))))
F("Unique", lambda s: (lambda t: (t.create_index([("a", 1), ("b", 1)], unique=True), t.insert_one({"a": 1}), caught(lambda: t.insert_one({"a": 1})), caught(lambda: t.insert_one({"a": 1, "b": 1})), caught(lambda: t.update_many({}, {"$set": {"b": 1}})))[2:])(s.new()), ("compares 1 and 1.0 as equal", lambda s: (lambda t: (t.create_index("a", unique=True), t.insert_one({"a": 1}), [caught(lambda: t.insert_one({"a": x})) for x in (1.0, Int64(1), Decimal128("1.0"), "1", [1, 2])])[2])(s.new()))); Bad("Unique", ("on data with duplicates", lambda s: s.new([{"a": 1}, {"a": 1}]).create_index("a", unique=True)))
F("Sparse", ix("opt", {"opt": {"$gt": 150}}, {"opt": None}, sparse=True), ("with unique", lambda s: (lambda t: (t.create_index("a", unique=True, sparse=True), [caught(lambda: t.insert_one(d)) for d in ({}, {}, {"a": 1}, {"a": 1})])[1])(s.new())), ("with hint leaves documents out", lambda s: (lambda t: (t.create_index("opt", sparse=True), len(list(t.find({}).hint("opt_1"))))[1])(s.new(many)))); F("Partial", ix("a", {"a": 3, "b": 6}, {"a": 3}, partialFilterExpression={"b": {"$gt": 4}}), ("with unique", lambda s: (lambda t: (t.create_index("a", unique=True, partialFilterExpression={"on": True}), [caught(lambda: t.insert_one({"a": 1, **d})) for d in ({}, {}, {"on": True}, {"on": True})])[1])(s.new())))
F("Hidden", ix("a", {"a": 3}, hidden=True), ("cannot be hinted", lambda s: (lambda t: (t.create_index("a", hidden=True), caught(lambda: list(t.find({"a": 1}).hint("a_1"))))[1])(s.new(many)))); F("Collation", ix("s", docs=[{"_id": 1, "s": "a"}, {"_id": 2, "s": "A"}], collation={"locale": "en", "strength": 2}), ("used and ignores case", lambda s: (lambda t: (t.create_index("s", collation={"locale": "en", "strength": 2}), uses(t, {"s": "A"}, collation={"locale": "en", "strength": 2}), uses(t, {"s": "A"}), len(list(t.find({"s": "A"}, collation={"locale": "en", "strength": 2}))))[1:])(s.new([{"s": "a"}, {"s": "A"}, {"s": "b"}]))))
def gone(t):
    """Waits for the server to remove expired documents. A spare MongoDB is told to look every second instead of every minute."""
    end = time.time() + 75; caught(lambda: t.database.client.admin.command("setParameter", 1, ttlMonitorSleepSecs=1))
    while t.count_documents({"old": 1}) and time.time() < end: time.sleep(.5)
    return [t.count_documents({"old": 1}), t.count_documents({})]
OLD = [{"_id": 1, "old": 1, "d": D(2020, 1, 1)}, {"_id": 2, "d": D(2120, 1, 1)}, {"_id": 3, "d": "no date"}, {"_id": 4, "old": 1, "d": [D(2120, 1, 1), D(2020, 1, 1)]}]
F("Expiring (TTL)", ("removes old documents", lambda s: (lambda t: (t.create_index("d", expireAfterSeconds=60), gone(t))[1])(s.new(OLD))), on="rs"); F("prepareUnique", lambda s: (lambda t: (t.create_index("a"), s.work.command("collMod", t.name, index={"name": "a_1", "prepareUnique": True}), t.insert_one({"a": 1}), caught(lambda: t.insert_one({"a": 1})))[3])(s.new()))
F("One index for each part of $or", ("two indexes for one $or", lambda s: (lambda t: (t.create_index("a"), t.create_index("b"), stages(t.find({"$or": [{"a": 1}, {"b": 2}]}).explain()["queryPlanner"]["winningPlan"]).count("IXSCAN"), len(list(t.find({"$or": [{"a": 1}, {"b": 2}]}))))[2:])(s.new(many)))); F("Covered queries", ("no document read", lambda s: (lambda t: (t.create_index([("a", 1), ("b", 1)]), pick(t.find({"a": 3}, {"_id": 0, "a": 1, "b": 1}).explain()["executionStats"], "totalDocsExamined", "nReturned"))[1])(s.new(many))))

# ---------------------------------------------------------------- collections

area("Collection types, validation and collation")
F("Capped", ("keeps the newest", lambda s: (lambda t: (t.insert_many([{"_id": i} for i in range(10)]), [d["_id"] for d in t.find()], pick(t.options(), "capped", "size", "max"), t.count_documents({}))[1:])(s.new(capped=True, size=4096, max=3))), ("limited by size", lambda s: (lambda t: (t.insert_many([{"_id": i, "x": "y" * 1000} for i in range(50)]), t.count_documents({}) < 12)[1])(s.new(capped=True, size=8192))), ("natural order both ways", lambda s: (lambda t: (t.insert_many([{"_id": i} for i in (5, 2, 9)]), [d["_id"] for d in t.find().sort("$natural", -1)])[1])(s.new(capped=True, size=4096))))
def tail(s):
    t = s.new(capped=True, size=4096); t.insert_one({"_id": 1}); c = t.find({}, cursor_type=pymongo.CursorType.TAILABLE_AWAIT).max_await_time_ms(200); a = [next(c)["_id"]]; t.insert_one({"_id": 2}); a.append(next(c)["_id"]); return a + [c.alive]
F("Tailable cursors", tail); F("Clustered", lambda s: (lambda t: (t.insert_many([{"_id": i} for i in (3, 1, 2)]), pick(t.options(), "clusteredIndex"), [d["_id"] for d in t.find()], stages(t.find({"_id": {"$gt": 1}}).explain()["queryPlanner"]["winningPlan"]))[1:])(s.new(clusteredIndex={"key": {"_id": 1}, "unique": True, "name": "c"})), ("with expiry", lambda s: (lambda t: (t.insert_many([{"_id": D(2020, 1, 1), "old": 1}, {"_id": D(2120, 1, 1)}]), gone(t))[1])(s.new(clusteredIndex={"key": {"_id": 1}, "unique": True}, expireAfterSeconds=60))), on="rs")
meas = [{"_id": i, "t": D(2024, 1, 1) + datetime.timedelta(minutes=i * 7), "m": {"dev": i % 3}, "v": i * 1.5} for i in range(60)]
F("Time series", ("query and group", lambda s: (lambda t: (t.insert_many([dict(d) for d in meas]), pick(t.options()["timeseries"], "timeField", "metaField", "granularity"), t.count_documents({"m.dev": 1, "t": {"$gte": D(2024, 1, 1, 3)}}), sorted(t.aggregate([{"$group": {"_id": {"d": "$m.dev", "h": {"$dateTrunc": {"date": "$t", "unit": "hour"}}}, "a": {"$avg": "$v"}}}]), key=str))[1:])(s.new(timeseries={"timeField": "t", "metaField": "m", "granularity": "minutes"}))), ("needs the time field", lambda s: (lambda t: caught(lambda: t.insert_one({"a": 1})))(s.new(timeseries={"timeField": "t"}))), ("expiry", lambda s: (lambda t: (t.insert_many([{"t": D(2020, 1, 1), "old": 1}, {"t": datetime.datetime.now(datetime.timezone.utc).replace(tzinfo=None)}]), gone(t))[1])(s.new(timeseries={"timeField": "t"}, expireAfterSeconds=3600))), on="rs")
def view(s, pipe, f, **k): s.n += 1; n = f"view{s.n}"; s.db.command({"create": n, "viewOn": "orders", "pipeline": pipe, **k}); v = s.db[n]; r = f(v); s.db.drop_collection(n); return r
F("Views", ("find, count, aggregate", lambda s: view(s, [{"$match": {"ok": False}}, {"$set": {"tot": {"$multiply": ["$qty", "$price"]}}}], lambda v: [list(v.find({"tot": {"$gt": 5}}, {"tot": 1}).sort("_id", 1)), v.count_documents({}), v.distinct("cust"), list(v.aggregate([{"$sort": {"_id": 1}}, {"$limit": 1}]))])), ("view on a view, listed as a view", lambda s: (s.db.command({"create": "v1", "viewOn": "orders", "pipeline": [{"$match": {"cust": "a"}}]}), s.db.command({"create": "v2", "viewOn": "v1", "pipeline": [{"$project": {"qty": 1}}]}), s.db.v2.count_documents({}), [(d["name"], d["type"], d["options"]) for d in s.db.list_collections(filter={"name": "v2"})], s.db.v1.drop(), s.db.v2.drop())[2:4]), ("cannot be written to", lambda s: view(s, [], lambda v: caught(lambda: v.insert_one({"a": 1})))), ("changed with collMod", lambda s: view(s, [], lambda v: (s.db.command("collMod", v.name, viewOn="emp", pipeline=[{"$match": {"_id": 1}}]), list(v.find()))[1])))
bad_docs = lambda t: [caught(lambda: t.insert_one(d)) for d in ({"a": 5, "s": "ok"}, {"a": -1, "s": "ok"}, {"a": 5}, {"a": "x", "s": 1})] + [caught(lambda: t.update_one({"a": 5}, {"$set": {"a": -5}})), t.count_documents({})]
schema = {"$jsonSchema": {"bsonType": "object", "required": ["a", "s"], "properties": {"a": {"bsonType": "int", "minimum": 0}, "s": {"bsonType": "string"}}}}
F("Validator with $jsonSchema", lambda s: bad_docs(s.new(validator=schema)), ("error details", lambda s: (lambda t: (lambda e: e.details["errInfo"]["details"])(raises(lambda: t.insert_one({"_id": 1, "a": 5}))))(s.new(validator=schema)))); F("Validator with query operators", lambda s: bad_docs(s.new(validator={"a": {"$gte": 0}, "$expr": {"$eq": [{"$type": "$s"}, "string"]}})))
def raises(f):
    try: f()
    except PyMongoError as e: return e
def level(s, **k): t = s.new([{"_id": 1, "a": -1}]); s.work.command("collMod", t.name, validator={"a": {"$gte": 0}}, **k); return [caught(lambda: t.update_one({"_id": 1}, {"$set": {"b": 1}})), caught(lambda: t.insert_one({"a": -1})), pick(t.options(), "validator", "validationLevel", "validationAction")]
F("validationLevel", ("strict", lambda s: level(s, validationLevel="strict")), ("moderate", lambda s: level(s, validationLevel="moderate")), ("off", lambda s: level(s, validationLevel="off"))); F("validationAction", ("error", lambda s: level(s, validationAction="error")), ("warn", lambda s: level(s, validationAction="warn")), ("errorAndLog", lambda s: level(s, validationAction="errorAndLog"))); F("bypassDocumentValidation", ("insert", lambda s: (lambda t: [caught(lambda: t.insert_one({"a": -1})), s.work.command("insert", t.name, documents=[{"a": -1}], bypassDocumentValidation=True)["n"], t.count_documents({})])(s.new(validator={"a": {"$gte": 0}}))))
F("Pre- and post-images", ("in a change stream", lambda s: (lambda t: (s.work.command("collMod", t.name, changeStreamPreAndPostImages={"enabled": True}), pre(t))[1])(s.new([{"_id": 1, "a": 1}]))), on="rs")
def pre(t):
    with t.watch(full_document="required", full_document_before_change="required", max_await_time_ms=2000) as c: t.update_one({"_id": 1}, {"$set": {"a": 2}}); return pick(next(c), "fullDocument", "fullDocumentBeforeChange")
F("Default collation of a collection", lambda s: (lambda t: (t.insert_many([{"_id": 1, "s": "a"}, {"_id": 2, "s": "A"}, {"_id": 3, "s": "b"}]), [d["_id"] for d in t.find({"s": "A"}).sort("_id", 1)], t.options()["collation"]["strength"])[1:])(s.new(collation={"locale": "en", "strength": 2})))
strs = ["a10", "a9", "B", "b", "A", "côte", "coté", "cote", "co-op", "coop", "z", "ä", "ö", "Z", "Äa"]
def coll(**c):
    def f(s):
        t = s.new([{"_id": i, "s": x} for i, x in enumerate(strs)]); k = {"collation": {"locale": "en", **c}}
        return [[d["_id"] for d in t.find({}, {"_id": 1}, **k).sort([("s", 1), ("_id", 1)])], [d["_id"] for d in t.find({"s": "COTE"}, **k).sort("_id", 1)], len(t.distinct("s", **k))]
    return f
F("Collation: language order", ("English", coll()), ("Swedish", coll(locale="sv")), ("German phone book", coll(locale="de@collation=phonebook"))); F("Collation: strength", *[(f"strength {i}", coll(strength=i)) for i in (1, 2, 3, 4)]); F("Collation: numericOrdering", coll(numericOrdering=True)); F("Collation: caseLevel, caseFirst", ("caseLevel", coll(strength=1, caseLevel=True)), ("caseFirst", coll(caseFirst="upper"))); F("Collation: alternate, maxVariable, backwards", ("alternate", coll(alternate="shifted", maxVariable="punct")), ("backwards", coll(locale="fr_CA", backwards=True)))
F("Collation: simple", ("binary order", lambda s: [d["_id"] for d in s.new([{"_id": i, "s": x} for i, x in enumerate(strs)]).find({}, collation={"locale": "simple"}).sort("s", 1)]))

# ---------------------------------------------------------------- BSON types

area("BSON types")
def raw(t, name, body): e = bytes([t]) + name + b"\0" + body; return e
def rawdoc(i, t, body): b = b"\x10_id\0" + i.to_bytes(4, "little") + raw(t, b"v", body); return RawBSONDocument((len(b) + 5).to_bytes(4, "little") + b + b"\0")
def T(name, alias, num, *vals):
    """Stored and read back byte for byte, found by type, ordered and compared among values of every other type."""
    def store(s):
        t = s.new(); docs = [v if isinstance(v, RawBSONDocument) else RawBSONDocument(bson.encode({"_id": i, "v": v})) for i, v in enumerate(vals)]; t.insert_many(docs)
        return list(t.with_options(bson.CodecOptions(document_class=RawBSONDocument)).find().sort("_id", 1))
    def typed(s):
        t = s.new(); t.insert_many([v if isinstance(v, RawBSONDocument) else {"_id": i, "v": v} for i, v in enumerate(vals)] + [{"_id": 100 + i, "v": v} for i, v in enumerate(["q", 77, None, D(2020, 1, 1)])] + [{"_id": 200}])
        return [sorted(d["_id"] for d in t.find({"v": {"$type": x}})) for x in (alias, num)] + [[d["r"] for d in t.aggregate([{"$match": {"_id": {"$lt": 100}}}, {"$sort": {"_id": 1}}, {"$project": {"r": {"$type": "$v"}}}])]]
    def order(s):
        t = s.new(); t.insert_many([v if isinstance(v, RawBSONDocument) else {"_id": i, "v": v} for i, v in enumerate(vals)] + [{"_id": 100 + i, "v": v} for i, v in enumerate(["m", 3, None, D(2020, 1, 1), True, {"a": 1}, [2], O(5), MinKey(), MaxKey(), Binary(b"zz"), Regex("r"), Timestamp(5, 5)])])
        a = [d["_id"] for d in t.find({}, {"_id": 1}).sort([("v", 1), ("_id", 1)])]; t.create_index("v")
        return [a, [d["_id"] for d in t.find({}, {"_id": 1}).sort([("v", 1), ("_id", 1)]).hint("v_1")]]
    def equal(s):
        t = s.new(); t.insert_many([v if isinstance(v, RawBSONDocument) else {"_id": i, "v": v} for i, v in enumerate(vals)])
        return [[sorted(d["_id"] for d in t.find({"v": {op: v}})) for op in ("$eq", "$gte", "$lt")] for v in vals if not isinstance(v, (RawBSONDocument, Regex))]
    F(name, ("store", store), ("$type", typed), ("sort", order), ("compare", equal))
T("double", "double", 1, 1.5, -0.0, 1e300, float("nan"), float("-inf")); T("string", "string", 2, "", "héllo", "a\0b", "日本"); T("object", "object", 3, {}, {"a": 1}, {"a": 1, "b": 2}, {"b": 0}); T("array", "array", 4, [], [1, 2], [[1]], [None]); T("binData", "binData", 5, Binary(b""), Binary(b"ab"), Binary(b"ab", 128), Binary(bytes(16), 4), Binary(b"\x03\0\1\2", 9)); T("undefined", "undefined", 6, rawdoc(0, 6, b"")); T("objectId", "objectId", 7, O(1), O(2)); T("bool", "bool", 8, True, False)
T("date", "date", 9, D(1960, 1, 1), D(2024, 1, 1, 1, 1, 1, 5000)); T("null", "null", 10, None); T("regex", "regex", 11, Regex("a"), Regex("a", "i")); T("dbPointer", "dbPointer", 12, rawdoc(0, 12, b"\x02\0\0\0c\0" + bytes(12))); T("javascript", "javascript", 13, Code("a"), Code("b")); T("symbol", "symbol", 14, rawdoc(0, 14, b"\x02\0\0\0c\0")); T("javascriptWithScope", "javascriptWithScope", 15, Code("a", {"x": 1})); T("int", "int", 16, 0, -5, 2**31 - 1); T("timestamp", "timestamp", 17, Timestamp(1, 1), Timestamp(1, 2), Timestamp(2**31 + 5, 0)); T("long", "long", 18, Int64(0), Int64(2**63 - 1), Int64(2**53 + 1)); T("minKey", "minKey", -1, MinKey()); T("maxKey", "maxKey", 127, MaxKey())
dc = Decimal128; T("decimal", "decimal", 19, dc("1.10"), dc("-5"), dc("NaN"), dc("1E+3"), dc("0.1"))
decs = [{"_id": i, "v": v} for i, v in enumerate([dc("0.1"), 0.1, dc("9007199254740993"), Int64(9007199254740993), 9007199254740992.0, dc("1.0000000000000000000000001"), 1, dc("1E+400"), dc("Infinity"), 1e308])]
F("decimal: exact comparison", ("sort with other numbers", lambda s: [d["_id"] for d in s.new(decs).find().sort([("v", 1), ("_id", 1)])]), ("equality", lambda s: (lambda t: [sorted(d["_id"] for d in t.find({"v": d["v"]})) for d in decs])(s.new(decs))), ("2 doubles and longs", lambda s: (lambda t: sorted(d["_id"] for d in t.find({"v": {"$gt": Int64(9007199254740992)}})))(s.new(decs))))
decx = lambda e: lambda s: [d["r"] for d in s.new([{"_id": 1, "a": dc("0.1"), "b": dc("0.2"), "c": dc("12345678901234567890.123456789"), "k": 3}]).aggregate([{"$project": {"r": e}}])]
F("decimal: arithmetic", *[(short(e), decx(e)) for e in ({"$add": ["$a", "$b"]}, {"$multiply": ["$c", "$k"]}, {"$divide": ["$k", dc("7")]}, {"$subtract": ["$c", "$a"]}, {"$round": ["$c", 3]}, {"$toString": "$c"}, {"$toDecimal": "123.4500"}, {"$sqrt": "$b"})], ("$sum and $avg in $group", lambda s: list(s.new([{"v": dc("0.10")}, {"v": dc("0.2")}, {"v": 3}]).aggregate([{"$group": {"_id": None, "s": {"$sum": "$v"}, "a": {"$avg": "$v"}}}]))), ("$inc and $mul", lambda s: (lambda t: (t.update_one({}, {"$inc": {"v": dc("0.2")}, "$mul": {"w": 3}}), t.find_one())[1])(s.new([{"_id": 1, "v": dc("0.10"), "w": dc("1.10")}]))))
F("Documents up to 16 MB", ("16 MB stored, more refused", lambda s: (lambda t: [caught(lambda: t.insert_one({"_id": 1, "x": "y" * (16 * 1024 * 1024 - 100)})), len(t.find_one()["x"]), caught(lambda: s.work.command("insert", t.name, documents=[{"_id": 2}])), caught(lambda: t.update_one({"_id": 1}, {"$set": {"z": "y" * 200}}))])(s.new()))); F("100 levels of nesting", ("stored and queried", lambda s: (lambda t: (t.insert_one({"_id": 1, "a": deep(90)}), t.count_documents({"a" + ".a" * 90: 1}))[1])(s.new())))
deep = lambda n: 1 if n == 0 else {"a": deep(n - 1)}

# ---------------------------------------------------------------- users and security

area("Users and security", on="rs")   # users outlive their database, so never on the plain server
def fresh_user(s, name="u1", **k): d = s.c.parity_users; caught(lambda: d.command("dropUser", name)); d.command("createUser", name, pwd="pw", roles=k.pop("roles", ["read"]), **k); return d
def login(s, name="u1", pwd="pw", **k): return caught(lambda: s.client(username=name, password=pwd, authSource="parity_users", **k).parity_users.command("ping"))
UK = ("_id", "user", "db", "roles", "customData")
who = lambda d, n="u1", *more: [{**pick(u, *UK, *more), "roles": sorted(u["roles"], key=str)} for u in d.command("usersInfo", n)["users"]]
for x in ("SCRAM-SHA-1", "SCRAM-SHA-256"): F(x, ("sign in, wrong password refused", lambda s, x=x: (fresh_user(s), login(s, authMechanism=x), login(s, pwd="no", authMechanism=x))[1:]), ("only this mechanism", lambda s, x=x: [who(fresh_user(s, mechanisms=[x]), "u1", "mechanisms"), login(s, authMechanism=x), login(s, authMechanism="SCRAM-SHA-256" if x[-1] == "1" else "SCRAM-SHA-1")]))
F("createUser", ("both mechanisms by default", lambda s: who(fresh_user(s), "u1", "mechanisms")), lambda s: who(fresh_user(s, customData={"a": 1}, roles=["read", {"role": "dbAdmin", "db": "other"}])), ("digestPassword false", lambda s: (lambda d: (caught(lambda: d.command("dropUser", "u2")), d.command("createUser", "u2", pwd=hashlib.md5(b"u2:mongo:pw").hexdigest(), roles=[], digestPassword=False, mechanisms=["SCRAM-SHA-1"]), login(s, "u2", authMechanism="SCRAM-SHA-1"))[2])(s.c.parity_users)), ("authenticationRestrictions", lambda s: (fresh_user(s, authenticationRestrictions=[{"clientSource": ["10.1.2.3"]}]), login(s))[1])); Bad("createUser", ("twice", lambda s: fresh_user(s).command("createUser", "u1", pwd="x", roles=[])), ("unknown role", lambda s: fresh_user(s, roles=["nope"])))
F("updateUser", lambda s: (lambda d: (d.command("updateUser", "u1", pwd="new", roles=["readWrite"], customData={"z": 1}), who(d), login(s, pwd="new"), login(s))[1:])(fresh_user(s))); F("dropUser", lambda s: (lambda d: [d.command("dropUser", "u1"), who(d), caught(lambda: d.command("dropUser", "u1"))])(fresh_user(s))); F("dropAllUsersFromDatabase", lambda s: (lambda d: (caught(lambda: d.command("dropAllUsersFromDatabase")), fresh_user(s), d.command("dropAllUsersFromDatabase"), who(d))[2:])(s.c.parity_users))
F("grantRolesToUser", lambda s: (lambda d: (d.command("grantRolesToUser", "u1", roles=["dbAdmin", {"role": "read", "db": "o"}]), sorted(who(d)[0]["roles"], key=str))[1])(fresh_user(s))); F("revokeRolesFromUser", lambda s: (lambda d: (d.command("revokeRolesFromUser", "u1", roles=["read"]), who(d))[1])(fresh_user(s))); F("usersInfo", ("all of a database, credentials", lambda s: (lambda d: [[sorted(u) for u in d.command("usersInfo", 1)["users"]], sorted(d.command("usersInfo", "u1", showCredentials=True)["users"][0]["credentials"]), [u["user"] for u in d.command("usersInfo", 1, filter={"user": "u1"})["users"]]])((s.c.parity_users.command("dropAllUsersFromDatabase"), fresh_user(s, mechanisms=["SCRAM-SHA-256"]))[1])), ("showPrivileges", lambda s: (lambda u: [u["inheritedRoles"], len(u["inheritedPrivileges"]) > 0])(fresh_user(s).command("usersInfo", {"user": "u1", "db": "parity_users"}, showPrivileges=True)["users"][0])))
priv = [{"resource": {"db": "parity_users", "collection": "c"}, "actions": ["find", "insert"]}]; RK = ("role", "db", "isBuiltin", "roles", "privileges")
def sorted_role(d, n="r1"):
    """A role with its rights to each resource taken together, because a server may list them in one entry or in several."""
    out = []
    for r in d.command("rolesInfo", {"role": n, "db": d.name}, showPrivileges=True)["roles"]:
        sets = {}
        for p in r.get("privileges", []): sets.setdefault(short(p["resource"]), set()).update(p["actions"])
        out.append({**pick(r, *RK), "privileges": [[k, sorted(v)] for k, v in sorted(sets.items())]})
    return out
def fresh_role(s, **k): d = s.c.parity_users; caught(lambda: d.command("dropRole", "r1")); d.command("createRole", "r1", privileges=k.get("privileges", priv), roles=k.get("roles", [])); return d
def rolecmd(c, **k): return lambda s: (lambda d: (d.command(c, "r1", **k), sorted_role(d))[1])(fresh_role(s))
F("createRole", lambda s: sorted_role(fresh_role(s))); Bad("createRole", ("name of a built-in role", lambda s: s.c.admin.command("createRole", "root", privileges=[], roles=[]))); F("updateRole", rolecmd("updateRole", privileges=[{"resource": {"db": "parity_users", "collection": ""}, "actions": ["remove"]}], roles=["read"]))
F("dropRole", lambda s: (lambda d: (d.command("dropRole", "r1"), sorted_role(d))[1])(fresh_role(s))); F("dropAllRolesFromDatabase", lambda s: (lambda d: (d.command("dropAllRolesFromDatabase"), sorted_role(d))[1])(fresh_role(s))); F("grantPrivilegesToRole", rolecmd("grantPrivilegesToRole", privileges=[{"resource": {"db": "parity_users", "collection": "c"}, "actions": ["update"]}])); F("revokePrivilegesFromRole", rolecmd("revokePrivilegesFromRole", privileges=[{"resource": {"db": "parity_users", "collection": "c"}, "actions": ["insert"]}])); F("grantRolesToRole", rolecmd("grantRolesToRole", roles=["readWrite"])); F("revokeRolesFromRole", lambda s: (lambda d: (d.command("revokeRolesFromRole", "r1", roles=["read"]), sorted_role(d))[1])(fresh_role(s, roles=["read"])))
F("rolesInfo", lambda s: sorted((r["role"], r["isBuiltin"]) for r in fresh_role(s).command("rolesInfo", 1)["roles"]), ("showBuiltinRoles", lambda s: sorted(r["role"] for r in s.c.admin.command("rolesInfo", 1, showBuiltinRoles=True)["roles"] if r["isBuiltin"] and r["role"] in ROLES))); F("invalidateUserCache", run({"invalidateUserCache": 1}, "ok", db="admin")); F("logout", lambda s: (lambda _, c: (c.parity_users.command("logout"), c.parity_users.command("connectionStatus")["authInfo"]["authenticatedUsers"])[1])(fresh_user(s), s.client(username="u1", password="pw", authSource="parity_users", maxPoolSize=1)))
def boss(s):
    if not getattr(s, "boss", None):
        caught(lambda: s.c.admin.command("createUser", "boss", pwd="pw", roles=["root"])); s.boss = s.client(username="boss", password="pw", authSource="admin")
        s.boss.parity_r.c.insert_many([{"_id": 1}, {"_id": 2}]); s.boss.parity_o.c.insert_one({"_id": 1}); s.boss.parity_r.command("createUser", "victim", pwd="x", roles=[])
    return s.boss
class Rights(dict): pass   # what a user may do; commands that this server lacks are left out of the comparison
ROLES = ["read", "readWrite", "dbAdmin", "dbOwner", "userAdmin", "readAnyDatabase", "readWriteAnyDatabase", "dbAdminAnyDatabase", "userAdminAnyDatabase", "clusterMonitor", "clusterManager", "hostManager", "clusterAdmin", "backup", "restore", "root"]
ACTS = [("parity_r", c) for c in ({"find": "c"}, {"insert": "c", "documents": [{"a": 1}]}, {"update": "c", "updates": [{"q": {"_id": 1}, "u": {"$set": {"x": 1}}}]}, {"delete": "c", "deletes": [{"q": {"_id": 55}, "limit": 1}]}, {"count": "c"}, {"distinct": "c", "key": "a"}, {"aggregate": "c", "pipeline": [{"$collStats": {"count": {}}}], "cursor": {}}, {"aggregate": "c", "pipeline": [{"$indexStats": {}}], "cursor": {}}, {"createIndexes": "c", "indexes": [{"key": {"a": 1}, "name": "a_1"}]}, {"listIndexes": "c"}, {"listCollections": 1}, {"collStats": "c"}, {"dbStats": 1}, {"collMod": "c", "index": {"name": "a_1", "hidden": False}}, {"validate": "c"}, {"dropIndexes": "c", "index": "a_1"}, {"create": "d"}, {"drop": "d"}, {"profile": -1}, {"createUser": "nn", "pwd": "x", "roles": []}, {"updateUser": "nn", "pwd": "y"}, {"grantRolesToUser": "nn", "roles": ["read"]}, {"dropUser": "nn"}, {"usersInfo": 1}, {"rolesInfo": 1}, {"createRole": "rr", "privileges": [], "roles": []}, {"dropRole": "rr"}, {"find": "system.users"})]
ACTS += [("parity_o", c) for c in ({"find": "c"}, {"insert": "c", "documents": [{"a": 1}]}, {"dbStats": 1}, {"listCollections": 1}, {"usersInfo": 1}, {"createIndexes": "c", "indexes": [{"key": {"a": 1}, "name": "a_1"}]}, {"createUser": "nn", "pwd": "x", "roles": []}, {"dropUser": "nn"}, {"dropDatabase": 1})]
ACTS += [("admin", c) for c in ({"listDatabases": 1}, {"serverStatus": 1}, {"currentOp": 1}, {"killOp": 1, "op": 123456789}, {"getLog": "global"}, {"getParameter": 1, "logLevel": 1}, {"setParameter": 1, "logLevel": 0}, {"hostInfo": 1}, {"getCmdLineOpts": 1}, {"fsync": 1}, {"replSetGetStatus": 1}, {"find": "system.users"}, {"insert": "system.users", "documents": [{"_id": "x.y"}]}, {"find": "system.version"}, {"usersInfo": {"forAllDBs": True}}, {"createUser": "nn", "pwd": "x", "roles": []}, {"dropUser": "nn"}, {"find": "c"}, {"insert": "zz", "documents": [{"a": 1}]}, {"renameCollection": "parity_r.c", "to": "parity_r.c2"}, {"renameCollection": "parity_r.c2", "to": "parity_r.c"}, {"listCommands": 1}, {"connectionStatus": 1})]
def may(role, custom=None):
    def f(s):
        b = boss(s); home = "parity_r" if role in ROLES[:5] or custom else "admin"; d = b[home]
        if custom: caught(lambda: d.command("dropRole", role)); d.command("createRole", role, privileges=custom, roles=[])
        caught(lambda: d.command("dropUser", "tester")); d.command("createUser", "tester", pwd="pw", roles=[role]); c = s.client(username="tester", password="pw", authSource=home); out = []
        b.parity_o.c.update_one({"_id": 1}, {"$set": {"z": 1}}, upsert=True)
        for db, cmd in ACTS:
            try: c[db].command(dict(cmd)); out.append((db, cmd, "allowed"))
            except PyMongoError as e: out.append((db, cmd, {13: "denied", 59: "missing", 115: "missing"}.get(code_of(e), "allowed")))
        return Rights({f"{db} {short(cmd)[:75]}": x for db, cmd, x in out})
    return f
F("Access control (--auth)", ("nothing without signing in", lambda s: [boss(s) and None, caught(lambda: s.client().parity_r.c.find_one()), caught(lambda: s.client().admin.command("hello")), caught(lambda: s.client().admin.command("listDatabases")), caught(lambda: s.client(username="boss", password="pw").parity_r.c.find_one())]), ("first user only from this machine, once", lambda s: [boss(s) and None, caught(lambda: s.client().admin.command("createUser", "x", pwd="x", roles=["root"]))]), on="auth")
for r in ROLES: F(f"Built-in role: {r}", ("what it may do", may(r)), on="auth")
F("Custom roles", ("one collection, two actions", may("own", [{"resource": {"db": "parity_r", "collection": "c"}, "actions": ["find", "collStats"]}])), ("a whole database, three actions", may("own", [{"resource": {"db": "parity_r", "collection": ""}, "actions": ["insert", "createIndex", "listCollections"]}])), on="auth")
tls = lambda s, **k: s.client(tls=True, tlsCAFile=args.tls[0], tlsAllowInvalidHostnames=True, **k)
F("TLS connections", lambda s: tls(s, tlsCertificateKeyFile=args.tls[1]).admin.command("ping")["ok"], on="tls")
def x509(s):
    who = "CN=parity-client"; b = boss(s); caught(lambda: b["$external"].command("dropUser", who)); b["$external"].command("createUser", who, roles=[{"role": "read", "db": "parity_r"}])
    return tls(s, tlsCertificateKeyFile=args.tls[1], authMechanism="MONGODB-X509").admin.command("connectionStatus")["authInfo"]["authenticatedUsers"]
F("x.509 sign-in", x509, on="tls")

# ---------------------------------------------------------------- large features

area("Large features and tools")
def txn(end):
    def f(s):
        t = s.new([{"_id": 1, "a": 1}])
        with s.c.start_session() as ss:
            ss.start_transaction(); t.insert_one({"_id": 2}, session=ss); t.update_one({"_id": 1}, {"$inc": {"a": 1}}, session=ss); inside = t.count_documents({}, session=ss); outside = t.count_documents({}); getattr(ss, end)()
        return [inside, outside, s.all(t)]
    return f
F("Transactions", ("commit", txn("commit_transaction")), ("abort", txn("abort_transaction")), on="rs")
def retry(s):
    t = s.new([{"_id": 1, "a": 0}]); l = {"id": Binary(uuid.uuid4().bytes, 4)}
    u = {"update": t.name, "updates": [{"q": {"_id": 1}, "u": {"$inc": {"a": 1}}}], "lsid": l, "txnNumber": Int64(1)}; i = {"insert": t.name, "documents": [{"_id": 2}], "lsid": l, "txnNumber": Int64(2)}
    return [[pick(x, "n", "nModified", "writeErrors", "code") for x in wire(s, u, u, i, i)], s.all(t)]
F("Retryable writes", ("the same write sent twice counts once", retry), on="rs")
F("Change streams", ("a collection", lambda s: watch(s, writes)), ("resume after an event", lambda s: resume(s)), on="rs")
def resume(s):
    t = s.new([{"_id": 0}])
    with t.watch(max_await_time_ms=2000) as c: t.insert_many([{"_id": 1}, {"_id": 2}]); next(c); k = c.resume_token
    with t.watch(resume_after=k, max_await_time_ms=2000) as c: return next(c)["documentKey"]
def causal(s):
    t = s.new([{"_id": 1}])
    with s.c.start_session(causal_consistency=True) as ss: t.insert_one({"_id": 2}, session=ss); return t.count_documents({}, session=ss), type(ss.operation_time).__name__, ss.cluster_time is not None
F("Sessions with causal consistency", ("reads its own writes", lambda s: causal(s)[0]), ("operationTime and $clusterTime", lambda s: causal(s)[1:]), on="rs"); F("Snapshot reads", lambda s: (lambda t: snap(s, t))(s.new([{"_id": 1}])), on="rs")
def snap(s, t):
    time.sleep(.3)
    with s.c.start_session(snapshot=True) as ss: a = len(list(t.find({}, session=ss))); t.insert_one({"_id": 2}); return [a, len(list(t.find({}, session=ss))), t.count_documents({})]
F("Read and write concerns", ("w majority, j, wtimeout; local, majority", lambda s: (lambda t: [t.with_options(write_concern=pymongo.WriteConcern("majority", j=True, wtimeout=5000)).insert_one({"_id": 1}).acknowledged, *[t.with_options(read_concern=pymongo.read_concern.ReadConcern(x)).count_documents({}) for x in ("local", "available", "majority")]])(s.new())), ("w 0", lambda s: (lambda t: (t.with_options(write_concern=pymongo.WriteConcern(0)).insert_one({"_id": 1}), time.sleep(.5), t.count_documents({}))[2])(s.new())))
F("Replication", ("a replica set of one", lambda s: [kinds(s.adm("hello"), "setName", "hosts", "primary", "me"), s.adm("replSetGetStatus")["myState"], s.c.local["oplog.rs"].find_one() is not None]), on="rs"); F("Sharding", ("shard a collection", lambda s: s.adm("shardCollection", "parity_data.x", key={"a": 1})), on="cluster")
for x in ("snappy", "zlib", "zstd"): F(f"Wire compression: {x}", ("offered and used", lambda s, x=x: [s.adm({"hello": 1, "compression": [x]}).get("compression"), compressed(s, x)]))
def compressed(s, x):
    """Sends a compressed ping and says what kind of message comes back (2012: a compressed one)."""
    m = b"\0" * 5 + bson.encode({"ping": 1, "$db": "admin"}); n = len(m)
    z = {"zlib": zlib.compress(m), "snappy": bytes([n, n - 1 << 2]) + m, "zstd": b"\x28\xb5\x2f\xfd\x20" + bytes([n]) + (1 | n << 3).to_bytes(3, "little") + m}[x]   # the last two hold it as it is
    h = b"\0" * 5 + bson.encode({"hello": 1, "compression": [x], "$db": "admin"}); k = socket.create_connection(("127.0.0.1", s.port), 5)
    k.sendall(struct.pack("<iiii", 16 + len(h), 1, 0, 2013) + h); read(k)
    k.sendall(struct.pack("<iiiiiiB", 25 + len(z), 2, 0, 2012, 2013, n, {"snappy": 1, "zlib": 2, "zstd": 3}[x]) + z); return read(k)[0]
def grid(s):
    b = gridfs.GridFSBucket(s.work, "files", chunk_size_bytes=1000); d = bytes(range(256)) * 40; i = b.upload_from_stream("f.bin", d, metadata={"a": 1}); b.upload_from_stream("f.bin", b"second"); f = b.open_download_stream(i); f.seek(5000); part = f.read(10)
    out = [b.open_download_stream(i).read() == d, b.open_download_stream_by_name("f.bin").read(), part, [pick(x._file, "length", "chunkSize", "filename", "metadata") for x in b.find({}).sort("length", 1)], sorted(s.work["files.chunks"].index_information())]; b.delete(i); return out + [s.work["files.chunks"].count_documents({})]
F("GridFS (through a driver)", grid)
api = lambda s, **k: s.client(server_api=pymongo.server_api.ServerApi("1", **k))
F("Stable API", ("a client that asks for version 1", lambda s: api(s).parity_data.items.count_documents({})), ("apiStrict refuses other commands", lambda s: caught(lambda: api(s, strict=True).parity_data.command("collStats", "items"))), ("unknown version refused", lambda s: wire(s, {"ping": 1, "apiVersion": "7"})[0].get("code")))
F("Exhaust cursors", lambda s: len(list(s.db.orders.find({}, batch_size=3, cursor_type=pymongo.CursorType.EXHAUST))))
F("maxTimeMS", ("stops a slow query", lambda s: caught(lambda: list(s.db.orders.aggregate([{"$lookup": {"from": "orders", "as": "a", "pipeline": []}}, {"$unwind": "$a"}, {"$lookup": {"from": "orders", "as": "b", "pipeline": []}}, {"$unwind": "$b"}, {"$lookup": {"from": "orders", "as": "c", "pipeline": []}}, {"$unwind": "$c"}, {"$group": {"_id": "$c.day", "n": {"$sum": "$a.price"}}}], maxTimeMS=50)))))
def tool(name, *a, inp=None):
    pre = args.tools; cmd = (shlex.split(pre.rsplit(" ", 1)[0]) + [pre.rsplit(" ", 1)[1] + name] if " " in pre else [pre + name]) + list(a)
    r = subprocess.run(cmd, input=inp, capture_output=True, timeout=100); assert r.returncode == 0, (r.stderr or r.stdout).decode(errors="replace")[-300:]; return r.stdout
def dump(s, *more):
    d = s.c.parity_dump; s.c.drop_database("parity_dump"); d.a.insert_many([{"_id": i, "v": Decimal128("1.10"), "x": [i, D(2024, 1, 1)]} for i in range(500)]); d.a.create_index([("x", 1)], unique=False, name="ix"); d.create_collection("cap", capped=True, size=4096)
    out = tool("mongodump", "--quiet", "--host=127.0.0.1", f"--port={s.port}", "--db=parity_dump", "--archive", *more); tool("mongorestore", "--quiet", "--host=127.0.0.1", f"--port={s.port}", "--archive", "--nsFrom=parity_dump.*", "--nsTo=parity_back.*", "--drop", *more, inp=out)
    b = s.c.parity_back; return [b.a.count_documents({}), b.a.find_one({"_id": 7}), sorted(b.a.index_information()), b.cap.options().get("capped"), sorted(b.list_collection_names())]
F("mongodump and mongorestore", ("copy a database", dump), ("compressed", lambda s: dump(s, "--gzip")), on="tools")
F("mongoexport and mongoimport", lambda s: (lambda out: (tool("mongoimport", "--quiet", "--host=127.0.0.1", f"--port={s.port}", "--db=parity_work", "--collection=imp", "--drop", inp=out), out.decode(), s.all(s.work.imp))[1:])(tool("mongoexport", "--quiet", "--host=127.0.0.1", f"--port={s.port}", "--db=parity_data", "--collection=items", "--sort={_id:1}")), on="tools")
F("mongofiles", lambda s: (gridfs.GridFS(s.c.parity_files).put(b"hello", filename="h"), tool("mongofiles", "--quiet", "--host=127.0.0.1", f"--port={s.port}", "--db=parity_files", "list"))[1].decode(), on="tools")
sh = lambda js: lambda s: re.sub(r"\b(ObjectId|UUID)\('[^']+'\)", r"\1", tool("mongosh", "--quiet", "--norc", f"mongodb://127.0.0.1:{s.port}/parity_shell?directConnection=true", "--eval", js).decode())
F("mongosh", ("write and read", sh("db.dropDatabase(); db.t.insertMany([{_id:1,a:1},{_id:2,a:2}]); printjson(db.t.find({a:{$gt:1}}).toArray()); printjson(db.t.updateMany({}, {$inc:{a:1}})); printjson(db.t.aggregate([{$group:{_id:null,s:{$sum:'$a'}}}]).toArray()); db.t.deleteOne({_id:1}).deletedCount")), ("helpers", sh("db.t.createIndex({a:1}); printjson(db.t.getIndexes()); printjson(db.getCollectionNames()); printjson(db.t.stats().count); printjson(db.t.countDocuments()); printjson(db.t.find().explain().queryPlanner.winningPlan.stage); db.t.drop()")), on="tools")
F("mongostat", lambda s: json.loads(tool("mongostat", "--quiet", "--host=127.0.0.1", f"--port={s.port}", "-n=1", "--json")) != {}, on="tools"); F("mongotop", lambda s: "totals" in tool("mongotop", "--host=127.0.0.1", f"--port={s.port}", "-n=1", "--json").decode(), on="tools")

# ---------------------------------------------------------------- running and reporting

STUBS = ("startSession", "killSessions", "killAllSessions", "killOp", "prepareUnique", "Snapshot reads", "Retryable writes", "SCRAM-SHA-1")   # a wrong answer here is no feature at all, not a detail
def compare(area, x, y):
    """Leaves out what is no difference: rights to commands that one server lacks, and int or long in a server's own figures."""
    if isinstance(x[1], Rights) and isinstance(y[1], Rights):
        d = [k for k in x[1] if x[1][k] != y[1][k] and "missing" not in (x[1][k], y[1][k])]
        return ("ok", norm({k: x[1][k] for k in d})), ("ok", norm({k: y[1][k] for k in d}))
    x, y = [(k, norm(v) if isinstance(v, Rights) else v) for k, v in (x, y)]
    if area.startswith("Other commands"): x, y = [(k, v.replace("$numberLong", "$numberInt")) for k, v in (x, y)]
    return x, y
def main():
    ours, real = Server(args.ours), Server(args.real); rs = Server(args.replset) if args.replset else None
    auth = [Server.__new__(Server) for _ in args.auth or []]
    for s, p in zip(auth, args.auth or []): s.port, s.n, s.c = p, 0, None; s.c = s.client()
    pairs = {"real": (ours, real), "rs": (ours, rs) if rs else None, "auth": auth or None, "last": auth or None, "tls": auth if args.tls else None, "tools": (ours, real) if args.tools else None, "cluster": (ours, None)}
    out = []; order = sorted(FEATURES.items(), key=lambda f: any(p[2] == "last" for p in f[1]))
    for (ar, name), probes in order:
        if args.area.lower() not in ar.lower() or args.only and args.only != name: continue
        good = same = answered = 0; diffs = []; tested = False
        for label, f, on, fails in probes:
            if not pairs[on]: continue
            tested = True; a, b = pairs[on]; x, y = attempt(f, a), attempt(f, b) if b else ("ok", "(needs a sharded cluster, not run)")
            x, y = compare(ar, x, y); alike = x[0] == y[0] and (x[1] == y[1] if x[0] == "ok" else x[1].split(":")[0] == y[1].split(":")[0])
            if y[0] == "error" and not fails: print(f"CHECK THE PROBE: MongoDB refuses {name} / {label}: {y[1][:300]}", flush=True)
            if y[0] == "ok": good += 1; same += alike; answered += x[0] == "ok" and name not in STUBS
            if not alike: diffs.append({"probe": label, "ours": x[1], "mongodb": y[1], "silent": x[0] == "ok"})
            if args.verbose: print(f"{ar} / {name} / {label}\n    mongodb: {y[0]} {y[1][:600]}\n    ours:    " + ("the same" if alike else f"{x[0]} {x[1][:600]}"), flush=True)
        status = "not tested" if not tested else "works" if not diffs else "partial" if same or answered else "pending"
        reason = "; ".join(f"{d['probe']}: " + ("another answer" if d["silent"] else d["ours"][:140]) for d in diffs[:4]) + (f"; and {len(diffs) - 4} more" if len(diffs) > 4 else "")
        out.append({"area": ar, "feature": name, "status": status, **({"reason": reason, "differences": diffs} if diffs else {})})
    print(f"\n| {'Area':42} | Works | Partial | Pending | Total |\n| {'-' * 42} | ----: | ------: | ------: | ----: |")
    count = lambda a, st: sum(r["status"] == st for r in out if a in (None, r["area"]))
    for a in [*dict.fromkeys(r["area"] for r in out), None]: n = [count(a, st) for st in ("works", "partial", "pending")]; print(f"| {a or 'Total':42} | {n[0]:5} | {n[1]:7} | {n[2]:7} | {sum(n):5} |")
    for st in ("partial", "pending", "not tested"):
        l = [r for r in out if r["status"] == st]
        if l: print(f"\n{st.capitalize()} ({len(l)}):"); [print(f"  {r['area']} / {r['feature']}" + (f": {r['reason']}" if r.get("reason") else "")) for r in l]
    if args.json: json.dump([{**r, "differences": [{**d, "ours": d["ours"][:1500], "mongodb": d["mongodb"][:1500]} for d in r["differences"]]} if "differences" in r else r for r in out], open(args.json, "w"), indent=1, ensure_ascii=False)
    for s in (ours, real, rs):
        if s: s.wipe()
    for s in (ours, rs):
        if rs: caught(lambda: s.c.parity_users.command("dropAllUsersFromDatabase")); caught(lambda: s.c.parity_users.command("dropAllRolesFromDatabase"))
main()
