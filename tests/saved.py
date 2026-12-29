"""Indexes saved on disk must say what indexes built from the documents say. Random collections and indexes of every kind are
changed, the server is stopped or killed, the saved files (*.idx, start) are left alone, damaged, cut, swapped or replaced by older ones,
and now and then all data goes back to an earlier copy that keeps the newer files. After each start every index is read from end to
end, and must list the same documents in the same order as in a copy of the data that has no saved files. The same goes for backups,
which take the saved files along, also while documents and indexes change and the files are replaced.
usage: saved.py <server binary> <port> [seconds] [seed]
Uses this port and the next 2. Build the server with --features tiny-segments: then small collections are saved too, and often."""
import atexit, datetime, os, random, shutil, signal, subprocess, sys, tempfile, threading, time
import pymongo
from bson import ObjectId, Decimal128
from bson.son import SON

binary, port = sys.argv[1], int(sys.argv[2])
secs, seed = float(sys.argv[3]) if len(sys.argv) > 3 else 60, int(sys.argv[4]) if len(sys.argv) > 4 else 1
R = random.Random(seed)
root = tempfile.mkdtemp(prefix="saved")
data, plain, old, back = root + "/data", root + "/plain", root + "/old", root + "/backup"
stats = dict(backups=0, backups_used=0, starts=0, used=0, unused=0, spoiled=0, back=0, indexes=0)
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

def saved(d=data): return {f: os.stat(f"{d}/{f}").st_ino for f in os.listdir(d) if f.endswith(".idx")}

def forget(d):
    for f in [*saved(d), "start"]:
        if os.path.exists(f"{d}/{f}"): os.remove(f"{d}/{f}")

def spoil():
    """Does something to the saved files that must not matter."""
    names = [*saved(), *(["start"] if os.path.exists(f"{data}/start") else [])]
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
    run(lambda b: (b.create_index("a"), b.insert_many([{"_id": i, "a": i, "fill": "f" * 3000} for i in range(1000)])))
    shutil.copytree(data, old)
    run(lambda b: b.update_many({"_id": {"$gte": 100, "$lt": 200}}, {"$inc": {"a": 5000}}))
    late = {f: open(f"{data}/{f}", "rb").read() for f in saved()}
    if not late: fail("nothing was saved")
    shutil.rmtree(data); shutil.copytree(old, data)
    for f, b in late.items(): open(f"{data}/{f}", "wb").write(b)
    def look(b):
        if [x["_id"] for x in b.find(hint="a_1")] != list(range(1000)) or not b.database.command("validate", "lost", full=True)["valid"]: fail("an index has entries of changes that are gone")
    run(look)
    for x in (data, old): shutil.rmtree(x)
    os.mkdir(data)

def bad_disk():
    """A disk that returns other bytes than it was given, which neither length nor time of a file tells. Either nobody notices, as the
    bytes are not needed, or the server says so and stops, and the next start builds the indexes from the documents."""
    s, c = start(data, port); running.append(s)
    b = c.t.rot; b.create_index("a"); b.insert_many([{"_id": i, "a": -i} for i in range(20000)])
    c.close(); s.send_signal(signal.SIGTERM); s.wait(); running.remove(s)
    shutil.copytree(data, old)
    stopped = 0
    for n in range(12):
        shutil.rmtree(data); shutil.copytree(old, data)
        f = f"{data}/{[*saved(), 'start'][n % (len(saved()) + 1)]}"
        t, x = os.stat(f), bytearray(open(f, "rb").read())
        x[R.randrange(len(x))] ^= 4
        open(f, "r+b").write(x); os.utime(f, ns=(t.st_atime_ns, t.st_mtime_ns))
        for again in range(2):
            s, c = start(data, port); running.append(s)
            try:
                ok = [x["_id"] for x in c.t.rot.find(hint="a_1")] == list(range(19999, -1, -1)) and all(c.t.rot.find_one({"_id": i}) for i in range(0, 20000, 100))
                if not ok: fail("a damaged file changes what a query finds")
                c.close(); s.kill(); s.wait(); running.remove(s)
                break
            except pymongo.errors.AutoReconnect:
                if again: fail("does not get over a damaged file")
                c.close(); s.wait(); running.remove(s); stopped += 1
                if "start the server again" not in open(f"{data}.log").read(): fail("stops without a word about the damaged file")
    if not stopped: fail("damage was never noticed")
    for x in (data, old): shutil.rmtree(x)
    os.mkdir(data)

def same(c, c2):
    r = R.getstate(); a = state(c); R.setstate(r); b = state(c2)
    for x in a.keys() | b.keys():
        if a.get(x) != b.get(x): fail(f"{x} differs from what the documents say: {str(a.get(x))[:300]} instead of {str(b.get(x))[:300]}")

def look_at_backup():
    """Starts a server on a backup, and another one on a copy of it without the saved files."""
    shutil.rmtree(plain, ignore_errors=True); shutil.copytree(back, plain)
    was = saved(back)
    forget(plain)
    two = [start(back, port), start(plain, port + 1)]; running.extend(s for s, _ in two)
    now = saved(back)
    stats["backups"] += 1; stats["backups_used"] += sum(now.get(f) == i for f, i in was.items())
    same(two[0][1], two[1][1])
    for s, c in two: c.close(); s.kill(); s.wait(); running.remove(s)
    shutil.rmtree(back)
    return len(was)

def backups_under_load():
    """Backups while documents change, collections and indexes come and go, and the saved files are replaced."""
    s, c = start(data, port + 2); running.append(s)
    stop, bad = threading.Event(), []
    def write(t):
        r, b, n = random.Random(seed * 10 + t), c.t[f"busy{t}"], 0
        try:
            for keys in ("a", [("l", 1)], [("s", "text")]): b.create_index(keys)
            while not stop.is_set():
                n += 1
                b.bulk_write([pymongo.ReplaceOne({"_id": r.randrange(600)}, {"a": r.randrange(100), "b": n, "l": [r.randrange(9), n], "s": r.choice(["zebra", "running"]), "fill": "f" * r.choice([0, 100, 2000])}, upsert=True) for _ in range(40)])
                b.delete_many({"_id": {"$gte": (x := r.randrange(600)), "$lt": x + 20}})
                if n % 50 == 0: b.drop_index("a_1"); b.create_index("a")
                if n % 170 == 0: b.drop(); b.create_index("a")
        except Exception as e: bad.append(repr(e))
    all = [threading.Thread(target=write, args=(t,)) for t in range(3)]
    for t in all: t.start()
    had = 0
    for _ in range(12):
        time.sleep(R.random() * 1.5)
        c.admin.command("createBackup", 1, backupDir=back)
        had += look_at_backup()
    stop.set()
    for t in all: t.join()
    if bad: fail(f"a writer failed: {bad}")
    # (the writers may all have just begun again with an empty one, and of those nothing is saved)
    c.t.busy0.insert_many([{"_id": 1000 + i, "a": i % 100, "fill": "f" * 100} for i in range(600)])
    c.close(); s.send_signal(signal.SIGTERM); s.wait(); running.remove(s)
    # and one with nothing going on: its files must be there, and of use
    s, c = start(data, port + 2); running.append(s)
    c.admin.command("createBackup", 1, backupDir=back); c.close(); s.kill(); s.wait(); running.remove(s)
    used = stats["backups_used"]
    if not had or not look_at_backup() or stats["backups_used"] == used: fail("backups have no saved files, or a start on one doesn't use them")
    shutil.rmtree(data); os.mkdir(data)

lost_changes()
bad_disk()
backups_under_load()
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
    forget(plain)
    was = saved()
    s, c = start(data, port); running = [s]
    now = saved()
    stats["starts"] += 1
    for f, i in was.items(): stats["used" if now.get(f) == i else "unused"] += 1
    s2, c2 = start(plain, port + 1); running.append(s2)
    same(c, c2)
    c2.close(); s2.kill(); s2.wait()
    few = R.random() < .5
    for _ in range(R.choice([0, 1, 3, 20])):
        try: change(c, few)
        except pymongo.errors.BulkWriteError as e:
            if any(x["code"] not in FINE for x in e.details["writeErrors"]): raise
        except pymongo.errors.OperationFailure as e:
            if e.code not in FINE: raise
    if R.random() < .3: time.sleep(R.random() * 2.5)  # files are saved while it runs, too
    if copy := R.random() < .3: c.admin.command("createBackup", 1, backupDir=back)
    c.close()
    s.send_signal(R.choice([signal.SIGTERM, signal.SIGKILL])); s.wait(); running = []
    if copy: look_at_backup()
print(f"seed {seed}: OK {stats}")
if not stats["used"]: sys.exit("no saved file was ever used")
shutil.rmtree(root)
