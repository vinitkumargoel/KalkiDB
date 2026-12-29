"""The $sort and $limit behind a $lookup and $unwind go in front of them where that changes nothing: "the newest orders with their
customers". Runs random ones and compares them, errors too, with the same behind a barrier that no stage can cross, and with a
second port (MongoDB, or an older build) if one is given.
python3 tests/answers/joinpage.py <port> <seconds> <seed> [<other port>]"""
import random, re, sys, time
import pymongo
from bson import Decimal128

port, seconds, seed = int(sys.argv[1]), float(sys.argv[2]), int(sys.argv[3])
R = random.Random(seed)
BARRIER = [{"$group": {"_id": None, "d": {"$push": "$$ROOT"}}}, {"$unwind": "$d"}, {"$replaceRoot": {"newRoot": "$d"}}]


def some(): return R.choice([0, 1, 2, 3, 4, 5, 2.0, None, "p", "q", Decimal128("2")])


def value():
    k = R.random()
    return [some() for _ in range(R.randrange(4))] if k < 0.1 else [{"x": some(), "y": some()} for _ in range(R.randrange(3))] if k < 0.2 else {"x": some(), "y": R.choice([some(), [1, some()]])} if k < 0.35 else some()


def doc(i): return {"_id": i, "dt": (i * 7919 + seed) % 1009, **{n: value() for n in "abc" if R.random() < 0.9}, "l": [some() for _ in range(R.randrange(4))]}


def lookup(to):
    """Mostly those that cannot fail."""
    l, f = R.choice(["a", "a", "b", "c", "a.x", "_id", "l"]), R.choice(["_id", "_id", "a", "b.x"])
    pipe = R.choice([[], [{"$project": {"a": 1, "b": 1}}], [{"$match": {"a": {"$gte": 1}}}], [{"$sort": {"_id": -1}}, {"$limit": 2}], [{"$sort": {"a": 1, "b": 1, "c": 1}}], [{"$set": {"z": {"$divide": [1, "$c"]}}}], [{"$match": {"$expr": {"$gt": [{"$add": ["$a", 1]}, 2]}}}],
                     [{"$lookup": {"from": "o", "localField": "a", "foreignField": "_id", "as": "deep"}}], [{"$count": "n"}], [{"$unwind": "$l"}]])
    k = R.random()
    if k < 0.5: j = {"localField": l, "foreignField": f}
    elif k < 0.7: j = {"localField": l, "foreignField": f, "pipeline": pipe}
    else: j = {"let": {"v": R.choice(["$" + l, "$" + l, "$$ROOT", {"$add": ["$" + l, 1]}])}, "pipeline": [{"$match": {"$expr": {"$eq": ["$" + f, R.choice(["$$v", "$$v", "$$v._id"])]}}}] + pipe}
    return {"$lookup": {"from": R.choice(["o", "o", "o", "shown", "none"]), **j, "as": to}}


def unwind(p):
    return {"$unwind": R.choice(["$" + p, "$" + p, {"path": "$" + p, "preserveNullAndEmptyArrays": True}, {"path": "$" + p, "includeArrayIndex": R.choice(["i", "i", "a", "b.x", "dt"]), "preserveNullAndEmptyArrays": R.random() < 0.5}])}


def joins():
    p = []
    for n in range(R.choice([1, 1, 1, 2, 3])):
        to = R.choice([f"j{n}", f"j{n}", f"j{n}", "a", "b.x", "dt", "_id"])
        p += R.choice([lambda: [lookup(to), unwind(to)]] * 5 + [lambda: [lookup(to)], lambda: [unwind("l")], lambda: [lookup(to), unwind(to + ".l")], lambda: [lookup(to), unwind(to), {"$match": {to + ".a": {"$gte": 1}}}]])()
    return p


def order():
    keys = R.choice([["dt"], ["dt"], ["dt"], ["a"], ["b"], ["a.x"], ["b.x"], ["b.y"], ["l"], ["l.0"], ["a", "b"], ["a", "l"], ["j0"], ["j0.a"], ["i"], []])
    return {"$sort": {**{k: R.choice([1, -1]) for k in keys}, "_id": R.choice([1, -1])}}


def answer(t, p, o):
    try: return list(t.aggregate(p, **o))
    except pymongo.errors.OperationFailure as e: return e.code


def same(x):
    if isinstance(x, dict): return {k: same(x[k]) for k in sorted(x)}
    if isinstance(x, Decimal128): x = x.to_decimal()
    return [same(v) for v in x] if isinstance(x, list) else float(x) if not isinstance(x, (str, bool, type(None))) else x


def rows(r): return r if isinstance(r, int) else [repr(same(d)) for d in r]
def places(r):
    """What an order says: MongoDB finds the documents to join in an order of its own."""
    return [repr(same(d.get("_id"))) for d in (r[0]["f"] if r and "f" in r[0] else r)]


def fused(p):
    """Is each $lookup followed by the $unwind of what it adds? A $sort passes others, and other $unwinds, also where that hides an error or makes one."""
    joins = [s["$lookup"]["as"] for s in p if "$lookup" in s]
    return len(joins) == sum("$unwind" in s for s in p) and all("$unwind" in q and (q["$unwind"] if isinstance(q["$unwind"], str) else q["$unwind"]["path"]) == "$" + s["$lookup"]["as"] for s, q in zip(p, p[1:] + [{}]) if "$lookup" in s)


us = pymongo.MongoClient("127.0.0.1", port, directConnection=True)
them = pymongo.MongoClient("127.0.0.1", int(sys.argv[4]), directConnection=True) if len(sys.argv) > 4 else None
alike = them and them.admin.command("buildInfo").get("allocator") == us.admin.command("buildInfo").get("allocator")   # an older build
name = f"joinpage{seed}"
end, runs, bad, refused = time.time() + seconds, 0, 0, 0
us.drop_database(name)
us[name].t.insert_many([doc(i) for i in range(3000)])
us[name].o.insert_many([doc(i) for i in range(3000)])
us[name].t.create_index("dt")
for keep in (False, True):   # only what is shown may be joined
    p = [{"$lookup": {"from": "o", "localField": "_id", "foreignField": "_id", "as": "j"}}, {"$unwind": {"path": "$j", "preserveNullAndEmptyArrays": keep}}, {"$sort": {"dt": -1}}, {"$limit": 10}]
    n = int(re.search(r"'totalDocsExamined': (\d+)", str(us[name].command("explain", {"aggregate": "t", "pipeline": p, "cursor": {}}, verbosity="executionStats")))[1])
    if n > 1000: bad += print("READS", n, "documents for ten") or 1
# without an index for the order a $sort in front would hold all of the collection, which some may not
us[name].long.insert_many([{"_id": i, "u": "%05d" % (i * 7919 % 40000) + "x" * 3000} for i in range(40000)])
p = [{"$lookup": {"from": "o", "localField": "none", "foreignField": "none", "as": "j"}}, {"$unwind": {"path": "$j", "preserveNullAndEmptyArrays": True}}, {"$sort": {"u": -1}}, {"$limit": 10}, {"$project": {"_id": 1}}]
us[name].o.delete_many({"_id": {"$gt": 0}})
r = answer(us[name].long, p, {"allowDiskUse": False})
if isinstance(r, int) or len(r) != 10: bad += print("NEEDS THE DISK", r) or 1
# pages of rows that tie must hold each row once
us[name].t.insert_many([{"dt": i % 7, "k": i % 3} for i in range(500)])
for by in ("dt", "k"):
    p = [{"$lookup": {"from": "o", "localField": "none", "foreignField": "none", "as": "j"}}, {"$unwind": "$j"}, {"$sort": {by: -1}}]
    seen = [d["_id"] for n in range(0, 3500, 100) for d in us[name].t.aggregate(p + [{"$skip": n}, {"$limit": 100}])]
    if len(seen) != 3500 or len(set(map(str, seen))) != 3500: bad += print("PAGES by", by, "show", len(seen), "rows,", len(set(map(str, seen))), "different ones") or 1
while time.time() < end:
    docs, others = [doc(i) for i in range(R.choice([5, 40, 400]))], [doc(i) for i in range(R.choice([3, 8]))]
    if R.random() < 0.6:
        for d in docs:   # sorts by two of its fields fail for few documents or none
            for n in "ab":
                if isinstance(d.get(n), list) and R.random() < 0.9: d[n] = 1
    indexes = R.sample(["dt", "a", "b", "b.x", "l"], R.randrange(4))
    view = joins()
    for c in filter(None, (us, them)):
        c.drop_database(name)
        c[name].t.insert_many(docs)
        c[name].o.insert_many(others)
        for k in indexes: c[name].t.create_index([(k, 1), ("_id", 1)] if k != "dt" else k)
        c[name].command("create", "shown", viewOn="o", pipeline=[{"$match": {"a": {"$ne": 2}}}])
        c[name].command("create", "v", viewOn="t", pipeline=view)
    for _ in range(100):
        first = [{"$match": R.choice([{"a": {"$gte": 1}}, {"dt": {"$gt": 200}}, {"_id": {"$lt": 9}}])}] if R.random() < 0.3 else []
        from_view = R.random() < 0.25
        mid = [] if from_view else first + joins()
        last = [order()] + R.choice([[{"$limit": R.randrange(1, 9)}]] * 3 + [[{"$skip": R.randrange(9)}, {"$limit": R.randrange(1, 9)}], [], [{"$match": {"j0.a": {"$ne": 1}}}, {"$limit": 3}], [{"$limit": 5}, {"$group": {"_id": "$dt", "n": {"$sum": 1}}}, {"$sort": {"_id": 1}}]])
        o = {"collation": {"locale": "en", "strength": 2}} if R.random() < 0.1 and not from_view else {}
        o["batchSize"] = R.choice([1, 2, 1000])
        t = "v" if from_view else "t"
        if R.random() < 0.1 and not from_view: mid, last = [{"$facet": {"f": mid + last}}] if not any("none" == s.get("$lookup", {}).get("from") for s in mid) else mid, [] if not any("none" == s.get("$lookup", {}).get("from") for s in mid) else last
        a = answer(us[name][t], mid + last, o)
        # stages in a $facet and behind a view have a barrier of their own in front of the $sort
        inner = mid[0]["$facet"]["f"] if mid and "$facet" in mid[0] else None
        cut = next((i for i, s in enumerate(inner or []) if "$sort" in s), 0)
        written = [{"$facet": {"f": inner[:cut] + BARRIER + inner[cut:]}}] if inner else mid + BARRIER + last
        b = answer(us[name][t], written, o)
        runs += 1
        refused += isinstance(b, int)
        whole = inner or (view if from_view else mid)
        # a filter that goes into the $lookup may leave out the document that is an error
        moves = any("$match" in s for s in (whole + last)[1:])
        failed = isinstance(a, int) or isinstance(b, int)
        if rows(a) != rows(b) and (not failed or fused(whole) and not moves and not (isinstance(a, int) and isinstance(b, int))):
            bad += 1
            if bad <= 5: print("DIFFERS", "view" if from_view else "", view if from_view else "", mid + last, o, indexes, "\n  is       ", a if isinstance(a, int) else a[:4], "\n  should be", b if isinstance(b, int) else b[:4])
        if them:
            m = answer(them[name][t], mid + last, o)
            # with a filter that moves, MongoDB may meet another document that is an error
            if rows(a) != rows(m) if alike else not (failed or isinstance(m, int)) and places(a) != places(m) and not any(s.get("$lookup", {}).get("as") in ("_id", "dt", "b.x") for s in whole) and not any(k in str(whole + last) for k in ("'l.0'", "'includeArrayIndex': 'b.x'")):
                bad += 1
                if bad <= 5: print("OTHER", view if from_view else "", mid + last, o, indexes, "\n  ours ", a if isinstance(a, int) else a[:4], "\n  other", m if isinstance(m, int) else m[:4])
for c in filter(None, (us, them)): c.drop_database(name)
print(f"seed {seed}: {'OK' if not bad else 'FAILED'}, {runs} pipelines, {refused} refused, {bad} wrong")
sys.exit(bool(bad))
