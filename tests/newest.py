"""The newest document of each group, and the lowest and highest value: reports that pass over most of an index must answer what
they answer without it, in the same order. Random ones over values of every type, then beside writers. With a second port, an
older build must give the very same.
python3 tests/newest.py <port> <seconds> <seed> [<port of an older build>]"""
import datetime, random, re, sys, threading, time
import pymongo
from bson import Decimal128, Int64, MaxKey, MinKey, ObjectId, Regex

port, seconds, seed = int(sys.argv[1]), float(sys.argv[2]), int(sys.argv[3])
R = random.Random(seed)
DAY = datetime.datetime(2026, 1, 1)
KINDS = [lambda: R.randrange(40), lambda: DAY + datetime.timedelta(hours=R.randrange(60)), lambda: R.randrange(20) / 2, lambda: "s%d" % R.randrange(30), lambda: Int64(R.randrange(30))]
ODD = [None, None, None, MinKey(), MaxKey(), True, float("nan"), -0.0, 0.0, 5, 5.0, Int64(5), Decimal128("5"), Decimal128("5.1"), "", "S5", "s5", {"a": 1}, {}, Regex("a"), ObjectId(b"abcdefabcdef"), 2**60, -1.5, "x" * 2000]
ARRAYS = [[], [1, 9], [None], [{"b": 3}], [[2]]]
MISSING = object()


def profile():
    """A field's values: mostly of one type, as in life, with some that are not."""
    one, odd, none, array = R.choice(KINDS), R.choice([0, 0, 0, 0.01, 0.2]), R.choice([0, 0, 0.05, 0.4]), R.choice([0, 0, 0, 0, 0.01])
    def value():
        k = R.random()
        if k < array: return R.choice(ARRAYS)
        if k < array + odd: return R.choice(ODD)
        if k < array + odd + none: return R.choice([None, MISSING]) if mixed else MISSING
        return one()
    mixed = R.random() < 0.5
    return value


def docs(n):
    u, dt, groups = profile(), profile(), R.choice([1, 2, 5, 40, n])
    us = [u() for _ in range(groups)]
    out = []
    for i in range(n):
        d = {"_id": i, "x": R.randrange(9), "t": R.randrange(2), "u": R.choice(us), "dt": dt(), "n": {"u": R.choice(us), "dt": dt()}}
        for o in (d, d["n"]):
            for k in ("u", "dt"):
                if o[k] is MISSING: del o[k]
        if R.random() < 0.02: d["n"] = R.choice([[], 3, None, [{"u": 1, "dt": 2}]])
        R.random() < 0.1 and d.pop("x")
        out.append(d)
    return out


def index():
    a = lambda: R.choice([1, 1, 1, -1])
    keys = R.choice([["u", "dt"]] * 12 + [["t", "u", "dt"]] * 4 + [["u", "dt", "x"], ["n.u", "n.dt"], ["n.u", "n.dt"], ["dt", "u"], ["u"], ["u", "dt", "_id"], ["u", "x", "dt"], ["x", "t", "u", "dt"]])
    more = R.choice([{}] * 9 + [{"sparse": True}, {"partialFilterExpression": {"t": 1}}, {"hidden": True}, {"collation": {"locale": "en", "strength": 2}}])
    return [(k, a()) for k in keys], more


def report():
    u, dt = R.choice([("u", "dt")] * 9 + [("n.u", "n.dt"), ("dt", "u"), ("t", "u"), ("u", "x")])
    key = R.choice(["$" + u] * 9 + [{"k": "$" + u}, {"k": "$" + u, "t": "$t"}, None])
    arg = lambda: R.choice(["$_id", "$_id", "$$ROOT", "$" + dt, "$x", {"$type": "$" + dt}, {"$add": ["$" + dt, 1]}, {"$ifNull": ["$" + dt, "none"]}, {"a": "$x"}])
    first = [{"$match": R.choice([{"t": 1}, {"t": 1}, {"t": 1, "x": 3}, {u: R.choice([3, "s3", 5, None])}, {u: {"$in": [1, 2, "s1", "s2"]}}, {dt: {"$gt": 5}}, {"$or": [{"t": 0}, {"t": 1}]}, {"t": 7}])}] if R.random() < 0.4 else []
    k = R.random()
    if k < 0.4:
        what = {"a": {R.choice(["$max", "$min"]): "$" + dt}}
        if R.random() < 0.5: what["b"] = {R.choice(["$max", "$min"]): "$" + R.choice([dt, dt, dt, "x"])}
        order = [] if R.random() < 0.5 else [{"$sort": {u: 1, dt: R.choice([1, -1])}}]
        if order and R.random() < 0.6: what["c"] = {R.choice(["$first", "$last"]): arg()}
    elif k < 0.8:
        order = [{"$sort": R.choice([{u: 1, dt: -1}] * 5 + [{u: 1, dt: 1}, {u: -1, dt: 1}, {u: -1, dt: -1}, {u: 1, dt: -1, "_id": -1}, {u: 1, dt: -1, "x": -1}, {dt: -1}])}]
        what = {n: {R.choice(["$first"] * 9 + ["$last", "$max"]): arg()} for n in "ab"[:R.choice([1, 1, 2])]}
    else:
        by, op = {dt: R.choice([1, -1])}, R.choice(["$top", "$bottom"])
        if R.random() < 0.2: by["x"] = 1
        order, what = [], {n: {op: {"sortBy": by, "output": arg()}} for n in "ab"[:R.choice([1, 1, 2])]}
    after = R.choice([[], [], [{"$sort": {"_id": 1}}], [{"$sort": {"_id": -1}}, {"$limit": 3}], [{"$limit": 2}], [{"$match": {"a": {"$ne": None}}}]])
    return first + order + [{"$group": {"_id": key, **what}}] + (after if k < 0.8 else [{"$sort": {"_id": R.choice([1, -1])}}] * (R.random() < 0.8))


def answer(t, p, o={}):
    try: return [repr(d) for d in t.aggregate(p, **o)]
    except pymongo.errors.OperationFailure as e: return e.code


def given(sort, indexes):
    """Does an index give this order, or its beginning? Then that says which of equal documents is the first."""
    turned = [(k, -d) for k, d in sort]
    return len(sort) < 2 or any(o == k[n:n + len(o)] for k, _ in indexes for o in (sort, turned, sort[:1], turned[:1]) for n in range(len(k)) if len(o) > 1 or len(k) == n + 1)


def main():
    us = pymongo.MongoClient("127.0.0.1", port, directConnection=True)
    old = pymongo.MongoClient("127.0.0.1", int(sys.argv[4]), directConnection=True) if len(sys.argv) > 4 else None
    name, bad, runs, checked, leapt, end = f"newest{seed}", 0, 0, 0, {}, time.time() + seconds * 0.7
    while time.time() < end:
        every, indexes = docs(R.choice([3, 60, 600, 2500])), [index() for _ in range(R.choice([1, 1, 1, 2, 3]))]
        late = every[:0] if R.random() < 0.7 else every[-len(every) // 4:]
        for c in filter(None, (us, old)):
            c.drop_database(name)
            c[name].t.insert_many(every[:len(every) - len(late)])
            for i, (k, more) in enumerate(indexes):
                try: c[name].t.create_index(k, name=f"i{i}", **more)
                except pymongo.errors.OperationFailure as e: assert e.code in (171, 17419, 85, 86), e
            for d in late:
                try: c[name].t.replace_one({"_id": d["_id"]}, d, upsert=True)
                except pymongo.errors.WriteError as e: assert e.code == 171, e
            c[name].t.delete_many({"_id": {"$mod": [17, 3]}})
        for _ in range(60):
            p, o = report(), {"collation": {"locale": "en", "strength": 2}} if R.random() < 0.05 else {}
            a = answer(us[name].t, p, o)
            runs += 1
            # a scan and a sort in place of the index must agree, where no index gives the very order, for then that says which of
            # equal documents is the first, nor null for what is missing
            by, g = next((s["$sort"] for s in p if "$group" not in s and "$sort" in s), {}), next(s["$group"] for s in p if "$group" in s)
            sorts = "$sort" in p[0] or "$sort" in p[1 % len(p)] and "$match" in p[0]
            if sorts and list(by.values()) == [1, -1] and g["_id"] == "$" + next(iter(by)) and next(iter(by)) != "t" and not any("'" + k + "'" in str(p[0].get("$match")) for k in by) and all(isinstance(v, str) for n in "abc" if n in g for v in g[n].values()) and not given(list(by.items()), indexes):
                b = answer(us[name].t, p, {**o, "hint": {"$natural": 1}})
                checked += 1
                if a != b:
                    bad += 1
                    if bad < 6: print("DIFFERS from a scan", p, o, indexes, "\n  is       ", str(a)[:700], "\n  should be", str(b)[:700])
            if old:
                b = answer(old[name].t, p, o)
                if a != b:
                    bad += 1
                    if bad < 6: print("DIFFERS from the other build", p, o, indexes, "\n  is ", str(a)[:900], "\n  was", str(b)[:900])
            if R.random() < 0.1 and not isinstance(a, int):
                kind = next(s["$group"] for s in p if "$group" in s)["a"]
                n = leapt.setdefault(next(iter(kind)) + (" sorted" if sorts else ""), [0, 0])
                n[1] += 1
                n[0] += "DISTINCT_SCAN" in str(us[name].command("explain", {"aggregate": "t", "pipeline": p, "cursor": {}}, verbosity="queryPlanner"))
    # few keys are read
    us.drop_database(name)
    t = us[name].t
    t.insert_many([{"_id": i, "t": 1, "u": i * 7919 % 20000 % 10, "dt": i // 3} for i in range(20000)])
    t.create_index([("u", 1), ("dt", 1)])
    t.create_index([("t", 1), ("u", 1), ("dt", 1)])
    G = lambda **k: {"$group": {"_id": "$u", **k}}
    for p in ([G(a={"$max": "$dt"})], [G(a={"$min": "$dt"}, b={"$max": "$dt"})], [{"$match": {"t": 1}}, {"$sort": {"u": 1, "dt": -1}}, G(a={"$first": "$_id"})],
              [{"$sort": {"u": 1, "dt": -1}}, G(a={"$first": "$$ROOT"})]):
        s = str(us[name].command("explain", {"aggregate": "t", "pipeline": p, "cursor": {}}, verbosity="executionStats"))
        n = int(re.search(r"'totalKeysExamined': (\d+)", s)[1]) + int(re.search(r"'totalDocsExamined': (\d+)", s)[1])
        if n > 1000 or "DISTINCT_SCAN" not in s: bad += print("READS", n, "for ten groups:", p) or 1
    # not with groups of a few documents, of which each would be looked for alone
    t.update_many({}, [{"$set": {"x": {"$floor": {"$divide": ["$_id", 3]}}}}])
    t.create_index([("x", 1), ("dt", 1)])
    s = str(us[name].command("explain", {"aggregate": "t", "pipeline": [{"$sort": {"x": 1, "dt": -1}}, {"$group": {"_id": "$x", "a": {"$first": "$_id"}}}], "cursor": {}}, verbosity="executionStats"))
    if "DISTINCT_SCAN" in s: bad += print("LOOKED FOR small groups:", s[:300]) or 1
    # beside writers each group is always there, and its newest document is never older than one that stays
    stop, wrong = time.time() + seconds * 0.3, []
    def write(k):
        r, c = random.Random(seed * 10 + k), pymongo.MongoClient("127.0.0.1", port, directConnection=True)[name].t
        i = 100000 * (k + 1)
        while time.time() < stop:
            i += 1
            u = r.randrange(10)
            c.insert_one({"_id": i, "t": 1, "u": u, "dt": 10000 + r.randrange(50)})
            c.update_one({"_id": i}, {"$inc": {"dt": 1}})
            if r.random() < 0.02:   # an array takes the index out of use for this
                c.insert_one({"_id": -i, "t": 1, "u": u, "dt": [1, 2]})
                c.delete_one({"_id": -i})
                if r.random() < 0.3:
                    c.drop_index("u_1_dt_1") if k == 0 else None
                    if k == 0: c.create_index([("u", 1), ("dt", 1)])
            c.delete_one({"_id": i})
    def read():
        c = pymongo.MongoClient("127.0.0.1", port, directConnection=True)[name].t
        n = 0
        while time.time() < stop:
            p = [[{"$sort": {"u": 1, "dt": -1}}, G(a={"$first": "$dt"})], [G(a={"$max": "$dt"}), {"$sort": {"_id": 1}}], [G(a={"$top": {"sortBy": {"dt": -1}, "output": "$dt"}}), {"$sort": {"_id": 1}}]][n % 3]
            n += 1
            try: r = [(d["_id"], d["a"]) for d in c.aggregate(p)]
            except pymongo.errors.OperationFailure as e:
                if e.code != 175: wrong.append((p, str(e)))
                continue
            if [k for k, _ in r] != list(range(10)) or any(not isinstance(v, list) and v < 6656 for _, v in r): wrong.append((p, r))
    crowd = [threading.Thread(target=write, args=(k,)) for k in range(3)] + [threading.Thread(target=read) for _ in range(3)]
    [x.start() for x in crowd], [x.join() for x in crowd]
    for w in wrong[:3]: print("BESIDE WRITERS", w)
    bad += len(wrong)
    for c in filter(None, (us, old)): c.drop_database(name)
    print(f"seed {seed}: {'OK' if not bad else 'FAILED'}, {runs} reports, {checked} compared with a scan, {bad} wrong, passed over documents: {', '.join(f'{k} {a} of {b}' for k, (a, b) in sorted(leapt.items()))}")
    sys.exit(bool(bad))


main()
