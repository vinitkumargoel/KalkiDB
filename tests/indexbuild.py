"""Indexes made while many clients change the documents must say what the documents say. Every kind of index is built again and again,
some at the same time, dropped halfway, and on a collection that is dropped, renamed or emptied meanwhile. Then `validate` compares each key
with the documents, and queries through the index give what reading everything gives. A unique index must come about when a value only
moves from one document to another, and must not when two have it.
usage: indexbuild.py <server binary> <port> [seconds] [seed]
Also build the server with --features tiny-segments: then keys are packed in small parts, and some documents count as missing from memory."""
import atexit, datetime, json, random, shutil, subprocess, sys, tempfile, threading, time
import pymongo
from bson import Decimal128, Int64, ObjectId

binary, port = sys.argv[1], int(sys.argv[2])
secs, seed = float(sys.argv[3]) if len(sys.argv) > 3 else 60, int(sys.argv[4]) if len(sys.argv) > 4 else 1
root = tempfile.mkdtemp(prefix="indexbuild")
server = subprocess.Popen([binary, "--port", str(port), "--dbpath", root, "--dashboard", "off"], stdout=open(root + ".log", "w"), stderr=subprocess.STDOUT)
atexit.register(lambda: (server.kill(), server.wait(), shutil.rmtree(root, ignore_errors=True)))
c = pymongo.MongoClient("127.0.0.1", port, serverSelectionTimeoutMS=20000, directConnection=True); c.admin.command("ping")
CI = {"locale": "en", "strength": 2}
T0 = datetime.datetime(2026, 1, 1)
# (keys, options, queries that the index can answer)
KINDS = [
    ([("n", 1)], {}, [{"n": {"$gte": 100, "$lt": 300}}, {"n": None}, {"n": {"$gt": "a"}}]),
    ([("n", -1)], {}, [{"n": {"$gte": 100, "$lt": 300}}]),
    ([("g", 1), ("d", -1)], {}, [{"g": 7}, {"g": 3, "d": {"$gt": T0 + datetime.timedelta(seconds=500000)}}]),
    ([("g", 1), ("s", 1), ("o.p", -1)], {}, [{"g": 5, "s": {"$gte": "k"}}]),
    ([("o.p", 1)], {"sparse": True}, [{"o.p": {"$gt": 50}}]),
    ([("n", 1)], {"partialFilterExpression": {"g": {"$gt": 30}}}, [{"g": {"$gt": 30}, "n": {"$lt": 500}}]),
    ([("tags", 1)], {}, [{"tags": "t5"}, {"tags": {"$in": ["t1", "t2"]}}, {"tags": []}]),
    ([("l.x", 1), ("l.y", 1)], {}, [{"l.x": 7}, {"l": {"$elemMatch": {"x": 3, "y": {"$gt": 2}}}}]),
    ([("l.x", 1), ("g", 1)], {}, [{"l.x": 7, "g": 3}]),
    ([("l.x", 1), ("l.in.z", 1), ("n", 1)], {}, [{"l.x": 7}]),
    ([("l.0.x", 1)], {}, [{"l.0.x": 7}]),
    ([("u", 1)], {"unique": True}, [{"u": {"$lt": 200}}]),
    ([("s", 1)], {"collation": CI}, []),
    ([("k", "hashed")], {}, [{"k": 77}]),
    ([("$**", 1)], {}, [{"o.p": {"$gt": 50}}, {"tags": "t5"}, {"l.x": 7}]),
    ([("o.$**", 1)], {}, [{"o.p": {"$gt": 50}}]),
    ([("s", "text")], {}, [{"$text": {"$search": "running"}}]),
    ([("s", "text"), ("t", "text")], {"weights": {"s": 3}}, [{"$text": {"$search": "zebra cat"}}]),
    ([("g", 1), ("s", "text")], {}, [{"g": 4, "$text": {"$search": "house"}}]),
    ([("at", "2dsphere")], {}, [{"at": {"$geoWithin": {"$centerSphere": [[10, 10], .1]}}}]),
    ([("at", "2dsphere"), ("g", 1)], {}, [{"at": {"$geoWithin": {"$centerSphere": [[20, 10], .1]}}, "g": 3}]),
    ([("p", "2d")], {}, [{"p": {"$geoWithin": {"$box": [[10, 10], [30, 30]]}}}]),
    ([("d", 1)], {"expireAfterSeconds": 10**9}, [{"d": {"$lt": T0 + datetime.timedelta(seconds=100000)}}]),
    ([("long", 1)], {}, []),
]
WORDS = "running runs zebra cat cats house Houses the of blue Blue greenish".split() + [f"word{i}" for i in range(400)]
lock, last = threading.Lock(), 0

def fresh():
    global last
    with lock: last += 1; return last
def value(r):
    k = r.random()
    if k < .8: return r.randrange(10000) / 10
    return r.choice([None, r.randrange(1000), Int64(r.randrange(2**60)), -0.0, "x" * r.choice([1, 9, 30, 40, 1500]), "a\0b", Decimal128(str(r.randrange(99)) + ".5"), {"x": r.randrange(9)}, ObjectId(), True])
def doc(r):
    u = fresh()
    d = {"u": u, "n": value(r), "g": r.randrange(50), "d": T0 + datetime.timedelta(seconds=r.randrange(10**6)), "s": " ".join(r.choice(WORDS) for _ in range(r.randrange(1, 9))), "o": {"p": r.randrange(100), "q": {"r": r.randrange(5)}},
         "tags": [f"t{r.randrange(30)}" for _ in range(r.randrange(5))], "l": [{"x": r.randrange(20), "y": r.randrange(5)} for _ in range(r.randrange(4))], "k": r.randrange(500), "t": r.choice(WORDS),
         "at": {"type": "Point", "coordinates": [r.random() * 90, r.random() * 80]}, "p": [r.random() * 90, r.random() * 80], "long": "same beginning of all " + "z" * r.choice([0, 1, 900, 990, 2000]) + str(r.randrange(9)), "fill": "f" * r.choice([0, 100, 600])}
    if r.random() < .1:
        d.update(r.choice([{"tags": "t5"}, {"l": {"x": 7}}, {"l": [{"x": [7, 8]}, 5]}, {"o": 5}, {"tags": [["t5"], "t5", "t5"]}, {"l": [{"in": [{"z": 1}, {"z": 2}], "x": 7}]}, {"at": [5, 5]}, {"p": {"a": 11, "b": 12}},
                           {"at": {"type": "LineString", "coordinates": [[1, 1], [20, 14]]}}, {"at": {"type": "MultiPoint", "coordinates": [[1, 1], [20, 14]]}}, {"p": [[11, 12], [20, 20]]}]))
    for k in r.sample(sorted(set(d) - {"u"}), r.choice([0, 0, 0, 1, 3])): del d[k]
    return {"_id": u, **d}

def writer(coll, n, stop, moves, faults):
    r = random.Random(seed * 1000 + n)
    own = pymongo.MongoClient("127.0.0.1", port, directConnection=True).t[coll]
    while not stop.is_set():
        k, i = r.random(), r.randrange(1, max(2, last))
        try:
            if k < .3: own.insert_many([doc(r) for _ in range(r.choice([1, 1, 20]))], ordered=False)
            elif k < .55: own.replace_one({"_id": i}, {**doc(r), "_id": i})
            elif k < .7: own.update_one({"_id": i}, {"$set": {"n": value(r), "s": r.choice(WORDS), "g": r.randrange(50)}})
            elif k < .8: own.update_many({"_id": {"$gte": i, "$lt": i + 30}}, {"$push": {"tags": f"t{r.randrange(30)}"}, "$inc": {"k": 1}})
            elif k < .9: own.delete_many({"_id": {"$gte": i, "$lt": i + r.choice([1, 10])}})
            else:  # a value goes to another document, first away from the one that has it
                x = own.find_one_and_delete({"_id": i})
                if x and "u" in x: own.insert_one({"_id": fresh(), "u": x["u"], "n": 5}); moves.append(1)
        except pymongo.errors.BulkWriteError as e:
            if any(w["code"] not in FINE for w in e.details["writeErrors"]): faults.append(str(e.details["writeErrors"][0])[:300])
        except pymongo.errors.OperationFailure as e:
            if e.code not in FINE: faults.append(str(e)[:300])
# what random documents may run into in some index, and a collection that goes away
FINE = (2, 9, 26, 28, 67, 171, 510, 11000, 13026, 13068, 16755, 16766, 16804, 17280, 201, 175, 276, 10107)

def ids(cur): return sorted(repr(x["_id"]) for x in cur)
def check(coll, made):
    d = c.t[coll]
    if coll not in c.t.list_collection_names(): return 0
    v = c.t.command("validate", coll, full=True)
    if not v["valid"] or v["errors"]: sys.exit(f"seed {seed}: {coll}: {str(v['errors'])[:1500]}")
    for name in made:
        keys, opt, qs = KINDS[int(name[1:].split("_")[0])]
        for q in qs:
            want = None
            if "$text" not in q: want = ids(d.find(q, {"_id": 1}).hint([("$natural", 1)]))
            got = ids(d.find(q, {"_id": 1}) if "$text" in q else d.find(q, {"_id": 1}).hint(name))
            if want is not None and got != want: sys.exit(f"seed {seed}: {coll} {name} {q}: {len(got)} documents through the index, {len(want)} without: {sorted(set(got) ^ set(want))[:5]}")
        if keys[0][0] == "s" and "collation" in opt:
            for w in ("cat", "HOUSE", "blue"):
                if ids(d.find({"s": w}, {"_id": 1}).hint(name).collation(CI)) != ids(d.find({"s": w}, {"_id": 1}).hint([("$natural", 1)]).collation(CI)): sys.exit(f"seed {seed}: {name}: {w}")
        if name.startswith("i0_") and len(ids(d.find({"g": 5}, {"_id": 1}).sort("n", 1).hint(name))) != d.count_documents({"g": 5}, hint=[("$natural", 1)]): sys.exit(f"seed {seed}: {name}: sorted")
    return len(made)

r = random.Random(seed); end = time.time() + secs; stats = dict(rounds=0, built=0, refused=0, dropped=0, moves=0, twins=0); n = 0
while time.time() < end or stats["rounds"] < 3:
    n += 1; coll = f"c{n}"; last = 0; stats["rounds"] += 1
    d = c.t[coll]
    for _ in range(r.choice([4, 12, 60])): d.insert_many([doc(r) for _ in range(1000)])
    stop, moves, faults, made, codes = threading.Event(), [], [], [], []
    ws = [threading.Thread(target=writer, args=(coll, n * 10 + i, stop, moves, faults)) for i in range(r.choice([0, 1, 3, 6]))]
    for w in ws: w.start()
    def build(i, m):
        keys, opt, _ = KINDS[i]; name = f"i{i}_{m}"
        try: pymongo.MongoClient("127.0.0.1", port, directConnection=True).t[coll].create_index(keys, name=name, **opt); made.append(name)
        except pymongo.errors.OperationFailure as e:
            codes.append(e.code)
            if e.code not in FINE + (27, 85, 86): faults.append(f"{keys}: {e}"[:300])
    picked = r.sample(range(len(KINDS)), r.choice([1, 2, 6]))
    picked = [i for k, i in enumerate(picked) if not any(KINDS[i][0] == KINDS[j][0] or "text" in str(KINDS[i][0]) and "text" in str(KINDS[j][0]) for j in picked[:k])]
    bs = [threading.Thread(target=build, args=(i, n)) for i in picked]
    for b in bs: b.start()
    odd = r.random()
    if odd < .15: time.sleep(r.random() * .05); stats["dropped"] += 1; d.drop_indexes(); made.clear()
    elif odd < .2: time.sleep(r.random() * .05); d.delete_many({})
    elif odd < .25: time.sleep(r.random() * .05); d.drop()
    for b in bs: b.join()
    if r.random() < .5: time.sleep(.2)
    stop.set()
    for w in ws: w.join()
    if faults: sys.exit(f"seed {seed}: {faults[0]}")
    there = set(d.index_information()); made = [m for m in made if m in there]
    # nothing in there breaks this one: values only move
    if "u" in str([KINDS[i][0][0][0] for i in picked]) and 11000 in codes: sys.exit(f"seed {seed}: a unique index was refused, though no two documents had the same value at any time")
    stats["built"] += check(coll, made); stats["refused"] += len(codes); stats["moves"] += len(moves)
    # two documents with one value, wherever they are
    if d.estimated_document_count() > 2500 and not any(m.startswith("i11_") for m in made):
        a = list(d.find({"u": {"$exists": True}}, {"u": 1}).limit(3000)); a, b = r.sample(a, 2)
        d.update_one({"_id": a["_id"]}, {"$set": {"u": b["u"]}})
        try: d.create_index("u", unique=True, name="twin"); sys.exit(f"seed {seed}: a unique index over two documents with u={b['u']}")
        except pymongo.errors.DuplicateKeyError as e:
            if e.details["keyValue"] != {"u": b["u"]}: sys.exit(f"seed {seed}: the wrong value is named: {e}")
            stats["twins"] += 1
    if server.poll() is not None: sys.exit(f"seed {seed}: the server ended: " + open(root + ".log").read()[-1500:])
    d.drop()
print(json.dumps(stats))
