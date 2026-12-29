"""A $lookup keeps what it knows of the other collection from one document to the next, which must not change an answer. Runs
random ones over values of every type, and compares them with the same for one document at a time, for which nothing is kept,
with a collection that has an index, and with a second port (MongoDB, or an older build) if one is given. Others write between
the batches of some. A server that is a replica set is also asked in transactions and for snapshots.
python3 tests/answers/joins.py <port> <seconds> <seed> [<other port> [-v]]"""
import datetime, random, re, sys, time
import pymongo
from bson import Binary, Code, Decimal128, Int64, MaxKey, MinKey, ObjectId, Regex, Timestamp, decode, encode
from bson.codec_options import CodecOptions
from bson.raw_bson import RawBSONDocument

port, seconds, seed = int(sys.argv[1]), float(sys.argv[2]), int(sys.argv[3])
R = random.Random(seed)
SCALARS = [0, -0.0, 0.0, 1, 1.0, Int64(1), Decimal128("1"), Decimal128("1.00"), 2, 2.5, Decimal128("2.5"), Decimal128("0.1"), 0.1, 2**53, float(2**53), Int64(2**53 + 1), Decimal128("9007199254740993"),
           float("nan"), Decimal128("NaN"), float("inf"), Decimal128("Infinity"), None, None, None, "a", "A", "á", "b", "", True, False, Regex("^a"), Regex("^a", "i"), ObjectId("0" * 24), Timestamp(1, 1),
           datetime.datetime(2020, 1, 1), Binary(b"a"), Binary(b"a", 5), Code("a"), MinKey(), MaxKey()]   # MaxKey becomes undefined, see raw()
NAMES = ["a", "b", "x", "0"]
PATHS = ["a", "a", "a", "b", "a.x", "a.b", "a.0", "a.0.x", "a.x.0", "b.x", "a.a.x", "_id"]


def value(few, deep=0):
    k = R.random()
    if k < 0.15 and deep < 3: return [value(few, deep + 1) for _ in range(R.randrange(4))]
    if k < 0.35 and deep < 3: return {n: value(few, deep + 1) for n in R.sample(NAMES, R.randrange(3))}
    return R.choice(few)


def raw(d):
    """The document with undefined, which drivers cannot write, for MaxKey."""
    return RawBSONDocument(re.sub(rb"\x7f((?:_id|\w)\x00)", lambda m: b"\x06" + m[1], encode(d)))


def doc(few, i): return {"_id": i, "n": i % 5, **{n: value(few) for n in "ab" if R.random() < 0.85}}


def inner(o):
    """Stages of an inner pipeline that are the same for every document."""
    return R.choice([
        lambda: [], lambda: [{"$match": {"n": {"$lt": 3}}}], lambda: [{"$sort": {"n": -1, "_id": 1}}, {"$limit": 3}], lambda: [{"$sort": {"_id": -1}}], lambda: [{"$skip": 1}, {"$limit": 2}], lambda: [{"$group": {"_id": "$n", "c": {"$sum": 1}}}],
        lambda: [{"$project": {"b": 1, "t": "$$NOW"}}, {"$unset": "t"}], lambda: [{"$match": {"n": 1}}, {"$count": "c"}], lambda: [{"$lookup": {"from": o, "pipeline": [{"$match": {"n": 2}}, {"$project": {"n": 1}}], "as": "deep"}}],
        lambda: [{"$lookup": {"from": o, "localField": R.choice(PATHS), "foreignField": R.choice(PATHS), "pipeline": [{"$project": {"n": 1}}], "as": "deep"}}], lambda: [{"$unionWith": {"coll": o, "pipeline": [{"$match": {"n": 4}}]}}],
        # tables inside of it wait for the next document, which has other variables
        lambda: [{"$lookup": {"from": o, "let": {"w": "$" + R.choice(PATHS)}, "pipeline": [{"$match": {"$expr": {"$eq": ["$" + R.choice(PATHS), "$$w"]}}}, {"$project": {"n": 1, "w": "$$w"}}], "as": "deep"}}, {"$unwind": "$deep"}],
        lambda: [{"$lookup": {"from": o, "localField": "n", "foreignField": "n", "pipeline": [{"$lookup": {"from": o, "localField": R.choice(PATHS), "foreignField": R.choice(PATHS), "pipeline": [{"$project": {"n": 1}}], "as": "x"}}, {"$project": {"n": {"$size": "$x"}, "s": {"$sum": "$x._id"}}}], "as": "deep"}}],
        lambda: [{"$facet": {"p": [{"$match": {"n": 1}}], "q": [{"$count": "c"}]}}], lambda: [{"$group": {"_id": None, "c": {"$sum": 1}}}], lambda: [{"$match": {"$expr": {"$gt": [{"$add": ["$n", 1]}, 2]}}}], lambda: [{"$unwind": "$a"}]])()


def shape():
    """Gives the stages for the name of the other collection."""
    l, f, k = R.choice(PATHS), R.choice(PATHS), R.random()
    more = inner("f")
    if k < 0.4: j = lambda o: {"from": o, "localField": l, "foreignField": f}
    elif k < 0.65: j = lambda o: {"from": o, "localField": l, "foreignField": f, "pipeline": more}
    elif k < 0.8: j = lambda o: {"from": o, "let": {"v": "$" + l}, "pipeline": [{"$match": {"$expr": {"$eq": ["$" + f, "$$v"]}}}] + more}
    else: j = lambda o: {"from": o, "pipeline": more}
    to = R.choice(["j", "j", "j", "a", "b.x"])
    k = R.random()
    rest = [] if k < 0.5 else [{"$unwind": "$" + to}] if k < 0.65 else [{"$unwind": {"path": "$" + to, "preserveNullAndEmptyArrays": True}}] if k < 0.75 else [{"$unwind": "$" + to}, {"$match": {to + "." + R.choice(["n", "_id"]): {"$lt": 4}}}] if k < 0.9 else [{"$match": {to + ".n": 1}}]
    return lambda o: [{"$lookup": {**j(o), "as": to}}] + rest


def run(t, p, o={}):
    try:
        return [d.raw for d in t.aggregate(p, **o)]
    except pymongo.errors.OperationFailure as e:
        return e.code


def alone(t, p, n, o={}):
    """One document at a time."""
    all = []
    for i in range(n):
        r = run(t, [{"$match": {"_id": i}}] + p, o)
        if isinstance(r, int): return r
        all += r
    return all


def equal(a, b, order=True):
    if isinstance(a, int) or isinstance(b, int): return a == b
    return a == b if order else sorted(map(loose, a)) == sorted(map(loose, b))


def loose(d):
    """Without the order in the array of the results, which is that of an index if there is one."""
    def sort(x):
        if isinstance(x, dict): return {k: sort(v) for k, v in x.items()}
        return sorted((sort(v) for v in x), key=repr) if isinstance(x, list) else x
    return repr(sort(decode(d)))


def show(r): return r if isinstance(r, int) else [decode(d) for d in r]


def client(p): return pymongo.MongoClient("127.0.0.1", p, directConnection=True, document_class=RawBSONDocument)


us = client(port)
them = client(int(sys.argv[4])) if len(sys.argv) > 4 else None
hello = us.admin.command("hello")
replset = "setName" in hello and (not them or "setName" in them.admin.command("hello"))
name = f"lookup{seed}"
end, runs, bad, odd, kept = time.time() + seconds, 0, 0, 0, 0


def differs(what, p, o, a, b):
    global bad
    bad += 1
    if bad <= 5:
        a, b = show(a), show(b)
        i = next((i for i, (x, y) in enumerate(zip(a, b)) if repr(x) != repr(y)), min(len(a), len(b))) if isinstance(a, list) and isinstance(b, list) else 0
        print("DIFFERS", what, p, o, "\n  is       ", a[i:i + 2] if isinstance(a, list) else a, "\n  should be", b[i:i + 2] if isinstance(b, list) else b)


def changed(c, docs):
    """The same changes to both of the other collections."""
    for _ in range(R.choice([0, 0, 1, 1, 2])):
        k, i, new = R.random(), R.randrange(len(docs) + 3), doc(few, 0)
        del new["_id"]
        for f in ("f", "g"):
            if k < 0.5: c[f].replace_one({"_id": i}, raw(new), upsert=True)
            elif k < 0.8: c[f].delete_one({"_id": i})
            else: c[f].update_many({"n": 1}, {"$set": {"b": i}})


while time.time() < end:
    few = R.sample(SCALARS, R.randrange(3, 12)) + [None]
    n, m = R.choice([12, 30, 60]), R.choice([0, 1, 5, 14, 40])
    docs, others = [raw(doc(few, i)) for i in range(n)], [raw(doc(few, i)) for i in range(m)]
    for c in filter(None, (us, them)):
        c.drop_database(name)
        d = c[name]
        d.t.insert_many(docs)
        if m: [d[x].insert_many(others) for x in ("f", "g")]
        else: [d.create_collection(x) for x in ("f", "g")]
        d.command("create", "v", viewOn="f", pipeline=[{"$match": {"n": {"$ne": 4}}}, {"$project": {"n": 1, "a": "$b", "b": "$a"}}])
        d.command("create", "w", viewOn="f", pipeline=[{"$match": {"n": 2}}])
    d = us[name]
    for _ in range(12):
        s, o = shape(), {"collation": {"locale": "en", "strength": R.choice([1, 2])}} if R.random() < 0.2 else {}
        f = R.choice(["f", "f", "f", "v", "w"])
        p = s(f)
        a, b = run(d.t, p, o), alone(d.t, p, n, o)
        runs += 1
        if not equal(a, b): differs("from one at a time", p, o, a, b)
        if not isinstance(a, int) and m > 5:
            x = str(dict(us.get_database(name, codec_options=CodecOptions()).command("explain", {"aggregate": "t", "pipeline": p, "cursor": {}, **o}, verbosity="executionStats")))
            kept += int(re.search(r"'totalDocsExamined': (\d+)", x)[1]) < n * m / 2
        both = run(d.t, [{"$facet": {"p": p, "q": p}}, {"$project": {"p": 1, "same": {"$eq": ["$p", "$q"]}}}], o)
        if "$facet" not in repr(p) and not isinstance(b, int) and (isinstance(both, int) or not decode(both[0])["same"] or not equal([encode(x) for x in decode(both[0])["p"]], [encode(decode(x)) for x in b])): differs("in $facet", p, o, both, b)
        if them:
            z = run(them[name].t, p, o)
            if type(z) != type(a) or isinstance(a, list) and sorted(map(loose, a)) != sorted(map(loose, z)):
                odd += 1
                if odd <= 3 or "-v" in sys.argv: print("OTHER", p, o, [(show([x])[0], show([y])[0]) for x, y in zip(a, z) if loose(x) != loose(y)][:1] if isinstance(a, list) and isinstance(z, list) else (show(a), show(z)))
        if replset and R.random() < 0.5:
            with us.start_session() as ses, ses.start_transaction():
                if R.random() < 0.6:
                    d.f.replace_one({"_id": 1}, raw(doc(few, 1)), upsert=True, session=ses)
                    d.f.delete_one({"_id": 0}, session=ses)
                    d.f.insert_one(raw(doc(few, 1000)), session=ses)
                a = run(d.t, p, {**o, "session": ses})
                b = a if isinstance(a, int) else alone(d.t, p, n, {**o, "session": ses})
                if not equal(a, b): differs("in a transaction", p, o, a, b)
                ses.abort_transaction()
    # of a $lookup in a $lookup, too, the table lasts
    d.k.insert_many([{"_id": i, "c": i} for i in range(1000)])
    deep = [{"$lookup": {"from": "t", "localField": "_id", "foreignField": "_id", "pipeline": [{"$lookup": {"from": "k", "localField": "_id", "foreignField": "c", "as": "k"}}], "as": "o"}}]
    read = int(re.search(r"'totalDocsExamined': (\d+)", str(us.get_database(name, codec_options=CodecOptions()).command("explain", {"aggregate": "t", "pipeline": deep, "cursor": {}}, verbosity="executionStats")))[1])
    if read > 7000: differs("documents read by a $lookup in a $lookup", deep, {}, read, 7000)
    # Others write between the batches. What is compared keeps nothing: it has an index, or something that varies.
    p = shape()
    l = p("f")[0]["$lookup"]
    fixed = "localField" not in l and "let" not in l
    if not fixed and "$skip" in repr(l): continue   # an index has another order
    q = p("g")
    if fixed: q[0]["$lookup"]["pipeline"] = q[0]["$lookup"]["pipeline"] + [{"$match": {"$expr": {"$gte": [{"$rand": {}}, 0]}}}]
    else:
        path = l["foreignField"] if "localField" in l else l["pipeline"][0]["$match"]["$expr"]["$eq"][0][1:]
        if "0" in path: continue   # an index refuses some documents then
        if path != "_id": d.g.create_index(path)
    d.many.insert_many([raw(doc(few, i)) for i in range(1500)])
    snap = {"session": us.start_session(snapshot=True)} if replset and R.random() < 0.5 else {}
    try:
        x, y = d.many.aggregate(p("f"), batchSize=100, **snap), d.many.aggregate(q, batchSize=100, **snap)
        a, b = [], []
        while x.alive or y.alive:
            a += [e.raw for _, e in zip(range(100), x)]
            b += [e.raw for _, e in zip(range(100), y)]
            changed(d, others)
        runs += 1
        if not equal(a, b, fixed): differs("while others write", p("f"), snap, a, b)
    except pymongo.errors.OperationFailure as e:
        if e.code not in (2, 28809, 16746):
            bad += 1
            print("refused while others write", e.code, str(e)[:200], p("f"))
for c in filter(None, (us, them)): c.drop_database(name)
kept = kept * 10 > runs   # some read little anyway
if not kept: print("hardly anything was ever kept: this tests nothing")
print(f"seed {seed}: {'OK' if not bad and kept else 'FAILED'}, {runs} pipelines, {bad} differ" + (f", {odd} differ from the other server" if them else ""))
sys.exit(bool(bad or not kept))
