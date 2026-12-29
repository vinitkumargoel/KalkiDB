"""Another version of the server opens the same data, and everything must still be there and work: documents of every type, indexes of every
kind, options, users, settings, the oplog, resume tokens and repeated writes. Then the first version opens what the other one has written.
usage: upgrade.py <old binary> <new binary> [port] [alone|set|rolling]     needs pymongo; uses this port and the next 2
       upgrade.py --make <binary> <file.tar.xz>        keeps the data that this version makes, for later versions to be tested with
       upgrade.py --kept <new binary> [port]           opens all that tests/versions/ keeps, which needs no old binary"""
import atexit, datetime, glob, hashlib, json, os, shutil, signal, subprocess, sys, tarfile, tempfile, time, uuid
import pymongo
from bson import Binary, Code, Decimal128, Int64, MaxKey, MinKey, ObjectId, Regex, Timestamp, json_util
from bson.son import SON
from pymongo.errors import OperationFailure, PyMongoError

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.append(f"{HERE}/harness")
from wire import Wire  # noqa: E402
SET = "rs0"
root = tempfile.mkdtemp(prefix="upgrade-")
running, bad = [], []
atexit.register(lambda: ([s.kill() for s in running], shutil.rmtree(root, ignore_errors=True)))
LSID = Binary(uuid.UUID(int=77).bytes, 4)

def check(what, good, more=""):
    print(("ok    " if good else "WRONG ") + what + (f": {str(more)[:1500]}" if more and not good else ""), flush=True)
    if not good: bad.append(what)

class Server:
    def __init__(self, binary, d, port, *args, member=False, sign_in=True):
        self.d, self.port, self.member = d, port, member
        self.log = f"{root}/log{len(running)}"
        key = f"{root}/key"
        if not os.path.exists(key):
            with open(key, "w") as f: f.write("c2FuZHBpcGVyc2FuZHBpcGVy\n")
            os.chmod(key, 0o400)
        more = ["--replSet", SET, "--keyFile", key] if member else ["--auth"]
        self.begun = time.time()
        with open(self.log, "ab") as log:
            self.p = subprocess.Popen([binary, "--port", str(port), "--dbpath", d, "--dashboard", "off", *more, *args], stdout=log, stderr=log,
                                      env={**os.environ, **({} if member else {"KALKIDB_ROOT_USERNAME": "admin", "KALKIDB_ROOT_PASSWORD": "s3cret"})})
        running.append(self.p)
        self.c = self.client()
        end = time.time() + 60
        while True:
            if self.p.poll() is not None: raise RuntimeError(f"does not start: {self.said()}")
            try: self.client(username=None, password=None).admin.command("hello"); break
            except PyMongoError:
                if time.time() > end: raise
        self.took = time.time() - self.begun
    def client(self, **o):
        return pymongo.MongoClient("127.0.0.1", self.port, directConnection=True, serverSelectionTimeoutMS=2000, **{"username": "admin", "password": "s3cret", **o})
    def said(self): return open(self.log, errors="replace").read()[-1500:]
    def ready(self):
        """A set of one, whose name for itself may be of another port: the data moves about in these tests."""
        me = f"127.0.0.1:{self.port}"
        try: conf = self.c.admin.command("replSetGetConfig")["config"]
        except OperationFailure: self.c.admin.command("replSetInitiate", {"_id": SET, "members": [{"_id": 0, "host": me}]})
        else:
            if conf["members"][0]["host"] != me:
                conf["members"][0]["host"] = me; conf["version"] += 1
                self.c.admin.command("replSetReconfig", conf, force=True)
        end = time.time() + 30
        while not self.c.admin.command("hello")["isWritablePrimary"]:
            if time.time() > end: raise RuntimeError(f"no primary: {self.said()}")
            time.sleep(.05)
        self.c.close(); self.c = self.client()
        return self
    def stop(self, how=signal.SIGTERM):
        self.c.close(); self.p.send_signal(how); self.p.wait(60)

# ---- the data
FRENCH = {"locale": "fr", "strength": 1}
DAY = datetime.datetime(2026, 12, 1)
TYPES = [1, Int64(2**60), 1.5, float("inf"), -0.0, Decimal128("1.50"), "text", "é\0ü", "", b"bin", Binary(b"x", 128), LSID, ObjectId("65a000000000000000000001"), True, None, DAY, datetime.datetime(1960, 1, 1),
         Timestamp(7, 8), Regex("^a.*", "i"), Code("f()"), Code("f()", {"a": 1}), MinKey(), MaxKey(), {}, [], {"a": {"b": [1, {"c": None}]}}, [[1], [2, [3]]]]
INDEXES = [([("n", 1)], {}), ([("n", -1), ("s", 1)], {}), ([("l", 1)], {}), ([("l.x", 1), ("n", 1)], {}), ([("s", 1)], {"collation": FRENCH, "name": "french"}), ([("s", "text"), ("w", "text")], {"weights": {"w": 5}, "default_language": "english"}),
           ([("n", "hashed")], {}), ([("o.$**", 1)], {}), ([("u", 1)], {"unique": True, "sparse": True}), ([("n", 1), ("u", 1)], {"partialFilterExpression": {"n": {"$gt": 50}}, "unique": True}), ([("at", "2dsphere")], {}), ([("p", "2d")], {"min": -200, "max": 200}),
           ([("d", 1)], {"expireAfterSeconds": 10**9}), ([("w", 1)], {"hidden": True}), ([("any", 1)], {})]

def doc(i):
    return {"_id": i, "n": i % 100, "s": ["été", "Ete", "cote", "Côté", "running zebra"][i % 5], "w": f"word{i % 7}", "l": [{"x": i % 20}, {"x": i % 3}], "o": {"p": i % 9, "q": {"r": str(i)}}, "u": i, "at": [i % 90, i % 80],
            "p": [i % 90, -(i % 80)], "d": DAY + datetime.timedelta(minutes=i), "any": TYPES[i % len(TYPES)], "fill": "f" * (i * 37 % 900)}

def make(s):
    c, d = s.c, s.c.shop
    d.create_collection("birds", validator={"$jsonSchema": {"required": ["n"], "properties": {"n": {"bsonType": ["int", "long"]}}}}, validationLevel="moderate")
    for keys, o in INDEXES: d.birds.create_index(keys, **o)
    d.birds.insert_many([doc(i) for i in range(12000)]) # enough for its indexes to be saved in a file
    d.birds.update_many({"n": {"$lt": 20}}, {"$inc": {"seen": 1}, "$push": {"l": {"x": 5}}})
    d.birds.delete_many({"n": 33})
    d.types.insert_many([{"_id": f"t{i}", "v": v} for i, v in enumerate(TYPES)] + [{"_id": v} for v in TYPES if not isinstance(v, (list, Regex, Decimal128)) and v is not None])
    d.types.create_index("v")
    d.create_collection("french", collation=FRENCH); d.french.insert_many([{"_id": x} for x in ("cote", "ETE", "zut")]); d.french.create_index("a")
    d.create_collection("capped", capped=True, size=20000, max=50); d.capped.insert_many([{"_id": i, "x": "x" * 100} for i in range(120)])
    d.create_collection("series", timeseries={"timeField": "t", "metaField": "m", "granularity": "minutes"}); d.series.insert_many([{"_id": i, "t": DAY + datetime.timedelta(minutes=i), "m": i % 3, "v": i} for i in range(500)])
    d.create_collection("clustered", clusteredIndex={"key": {"_id": 1}, "unique": True}); d.clustered.insert_many([{"_id": f"k{i}"} for i in range(50)])
    d.create_collection("images", changeStreamPreAndPostImages={"enabled": True}); d.images.insert_one({"_id": 1, "v": 0})
    d.create_collection("view", viewOn="birds", pipeline=[{"$match": {"n": {"$lt": 3}}}, {"$lookup": {"from": "types", "localField": "n", "foreignField": "_id", "as": "t"}}, {"$project": {"n": 1, "t": 1}}], collation=FRENCH)
    d.create_collection("rules", validator={"$expr": {"$lt": ["$a", "$b"]}}, validationAction="warn"); d.rules.insert_one({"a": 1, "b": 2})
    d.create_collection("empty"); d.big.insert_one({"_id": 1, "b": b"\7" * 15_000_000})
    d.old.insert_many([{"_id": i} for i in range(100)]); d.old.create_index("a"); d.old.rename("renamed")
    d.gone.insert_many([{"_id": i} for i in range(100)]); d.gone.drop()
    c.other["with.dots"].insert_one({"_id": 1})
    d.command("createRole", "reader", privileges=[{"resource": {"db": "shop", "collection": "birds"}, "actions": ["find"]}], roles=[])
    d.command("createUser", "app", pwd="pass", roles=["readWrite"], customData={"team": "x"})
    d.command("createUser", "one", pwd="pass", roles=["reader"], mechanisms=["SCRAM-SHA-1"])
    c.admin.command("setDefaultRWConcern", 1, defaultReadConcern={"level": "majority"}, defaultWriteConcern={"w": 1, "wtimeout": 5000}) if s.member else None
    if s.member:
        with c.start_session() as x, x.start_transaction(): d.birds.insert_one(doc(20000), session=x); d.types.delete_one({"_id": "t0"}, session=x)
        once(s, 1)
        for i in range(3): d.images.update_one({"_id": 1}, {"$inc": {"v": 1}})

def once(s, n):
    """The answer to a write that is sent again and again as the same one. A driver would put its own session into it."""
    w = Wire(s.port, ("admin", "s3cret"))
    try: r = w.run(SON([("findAndModify", "images"), ("query", {"_id": 1}), ("update", {"$inc": {"n": 1}}), ("new", True), ("lsid", {"id": LSID}), ("txnNumber", Int64(n)), ("$db", "shop")]))
    finally: w.close()
    if r.get("ok") != 1: raise RuntimeError(f"a repeated write fails: {r}")
    return r["value"]

def text(x): return json_util.dumps(x, json_options=json_util.CANONICAL_JSON_OPTIONS)
def told(x):
    x = text(x)
    return x if len(x) < 300 else f"{len(x)} {hashlib.sha256(x.encode()).hexdigest()}"

def state(s):
    """All that can be asked of the data, by what was asked."""
    c, out = s.c, {}
    for db in sorted(n for n in c.list_database_names() if n not in ("local", "admin", "config")):
        d = c[db]
        for x in sorted(d.list_collections(), key=lambda x: x["name"]):
            n = x["name"]; b = d[n]; at = f"{db}.{n}"
            if n.startswith("system."): continue
            out[at] = text(x)
            out[at, "documents"] = told(list(b.find().sort("_id", 1) if n != "capped" else b.find()))
            out[at, "count"] = b.count_documents({})
            if x["type"] != "collection": continue
            v = d.command("validate", n, full=True); out[at, "valid"] = v["valid"], v["nrecords"]
            for i, y in b.index_information().items():
                y.pop("ns", None); out[at, i] = text(y)
                kind = [k for _, k in y["key"]]; q = y.get("partialFilterExpression", {"u": {"$exists": True}} if i == "u_1" else {})
                if y.get("hidden"): continue
                if "text" in kind: got = [sorted(z["_id"] for z in b.find({"$text": {"$search": w}})) for w in ("run", "word3 -zebra")]
                elif "2dsphere" in kind or "2d" in kind: got = sorted(z["_id"] for z in b.find({y["key"][0][0]: {"$geoWithin": {"$center": [[20, 10], 15]}}}, hint=i))
                elif "$**" in y["key"][0][0]: got = sorted(z["_id"] for z in b.find({"o.p": 4}, hint=i))
                elif "hashed" in kind: got = sorted(z["_id"] for z in b.find({"n": 7}, hint=i))
                else: got = [z["_id"] for z in b.find(q, {"_id": 1}, hint=i, **({"collation": y["collation"]} if "collation" in y else {}))]
                out[at, i, "read"] = told(got)
    out["users"] = told(sorted(c.admin.command({"usersInfo": {"forAllDBs": True}, "showCredentials": True, "showCustomData": True})["users"], key=lambda u: u["_id"]))
    out["roles"] = told(c.shop.command({"rolesInfo": 1, "showPrivileges": True})["roles"])
    if s.member: out["defaults"] = text({k: v for k, v in c.admin.command("getDefaultRWConcern").items() if k.startswith("default") and "Source" not in k})
    return out

def differ(a, b): return [(k, a.get(k), b.get(k)) for k in sorted(set(a) | set(b), key=str) if a.get(k) != b.get(k)]

def works(s, who, n):
    """What an application does with it: signs in, writes, is refused what it may not do."""
    d = s.client(username="app", password="pass", authSource="shop").shop
    d.birds.insert_one(doc(30000 + n)); d.birds.update_one({"_id": 30000 + n}, {"$set": {"n": 51}}); d.birds.create_index(f"new{n}"); d.create_collection(f"new{n}"); d[f"new{n}"].insert_many([{"_id": i} for i in range(10)])
    def code(f):
        try: f(); return 0
        except OperationFailure as e: return e.code
    check(f"{who}: a unique index still refuses", code(lambda: d.birds.insert_one({"_id": -1, "n": 1, "u": 5})) == 11000)
    check(f"{who}: a validator still refuses", code(lambda: d.birds.insert_one({"_id": -1, "n": "x"})) == 121)
    check(f"{who}: rights still hold", code(lambda: d.client.admin.command("shutdown")) == 13 and code(lambda: s.client(username="one", password="pass", authSource="shop", authMechanism="SCRAM-SHA-1").shop.types.find_one()) == 13)
    check(f"{who}: a wrong password is refused", code(lambda: s.client(username="app", password="no", authSource="shop").shop.birds.find_one()) == 18)
    if s.member:
        with s.c.start_session() as x, x.start_transaction(): s.c.shop.birds.insert_one(doc(40000 + n), session=x); s.c.shop[f"new{n}"].delete_one({"_id": 1}, session=x)
        check(f"{who}: a transaction is there as a whole", d.birds.count_documents({"_id": 40000 + n}) == 1 and d[f"new{n}"].count_documents({}) == 9)

def sync(s, token):
    """The events since a token, up to now."""
    s.c.shop.images.update_one({"_id": 1}, {"$inc": {"v": 1}}); end = s.c.shop.images.find_one({"_id": 1})["v"]; got = []
    with s.c.shop.images.watch(resume_after=token, full_document="required", full_document_before_change="required") as w:
        for e in w:
            if "v" in e["updateDescription"]["updatedFields"]: got.append((e["fullDocumentBeforeChange"]["v"], e["fullDocument"]["v"]))
            if got and got[-1][1] == end: return got

def there_and_back(old, new, port, member):
    what, d = ("a set of one" if member else "a server alone"), f"{root}/{'set' if member else 'alone'}"
    begin = lambda b: (lambda s: s.ready() if member else s)(Server(b, d, port, member=member))
    if member: Server(old, d, port).stop() # makes the first user
    s = begin(old); make(s)
    if member:
        with s.c.shop.images.watch() as w: s.c.shop.images.update_one({"_id": 1}, {"$inc": {"v": 1}}); first = next(w)["_id"]
        v0 = s.c.shop.images.find_one({"_id": 1})["v"]; answer = once(s, 2); oplog = list(s.c.local["oplog.rs"].find({"ns": "shop.birds"}).limit(50))
    was = state(s); n = 0; at_old = was
    s.c.admin.command("createBackup", 1, backupDir=f"{d}-backup-old")
    for binary, name, how in [(new, "new", signal.SIGTERM), (old, "back to the old", signal.SIGTERM), (new, "new after a kill", signal.SIGKILL), (old, "old after a kill", signal.SIGKILL), (new, "new again", signal.SIGKILL)]:
        s.stop(how); who = f"{what}, {name}"
        try: s = begin(binary)
        except Exception as e: check(f"{who}: starts", False, e); return
        now = state(s); check(f"{who}: everything is as it was ({len(now)} answers, start {s.took:.1f} s)", now == was, differ(was, now))
        works(s, who, n); n += 1
        if member:
            got = sync(s, first); check(f"{who}: a change stream goes on where it was", got == [(v, v + 1) for v in range(v0, v0 + n)], got)
            check(f"{who}: a repeated write is not done twice", once(s, 2) == answer, answer)
            check(f"{who}: the oplog says the same", list(s.c.local["oplog.rs"].find({"ns": "shop.birds"}).limit(50)) == oplog)
        was = state(s)
    s.c.admin.command("createBackup", 1, backupDir=f"{d}-backup-new"); s.stop()
    for binary, b, who in [(new, "old", "the new one on a backup of the old one"), (old, "new", "the old one on a backup of the new one")]:
        shutil.copytree(f"{d}-backup-{b}", f"{d}-copy-{b}") # a server on the backup itself would make it another history
        x = Server(binary, f"{d}-copy-{b}", port + 1, member=member); x = x.ready() if member else x
        now = state(x); then = at_old if b == "old" else was; check(f"{what}, {who}: complete", now == then, differ(then, now)); x.stop()
    if member: # a mistake is undone with an old backup and the log of the new version
        s = begin(new); before = state(s); time.sleep(1.1); ts = Timestamp(int(time.time()), 1); time.sleep(1.1); s.c.shop.birds.drop(); s.c.admin.command("createBackup", 1, backupDir=f"{d}-late"); s.stop()
        r = subprocess.run([new, "restore", "--backup", f"{d}-backup-old", "--changes", f"{d}-late", "--before", f"{ts.time}:1", "--dbpath", f"{d}-restored"], capture_output=True, text=True)
        check(f"{what}: restore takes an old backup and new changes", r.returncode == 0, r.stderr)
        if r.returncode == 0: x = Server(new, f"{d}-restored", port + 1, member=True).ready(); now = state(x); check(f"{what}: and brings all back", now == before, differ(before, now)); x.stop()

def rolling(old, new, port):
    """Three members get the new version one by one, while an application writes, and then the old one again."""
    dirs = [f"{root}/m{i}" for i in range(3)]; hosts = [f"127.0.0.1:{port + i}" for i in range(3)]
    def up(b, i): return Server(b, dirs[i], port + i, member=True)
    Server(old, dirs[0], port).stop() # makes the first user
    ms = [up(old, i) for i in range(3)]
    ms[0].c.admin.command("replSetInitiate", {"_id": SET, "members": [{"_id": i, "host": h} for i, h in enumerate(hosts)], "settings": {"electionTimeoutMillis": 1500, "heartbeatIntervalMillis": 300}})
    c = pymongo.MongoClient(hosts, replicaSet=SET, username="admin", password="s3cret", w="majority", serverSelectionTimeoutMS=30000)
    def s():
        end = time.time() + 30
        while time.time() < end:
            for m in ms:
                if m.p.poll() is None and m.client().admin.command("hello")["isWritablePrimary"]: return m
            time.sleep(.1)
        raise RuntimeError("no primary: " + "\n".join(m.said() for m in ms))
    m = s(); m.c.close(); m.c = m.client(); make(m)
    import threading
    sure, stop, errors = [], threading.Event(), []
    def write():
        n = 0
        while not stop.is_set():
            try: c.shop.log.insert_one({"_id": n, "x": "x" * 200}); sure.append(n)
            except PyMongoError as e: errors.append(repr(e))
            n += 1
    t = threading.Thread(target=write); t.start()
    def healthy():
        end = time.time() + 60
        while True:
            try:
                x = c.admin.command("replSetGetStatus")["members"]
                if sorted(y["state"] for y in x) == [1, 2, 2] and max(y["optime"]["ts"].time for y in x) - min(y["optime"]["ts"].time for y in x) < 3: return
            except PyMongoError: pass
            if time.time() > end: raise RuntimeError("not healthy: " + "\n".join(m.said() for m in ms))
            time.sleep(.2)
    for binary, name in [(new, "to the new version"), (old, "back to the old one"), (new, "and to the new one again")]:
        primary = s(); order = [i for i in range(3) if ms[i] is not primary] + [ms.index(primary)]
        for i in order:
            if ms[i] is primary:
                try: ms[i].c.admin.command("replSetStepDown", 10)
                except PyMongoError: pass
            ms[i].stop(); time.sleep(.5); ms[i] = up(binary, i); healthy()
            name_ = c.shop[f"mixed{i}"]; name_.drop(); name_.create_index([("a", 1)], unique=True); name_.insert_many([{"a": k} for k in range(100)])
        check(f"three members {name}, one by one", True)
    stop.set(); t.join(); healthy()
    check(f"three members: all {len(sure)} confirmed writes are there ({len(errors)} refused)", {x["_id"] for x in c.shop.log.find({}, {"_id": 1})} >= set(sure) and len(sure) > 100, errors[:3])
    time.sleep(1); every = []
    for m in ms: m.c.close(); m.c = m.client(readPreference="secondaryPreferred"); every.append(state(m))
    check("three members: all hold the same", every[0] == every[1] == every[2], differ(every[0], every[1]) or differ(every[0], every[2]))
    for m in ms: m.stop()

# ---- data that is kept in tests/versions/, made by each version that people use
KEPT = f"{HERE}/versions"

def keep(binary, file, port):
    """Makes a server's and a set's data, and says what is in them."""
    os.mkdir(f"{root}/kept"); known = {}
    for name, member in ("alone", False), ("set", True):
        d = f"{root}/kept/{name}"
        if member: Server(binary, d, port).stop()
        s = Server(binary, d, port, member=member); s = s.ready() if member else s; make(s)
        if member:
            with s.c.shop.images.watch() as w: s.c.shop.images.update_one({"_id": 1}, {"$inc": {"v": 1}}); known["token"] = next(w)["_id"]
            known["v"] = s.c.shop.images.find_one({"_id": 1})["v"]
        known[name] = {str(k): v for k, v in state(s).items()}
        s.stop(signal.SIGKILL if member else signal.SIGTERM)
    with open(f"{root}/kept/known.json", "w") as f: f.write(text(known))
    with tarfile.open(file, "w:xz") as t: t.add(f"{root}/kept", ".")
    print(f"{file}: {os.path.getsize(file) >> 10} KB")

def kept(new, port):
    files = sorted(glob.glob(f"{KEPT}/*.tar.xz"))
    check("there is data of older versions", files)
    for f in files:
        v = os.path.basename(f)[:-len(".tar.xz")]
        with tarfile.open(f) as t: t.extractall(f"{root}/{v}", filter="data")
        known = json_util.loads(open(f"{root}/{v}/known.json").read())
        for name, member in ("alone", False), ("set", True):
            who = f"data of {v}, {'a set of one' if member else 'a server alone'}"
            try: s = Server(new, f"{root}/{v}/{name}", port, member=member); s = s.ready() if member else s
            except Exception as e: check(f"{who}: starts", False, e); continue
            now = {str(k): x for k, x in json_util.loads(text({str(k): x for k, x in state(s).items()})).items()}
            check(f"{who}: everything is there ({len(now)} answers)", now == known[name], differ(known[name], now))
            works(s, who, 0)
            if member: got = sync(s, known["token"]); check(f"{who}: a change stream goes on where it was", got == [(known["v"], known["v"] + 1)], got)
            was = state(s); s.stop(signal.SIGKILL); s = Server(new, s.d, port, member=member); s = s.ready() if member else s
            now = state(s); check(f"{who}: and after a kill", now == was, differ(was, now)); s.stop()

if __name__ == "__main__":
    a = sys.argv[1:]
    if a[0] == "--make": keep(a[1], a[2], 21700)
    else:
        port = int(a[2]) if len(a) > 2 else 21700
        if a[0] == "--kept": kept(a[1], port)
        else:
            only = a[3] if len(a) > 3 else "alone set rolling"
            if "alone" in only: there_and_back(a[0], a[1], port, False)
            if "set" in only: there_and_back(a[0], a[1], port, True)
            if "rolling" in only: rolling(a[0], a[1], port)
        print(f"{len(bad)} wrong"); sys.exit(bool(bad))
