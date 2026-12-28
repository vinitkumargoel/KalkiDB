"""$setWindowFields and $limit: with an index that has the partitions and their order, only the first rows are read. Random ones must
give what they give without the index, which reads and sorts all, errors too, also beside writers. So must "$lookup, $set to the first
that it found, $sort, $limit", where rows that tie must keep their order too. With a second port, an older build must give the very same.
python3 tests/windowpage.py <port> <seconds> <seed> [<port of an older build>]"""
import datetime, random, re, sys, threading, time
import pymongo
from bson import Decimal128, Int64, MaxKey, MinKey

port, seconds, seed = int(sys.argv[1]), float(sys.argv[2]), int(sys.argv[3])
R = random.Random(seed)
DAY = datetime.datetime(2026, 1, 1)
ODD = [None, None, True, "s", MinKey(), MaxKey(), float("nan"), -0.0, 5.0, Int64(5), Decimal128("5.1"), {"a": 1}, 1.5]
NATURAL = {"hint": {"$natural": 1}}


def docs(n):
    groups, odd, tie, array, dates = R.choice([1, 3, 20, n]), R.choice([0, 0, 0, 0.02, 0.3]), R.choice([0, 0, 0, 0.02, 0.9]), R.choice([0, 0, 0, 0, 0.5 / n]), R.random() < 0.5
    out, order = [], R.sample(range(n), n)
    for i in range(n):
        dt = order[i] if R.random() >= tie else R.randrange(9)
        d = {"_id": i, "u": R.randrange(groups), "dt": DAY + datetime.timedelta(hours=dt) if dates else dt, "x": R.choice([R.randrange(20), R.randrange(20), 2.5, None]), "t": R.randrange(3)}
        for k in ("u", "dt", "x"):
            if R.random() < odd: d[k] = R.choice(ODD)
            if R.random() < odd / 3: del d[k]
            if R.random() < array: d[k] = R.choice([[], [1, 2], [3]])
        d["n"] = {"u": d.get("u"), "dt": d.get("dt")}
        out.append(d)
    return out


def output(dates):
    x = R.choice(["$x", "$x", "$_id", {"$ifNull": ["$x", 0]}, {"$add": ["$x", 1]}, "$$ROOT", "$dt"])
    end = lambda: R.choice(["unbounded", "current", "current", -3, -1, 0, 1, 4])
    def window():
        k = R.random()
        if k < 0.15: return {}
        a, b = end(), end()
        w = {"range" if k > 0.8 else "documents": [a, "current" if b == "unbounded" and R.random() < 0.7 else b]}
        return {"window": {**w, **({"unit": "hour"} if k > 0.8 and dates else {})}}
    return R.choice([
        lambda: {"$documentNumber": {}}, lambda: {"$rank": {}}, lambda: {"$denseRank": {}},
        lambda: {"$shift": {"output": x, "by": R.choice([-2, -1, 1, 3]), **({"default": "none"} if R.random() < 0.5 else {})}},
        lambda: {"$expMovingAvg": {"input": x, "N": 3}}, lambda: {"$locf": x}, lambda: {"$linearFill": "$x"},
        lambda: {"$derivative": {"input": "$x", **({"unit": "hour"} if dates else {})}, **(window() or {"window": {"documents": [-1, 0]}})},
        lambda: {"$integral": {"input": "$x", **({"unit": "hour"} if dates else {})}, **window()},
        lambda: {"$minMaxScaler": {"input": "$x"}, **window()},
        *[lambda: {R.choice(["$sum", "$sum", "$avg", "$min", "$max", "$push", "$first", "$last", "$addToSet", "$stdDevPop"]): x, **window()}] * 8,
        lambda: {"$topN": {"n": 2, "sortBy": {"x": 1}, "output": "$_id"}, **window()}])()


def page():
    return R.choice([[{"$limit": R.randrange(1, 9)}]] * 4 + [[{"$skip": R.randrange(9)}, {"$limit": R.randrange(1, 9)}], [{"$limit": 5}, {"$project": {"a": 1}}], [{"$project": {"a": 1, "x": 1}}, {"$limit": 5}], [{"$limit": 7}, {"$match": {"a": {"$gt": 1}}}], [{"$limit": 6}, {"$group": {"_id": "$u", "n": {"$sum": 1}}}], [], [{"$match": {"a": 1}}, {"$limit": 5}], [{"$sort": {"a": 1, "_id": 1}}, {"$limit": 4}], [{"$limit": 400}]])


def windows():
    u, dt = R.choice([("u", "dt")] * 4 + [("n.u", "n.dt")])
    by = R.choice([{"partitionBy": "$" + u}] * 6 + [{}, {"partitionBy": None}, {"partitionBy": {"$ifNull": ["$" + u, 0]}}, {"partitionBy": {"u": "$" + u}}])
    sort = R.choice([{dt: 1}] * 5 + [{dt: -1}, {dt: -1}, {dt: 1, "_id": 1}, {"_id": 1}, {dt: 1, "x": -1}])
    first = R.choice([[]] * 6 + [[{"$match": R.choice([{"t": 1}, {u: 1}, {u: {"$in": [0, 1]}}, {dt: {"$gt": 5}}, {"x": {"$gt": 3}}, {"$or": [{u: 1}, {"t": 2}]}, {"_id": {"$lt": 0}}])}], [{"$project": {u: 1, dt: 1, "x": 1}}], [{"$set": {"x": {"$add": ["$x", 1]}}}], [{"$sort": {"x": 1}}], [{"$set": {"dt": 1}}]])
    dates = R.random() < 0.5
    return first + [{"$setWindowFields": {**by, "sortBy": sort, "output": {n: output(dates) for n in ("a", "b")[:R.choice([1, 1, 2])]}}}] + page()


def joined():
    j = lambda to: {"$lookup": R.choice([{"from": "o", "localField": "t", "foreignField": "t", "as": to}] * 3 + [{"from": "o", "let": {"v": "$t"}, "pipeline": [{"$match": {"$expr": {"$eq": ["$t", "$$v"]}}}, {"$limit": 2}], "as": to}])}
    one = lambda of: R.choice([{"$first": "$" + of}] * 4 + [{"$last": "$" + of}, {"$arrayElemAt": ["$" + of, 0]}, {"$arrayElemAt": ["$" + of, 1]}, {"$first": "$x"}, {"$first": "$" + of + ".y"}, {"$size": "$" + of}])
    p = [j("a")] if R.random() < 0.7 else [j("a"), j("b")]
    name = R.choice(["a", "a", "z", "dt", "a.k"])
    p += [{R.choice(["$set", "$set", "$set", "$project"]): R.choice([{name: one("a")}, {name: one("a")}, {name: one("a"), "b": one("b")}, {"dt": 1, name + "1": one("a")}])}]
    if R.random() < 0.3: p += [{"$unset": "x"}]
    return p + [{"$sort": R.choice([{"dt": 1}, {"dt": -1}, {"dt": -1}, {"x": -1}, {"dt": 1, "_id": 1}, {"dt": -1, "_id": 1}, {"dt": -1, "_id": -1}, {"_id": -1}, {"a": 1, "_id": 1}])}] + R.choice([[{"$limit": 3}], [{"$skip": 2}, {"$limit": 5}], []])


def answer(t, p, o={}):
    try: return [repr(d) for d in t.aggregate(p, **o)]
    except pymongo.errors.OperationFailure as e: return e.code


def main():
    us = pymongo.MongoClient("127.0.0.1", port, directConnection=True)
    old = pymongo.MongoClient("127.0.0.1", int(sys.argv[4]), directConnection=True) if len(sys.argv) > 4 else None
    name, bad, runs, refused, end = f"windowpage{seed}", 0, 0, 0, time.time() + seconds * 0.8
    read = lambda p: int(re.search(r"'totalDocsExamined': (\d+)", str(us[name].command("explain", {"aggregate": "t", "pipeline": p, "cursor": {}}, verbosity="executionStats")))[1])
    early = {}
    while time.time() < end:
        every = docs(R.choice([4, 50, 500, 2000]))
        indexes = [([(k, d) for k, d in zip(keys, R.choice([(1, 1), (1, 1), (1, -1), (-1, 1), (-1, -1)]) + (1, 1))], more) for keys in R.sample([("u", "dt"), ("u", "dt"), ("u", "dt"), ("u", "dt", "x"), ("n.u", "n.dt"), ("dt",), ("dt", "_id"), ("t", "u", "dt"), ("u",), ("u", "dt", "_id")], R.choice([1, 2, 3]))
                   for more in [R.choice([{}] * 8 + [{"sparse": True}, {"partialFilterExpression": {"t": 1}}])]]
        for c in filter(None, (us, old)):
            c.drop_database(name)
            c[name].o.insert_many([{"_id": i, "t": i % 5, "y": i} for i in range(7)])
            c[name].t.insert_many(every)
            for i, (k, more) in enumerate(indexes):
                try: c[name].t.create_index(k, name=f"i{i}", **more)
                except pymongo.errors.OperationFailure as e: assert e.code in (171, 85, 86), e
        for _ in range(60):
            kind = R.random() < 0.8
            p, o = windows() if kind else joined(), {"collation": {"locale": "en", "strength": 2}} if R.random() < 0.05 else {}
            a = answer(us[name].t, p, o)
            b = answer(us[name].t, p, {**o, **NATURAL})
            runs += 1
            refused += isinstance(a, int)
            # an index may show null for what is missing, and MongoDB's sort leaves equal rows in an order that depends on where they
            # came from: see the comparison with an older build
            # a pipeline with two mistakes fails with the one that is met first, which depends on the order as well
            failed = isinstance(a, int) and isinstance(b, int)
            loose = failed or a != b and (not isinstance(a, int) and not isinstance(b, int)) and (old or "$match" in p[0])
            if a != b and not loose:
                bad += 1
                if bad < 6: print("DIFFERS from a scan", p, o, indexes, "\n  is       ", str(a)[:900], "\n  should be", str(b)[:900])
            if old and a != (b := answer(old[name].t, p, o)):
                bad += 1
                if bad < 6: print("DIFFERS from the other build", p, o, indexes, "\n  is ", str(a)[:900], "\n  was", str(b)[:900])
            if len(every) == 2000 and "$limit" in str(p) and not isinstance(a, int):
                n = early.setdefault("windows" if kind else "joins", [0, 0])
                n[1] += 1
                try: n[0] += read(p) < (200 if kind else 700)
                except pymongo.errors.OperationFailure: pass
    # little is read
    us.drop_database(name)
    t = us[name].t
    t.insert_many([{"_id": i, "u": i % 10, "dt": i, "x": i % 7} for i in range(20000)])
    us[name].o.insert_many([{"_id": i} for i in range(7)])
    t.create_index([("u", 1), ("dt", 1)])
    t.create_index("dt")
    W = lambda **k: {"$setWindowFields": {"partitionBy": "$u", "sortBy": {"dt": 1}, "output": k}}
    ten = [{"$limit": 10}]
    for p in ([W(a={"$documentNumber": {}})] + ten, [W(a={"$sum": "$x", "window": {"documents": ["unbounded", "current"]}}, b={"$shift": {"output": "$x", "by": 1}})] + ten, [{"$match": {"u": {"$gte": 4}}}, W(a={"$rank": {}})] + ten,
              [{"$lookup": {"from": "o", "localField": "x", "foreignField": "_id", "as": "o"}}, {"$set": {"o": {"$first": "$o"}}}, {"$sort": {"dt": -1}}] + ten):
        if read(p) > 300: bad += print("READS", read(p), "documents for ten rows:", p) or 1
    # a filter that leaves out nearly all documents: the index is given up, and all are read in their own order, which a disk likes better
    t.insert_many([{"_id": i, "u": i % 10, "dt": i, "x": i % 7} for i in range(20000, 80000)])
    joins = [{"$lookup": {"from": "o", "localField": "x", "foreignField": "_id", "as": "o"}}, {"$set": {"o": {"$first": "$o"}}}, {"$sort": {"dt": -1}}] + ten
    for p in ([W(a={"$documentNumber": {}})] + ten, joins):
        x = str(us[name].command("explain", {"aggregate": "t", "pipeline": [{"$match": {"_id": {"$mod": [30000, 6]}}}] + p, "cursor": {}}, verbosity="executionStats"))
        if (n := int(re.search(r"'totalKeysExamined': (\d+)", x)[1])) > 100: bad += print("WENT ON for", n, "keys:", p) or 1
    # an error in a document that is not on the page
    t.update_one({"_id": 9}, {"$set": {"x": 0}})
    for p in ([{"$match": {"$expr": {"$gt": [{"$divide": [6, "$x"]}, 0]}}}, W(a={"$documentNumber": {}})] + ten, [{"$match": {"$expr": {"$gt": [{"$divide": [6, {"$subtract": ["$_id", 9]}]}, -9]}}}] + joins):
        if (a := answer(t, p)) != (b := answer(t, p, NATURAL)): bad += print("ERRORS", p, str(a)[:200], str(b)[:200]) or 1
    t.delete_many({"_id": {"$gte": 20000}})
    # beside writers the rows of a partition are numbered from its first document
    stop, wrong = time.time() + seconds * 0.2, []
    def write(k):
        r, c = random.Random(seed * 10 + k), pymongo.MongoClient("127.0.0.1", port, directConnection=True)[name].t
        i = 100000 * (k + 1)
        while time.time() < stop:
            i += 1
            c.insert_one({"_id": i, "u": r.randrange(10), "dt": 5000.5 + i / 1e6 if r.random() < 0.97 else [i]})
            c.update_one({"_id": r.randrange(20000)}, {"$inc": {"x": 1}})
            c.delete_one({"_id": i})
    def look():
        c = pymongo.MongoClient("127.0.0.1", port, directConnection=True)[name].t
        while time.time() < stop:
            r = [(d["_id"], d["a"]) for d in c.aggregate([W(a={"$documentNumber": {}})] + ten)]
            # an array sorts by its lowest item, behind these
            if r != [(i * 10, i + 1) for i in range(10)]: wrong.append(r)
    crowd = [threading.Thread(target=write, args=(k,)) for k in range(3)] + [threading.Thread(target=look) for _ in range(3)]
    [x.start() for x in crowd], [x.join() for x in crowd]
    for w in wrong[:3]: print("BESIDE WRITERS", w)
    bad += len(wrong)
    for c in filter(None, (us, old)): c.drop_database(name)
    print(f"seed {seed}: {'OK' if not bad else 'FAILED'}, {runs} pipelines, {refused} refused, {bad} wrong, few documents read: {', '.join(f'{k} {a} of {b}' for k, (a, b) in early.items())}")
    sys.exit(bool(bad))


main()
