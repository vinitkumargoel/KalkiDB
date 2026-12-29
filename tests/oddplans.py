"""Random indexes of every kind (compound, descending, sparse, partial, hidden, hashed, wildcard, with a collation) over values of every
type: whatever order a filter is asked for in, and whichever plan is given up on the way, the answer must be a scan's. Also in transactions,
beside others that write between the batches, for findAndModify and for groups that only want the first or last document.
python3 tests/oddplans.py <port> <seconds> <seed> [<MongoDB port>]"""
import datetime, decimal, random, sys, time, unicodedata
import pymongo
from bson import Binary, Code, Decimal128, Int64, MaxKey, MinKey, ObjectId, Regex, Timestamp, decode, encode
from pymongo.errors import OperationFailure
port, seconds, seed = int(sys.argv[1]), float(sys.argv[2]), int(sys.argv[3])
R = random.Random(seed)
us = pymongo.MongoClient("127.0.0.1", port, directConnection=True)
them = pymongo.MongoClient("127.0.0.1", int(sys.argv[4]), directConnection=True) if len(sys.argv) > 4 else None
member = "setName" in us.admin.command("hello")
ODD = [0, -0.0, 0.0, 1, 1.0, Int64(1), Decimal128("1"), Decimal128("1.00"), 2, 2.5, Decimal128("2.5"), 2**53, float(2**53), Int64(2**53 + 1), float("nan"), Decimal128("NaN"), float("inf"), Decimal128("-Infinity"), None, None, "a", "A", "á", "b", "", "a\0b",
       True, False, Regex("^a"), ObjectId("0" * 24), Timestamp(1, 1), datetime.datetime(2020, 1, 1), Binary(b"a"), Binary(b"a", 5), Code("a"), MinKey(), MaxKey(), [], [1], [2, 1], [None], [[1]], [[]], {}, {"x": 1}, {"x": None}, [{"x": 1}, {"x": 3}], [{}, 1], "long" * 300, "long" * 300 + "x"]
F = ["a", "b", "c", "a.x", "b.x"]
bad = runs = 0


def told(*a):
    global bad
    bad += 1
    if bad < 6: print("DIFFERS", *[str(x)[:700] for x in a], sep="\n   ")


def plain(x, strength=0):
    """Values that sort as equal may change places in an order: equal numbers of different types, every NaN, and strings that a collation of
    this strength takes for equal (1: neither accents nor case count, 2: only case doesn't)."""
    if isinstance(x, dict): return {k: plain(v, strength) for k, v in x.items()}
    if isinstance(x, list): return [plain(v, strength) for v in x]
    if type(x) is str and strength:    # not Code, which no collation applies to
        if strength == 1: x = "".join(c for c in unicodedata.normalize("NFD", x) if not unicodedata.combining(c))
        return x.lower()
    if isinstance(x, Decimal128): x = x.to_decimal()
    return x if isinstance(x, (bool, str, type(None))) else "NaN" if x != x else float(x) + 0.0 if isinstance(x, (int, float, decimal.Decimal)) else x


def b2(d): return [bytes(encode(x)) for x in d]


def index():
    keys = R.choice([lambda: [R.choice(F)], lambda: [R.choice(F), "_id"], lambda: R.sample(F[:3], 2), lambda: R.sample(F[:3], 2) + ["_id"], lambda: ["n"], lambda: ["m"], lambda: ["few"], lambda: ["few", "m"], lambda: ["few", R.choice(F)], lambda: [R.choice(F), "n"], lambda: [R.choice(F), "few"], lambda: ["m", "_id"], lambda: ["$**"], lambda: ["few", "n", "m"], lambda: ["end"]])()
    kind = R.random()
    ks = [(k, R.choice([1, 1, -1])) for k in keys]
    o = R.choice([{}] * 6 + [{"sparse": True}, {"partialFilterExpression": {"few": 1}}, {"partialFilterExpression": {"a": {"$gte": 1}}}, {"collation": {"locale": "en", "strength": 1}}, {"hidden": True}])
    if keys == ["$**"]: ks, o = [("$**", 1)], {}
    elif kind < .08 and len(ks) < 3: ks[0] = (ks[0][0], "hashed"); o = {}
    return ks, o


def cond(pool):
    v = lambda: R.choice(pool)
    p = R.choice(F + ["few", "few", "few", "end", "end", "end"])
    if p == "few": return {p: R.choice([1, 1, 1, 2, {"$in": [1, 2]}, {"$gte": 2}, {"$ne": 0}])}
    if p == "end": return {p: R.choice([1, 1, {"$gt": 0}, {"$nin": [0, None]}])}
    k = R.random()
    if k < .35: return {p: {"$eq": v()}}
    if k < .6:
        return {p: {R.choice(["$gt", "$gte", "$lt", "$lte"]): R.choice([0, 1, "a", v()])}}
    return R.choice([{p: {"$in": [x for x in (v(), v(), None) if not isinstance(x, Regex)]}}, {p: {"$exists": R.random() < .5}}, {p: None}, {p: {"$ne": v()}}, {p: {"$gt": 0, "$lt": 2}}, {p: {"$type": "number"}}, {p: {"$regex": "^a"}}, {p: {"$elemMatch": {"$gte": 1}}}, {p: {"$size": 1}},
                     {"$expr": {R.choice(["$eq", "$gt", "$lte"]): ["$" + p, {"$literal": v()}]}}, {"n": {"$gte": R.randrange(N)}}, {"m": {"$lt": R.randrange(N)}}])


def filt(pool):
    k = R.random()
    c = lambda: cond(pool)
    if k < .4: return c()
    if k < .75: return {"$and": [c(), c()]}
    if k < .95: return {"$or": [c(), c()]}
    return {"$and": [c(), {"$or": [c(), c()]}]}


def answer(f):
    try: return b2(f())
    except OperationFailure as e: return e.code


end = time.time() + seconds
while time.time() < end:
    N = R.choice([300, 1500, 1500, 4000])
    pool = R.sample(ODD, R.choice([3, 6, 12, 20]))
    if R.random() < .45: pool = [x for x in pool if not isinstance(x, list)] or [1]
    wide = R.random() < .5    # fields that differ between documents
    def val(): return R.choice(pool) if not wide or R.random() < .3 else R.randrange(N)
    stop = R.randrange(N)
    def doc(i):
        d = {"_id": i, "n": i, "m": i * 7919 % N, "few": 1 if R.random() < .06 else 2 if R.random() < .05 else 0, "end": int(abs(i - stop) < N // 12), "w": int(R.random() < .1)}
        for f in "abc":
            if R.random() < .9: d[f] = {"x": val()} if R.random() < .1 else val()
        return d
    docs = [doc(i) for i in range(N)]
    R.shuffle(docs)
    cs = [us.plans[f"t{seed}"]] + ([them.plans[f"t{seed}"]] if them else [])
    ixs = [index() for _ in range(R.randrange(2, 8))]
    for c in cs:
        c.drop(); c.insert_many(docs)
        for ks, o in ixs:
            try: c.create_index(ks, **o)
            except OperationFailure as e:
                if e.code not in (85, 86, 171, 16766, 67, 16746): print("index", ks, o, e)
        c.delete_many({"_id": {"$in": list(range(0, N, 17))}})
    t, dirty = cs[0], False
    for _ in range(60):
        if time.time() > end: break
        runs += 1
        f, way = filt(pool), R.randrange(9)
        keys = [(k, R.choice([1, -1])) for k in dict.fromkeys(R.choice([["_id"], ["n"], ["m"], ["a"], ["b"], ["a", "b"], ["few", "m"], ["c"], ["b.x"], ["m"], ["n"], ["a.x"]]))]
        tie = keys[-1][0] == "_id" or R.random() < .7
        if tie and keys[-1][0] != "_id": keys.append(("_id", R.choice([1, -1])))
        skip, limit = R.choice([0, 0, 0, 2, 30]), R.choice([0, 0, 1, 1, 3, 10, 10, 50, 1001])
        o = {"collation": {"locale": "en", "strength": R.choice([1, 2])}} if R.random() < .12 else {}
        said = (seed, f, keys, skip, limit, o, "way", way, "indexes", ixs)
        ks = {"_k": {"$meta": "sortKey"}}
        if way <= 2:
            q = lambda **k: t.find(f, None if tie else ks, sort=keys, skip=skip, limit=limit, batch_size=R.choice([0, 2, 40]), **o, **k)
            a, b = answer(q), answer(lambda: q(hint=[("$natural", 1)]))
            if not tie and not isinstance(a, int) and not isinstance(b, int): a, b = [[encode({"k": plain(decode(x)["_k"], o["collation"]["strength"] if o else 0)}) for x in y] for y in (a, b)]
            if a != b and not (isinstance(a, int) and isinstance(b, int)): told(*said, a if isinstance(a, int) else [decode(x) for x in a[:4]], b if isinstance(b, int) else [decode(x) for x in b[:4]], isinstance(a, list) and len(a), isinstance(b, list) and len(b))
            if them and tie and not dirty and R.random() < .5:
                z = answer(lambda: cs[1].find(f, sort=keys, skip=skip, limit=limit, **o))
                if z != b and not isinstance(z, int): told("MONGODB", *said, b if isinstance(b, int) else [decode(x) for x in b[:3]], [decode(x) for x in z[:3]], isinstance(b, list) and len(b), len(z))
        elif way == 3 and member and (dirty := True):
            with us.start_session() as s, s.start_transaction():
                if R.random() < .6 and all(len(k) == 1 for k, _ in ixs):   # others may refuse arrays in two fields
                    for i in R.sample(range(N), 3): t.replace_one({"_id": i}, {k: v for k, v in doc(i).items() if k != "_id"}, session=s)
                    t.delete_one({"_id": R.randrange(N)}, session=s)
                else: t.find_one({}, session=s)
                got = []
                for hint in ({}, {"hint": [("$natural", 1)]}):
                    try:
                        cu, l = t.find(f, sort=keys, skip=skip, limit=limit, batch_size=R.choice([2, 40, 1000]), session=s, **o, **hint), []
                        for x in cu:
                            l.append(x)
                            if len(l) % 41 == 3 and R.random() < .3:
                                try: t.with_options(write_concern=pymongo.WriteConcern(1)).update_many({"_id": {"$in": R.sample(range(N), 5)}, "w": 1}, {"$inc": {"m": 1}})
                                except OperationFailure: pass
                        got.append(b2(l))
                    except OperationFailure as e: got.append(e.code)
                    if isinstance(got[-1], int): break
                if len(got) == 2 and tie and got[0] != got[1]: told("IN A TRANSACTION", *said, got[0] if isinstance(got[0], int) else [decode(x) for x in got[0][:4]], got[1] if isinstance(got[1], int) else [decode(x) for x in got[1][:4]], len(got[0]) if isinstance(got[0], list) else 0)
                try: s.abort_transaction()
                except OperationFailure: pass
        elif way == 4 and tie and (dirty := True):   # others write between the batches: what they leave alone is there once, in order
            b = answer(lambda: t.find({"$and": [f, {"w": 0}]}, sort=keys, hint=[("$natural", 1)], **o))
            if isinstance(b, int): continue
            seen, i = [], 0
            try:
                for x in t.find(f, sort=keys, batch_size=R.choice([2, 7, 101]), **o):
                    if x["w"] == 0: seen.append(x)
                    i += 1
                    if i in (3, 30, 102, 250):
                        for _ in range(4):
                            j = R.randrange(N); d = {**doc(j), "w": 1}; del d["_id"]
                            t.replace_one({"_id": j, "w": 1}, d)
                        t.delete_one({"w": 1})
            except OperationFailure as e:
                if e.code not in (2, 171): told("ERROR", *said, e)   # what the others write may have arrays in both fields of the order (2) or of an index (171)
                continue
            if b2(seen) != b: told("WHILE OTHERS WRITE", *said, seen[:4], [decode(x) for x in b[:4]], len(seen), len(b))
        elif way == 5 and tie and (dirty := True):
            b = answer(lambda: t.find(f, sort=keys, limit=1, hint=[("$natural", 1)], **o))
            a = answer(lambda: [x for x in [t.find_one_and_update(f, {"$set": {"z": 1}}, sort=keys, **o)] if x])
            if a != b and not (isinstance(a, int) and isinstance(b, int)): told("FINDANDMODIFY", *said, a if isinstance(a, int) else [decode(x) for x in a], b if isinstance(b, int) else [decode(x) for x in b])
        else:
            p = [{"$match": f}] if R.random() < .5 else []
            if R.random() < .8: p.append({"$sort": dict(keys)})
            else: tie = False
            of = lambda: R.choice(["$$ROOT", "$_id", "$a", "$b", {"$ifNull": ["$c", 7]}, "$n"])
            g = {"_id": R.choice(["$" + R.choice(F[:3] + ["a.x", "few", "b"]), {"q": "$a"}]), **{n: {R.choice(["$first", "$last"]): of()} for n in R.sample("xyz", R.choice([0, 1, 1, 2]))}}
            canon = lambda l: l if isinstance(l, int) else sorted(l)
            a, b = [canon(answer(lambda: t.aggregate(p + x, **o))) for x in ([{"$group": g}], [{"$group": {**g, "all": {"$sum": 1}}}, {"$unset": "all"}])]
            if not any("$sort" in x for x in p) and len(g) > 1: continue
            if not tie and not isinstance(a, int):   # which document comes first is anyone's guess
                a, b = [len(x) if isinstance(x, list) else x for x in (a, b)]
            if a != b and 175 not in (a, b): told("GROUP", seed, p, g, o, ixs, a if isinstance(a, int) else [decode(x) for x in a if x not in b][:3], b if isinstance(b, int) else [decode(x) for x in b if x not in a][:3])
        if bad > 40: break
for c in cs: c.drop()
print(f"seed {seed}: {'FAILED' if bad else 'OK'}, {runs} queries, {bad} differ")
sys.exit(bool(bad))
