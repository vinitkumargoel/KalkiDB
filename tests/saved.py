"""Indexes saved on disk must say what indexes built from the documents say. Random collections and indexes of every kind are
changed, the server is stopped or killed, the saved files (*.idx) are left alone, damaged, cut, swapped or replaced by older ones,
and now and then all data goes back to an earlier copy that keeps the newer files. After each start every index is read from end to
end, and must list the same documents in the same order as in a copy of the data that has no saved files. That goes for the ordered
index on _id, too, which is made when it is first needed, and saved as long as somebody needs it between a start and a stop.
usage: saved.py <server binary> <port> [seconds] [seed]
Uses this port and the next. Build the server with --features tiny-segments: then small collections are saved too, and often."""
import atexit, datetime, os, random, shutil, signal, subprocess, sys, tempfile, time
import pymongo
from bson import ObjectId, Decimal128
from bson.son import SON

binary, port = sys.argv[1], int(sys.argv[2])
secs, seed = float(sys.argv[3]) if len(sys.argv) > 3 else 60, int(sys.argv[4]) if len(sys.argv) > 4 else 1
R = random.Random(seed)
root = tempfile.mkdtemp(prefix="saved")
data, plain, old = root + "/data", root + "/plain", root + "/old"
stats = dict(starts=0, used=0, unused=0, spoiled=0, back=0, indexes=0, by_id=0)
FRENCH = {"locale": "fr", "strength": 1}
KINDS = [
    ([("a", 1)], {}), ([("b", -1)], {}), ([("a", 1), ("b", -1)], {}), ([("l", 1)], {}), ([("l.x", 1), ("a", 1)], {}), ([("o.p", 1)], {"sparse": True}),
    ([("s", 1)], {"collation": FRENCH}), ([("s", "text")], {}), ([("a", "hashed")], {}), ([("$**", 1)], {}), ([("o.$**", 1)], {}),
    ([("b", 1)], {"partialFilterExpression": {"a": {"$gt": 50}}}), ([("u", 1)], {"unique": True, "sparse": True}), ([("d", 1)], {"expireAfterSeconds": 10**8}),
    ([("at", "2dsphere")], {}), ([("p", "2d")], {}), ([("s", 1), ("l", 1)], {}),
    ([("s", "text"), ("b", 1)], {"weights": {"t.s": 3}, "partialFilterExpression": {"b": {"$gt": 20}}}), ([("at", "2dsphere"), ("b", 1)], {"partialFilterExpression": {"o.q": {"$gt": 1}}}),
]
# what random documents may run into: a unique index, arrays where an index allows none, and the like
FINE = (2, 9, 14, 20, 26, 28, 67, 72, 171, 510, 11000, 13068, 16755, 16766, 17280)
used = 0

def start(d, p):
    log = open(f"{d}.log", "a")
    s = subprocess.Popen([binary, "--port", str(p), "--dbpath", d, "--dashboard", "off"], stdout=log, stderr=log)
    c = pymongo.MongoClient("127.0.0.1", p, serverSelectionTimeoutMS=20000, directConnection=True, retryReads=False)
    try: c.admin.command("ping")
    except Exception: fail("does not start: " + open(f"{d}.log").read()[-600:])
    return s, c

def fail(why):
    sys.exit(f"seed {seed}: {why}; files in {root}")

def value():
    k = R.random()
    if k < .5: return R.randrange(100)
    return R.choice([None, True, R.random() * 100, "x" * R.choice([1, 9, 2000]), R.randrange(2**60), Decimal128(str(R.randrange(99)) + ".50"), {"x": R.randrange(9)}, [], [R.randrange(9) for _ in range(3)], ObjectId()])

def doc():
    global used
    used += 1
    d = {"u": used, "a": value(), "b": R.randrange(100), "s": " ".join(R.choice(["été", "Ete", "cote", "Côté", "the", "running", "zebra"]) for _ in range(R.randrange(1, 5))),
         "l": [{"x": R.randrange(20)} for _ in range(R.randrange(4))], "o": {"p": value(), "q": R.randrange(5)}, "d": datetime.datetime(2026, 1, 1) + datetime.timedelta(seconds=R.randrange(10**6)),
         "at": [R.random() * 90, R.random() * 80], "p": [R.random() * 90, R.random() * 80], "fill": "f" * R.choice([0, 100, 3000])}
    for k in R.sample(sorted(d), R.randrange(4)): del d[k]
    if R.random() < .7: d["_id"] = R.choice([used, f"id{used}", float(used) + .5])
    return d

def change(c, few):
    """Changes a collection at random. `few`: only documents that are there, which is the hardest to notice for a server that trusts an old file."""
    d = c.t
    name = f"c{R.randrange(4)}"
    names = d.list_collection_names()
    if name not in names:
        kind = R.random()
        if kind < .2: d.create_collection(name, capped=True, size=300_000, max=R.choice([50, 400]))
        elif kind < .35: d.create_collection(name, collation=FRENCH)
        else: d.create_collection(name)
        for keys, o in R.sample(KINDS, R.randrange(5)): index(d[name], keys, o)
        d[name].insert_many([doc() for _ in range(R.choice([10, 60, 800]))], ordered=False)
    b = d[name]
    k = R.uniform(.35, .55) if few else R.random()
    if k < .35: b.insert_many([doc() for _ in range(R.choice([1, 5, 200]))], ordered=False)
    elif k < .55: b.update_many({"b": {"$gte": (x := R.randrange(100)), "$lt": x + R.choice([1, 20])}}, R.choice([{"$inc": {"b": 1}}, {"$set": {"a": value()}}, {"$push": {"l": {"x": 5}}}, {"$unset": {"s": 1}}, {"$set": {"s": "été"}},
        {"$inc": {"views": 1}}, {"$set": {"language": R.choice(["french", "none"])}}, {"$unset": {"language": 1}}, {"$set": {"t": {"language": R.choice(["french", "english"]), "s": "the running cote"}}}, {"$set": {"t.language": "none"}}, {"$rename": {"s": "t.s"}},
        {"$set": {"at": [R.random() * 90, R.random() * 80]}}, {"$set": {"p.0": R.random() * 90}}, {"$inc": {"o.q": 1}}, [{"$set": {"s": {"$ifNull": ["$t.s", "zebra"]}, "at": "$p"}}]]))
    elif k < .7: b.delete_many({"b": {"$gte": (x := R.randrange(100)), "$lt": x + R.choice([1, 20, 60])}})
    elif k < .8: index(b, *R.choice(KINDS))
    elif k < .86:
        have = [i for i in b.index_information() if i != "_id_"]
        if have: b.drop_index(R.choice(have))
    elif k < .89:
        for i, x in b.index_information().items():
            if i != "_id_" and R.random() < .5: d.command("collMod", name, index={"name": i, "hidden": R.random() < .5})
    elif k < .92:
        to = f"c{R.randrange(4)}"
        if to != name: b.rename(to, dropTarget=True)
    elif k < .94: b.drop()
    elif k < .96: d.command("reIndex", name)
    elif k < .98: d.command("convertToCapped", name, size=300_000)
    else: b.delete_many({})

def index(b, keys, o):
    try: b.create_index(keys, **o)
    except pymongo.errors.OperationFailure as e:
        if e.code not in (85, 86, *FINE): raise  # it can't be made on this data, or there is one like it

def state(c):
    """All that indexes say."""
    out = {}
    for name in sorted(c.t.list_collection_names()):
        if name.startswith("system."): continue
        b = c.t[name]
        docs = list(b.find())
        out[name, "documents"] = [repr(x) for x in docs]
        if R.random() < .8:
            some = [x["_id"] for x in R.sample(docs, min(len(docs), 3))]
            out[name, "_id"] = [repr(x["_id"]) for x in b.find(hint="_id_").sort("_id", R.choice([1, -1]))], [[repr(x["_id"]) for x in b.find({"_id": {o: i}}).sort("_id", 1)] for i in some for o in ("$gt", "$lte")]
        for i, x in b.index_information().items():
            stats["indexes"] += 1
            o = {"collation": x["collation"]} if "collation" in x else {}
            kind = [v for _, v in x["key"]]
            show, only = [repr(x["key"]), x.get("hidden")], dict(x.get("partialFilterExpression", {}))
            if x.get("hidden"): pass
            elif "text" in kind: show += [[repr(y["_id"]) for y in b.find({"$text": {"$search": w}, **only})] for w in ("zebra", "ete", "run")]
            elif "2dsphere" in kind or "2d" in kind: show += [repr(y["_id"]) for y in b.find({x["key"][0][0]: {"$geoWithin": {"$center": [[45, 40], 30]}}, **only}, hint=i)]
            elif "$**" in x["key"][0][0]: show += [repr(y["_id"]) for f in ("o.p", "o.q") for y in b.find({f: {"$gt": 1}}, hint=i)]
            elif "hashed" in kind: show += [repr(y["_id"]) for v in range(100) for y in b.find({"a": v}, hint=i)]
            else:
                q = x.get("partialFilterExpression", {"u": {"$exists": True}} if i == "u_1" else {"o.p": {"$exists": True}} if i == "o.p_1" else {})
                show += [repr(y["_id"]) for y in b.find(q, hint=i, **o)]
            out[name, i] = show
        for x in R.sample(docs, min(len(docs), 20)):
            if repr(b.find_one({"_id": x["_id"]})) != repr(x): fail(f"{name} doesn't find the _id {x['_id']}")
        v = c.t.command("validate", name, full=True)
        if not v["valid"]: fail(f"{name} is not valid: {v}")
    return out

def ordered(c):
    """How many collections have the ordered index on _id in memory, before anybody asked for it: that shows in the size."""
    return {n: c.t.command("collStats", n)["indexSizes"]["_id_"] for n in c.t.list_collection_names() if not n.startswith("system.")}

def saved(): return {f: os.stat(f"{data}/{f}").st_ino for f in os.listdir(data) if f.endswith(".idx")}

def spoil():
    """Does something to the saved files that must not matter."""
    names = list(saved())
    k = R.random()
    if k < .5 or not names: return
    stats["spoiled"] += 1
    f = f"{data}/{R.choice(names)}"
    b = bytearray(open(f, "rb").read())
    if k < .6: b = b[:R.randrange(len(b))]
    elif k < .75 and b:
        at = R.choice([R.randrange(len(b)), R.randrange(min(len(b), 200))])
        b[at] ^= 1 << R.randrange(8)
    elif k < .8 and b:
        at = R.randrange(len(b)); b[at:at + 4096] = bytes(len(b[at:at + 4096]))
    elif k < .85: b = bytearray(open(f"{data}/{R.choice(names)}", "rb").read())
    elif k < .9: b += os.urandom(R.randrange(1, 5000))
    elif os.path.exists(old):
        for x in os.listdir(old):
            if x.endswith(".idx"): shutil.copy(f"{old}/{x}", data)
        return
    os.remove(f)
    open(f, "wb").write(b)

running = []
atexit.register(lambda: [s.kill() for s in running])
os.mkdir(data)

def lost_changes():
    """Changes that a file knows are gone from the data, while the older versions of those documents are as they were. A power cut or a rollback
    does that, too. Nothing about those documents may come from the file."""
    def run(f):
        s, c = start(data, port); running.append(s); f(c.t.lost); c.close(); s.send_signal(signal.SIGTERM); s.wait(); running.remove(s)
    run(lambda b: (b.create_index("a"), b.insert_many([{"_id": i, "a": i, "fill": "f" * 3000} for i in range(1000)]), list(b.find().sort("_id", 1))))
    shutil.copytree(data, old)
    run(lambda b: b.update_many({"_id": {"$gte": 100, "$lt": 200}}, {"$inc": {"a": 5000}}) and b.delete_many({"_id": {"$gte": 300, "$lt": 400}}) and b.insert_many([{"_id": i, "a": i} for i in range(2000, 2050)]))
    late = {f: open(f"{data}/{f}", "rb").read() for f in saved()}
    if not late: fail("nothing was saved")
    shutil.rmtree(data); shutil.copytree(old, data)
    for f, b in late.items(): open(f"{data}/{f}", "wb").write(b)
    def look(b):
        if [x["_id"] for x in b.find().sort("_id", 1)] != list(range(1000)): fail("the index on _id has entries of changes that are gone")
        if [x["_id"] for x in b.find(hint="a_1")] != list(range(1000)) or not b.database.command("validate", "lost", full=True)["valid"]: fail("an index has entries of changes that are gone")
    run(look)
    for x in (data, old): shutil.rmtree(x)
    os.mkdir(data)

def by_id():
    """Every kind of collection has its ordered index on _id again after a start, and after changes that its file knows nothing of."""
    kinds = {"plain": {}, "french": {"collation": FRENCH}, "capped": {"capped": True, "size": 200_000}, "clustered": {"clusteredIndex": {"key": {"_id": 1}, "unique": True}}, "series": {"timeseries": {"timeField": "d", "metaField": "a"}}}
    day, n = datetime.datetime(2026, 1, 1), 0
    def add(c, many):
        nonlocal n
        for k in kinds: c.t[k].insert_many([{"_id": R.choice([i, f"É{i}", f"e{i}", ObjectId()]), "a": i % 7, "d": day + datetime.timedelta(minutes=i), "fill": "f" * 300} for i in range(n, n + many)])
        n += many
    def look(c): return {k: [[repr(x["_id"]) for x in c.t[k].find(q).sort("_id", o)] for q in ({}, {"_id": {"$gt": "e3"}}) for o in (1, -1)] for k in kinds}
    s, c = start(data, port); running.append(s)
    for k, o in kinds.items(): c.t.create_collection(k, **o)
    add(c, 1000)
    for how in (signal.SIGTERM, signal.SIGKILL, signal.SIGTERM):
        was = look(c); has = ordered(c)
        if how == signal.SIGTERM: c.close(); s.send_signal(how); s.wait(); running.remove(s)
        else:
            time.sleep(2.5); add(c, 100)
            for k in kinds:
                if k not in ("capped", "series"): c.t[k].delete_many({"a": 3})
            was = look(c); has = ordered(c); s.kill(); s.wait(); running.remove(s)
        shutil.rmtree(plain, ignore_errors=True); shutil.copytree(data, plain)
        for f in saved(): os.remove(f"{plain}/{f}")
        s, c = start(data, port); running.append(s)
        s2, c2 = start(plain, port + 1); running.append(s2)
        a, b = ordered(c), ordered(c2)
        for k in kinds:
            if a[k] < 1.5 * b[k]: fail(f"the index on _id of {k} was not loaded: {a}, {b} without it, {has} before")
        now, other = look(c), look(c2)
        for k in kinds:
            if now[k] != was[k] or now[k] != other[k]: fail(f"{k} has another order after a start")
        c2.close(); s2.kill(); s2.wait(); running.remove(s2)
    # what nobody needed between a start and a stop is not saved again
    for n in range(2):
        c.close(); s.send_signal(signal.SIGTERM); s.wait(); running.remove(s)
        s, c = start(data, port); running.append(s)
        a = ordered(c)
        for k in kinds:
            if (a[k] > 1.5 * b[k]) != (n == 0 or k == "plain"): fail(f"the index on _id of {k} is there or not, against what was asked for: {a}, {b} without it")
        c.t.plain.find_one({"_id": {"$gt": "e3"}}, sort=[("_id", 1)])
    c.close(); s.kill(); s.wait(); running.remove(s)
    for x in (data, plain): shutil.rmtree(x)
    os.mkdir(data)

lost_changes()
by_id()
begin = time.time()
while time.time() - begin < secs:
    if R.random() < .15:
        shutil.rmtree(old, ignore_errors=True); shutil.copytree(data, old)
    elif R.random() < .2 and os.path.exists(old):  # an earlier state of the data comes back, with files saved later
        stats["back"] += 1
        late = {f: open(f"{data}/{f}", "rb").read() for f in saved()}
        shutil.rmtree(data); shutil.copytree(old, data)
        for f, b in late.items():
            if R.random() < .7: open(f"{data}/{f}", "wb").write(b)
    spoil()
    shutil.rmtree(plain, ignore_errors=True); shutil.copytree(data, plain)
    for f in saved(): os.remove(f"{plain}/{f}")
    was = saved()
    s, c = start(data, port); running = [s]
    now = saved()
    stats["starts"] += 1
    for f, i in was.items(): stats["used" if now.get(f) == i else "unused"] += 1
    s2, c2 = start(plain, port + 1); running.append(s2)
    has, lacks = ordered(c), ordered(c2)
    stats["by_id"] += sum(has[n] > 1.5 * lacks[n] for n in has if n in lacks)
    r = R.getstate(); a = state(c); R.setstate(r); b = state(c2)
    for x in a.keys() | b.keys():
        if a.get(x) != b.get(x): fail(f"{x} differs from what the documents say: {str(a.get(x))[:300]} instead of {str(b.get(x))[:300]}")
    c2.close(); s2.kill(); s2.wait()
    few = R.random() < .5
    for _ in range(R.choice([0, 1, 3, 20])):
        try: change(c, few)
        except pymongo.errors.BulkWriteError as e:
            if any(x["code"] not in FINE for x in e.details["writeErrors"]): raise
        except pymongo.errors.OperationFailure as e:
            if e.code not in FINE: raise
    if R.random() < .3: time.sleep(R.random() * 2.5)  # files are saved while it runs, too
    c.close()
    s.send_signal(R.choice([signal.SIGTERM, signal.SIGKILL])); s.wait(); running = []
print(f"seed {seed}: OK {stats}")
if not stats["used"]: sys.exit("no saved file was ever used")
if not stats["by_id"]: sys.exit("no index on _id was ever loaded")
shutil.rmtree(root)
