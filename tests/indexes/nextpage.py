"""The next page of a sorted list, asked for as {$or: [{a: {$gt: x}}, {a: x, _id: {$gt: y}}]}: an index is read from where the branches of the
$or say, which must find what a scan finds. Random branches, orders and values of every type, arrays that come later, indexes that are
partial, sparse, descending or have a collation; also in transactions, for findAndModify, page after page, and beside writers.
python3 tests/indexes/nextpage.py <port> <seconds> <seed>"""
import datetime, random, sys, threading, time
import os
sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
from common import threads as thread_errors
thread_errors.watch()
import pymongo
from bson import Decimal128, Int64, MaxKey, MinKey, ObjectId, Regex, encode
from pymongo.errors import OperationFailure

port, seconds, seed = int(sys.argv[1]), float(sys.argv[2]), int(sys.argv[3])
R = random.Random(seed)
client = pymongo.MongoClient("127.0.0.1", port, directConnection=True)
db = client[f"nextpage{seed}"]
member = "setName" in client.admin.command("hello")
ENGLISH = {"locale": "en", "strength": 2}
ODD = [None, None, 0, -0.0, 1, 1.0, Int64(1), Decimal128("1.0"), 2.5, 2**53, float("nan"), float("inf"), Decimal128("-Infinity"), "", "a", "A", "á", "b", "a\0b", True, False, ObjectId("0" * 24), datetime.datetime(2026, 1, 1), MinKey(), MaxKey(), {}, {"x": 1}, b"b", "long" * 300, "long" * 300 + "x"]
LISTS = [[], [1, 30], [None], [[1]], [0, "b"], [{"x": 1}, 2]]
bytes_of = lambda docs: [bytes(encode(d)) for d in docs]


def keys_read(e):
    if isinstance(e, dict): return e["totalKeysExamined"] if "totalKeysExamined" in e else next((n for n in map(keys_read, e.values()) if n is not None), None)


def bounds(e):
    if isinstance(e, dict): return e["indexBounds"] if "indexBounds" in e else next((n for n in map(bounds, e.values()) if n), None)
    if isinstance(e, list): return next((n for n in map(bounds, e) if n), None)


# what is read depends on the page and not on how far it is from the start
N = 20_000
client.drop_database(db)
db.big.insert_many([{"_id": i, "u": i // 3, "t": i % 4} for i in range(N)])
db.big.create_index([("u", 1), ("_id", 1)])
db.big.create_index([("t", 1), ("u", -1), ("_id", -1)])
for f, sort in [({"$or": [{"u": {"$gt": 3000}}, {"u": 3000, "_id": {"$gt": 9001}}]}, [("u", 1), ("_id", 1)]), ({"$or": [{"u": {"$lt": 3000}}, {"u": 3000, "_id": {"$lt": 9001}}]}, [("u", -1), ("_id", -1)]),
                ({"t": 2, "$or": [{"u": {"$lt": 3000}}, {"u": 3000, "_id": {"$lt": 9001}}]}, [("u", -1), ("_id", -1)]), ({"$and": [{"t": 2}, {"$or": [{"u": {"$gt": 3000}}, {"$and": [{"u": 3000}, {"_id": {"$gt": 9001}}]}]}]}, [("u", 1), ("_id", 1)]),
                ({"$or": [{"_id": {"$gt": 9000}, "t": 1}, {"_id": 9000}]}, [("_id", 1)])]:
    e = db.command("explain", {"find": "big", "filter": f, "sort": dict(sort), "limit": 10}, verbosity="executionStats")
    assert keys_read(e) <= 60, (f, sort, keys_read(e), e["queryPlanner"]["winningPlan"])
    assert "9000" in str(bounds(e)) or "3000" in str(bounds(e)), (f, bounds(e))
    assert bytes_of(db.big.find(f, sort=sort, limit=10)) == bytes_of(db.big.find(f, sort=sort, limit=10, hint=[("$natural", 1)])), f
# a queue: jobs that wait, the first ones first, and those that somebody began and left. Few are read, though the second index has no order
db.jobs.insert_many([{"_id": i, "state": "queued" if i % 9 else "done", "prio": i % 3, "lease": None} if i % 400 else {"_id": i, "state": "running", "prio": 1, "lease": i} for i in range(N)])
db.jobs.create_index([("state", 1), ("prio", -1), ("_id", 1)])
db.jobs.create_index([("lease", 1)], partialFilterExpression={"lease": {"$exists": True}})
db.jobs.create_index([("state", 1), ("lease", 1)])
f, sort = {"$or": [{"state": "queued"}, {"state": "running", "lease": {"$lt": 4000}}]}, [("prio", -1), ("_id", 1)]
e = db.command("explain", {"find": "jobs", "filter": f, "sort": dict(sort), "limit": 1}, verbosity="executionStats")
assert keys_read(e) <= 60, (keys_read(e), e["queryPlanner"]["winningPlan"])
got = []
def take():
    for _ in range(150): got.append(client[db.name].jobs.find_one_and_update(f, {"$set": {"state": "running", "lease": N}}, sort=sort)["_id"])
want = [d["_id"] for d in db.jobs.find(f, sort=sort, limit=1200, hint=[("$natural", 1)])]
th = [threading.Thread(target=take) for _ in range(8)]
[t.start() for t in th]; [t.join() for t in th]
assert sorted(got) == sorted(want), f"a queue gave {len(got)} jobs, {len(set(got) ^ set(want))} of them wrong"
# several $or allow as many ranges as there are ways to take a branch of each, which must not all be made
f = {"$and": [{"$or": [{"u": {"$gt": 3000 + i + 30 * n}} for i in range(100)]} for n in range(4)]}
assert [d["_id"] for d in db.big.find(f, sort=[("u", 1), ("_id", 1)], limit=3, max_time_ms=1000)] == [9273, 9274, 9275]


def build(lists):
    """A collection and what its values are taken from."""
    size, wide = R.choice([250, 800, 2500]), R.random() < .5
    pool = R.sample(ODD, R.choice([2, 5, 12, len(ODD)])) + (LISTS if lists else [])
    value = lambda: R.randrange(size // 4) if wide and R.random() < .8 else R.choice(pool)

    def doc(i):
        d = {"_id": i, "t": R.randrange(3), "w": int(R.random() < .1), "o": {}}
        if R.random() < .95: d["u"] = value()
        if R.random() < .9: d["v"] = value()
        if R.random() < .9: d["o"]["u"] = value()
        return d
    c = db.c
    c.drop()
    c.insert_many([doc(i) for i in R.sample(range(size * 2), size)])
    way, made = lambda: R.choice([1, 1, -1]), []
    for _ in range(R.randrange(1, 5)):
        x = R.choice(["u", "u", "v", "o.u"])
        keys = R.choice([[x], [x, "_id"], [x, "_id"], ["t", x, "_id"], ["t", x], ["u", "v", "_id"], ["v", "u"], [x, "t"]])
        o = R.choice([{}] * 8 + [{"sparse": True}, {"partialFilterExpression": {x: {"$gte": 0}}}, {"partialFilterExpression": {"t": 1}}, {"collation": ENGLISH}, {"collation": ENGLISH}])
        keys = [(k, way()) for k in keys]
        try: c.create_index(keys, **o)
        except OperationFailure as e:
            if e.code not in (85, 86, 171): raise
        made.append((keys, o))
    c.delete_many({"_id": {"$mod": [11, 3]}})
    return c, size, value, doc, made


def branch(x, value, size):
    """One branch, which most often says something of x."""
    one = R.choice([lambda: {x: {R.choice(["$gt", "$gte", "$lt", "$lte"]): value()}}, lambda: {x: {R.choice(["$gt", "$lt"]): value()}}, lambda: {x: {"$eq": value()}}, lambda: {x: {"$in": [value(), value()]}}, lambda: {x: {"$gte": 3, "$lt": 20}}, lambda: {x: None}, lambda: {x: {"$exists": False}},
                    lambda: {x: {"$type": "number"}}, lambda: {x: Regex("^a")}, lambda: {x: {"$elemMatch": {"$gte": 1}}}, lambda: {x: {"$gte": 1}, "$and": [{x: {"$lt": value()}}]}] + ([lambda: {x: {"$ne": value()}}, lambda: {x: {"$not": {"$gt": value()}}}, lambda: {"t": 1}] if R.random() < .15 else []))()
    more = R.choice([{}, {}, {"_id": {R.choice(["$gt", "$lt"]): R.randrange(size * 2)}}, {"t": 1}, {"v": {"$ne": 3}} if x != "v" else {}])
    return R.choice([lambda: {**one, **more}, lambda: {"$and": [one, *([more] if more else [])]}, lambda: {"$or": [{**one, **more}]}])()


def query(c, value, size):
    x = R.choice(["u", "u", "v", "o.u", "_id"])
    if x == "_id": value = lambda: R.randrange(size * 2)
    sign = R.choice([1, -1])
    if R.random() < .4:  # the usual one, from a document that is there
        d = c.find_one({"_id": {"$gte": R.randrange(size)}}) or {"_id": 0}
        at = (d.get("o", {}) if x == "o.u" else d).get(x.split(".")[-1])
        if isinstance(at, Regex): at = 0
        op = "$gt" if sign > 0 else "$lt"
        f = {"$or": [{x: {op: at}}, {x: at, "_id": {op: d["_id"]}}]}
    elif R.random() < .4:  # branches about different fields, of which some have an index with the order
        other = lambda: R.choice([lambda: {"t": R.randrange(3)}, lambda: {"t": {"$in": [0, 1]}, "w": 1}, lambda: {R.choice(["u", "v", "o.u"]): R.choice([value(), {"$lt": value()}, {"$gt": value()}])}, lambda: {"t": R.randrange(3), "v": {"$gt": value()}}])()
        f = {"$or": [other() for _ in range(R.choice([2, 2, 3]))]}
    else: f = {"$or": [branch(x, value, size) for _ in range(R.choice([2, 2, 3, 5]))]}
    f = R.choice([lambda: f, lambda: f, lambda: {"t": R.randrange(3), **f}, lambda: {"t": {"$in": [0, 2]}, **f}, lambda: {"$and": [{x: {"$gte": 2}}, f]}, lambda: {"$and": [f, {"$or": [branch(x, value, size), branch(x, value, size)]}]}, lambda: {x: {"$lte": 40}, **f}])()
    sort = [(x, sign)] + ([("_id", R.choice([sign, sign, -sign]))] if x != "_id" else [])
    if R.random() < .1: sort.insert(0, ("t", R.choice([1, -1])))
    return f, sort


def answer(get):
    try: return bytes_of(get())
    except OperationFailure as e: return e.code


def same(a, b, *said):
    if a != b and not (isinstance(a, int) and isinstance(b, int)):
        n = lambda x: x if isinstance(x, int) else len(x)
        sys.exit(f"DIFFERS, seed {seed}: {n(a)} and {n(b)}: {said}")


runs = found = pages = 0
end = time.time() + seconds
scan = {"hint": [("$natural", 1)]}
while time.time() < end:
    c, size, value, doc, made = build(R.random() < .35)
    for _ in range(80):
        f, sort = query(c, value, size)
        o = {"sort": sort, "skip": R.choice([0, 0, 0, 7]), "limit": R.choice([1, 5, 10, 10, 60, 1001, 0]), "collation": R.choice([None, None, None, ENGLISH])}
        way, runs = R.randrange(8), runs + 1
        if way == 0 and member:
            with client.start_session() as s, s.start_transaction():
                if R.random() < .7:
                    for i in R.sample(range(size * 2), 3): c.update_one({"_id": i}, {"$set": {"u": value(), "v": 1}}, session=s)
                a, b = answer(lambda: c.find(f, session=s, **o)), answer(lambda: c.find(f, session=s, **o, **scan))
                if s.in_transaction: s.abort_transaction()
        elif way == 1:
            b = answer(lambda: c.find(f, sort=sort, limit=1, collation=o["collation"], **scan))
            a = answer(lambda: [d for d in [c.find_one_and_update(f, {"$inc": {"turn": 1}}, sort=sort, collation=o["collation"])] if d])
        elif way == 2:
            a = answer(lambda: c.aggregate([{"$match": f}, {"$sort": dict(sort)}, {"$limit": o["limit"] or 9}], collation=o["collation"]))
            b = answer(lambda: c.find(f, sort=sort, limit=o["limit"] or 9, collation=o["collation"], **scan))
        elif way == 3:  # by each index
            keys = R.choice(made)[0]
            b = answer(lambda: c.find(f, **o, **scan))
            a = answer(lambda: c.find(f, **o, hint=keys)) if not any({"sparse", "partialFilterExpression"} & set(h) for k, h in made if k == keys) else b
            if a == 2: a = b  # no such index
        elif way == 4:  # arrays come while the cursor is open; what others leave alone is there once and in order
            b = answer(lambda: c.find({"$and": [f, {"w": 0}]}, sort=sort, collation=o["collation"], **scan))
            seen, bad = [], False
            try:
                for i, d in enumerate(c.find(f, sort=sort, batch_size=R.choice([2, 7, 40]), limit=R.choice([0, 1000000]), collation=o["collation"])):
                    if d["w"] == 0: seen.append(d)
                    if i in (3, 30, 102):
                        for _ in range(4):
                            new = {**doc(0), "w": 1, "u": R.choice([value(), [1, 30], [0, 500]])}
                            del new["_id"]
                            c.replace_one({"w": 1, "_id": {"$gte": R.randrange(size * 2)}}, new)
            except OperationFailure as e:
                if e.code not in (2, 171): raise
                bad = True  # what was written, or was to be, has arrays in two fields of the order
            a = b if bad else bytes_of(seen)
        else: a, b = answer(lambda: c.find(f, batch_size=R.choice([0, 2, 40]), **o)), answer(lambda: c.find(f, **o, **scan))
        same(a, b, f, o, "way", way, made)
        found += b != [] and not isinstance(b, int)
    # all pages, one after the other, are the whole list once
    for x, sign in (("n", 1), ("n", -1)):
        c.update_many({}, [{"$set": {"n": {"$mod": ["$_id", R.choice([7, 50, 900])]}}}])
        c.create_index([("n", sign), ("_id", sign)])
        op, sort, got, q = "$gt" if sign > 0 else "$lt", [("n", sign), ("_id", sign)], [], {}
        while page := list(c.find(q, sort=sort, limit=100)):
            got += page
            q = {"$or": [{"n": {op: page[-1]["n"]}}, {"n": page[-1]["n"], "_id": {op: page[-1]["_id"]}}]}
            pages += 1
        same(bytes_of(got), bytes_of(c.find({}, sort=sort, **scan)), "pages")
        c.drop_index([("n", sign), ("_id", sign)])

# beside writers, documents that nobody touches are on every page they belong to
c = db.c
c.drop()
c.insert_many([{"_id": i, "u": i % 97, "w": i % 5 == 0} for i in range(5000)])
c.create_index([("u", 1), ("_id", 1)])
stop = threading.Event()


def write(n):
    r = random.Random(n)
    while not stop.is_set():
        i = r.randrange(0, 5000, 5)
        r.choice([lambda: c.replace_one({"_id": i}, {"u": r.choice([r.randrange(97), [1, 90], None, "x"]), "w": True}, upsert=True), lambda: c.delete_one({"_id": i})])()


th = [threading.Thread(target=write, args=(n,)) for n in range(4)]
[t.start() for t in th]
try:
    end = time.time() + min(seconds, 20)
    while time.time() < end:
        u, i, sign = R.randrange(97), R.randrange(5000), R.choice([1, -1])
        op, after = ("$gt", lambda d: d > (u, i)) if sign > 0 else ("$lt", lambda d: d < (u, i))
        got = [d["_id"] for d in c.find({"$or": [{"u": {op: u}}, {"u": u, "_id": {op: i}}], "w": False}, sort=[("u", sign), ("_id", sign)], limit=50)]
        want = [k for _, k in sorted((d for d in ((k % 97, k) for k in range(5000) if k % 5) if after(d)), reverse=sign < 0)][:50]
        assert got == want, f"seed {seed}: beside writers, after {u}, {i}: {got[:5]} and {want[:5]}"
finally:
    stop.set()
    [t.join() for t in th]
client.drop_database(db)
thread_errors.finish()
print(f"seed {seed}: OK, {runs} queries, {found} with an answer, {pages} pages")
