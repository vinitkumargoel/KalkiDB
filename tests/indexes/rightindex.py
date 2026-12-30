"""Random filters beside random indexes that hold only some documents (partial, sparse, wildcard) or can't answer alone ($or). Three things
must hold. The answer is a scan's, whether the index is chosen or asked for by a hint. An index that can answer is used: what is read stays
near the least that any of the indexes needs, so a filter that no longer sees that it fits an index fails here. And with a MongoDB beside
it, no more is read than a few times what MongoDB reads. First come the filters that applications ran into, one by one.
python3 tests/indexes/rightindex.py <port> <seconds> <seed> [<MongoDB port>]"""
import random, sys, time
import pymongo
from bson import Int64, MaxKey, MinKey
from pymongo.errors import OperationFailure
port, seconds, seed = int(sys.argv[1]), float(sys.argv[2]), int(sys.argv[3])
R = random.Random(seed)
us = pymongo.MongoClient("127.0.0.1", port, directConnection=True)
them = pymongo.MongoClient("127.0.0.1", int(sys.argv[4]), directConnection=True) if len(sys.argv) > 4 else None
N, ROOM = 1500, 150        # documents, and how many more than the best may be read: a trial of plans, a few values looked up twice
ODD = [None, None, 0, 1, Int64(2), 2.5, "a", "b", True, MinKey(), MaxKey(), [], [None], [1, 2], [MinKey()], [[]], {}, {"r": 1}, {"r": None}, {"r": []}, {"r": {}}, {"s": 1}, [{"r": 1}, {}], [{"s": 1}], [{"r": None}], [{}]]
ONE = ["rare", "none", "odd"]                      # fields that few documents have, that few have as null, and that hold anything
F = ONE + ["odd.r"]
SHOWN = 9
bad = runs = used = slow = 0


def told(*a):
    global bad
    bad += 1
    if bad < SHOWN: print("WRONG", *[str(x)[:900] for x in a], sep="\n   ")


def dear(*a):
    """Reads too much. A few random filters may: with two loose conditions on a field with arrays, the wrong one may be taken."""
    global slow
    slow += 1
    if slow < SHOWN: print("SLOW", *[str(x)[:900] for x in a], sep="\n   ")


# What applications ran into, each with the index that has to be used: key, options, filter.
THERE, NULLS = {"rare": {"$exists": True}}, {"none": None}
KNOWN = [
    ([("none", 1)], {"partialFilterExpression": NULLS}, NULLS),
    ([("org", 1), ("n", 1)], {"partialFilterExpression": NULLS}, {"org": 3, **NULLS}),
    ([("rare", 1)], {"partialFilterExpression": THERE}, {"rare": {"$ne": None}}),
    ([("rare", 1)], {"partialFilterExpression": THERE}, {"org": 3, "rare": {"$ne": None}}),
    ([("org", 1), ("n", 1)], {"partialFilterExpression": THERE}, {"org": 3, "$nor": [{"rare": {"$exists": False}}]}),
    ([("rare", 1)], {"partialFilterExpression": THERE}, {"$and": [{"rare": {"$exists": True, "$ne": None}}, {"rare": {"$not": {"$gt": [1]}}}]}),
    ([("rare", 1)], {"sparse": True}, {"org": 3, **THERE}),
    ([("rare", 1)], {"sparse": True}, {"org": 3, "rare": {"$ne": None}}),
    ([("rare", 1)], {"sparse": True}, {"rare": {"$type": "null"}}),
    ([("rare", 1)], {}, {"rare": {"$in": [MinKey(), 1]}}),
    ([("$**", 1)], {}, {"rare": {"$ne": None}}),
    ([("$**", 1)], {}, {"org": 3, "rare": {"$ne": None}}),
    ([("$**", 1)], {}, {"none": {"$type": "null"}}),
    ([("$**", 1)], {}, {"rare": {}}),
    ([("who", 1)], {}, {"org": 3, "$or": [{"who": 7}, {"who": 8}]}),
    ([("who", 1)], {}, {"org": {"$in": [1, 2, 3]}, "$or": [{"org": 1, "who": 7}, {"org": 2, "who": 8}]}),
]


def known(c):
    """The whole of a pipeline has to find the index too: a filter behind another one, and one behind a view's."""
    docs = [{"_id": i, "org": i % 6, "who": i % 300, "n": i, "log": [{"ms": i % 7}, {"ms": 9}], **({"rare": [1, "a", None, {}, {"r": 1}][i // 50 % 5]} if i % 50 == 3 else {}), **({"none": None} if i % 50 == 9 else {"none": 1})} for i in range(6000)]
    for ks, o, q in KNOWN:
        c.drop()
        c.insert_many(docs)
        c.create_indexes([pymongo.IndexModel([("org", 1)]), pymongo.IndexModel(ks, **o)])
        got, scan = read(c, q), read(c, q, [("$natural", 1)])
        if got[0] != scan[0]: told("not what a scan finds", ks, o, q, got[0][:9], scan[0][:9])
        if got[1] > 400: told(f"reads {got[1]} keys and documents for {len(scan[0])}", ks, o, q)
    c.drop_indexes()
    c.create_index("who")
    for p in ([{"$match": {"log.ms": 9}}, {"$match": {"who": 7}}], [{"$match": {"log.ms": 9}}, {"$set": {"z": 1}}, {"$match": {"z": 1}}, {"$match": {"who": 7}}]):
        s = str(c.database.command({"explain": {"aggregate": c.name, "pipeline": [{"$unwind": "$log"}, *p], "cursor": {}}, "verbosity": "queryPlanner"}))
        if "IXSCAN" not in s: told("a second $match does not find the index", p)
    # an array that holds nothing but MinKey is more than MinKey, as is a missing field, and an index finds them; where arrays are, not null does not mean there
    c.drop()
    c.insert_many([{"_id": 0, "m": [MinKey()]}, {"_id": 1, "m": [1]}, {"_id": 2, "d": []}, {"_id": 3, "d": {"b": 1}}, {"_id": 4, "d": {}}])
    c.create_indexes([pymongo.IndexModel("m"), pymongo.IndexModel([("d.b.$**", 1)], name="w")])
    if read(c, {"m": {"$gt": MinKey()}}, "m_1")[0] != [0, 1, 2, 3, 4]: told("an index loses what is more than MinKey")
    try:
        if 2 not in read(c, {"d.b": {"$ne": None}}, "w")[0]: told("a hint for a wildcard index loses documents")
    except OperationFailure: pass                       # it can't answer, and says so
    # a name with a dot has no key in a wildcard index
    c.drop()
    c.insert_many([{"_id": i, "a": v} for i, v in enumerate([{"x.y": 1}, [{"x.y": 1}], {"b": {"x.y": 1}}, {"b": 1}, {"b": 1, "x.y": 1}, {}, [], 1])])
    c.create_index([("a.$**", 1)])
    for v in ({"$gt": {}}, {"$lt": {"z": 1}}, {"x.y": 1}, {"$in": [{"x.y": 1}, 1]}, {"$size": 1}, {"b": {"x.y": 1}}, {"b": 1, "x.y": 1}, {"b": 1}, [{"x.y": 1}], {"$ne": None}, {"$not": {"$exists": False}}, {"$gte": []}, {}):
        got, scan = read(c, {"a": v})[0], read(c, {"a": v}, [("$natural", 1)])[0]
        if got != scan: told("a wildcard index loses names with dots", v, got, scan)


def doc(i):
    d = {"_id": i, "org": R.randrange(6), "who": R.randrange(300), "n": i}
    if R.random() < .03: d["rare"] = R.choice(ODD)
    if R.random() < .97: d["none"] = R.randrange(1, 9)
    elif R.random() < .5: d["none"] = None
    if R.random() < .5: d["odd"] = R.choice(ODD)
    return d


def about(f):
    """A condition on this field. Half of them are ones that say, each in its own way, whether it is there."""
    if R.random() < .55:
        return R.choice([{f: None}, {f: {"$eq": None}}, {f: {"$in": [None]}}, {f: {"$exists": True}}, {f: {"$exists": False}}, {f: {"$ne": None}}, {f: {"$not": {"$eq": None}}}, {f: {"$nin": [None]}}, {f: {"$nin": [None, 1]}}, {f: {"$not": {"$exists": False}}},
                         {f: {"$exists": True, "$ne": None}}, {"$nor": [{f: None}]}, {"$nor": [{f: {"$exists": False}}]}, {f: {"$gte": None}}, {f: {"$type": "null"}}])
    v = R.choice(ODD)
    return R.choice([{f: v}, {f: v}, {f: {"$ne": v}}, {f: {R.choice(["$gt", "$gte", "$lt", "$lte"]): v}}, {f: {"$not": {"$gt": v}}}, {f: {"$in": [v, 1]}}, {f: {"$type": "number"}}, {f: {"$size": 0}}, {f: {"$elemMatch": {"$ne": 7}}}, {f: {"$mod": [2, 1]}}])


def plain():
    return R.choice([{"org": R.randrange(7)}, {"org": R.randrange(7)}, {"who": R.randrange(300)}, {"org": {"$in": [1, 2]}}, {"n": {"$lt": R.choice([5, 700])}}])


def filt():
    c = [about(R.choice(F))]
    if R.random() < .6: c.append(plain())
    if R.random() < .2: c.append(about(R.choice(F)))
    if R.random() < .3:
        c = c[1:] or [plain()]
        c.append({"$or": [R.choice([lambda: {"who": R.randrange(300)}, lambda: about("rare"), lambda: {"org": R.randrange(7), "rare": {"$exists": True}}, lambda: {"n": R.randrange(N)}])() for _ in range(R.choice([2, 2, 3]))]})
    R.shuffle(c)
    if len({k for x in c for k in x}) == sum(map(len, c)) and R.random() < .7: return {k: v for x in c for k, v in x.items()}
    return {"$and": c}


def index():
    f = R.choice(F)
    if R.random() < .2: return R.choice([[("$**", 1)], [(f"{f}.$**", 1)]]), {}
    ks = R.choice([[(f, 1)], [("org", 1), (f, 1)], [(f, -1), ("n", 1)], [("org", 1)], [("who", 1)], [("org", 1), ("n", 1)], [("n", 1)]])
    cond = lambda: R.choice([{f: None}, {f: {"$exists": True}}, {f: {"$exists": False}}, {f: {"$gt": 0}}, {f: {"$gte": None}}, {f: {"$gt": MinKey()}}, {"org": 1}, {f: None, "org": {"$lte": 3}}, {f: {"$type": "number"}}, {f: 1}, {f: {}}])
    return ks, R.choice([{}, {"sparse": True}, {"partialFilterExpression": cond()}, {"partialFilterExpression": cond()}])


def read(c, q, hint=None):
    """The answer, and how many keys and documents were read for it."""
    more = {"hint": hint} if hint else {}
    ids = sorted(d["_id"] for d in c.find(q, {"_id": 1, "x": 1}, **more))
    s = c.database.command({"explain": {"find": c.name, "filter": q, "projection": {"_id": 1, "x": 1}, **({"hint": dict(hint) if isinstance(hint, list) else hint} if hint else {})}, "verbosity": "executionStats"})["executionStats"]
    return ids, s["totalDocsExamined"] + s["totalKeysExamined"], s["totalDocsExamined"]


cols = [x.rightindex[f"c{seed}"] for x in (us, them) if x]
known(cols[0])
end = time.time() + seconds
while time.time() < end:
    docs = [doc(i) for i in range(N)]
    made = []
    for c in cols:
        c.drop()
        c.insert_many(docs)
    for _ in range(R.choice([1, 2, 3, 4])):
        ks, o = index()
        try:
            for c in reversed(cols): name = c.create_index(ks, name=f"i{len(made)}", **o)       # MongoDB first: what it refuses isn't made here either
            made.append((name, ks, o))
        except OperationFailure: pass
    for _ in range(40):
        q = filt()
        try: scan = read(cols[0], q, [("$natural", 1)])
        except OperationFailure: continue
        got = read(cols[0], q)
        runs += 1
        if got[0] != scan[0]: told("not what a scan finds", q, made, [x for x in scan[0] if x not in got[0]][:9], [x for x in got[0] if x not in scan[0]][:9], [docs[i] for i in set(got[0]) ^ set(scan[0])][:3])
        least, by, named = scan[1], "scan", {k for x in [q, *q.get("$and", [])] for k in x}
        for name, ks, o in made:
            try: hinted = read(cols[0], q, name)
            except OperationFailure: continue
            if hinted[0] != scan[0] and not o: told("the hint gives another answer", q, name, ks, o, [docs[i] for i in set(hinted[0]) ^ set(scan[0])][:3])
            # One that holds only some documents may be right by luck. Hopping from value to value of a field that the filter doesn't name is
            # tried by skipscan.py.
            elif not o and ks[0][0] in named and hinted[0] == scan[0] and hinted[1] < least: least, by = hinted[1], name
        used += got[1] < N
        # a document costs more to read than a key, so what is chosen may read more keys
        if got[0] and got[1] > 3 * least + ROOM: dear(f"reads {got[1]}, and {least} by {by}", q, made)
        if them:
            theirs = read(cols[1], q)
            if theirs[0] != got[0] and theirs[0] == read(cols[1], q, [("$natural", 1)])[0]: told("MongoDB finds others", q, made, [docs[i] for i in set(got[0]) ^ set(theirs[0])][:3])
            # (a filter that contradicts itself is left out: MongoDB may notice, and nobody asks for that)
            if got[0] and got[1] > 3 * theirs[1] + ROOM: dear(f"reads {got[1]}, and MongoDB {theirs[1]}", q, made)
for c in cols: c.drop()
print(f"{runs} filters, {used} of them by reading less than a scan, {bad} wrong, {slow} read too much")
sys.exit(bad > 0 or slow > 3 + runs / 100)
