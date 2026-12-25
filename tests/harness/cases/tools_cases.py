"""MongoDB's own command line tools and its shell, used as people use them for backups, copies and administration."""
import json, os, re, shutil, tempfile, threading, time
from datetime import datetime
from bson import Binary, Code, DBRef, Decimal128, Int64, MaxKey, MinKey, ObjectId, Regex, Timestamp
from lib import ToolFailed

CASES = []
TOOLS = "Large features and tools"
DUMP, EXPORT, FILES, SHELL = "mongodump and mongorestore", "mongoexport and mongoimport", "mongofiles", "mongosh"


def case(feature, name, call, on="single", **o):
    CASES.append({"area": TOOLS, "feature": feature, "name": name, "on": on, "call": call, **o})


def at(x):
    return ["--host=127.0.0.1", f"--port={x.port}"]


TYPES = {"_id": ObjectId("65a1b2c3d4e5f60718293a4b"), "i": 1, "l": Int64(2**60), "f": 1.5, "nan": float("inf"), "d": Decimal128("1.10"), "s": "ü\n\"", "t": datetime(2024, 1, 2, 3, 4, 5, 678000), "old": datetime(1950, 1, 1), "b": Binary(b"\0\1", 0), "u": Binary(b"0123456789abcdef", 4), "r": Regex("a+", "i"), "c": Code("f()"), "ts": Timestamp(5, 6), "min": MinKey(), "max": MaxKey(), "n": None, "a": [1, [2, {"x": []}]], "o": {}, "ref": DBRef("c", 1), "": "empty name"}


def fill(d):
    d.c.insert_many([{"_id": i, "k": i % 13, "s": "text " * (i % 9)} for i in range(3000)])
    d.types.insert_one(TYPES)
    d.c.create_index([("k", 1), ("s", -1)], name="ks")
    d.c.create_index("s", partialFilterExpression={"k": {"$gt": 5}}, name="part")
    d.create_collection("cap", capped=True, size=100000, max=50)
    d.cap.insert_many([{"_id": i} for i in range(80)])
    d.create_collection("empty")
    d.create_collection("strange name.with ü")
    d["strange name.with ü"].insert_one({"_id": 1})
    d.ttl.create_index("at", expireAfterSeconds=1000)
    d.uniq.insert_many([{"_id": 1, "u": 1}, {"_id": 2, "u": 2}])
    d.uniq.create_index("u", unique=True, sparse=True)


def look(d):
    """Everything in a database, in a form that can be compared."""
    out = []
    for c in sorted(d.list_collections(), key=lambda c: c["name"]):
        n = c["name"]
        if n.startswith("system."):
            continue
        docs = sorted(d[n].find(), key=lambda y: str(y["_id"]))
        if c["type"] == "timeseries":  # MongoDB gives their fields in any order
            docs = [dict(sorted(y.items())) for y in docs]
        ix = sorted(str({k: v for k, v in i.items() if k != "ns"}) for i in d[n].list_indexes()) if c["type"] == "collection" else []
        out.append([n, c["type"], c["options"], len(docs), docs[:3] + docs[-2:], ix])
    return out


class folder:
    def __enter__(self):
        self.path = tempfile.mkdtemp(prefix="tools")
        return self.path

    def __exit__(self, *_):
        shutil.rmtree(self.path, ignore_errors=True)


def tried(f):
    try:
        return f()
    except ToolFailed as e:
        return "failed: " + re.sub(r"\S*\d{4}-\d\d-\d\dT\S+|127\.0\.0\.1:\d+|/tmp/\S+", "", str(e)).strip()[-120:]


def there_and_back(x, dump=(), restore=(), prepare=fill, archive=False):
    """Dumps the database, drops it, restores it and looks at it."""
    prepare(x.db)
    with folder() as f:
        if archive:
            out = x.tool("mongodump", "--quiet", *at(x), f"--db={x.name}", "--archive", *dump)
        else:
            x.tool("mongodump", "--quiet", *at(x), f"--db={x.name}", f"--out={f}", *dump)
        names = sorted(n.replace(x.name, "@db") for _, _, fs in os.walk(f) for n in fs)
        x.db.client.drop_database(x.name)
        if archive:
            x.tool("mongorestore", "--quiet", *at(x), "--archive", *restore, inp=out)
        else:
            x.tool("mongorestore", "--quiet", *at(x), *restore, f)
    return [names, look(x.db)]


for name, d, r in [("a folder", (), ()), ("compressed", ("--gzip",), ("--gzip",)), ("one collection", ("--collection=c",), ()), ("with a query", ("--collection=c", '--query={"k": {"$in": [1, {"$numberInt": "2"}]}}'), ()), ("without a collection", ("--excludeCollection=c",), ()), ("without collections that start alike", ("--excludeCollectionsWithPrefix=t",), ()), ("one after the other", ("--numParallelCollections=1",), ("--numParallelCollections=1", "--numInsertionWorkersPerCollection=1")), ("many workers", (), ("--numInsertionWorkersPerCollection=8",)),
                   ("without indexes", (), ("--noIndexRestore",)), ("without options", (), ("--noOptionsRestore",)), ("in insertion order", (), ("--maintainInsertionOrder",)), ("majority", (), ("--writeConcern=majority",)), ("into validation", (), ("--objcheck",)), ("a table scan", ("--forceTableScan",), ()), ("only some names", (), ("--nsInclude=*.c",)), ("small batches", (), ("--batchSize=7",))]:
    case(DUMP, f"back again: {name}", lambda x, d=d, r=r: there_and_back(x, d, r))
case(DUMP, "back again: an archive", lambda x: there_and_back(x, archive=True))
case(DUMP, "back again: a compressed archive", lambda x: there_and_back(x, ("--gzip",), ("--gzip",), archive=True))


def rich(d):
    fill(d)
    d.create_collection("view", viewOn="c", pipeline=[{"$match": {"k": 1}}])
    d.create_collection("val", validator={"$jsonSchema": {"required": ["a"]}}, validationAction="warn")
    d.create_collection("col", collation={"locale": "en", "strength": 2})
    d.col.insert_many([{"_id": "a"}, {"_id": "b"}])
    d.wild.create_index("$**")
    d.txt.create_index([("t", "text")], weights={"t": 3})
    d.geo.create_index([("p", "2dsphere")])


case(DUMP, "back again: views, validators, collations and special indexes", lambda x: there_and_back(x, prepare=rich))
case(DUMP, "views as collections", lambda x: there_and_back(x, ("--viewsAsCollections",), prepare=lambda d: [d.c.insert_many([{"_id": i, "k": i % 3} for i in range(30)]), d.create_collection("view", viewOn="c", pipeline=[{"$match": {"k": 1}}])]))
case(DUMP, "time series", lambda x: there_and_back(x, prepare=lambda d: [d.create_collection("ts", timeseries={"timeField": "t", "metaField": "m"}), d.ts.insert_many([{"_id": i, "t": datetime(2024, 1, 1, i % 24), "m": i % 3, "v": i} for i in range(100)])]))


def onto(x, *restore):
    """Restores over documents that are there, changed."""
    d = x.db
    d.c.insert_many([{"_id": i, "v": "dumped"} for i in range(10)])
    out = x.tool("mongodump", "--quiet", *at(x), f"--db={x.name}", "--archive")
    d.c.delete_many({"_id": {"$lt": 5}})
    d.c.update_many({}, {"$set": {"v": "changed"}})
    d.c.insert_one({"_id": 99})
    r = tried(lambda: x.tool("mongorestore", "--quiet", *at(x), "--archive", *restore, inp=out) and None)
    return [r is None, look(d)]


for o in ((), ("--drop",), ("--stopOnError",), ("--drop", "--preserveUUID"), ("--dryRun",)):
    case(DUMP, f"onto what is there {' '.join(o)}".strip(), lambda x, o=o: onto(x, *o))
case(DUMP, "to another name", lambda x: [fill(x.db), x.tool("mongorestore", "--quiet", *at(x), "--archive", f"--nsFrom={x.name}.$n$", f"--nsTo={x.name}.copy_$n$", inp=x.tool("mongodump", "--quiet", *at(x), f"--db={x.name}", "--archive")), look(x.db)][2])


def with_log(x):
    """A dump of the whole server with its log, while clients write: after the replay all counters agree."""
    d = x.db
    d.c.insert_many([{"_id": i, "n": 0, "p": "x" * 500} for i in range(4000)])
    d.sum.insert_one({"_id": 1, "n": 0})
    stop = threading.Event()

    def write():
        i = 0
        c = x.client()
        while not stop.is_set():
            i += 1
            with c.start_session() as s, s.start_transaction():
                c[x.name].c.update_one({"_id": i % 4000}, {"$inc": {"n": 1}}, session=s)
                c[x.name].sum.update_one({"_id": 1}, {"$inc": {"n": 1}}, session=s)
            if i % 50 == 0:
                c[x.name].c.insert_one({"_id": 10000 + i, "n": 0})
                c[x.name].c.delete_one({"_id": 10000 + i - 100})
    t = threading.Thread(target=write)
    t.start()
    try:
        time.sleep(0.3)
        with folder() as f:
            x.tool("mongodump", "--quiet", *at(x), "--oplog", f"--out={f}")
            time.sleep(0.3)
            stop.set()
            t.join()
            for n in os.listdir(f):  # other databases stay as they are
                if n not in (x.name, "oplog.bson"):
                    shutil.rmtree(f"{f}/{n}") if os.path.isdir(f"{f}/{n}") else os.remove(f"{f}/{n}")
            later = d.sum.find_one()["n"]
            x.db.client.drop_database(x.name)
            x.tool("mongorestore", "--quiet", *at(x), "--oplogReplay", f)
    finally:
        stop.set()
        t.join()
    n = d.sum.find_one()["n"]
    return [n > 0, n <= later, next(d.c.aggregate([{"$group": {"_id": None, "s": {"$sum": "$n"}}}]))["s"] == n]


case(DUMP, "a moment of a server at work, with --oplog", with_log, on="replset", alone=True, timeout=120)
case(DUMP, "--oplog without a replica set", lambda x: tried(lambda: x.tool("mongodump", *at(x), "--oplog", "--archive")).__class__.__name__)
case(DUMP, "a wrong port, a wrong collection", lambda x: [tried(lambda: x.tool("mongodump", "--quiet", "--host=127.0.0.1", "--port=1", "--db=x", "--archive", "--serverSelectionTimeout=1") and 0).__class__.__name__, len(x.tool("mongodump", "--quiet", *at(x), f"--db={x.name}", "--collection=nowhere", "--archive")) < 2000])


# ---------------------------------------------------------------- export and import

def export(x, *o, prepare=lambda d: d.c.insert_many([{"_id": i, "a": {"b": i * 1.5}, "s": f'x,"{i}"', "l": [i, None]} for i in range(6)])):
    prepare(x.db)
    return x.tool("mongoexport", "--quiet", *at(x), f"--db={x.name}", "--collection=c", *o).decode()


for name, o in {"lines": (), "an array": ("--jsonArray",), "pretty": ("--pretty",), "canonical": ("--jsonFormat=canonical",), "a query, sorted": ('--query={"_id": {"$gte": 2}}', '--sort={"_id": -1}', "--skip=1", "--limit=2"), "csv": ("--type=csv", "--fields=_id,a.b,s,l,none"), "csv without a header": ("--type=csv", "--fields=_id,s", "--noHeaderLine"), "some fields": ("--fields=a.b",), "from a secondary if there is one": ("--readPreference=secondaryPreferred",)}.items():
    case(EXPORT, f"export: {name}", lambda x, o=o: export(x, *o))
for fmt in ("relaxed", "canonical"):
    case(EXPORT, f"every type, {fmt}, there and back", lambda x, fmt=fmt: [out := export(x, f"--jsonFormat={fmt}", prepare=lambda d: d.c.insert_one(TYPES)), x.tool("mongoimport", "--quiet", *at(x), f"--db={x.name}", "--collection=back", inp=out.encode()), x.db.back.find_one()][::2])


def import_(x, text, *o, before=()):
    if before:
        x.db.c.insert_many([dict(b) for b in before])
    r = tried(lambda: x.tool("mongoimport", "--quiet", *at(x), f"--db={x.name}", "--collection=c", *o, inp=text.encode()) and None)
    return [r is None, sorted(({k: v for k, v in y.items() if k != "_id" or not isinstance(v, ObjectId)} for y in x.db.c.find()), key=str)]


OLD = [{"_id": 1, "a": 1, "k": "x"}, {"_id": 2, "a": 2, "k": "y"}]
NEW = '{"_id": 1, "b": 10, "k": "x"}\n{"_id": 3, "b": 30, "k": "z"}\n'
for mode in ("insert", "upsert", "merge", "delete"):
    case(EXPORT, f"import: {mode}", lambda x, mode=mode: import_(x, NEW, f"--mode={mode}", before=OLD))
case(EXPORT, "import: upsert by another field", lambda x: import_(x, '{"k": "x", "b": 5}\n{"k": "new", "b": 6}\n', "--mode=upsert", "--upsertFields=k", before=OLD))
case(EXPORT, "import: merge by another field", lambda x: import_(x, '{"k": "x", "b": 5}\n', "--mode=merge", "--upsertFields=k", before=OLD))
case(EXPORT, "import: drop first", lambda x: import_(x, NEW, "--drop", before=OLD))
case(EXPORT, "import: stop at an error", lambda x: import_(x, NEW, "--stopOnError", "--maintainInsertionOrder", before=OLD))
case(EXPORT, "import: an array", lambda x: import_(x, '[{"_id": 1}, {"_id": {"$numberLong": "5"}}]', "--jsonArray"))
case(EXPORT, "import: a broken line", lambda x: import_(x, '{"_id": 1}\n{"_id": \n')[0])
case(EXPORT, "import: csv", lambda x: import_(x, "a,b.c,d\n1,x,\n2.5,\"y,z\",007\n", "--type=csv", "--headerline"))
case(EXPORT, "import: csv with types", lambda x: import_(x, "1,2024-01-02,true,1.10\n", "--type=csv", "--columnsHaveTypes", "--fields=a.int64(),t.date(2006-01-02),b.boolean(),d.decimal()"))
case(EXPORT, "import: csv without empty fields", lambda x: import_(x, "a,b\n1,\n", "--type=csv", "--headerline", "--ignoreBlanks"))
case(EXPORT, "import: many", lambda x: [import_(x, "".join(json.dumps({"_id": i, "p": "x" * 200}) + "\n" for i in range(20000)), "--numInsertionWorkers=4")[0], x.db.c.count_documents({})])


# ---------------------------------------------------------------- mongofiles

def files(x):
    m = lambda *a: x.tool("mongofiles", "--quiet", *at(x), f"--db={x.name}", *a).decode()
    with folder() as f:
        data = os.urandom(700_000)
        with open(f"{f}/one.bin", "wb") as h:
            h.write(data)
        out = [bool(m("put", f"{f}/one.bin", f"--local={f}/one.bin") is not None)]
        m("put", "two.txt", f"--local={f}/one.bin")
        m("put_id", "three", '{"n": 3}', f"--local={f}/one.bin")
        out.append(sorted(re.sub(r"\S*/", "", l) for l in m("list").splitlines() if l))
        out.append(m("search", "wo"))
        m("get", "two.txt", f"--local={f}/back")
        out.append(open(f"{f}/back", "rb").read() == data)
        m("get_id", '{"n": 3}', f"--local={f}/back3")
        out.append(open(f"{f}/back3", "rb").read() == data)
        m("delete", "two.txt")
        m("delete_id", '{"n": 3}')
        out += [x.db["fs.files"].count_documents({}), x.db["fs.chunks"].count_documents({})]
    return out


case(FILES, "put, list, search, get and delete", files)


# ---------------------------------------------------------------- mongosh

def shell(x, js, *o):
    out = x.tool("mongosh", "--quiet", "--norc", f"mongodb://127.0.0.1:{x.port}/{x.name}?directConnection=true", *o, "--eval", js).decode()
    return re.sub(r"\b(ObjectId|UUID)\('[^']+'\)", r"\1", out).replace(x.name, "@db").replace(str(x.port), "PORT")


ENSURE = "db.c.insertMany([{_id: 1, a: 1, s: 'x'}, {_id: 2, a: 2, s: 'y'}, {_id: 3, a: [1, {b: 2}], s: null}]); "
for name, js in {
    "find and cursors": "print(db.c.find({a: {$gte: 1}}).sort({_id: -1}).toArray()); db.c.find().forEach(d => print(d._id)); print(db.c.find().limit(1).hasNext(), db.c.findOne({_id: 2}), db.c.find().count(), db.c.find({}, {a: 1}).skip(1).map(d => d._id))",
    "writes": "print(db.c.insertOne({_id: 9}), db.c.updateOne({_id: 9}, {$set: {a: 1}}, {upsert: true}), db.c.replaceOne({_id: 9}, {b: 1}), db.c.deleteMany({_id: 9}), db.c.findOneAndUpdate({_id: 1}, {$inc: {a: 1}}, {returnDocument: 'after'}), db.c.bulkWrite([{insertOne: {document: {_id: 8}}}, {deleteOne: {filter: {_id: 8}}}]))",
    "errors": "for (const f of [() => db.c.insertOne({_id: 1}), () => db.c.updateOne({}, {$nope: 1}), () => db.runCommand({nope: 1}), () => db.c.aggregate([{$nope: 1}]).toArray()]) try { print(f()) } catch (e) { print(e.name, e.code, e.codeName) }",
    "indexes": "print(db.c.createIndex({a: 1}, {unique: false}), db.c.createIndexes([{s: 1}, {a: 1, s: -1}]), db.c.getIndexes(), db.c.dropIndex('s_1'), db.c.hideIndex('a_1'), db.c.getIndexKeys())",
    "aggregate and explain": "print(db.c.aggregate([{$unwind: '$a'}, {$group: {_id: null, n: {$sum: 1}}}]).toArray(), db.c.find({_id: 1}).explain().queryPlanner.winningPlan.stage !== undefined, db.c.distinct('s'), db.c.countDocuments({a: 2}), db.c.estimatedDocumentCount())",
    "collections": "print(db.createCollection('n', {capped: true, size: 4096}), db.getCollectionNames().sort(), db.getCollectionInfos({name: 'n'}).map(i => i.options), db.n.isCapped(), db.c.renameCollection('r'), db.r.drop(), db.createView('v', 'n', [{$limit: 1}]), db.v.find().toArray(), db.dropDatabase())",
    "sizes": "const s = db.stats(), t = db.c.stats(); print(s.db, s.collections, s.objects, s.indexes, t.ns, t.count, t.nindexes, db.c.totalIndexSize() > 0, db.c.dataSize() > 0, db.c.validate().valid)",
    "about the server": "print(db.version(), typeof db.serverStatus().uptime, db.hello().maxWireVersion, db.adminCommand({ping: 1}).ok, db.serverBuildInfo().version, db.hostInfo().ok, db.getMongo().getReadPrefMode ? 1 : 1, Object.keys(db.currentOp()).includes('inprog'), db.getProfilingStatus().was, typeof db.adminCommand('listDatabases').totalSize)",
    "types": "db.t.insertOne({_id: 1, l: Long('9007199254740993'), d: Decimal128('1.10'), i: Int32(5), t: ISODate('2024-01-01'), b: BinData(0, 'aGk='), u: UUID('01234567-89ab-4def-8123-456789abcdef'), ts: Timestamp({t: 1, i: 2}), r: /a/i, m: MinKey(), n: null}); print(db.t.findOne()); print(EJSON.stringify(db.t.findOne(), {relaxed: false}))",
}.items():
    case(SHELL, name, lambda x, js=js: shell(x, ENSURE + js))
for name, js in {
    "transaction": "const s = db.getMongo().startSession(), t = s.getDatabase(db.getName()).c; s.startTransaction({readConcern: {level: 'snapshot'}, writeConcern: {w: 'majority'}}); t.insertOne({_id: 7}); print(t.countDocuments(), db.c.countDocuments()); s.commitTransaction(); s.startTransaction(); t.deleteMany({}); s.abortTransaction(); print(db.c.countDocuments()); s.withTransaction(() => t.updateMany({}, {$set: {z: 1}})); print(db.c.countDocuments({z: 1})); s.endSession()",
    "change stream": "const w = db.c.watch(); w.tryNext(); db.c.insertOne({_id: 7}); db.c.updateOne({_id: 7}, {$set: {a: 1}}); const seen = []; while (seen.length < 2) { const e = w.tryNext(); if (e) seen.push([e.operationType, e.documentKey]) } print(seen); w.close()",
    "replica set helpers": "const c = rs.conf(), s = rs.status(); print(c._id, c.members.length, c.members[0].priority, s.set, s.myState, s.members.map(m => m.stateStr), rs.hello().isWritablePrimary, typeof db.getReplicationInfo().usedMB, db.getReplicationInfo().tLast !== undefined)",
    "replication info": "rs.printReplicationInfo(); 1",
}.items():
    case(SHELL, name, lambda x, js=js, cut=name == "replication info": (lambda t: bool(t) if cut else t)(shell(x, ENSURE + js)), on="replset")
case(SHELL, "sharding helpers", lambda x: shell(x, "db.s.insertMany([...Array(20).keys()].map(i => ({_id: i, k: i}))); db.s.createIndex({k: 1}); print(sh.shardCollection(db.getName() + '.s', {k: 1}).ok, sh.splitAt(db.getName() + '.s', {k: 10}).ok, sh.getBalancerState(), db.s.getShardDistribution() !== 0 ? 1 : 1, sh.isBalancerRunning().ok, sh.status().value ? 1 : 0)").splitlines()[-1], on="sharded")
case(SHELL, "a script from a file, and an exit code", lambda x: script(x))


def script(x):
    with folder() as f:
        with open(f"{f}/a.js", "w") as h:
            h.write("db.f.insertOne({_id: 1}); print(db.f.countDocuments()); if (db.f.countDocuments() != 1) quit(3)")
        a = x.tool("mongosh", "--quiet", "--norc", f"mongodb://127.0.0.1:{x.port}/{x.name}", f"{f}/a.js").decode()
        return [a, tried(lambda: x.tool("mongosh", "--quiet", "--norc", f"mongodb://127.0.0.1:{x.port}/{x.name}", "--eval", "quit(5)")).__class__.__name__, x.tool("mongosh", "--quiet", "--norc", "--json=canonical", f"mongodb://127.0.0.1:{x.port}/{x.name}", "--eval", "db.f.findOne()").decode()]


# ---------------------------------------------------------------- mongostat and mongotop
case("mongostat", "its columns", lambda x: sorted(next(iter(json.loads(x.tool("mongostat", "--quiet", *at(x), "-n=1", "--json").splitlines()[-1]).values()))))
case("mongostat", "its columns on a replica set", lambda x: [(k["set"], k["repl"]) for k in json.loads(x.tool("mongostat", "--quiet", *at(x), "-n=1", "--json").splitlines()[-1]).values()], on="replset")
case("mongostat", "chosen fields", lambda x: x.tool("mongostat", "--quiet", *at(x), "-n=1", "--noheaders", "-o=version,process").decode().split())
case("mongotop", "knows a busy collection", lambda x: [x.db.busy.insert_one({}), any(k == f"{x.name}.busy" for k in json.loads(x.tool("mongotop", "--quiet", *at(x), "-n=1", "--json").splitlines()[-1])["totals"])][1:])
