#!/usr/bin/env python3
"""Filters inside $expr find documents through indexes by plain conditions that they imply, see with_expr_hints. Whatever these are,
the answer must be what the expression alone gives when it is read for every document: here the same one behind two $not, through which
nothing is implied. The expressions are those that Prisma sends (`filter.rs`, `cursor.rs`, `join.rs` and `read_query_builder.rs` of its
MongoDB connector) and random ones, over values of every type and indexes of every kind, in find, count, distinct, pipelines, $lookup,
updates and deletes, with collations, and in transactions while others write.
python3 tests/exprscan.py <port> [seconds] [seed] [<MongoDB port>]; with a MongoDB its answers are compared too. The first may be a router"""
import datetime, random, struct, sys, threading, time
import pymongo
from bson import Binary, Code, Decimal128, Int64, MaxKey, MinKey, ObjectId, Regex, Timestamp, encode
from bson.raw_bson import RawBSONDocument
from pymongo.errors import OperationFailure

port, seconds, seed = int(sys.argv[1]), float(sys.argv[2]) if len(sys.argv) > 2 else 20, int(sys.argv[3]) if len(sys.argv) > 3 else random.randrange(1 << 30)
R = random.Random(seed)
us = pymongo.MongoClient("127.0.0.1", port, directConnection=True)
them = pymongo.MongoClient("127.0.0.1", int(sys.argv[4]), directConnection=True) if len(sys.argv) > 4 else None
cluster = us.admin.command("hello").get("msg") == "isdbgrid"  # a router: the collections are then on two shards, by the values of `a`
member = cluster or "setName" in us.admin.command("hello")
DAYS = [datetime.datetime(2020, 1, d) for d in (1, 2, 3)] + [datetime.datetime(1960, 1, 1)]
FEW = [0, 1, 2, 3, None, "a", "b", DAYS[0], DAYS[1]]
ODD = FEW + [1.0, Int64(1), Decimal128("1"), Decimal128("1.00"), 2.5, -0.0, 2**53, float(2**53), Int64(2**53 + 1), float("nan"), Decimal128("NaN"), float("inf"), float("-inf"), Decimal128("-Infinity"), "A", "á", "", "a\0b", True, False,
    Regex("^a"), ObjectId("0" * 24), ObjectId("f" * 24), Timestamp(1, 1), Binary(b"a"), Binary(b"a", 5), Code("a"), Code("a", {"x": 1}), MinKey(), MaxKey(), [], [1], [2, 1], [None], [[1]], ["a", DAYS[1]], {}, {"x": 1}, {"x": None}, {"x": "a", "y": 1}, {"x": [1, 2]},
    [{"x": 1}, {"x": 3}], [{}, 1], "long" * 300, "long" * 300 + "x"]
F = ["a", "b", "c", "a.x", "b.x", "a.0", "n", "_id"]
bad = runs = failed = 0


def told(*a):
    global bad
    bad += 1
    if bad < 6: print("DIFFERS", *[str(x)[:900] for x in a], sep="\n   ")


def undefined(d, k): return RawBSONDocument(struct.pack("<i", len(encode(d)) + 2 + len(k)) + encode(d)[4:-1] + b"\x06" + k.encode() + b"\0\0")


def doc(i, pool):
    d = {"_id": i if i % 7 else str(i), **{k: R.choice(pool) for k in "abc" if R.random() < 0.8}, "n": i % 5, "z": 0 if R.random() < 0.05 else 1}
    return undefined({k: v for k, v in d.items() if k != "a"}, "a") if R.random() < 0.02 else d


def index():
    keys = R.choice([lambda: [R.choice(F[:5])], lambda: [R.choice(F[:5])], lambda: R.sample(F[:3], 2), lambda: ["n", R.choice(F[:5])], lambda: [R.choice(F[:5]), "n"], lambda: ["$**"], lambda: [R.choice(F[:5]) + "#"]])()
    o, k = {}, R.random()
    if keys == ["$**"]: return [("$**", 1)], o
    if keys[0].endswith("#"): return [(keys[0][:-1], "hashed")], o
    if k < 0.2: o["sparse"] = True
    elif k < 0.45:
        f = R.choice("abc"); o["partialFilterExpression"] = R.choice([{f: {"$exists": True}}, {f: {"$gt": 0}}, {f: {"$gte": DAYS[1]}}, {f: {"$type": "string"}}, {"n": {"$lt": 3}}, {f: 1}, {f: None}, {"$or": [{"a": 1}, {"b": 1}]}])
    if R.random() < 0.15: o["collation"] = {"locale": "en", "strength": 2}
    return [(x, R.choice([1, 1, -1])) for x in keys], o


# ---- what Prisma sends ----
def path(): return R.choice(F)
def is_set(f, yes=True): return {"$ne" if yes else "$eq": ["$" + f, "$$REMOVE"]}
def there(f, x, inverted=False): return {"$or" if inverted else "$and": [x, is_set(f, inverted is False)]}
def scalar(f=None, inv=False):
    f = f or path(); v = lambda: {"$literal": value()}; n = "$" + f
    return R.choice([
        lambda: there(f, {"$eq": [n, v()]}, inv), lambda: there(f, {"$eq": [n, v()]}, inv), lambda: there(f, {"$eq": [n, {"$literal": None}]}, inv), lambda: there(f, {"$ne": [n, v()]}, inv),
        lambda: there(f, {"$or": [{"$eq": [n, v()]} for _ in range(R.choice([1, 2, 3, 9]))]}, inv), lambda: there(f, {"$or": [{"$eq": [n, v()]} for _ in range(R.choice([1, 2, 12]))]}, inv), lambda: there(f, {"$and": [{"$ne": [n, v()]} for _ in range(2)]}, inv),
        lambda: there(f, {R.choice(["$gt", "$gte", "$lt", "$lte"]): [n, v()]}, inv), lambda: {"$and": [there(f, {"$gte": [n, v()]}), there(f, {"$lt": [n, v()]})]}, lambda: is_set(f, R.random() < 0.5)])()
def prisma(deep=0):
    k = R.random()
    if deep > 2 or k < 0.45: return scalar(inv=R.random() < 0.05)
    if k < 0.5: return {"$and": R.random() < 0.7}  # what an empty AND, OR or NOT becomes
    return {R.choice(["$and", "$or"]): [prisma(deep + 1) for _ in range(R.choice([1, 2, 2, 3]))]}
def cursor(order, first):
    """The condition for the page after a document whose values are in the variables or, where Prisma has them known, constants."""
    op = lambda d, eq: ("$gt" if d == 1 else "$lt") + ("e" if eq else "")
    if len(order) == 1: return {op(order[0][1], True): ["$" + order[0][0], first(order[0][0])]}
    return {"$or": [{"$and": [{"$eq": ["$" + f, first(f)]} for f, _ in order[:k]] + [{op(order[k][1], k == len(order) - 1): ["$" + order[k][0], first(order[k][0])]}]} for k in reversed(range(len(order)))]}


# ---- others ----
def value(): return R.choice(R.choice([FEW, ODD, ODD]))
def odd(deep=0):
    k, f = R.random(), "$" + path()
    v = R.choice([lambda: {"$literal": value()}] * 6 + [lambda: "$" + path(), lambda: "$$REMOVE", lambda: "$$NOW", lambda: {"$add": [1, 1]}])()
    if deep < 3 and k < 0.45: return {R.choice(["$and", "$or", "$or"]): [odd(deep + 1) for _ in range(R.choice([0, 1, 2, 2, 3, 4]))]}
    if k < 0.5: return {"$not": [odd(deep + 1)]}
    if k < 0.62: return {"$in": [f, {"$literal": [value() for _ in range(R.choice([0, 1, 2, 12]))]}]}
    if k < 0.65: return R.choice([{"$gt": [{"$divide": [1, "$z"]}, 0]}, {"$regexMatch": {"input": f, "regex": "^a"}}, {"$in": [1, f]}, f, {"$literal": value()}])
    x = [f, v] if R.random() < 0.8 else [v, f]
    return {R.choice(["$eq"] * 4 + ["$ne", "$gt", "$gte", "$lt", "$lte", "$cmp"]): x}


def ask(c, e, how, more, o):
    """The answer to one way of asking for what `e` finds."""
    f = {"$and": [{"$expr": e}, *more]} if more else {"$expr": e}
    ids = lambda it: [encode({"": d.get("_id")}) for d in it]
    s = o.get("session")
    try:
        if how == "find": return sorted(ids(c.find(f, {"_id": 1}, **o)))
        if how == "whole": return sorted(bytes(encode(d)) for d in c.find(f, **o))
        if how == "sort": return ids(c.find(f, {"_id": 1}, sort=order, limit=cut, **o))
        if how == "page": return ids(c.aggregate([{"$match": f}, {"$sort": dict(order)}, {"$skip": 1}, {"$limit": cut}, {"$project": {"_id": 1, "a": 1}}], **o))
        if how == "count": return c.count_documents(f, **o)
        if how == "group": return sorted((encode(d) for d in c.aggregate([{"$match": f}, {"$group": {"_id": "$n", "k": {"$sum": 1}}}], **o)))
        if how == "distinct": return sorted(encode({"": x}) for x in c.distinct("n", f, **o))
        if how == "late": return sorted(ids(c.aggregate([{"$sort": {"n": 1}}, {"$addFields": {"q": 1}}, {"$match": f}], **o)))
        if how == "lookup": return [encode(d) for d in c.database.o.aggregate([{"$lookup": {"from": c.name, "let": {"v": "$a", "left_0": "$b"}, "pipeline": [{"$match": f}, {"$sort": {"_id": 1}}, {"$project": {"_id": 1}}], "as": "j"}}, {"$sort": {"_id": 1}}], **o)]
        if how == "change": return sorted(ids(c.find({"mark": mark}, {"_id": 1}, session=s))), c.update_many(f, {"$set": {"mark": mark}}, **o).matched_count, sorted(ids(c.find({"mark": mark}, {"_id": 1}, session=s)))
        if how == "delete":
            if s is None: return c.count_documents(f, **o)  # only in a transaction, which is taken back
            had = ids(c.find({}, {"_id": 1}, session=s)); k = c.delete_many(f, **o).deleted_count
            return k, sorted(set(had) - set(ids(c.find({}, {"_id": 1}, session=s))))
        if how == "place": return c.update_many({"$and": [f, {"c": {"$gte": 0}}]}, {"$set": {"c.$": 1}}, **o).matched_count
        if how == "modify": return ids([c.find_one_and_update(f, {"$inc": {"hits": 1}}, projection={"_id": 1}, sort=[("n", 1), ("_id", 1)], **o) or {}])
    except OperationFailure as x:
        if x.has_error_label("TransientTransactionError"): raise
        return "error %s" % x.code


def bare(e): return {"$not": [{"$not": [e]}]}
def with_var(e):
    """The same expression with variables in place of some of its constants."""
    if isinstance(e, list): return [with_var(x) for x in e]
    if not isinstance(e, dict): return e
    if "$literal" in e: return R.choice(["$$v", "$$left_0", "$$v.x"]) if R.random() < 0.5 and not isinstance(e["$literal"], list) else e
    return {k: with_var(v) for k, v in e.items()}


def writer(name, stop):
    c, r = pymongo.MongoClient("127.0.0.1", port, directConnection=True)[db.name][name], random.Random(seed)
    while not stop.is_set():
        try:
            i = r.randrange(1, 400); i = i if i % 7 else str(i)
            if r.random() < 0.2: c.delete_one({"_id": i}); c.insert_one({"_id": i, "a": r.choice(FEW), "b": r.choice(FEW), "n": 1, "z": 1})
            else: c.update_one({"_id": i}, {"$set": {r.choice("abc"): r.choice(FEW)}})
        except OperationFailure as x:
            if x.code not in (112, 11000, 16755): raise  # another write was first, or it is no value for an index


db = us[f"exprscan{seed}"]
us.drop_database(db.name)
end = time.time() + seconds
n = 0
while time.time() < end:
    n += 1
    pool = R.choice([FEW, [v for v in ODD if not isinstance(v, list)], ODD, [1, 2, 3], [None, 1]])
    docs = [doc(i, pool) for i in range(1, R.choice([30, 250, 1200]))]
    sides = [us, them] if them is not None else [us]
    specs = [index() for _ in range(R.randrange(1, 5))]
    for x in sides:
        c = x[db.name][f"t{n}"]; c.drop(); x[db.name].o.drop()
        if cluster:
            docs = [d for d in docs if not isinstance(d.get("a"), (list, Regex)) and not isinstance(d, RawBSONDocument)]  # which cannot be the key
            shards = [s["_id"] for s in us.config.shards.find()]
            us.admin.command("shardCollection", f"{db.name}.{c.name}", key={"a": 1})
            for at in (None, 1, "a", DAYS[1]): us.admin.command("split", f"{db.name}.{c.name}", middle={"a": at})
            for i, at in enumerate((MinKey(), None, 1, "a", DAYS[1])): us.admin.command("moveChunk", f"{db.name}.{c.name}", find={"a": at}, to=shards[i % 2])
        c.insert_many(docs); x[db.name].o.insert_many([{"_id": i, "a": v, "b": v if i % 2 else {"x": v}} for i, v in enumerate(R.sample(ODD, 5) + FEW)]) if x is us else x[db.name].o.insert_many(list(db.o.find()))
        for k, o in specs:
            try: c.create_index(k, **o)
            except OperationFailure: pass
    c = db[f"t{n}"]
    stop, busy = threading.Event(), member and R.random() < 0.3
    w = threading.Thread(target=writer, args=(c.name, stop))
    if busy: w.start()
    try:
        for _ in range(60):
            mark = runs = runs + 1
            sort_by = R.sample(["a", "b", "c", "n"], R.choice([1, 1, 2]))
            order, cut = [(f, R.choice([1, -1])) for f in sort_by] + [("_id", 1)], R.choice([1, 3, 10, 1000])
            k = R.random()
            e = prisma() if k < 0.45 else odd() if k < 0.85 else {"$and": [cursor(order, lambda f: {"$literal": v[f]}), *([scalar()] if R.random() < 0.3 else [])]} if (v := {f: value() for f, _ in order}) else 0
            more = [R.choice([{"n": 1}, {"a": {"$ne": 1}}, {"b": {"$gte": 1}}, {"$or": [{"a": 1}, {"b": None}]}])] if R.random() < 0.2 else []
            how = R.choice(["find", "whole", "sort", "sort", "page", "page", "count", "group", "distinct", "late", "lookup", "lookup", "change", "delete", "place", "modify"])
            if how == "lookup": e = with_var(e) if R.random() < 0.7 else {"$and": [{"$eq": ["$" + path(), "$$left_0"]}, *([{"$eq": ["$" + path(), "$$v"]}] if R.random() < 0.3 else [])]}
            o = {"collation": {"locale": "en", "strength": 2}} if R.random() < 0.15 else {}
            def both(c, **x): return ask(c, bare(e), how, more, {**o, **x}), ask(c, e, how, more, {**o, **x})
            if busy or how in ("change", "delete", "place", "modify"):
                if not member: continue
                with us.start_session() as s:
                    try:
                        s.start_transaction(read_concern=pymongo.read_concern.ReadConcern("snapshot"))
                        want = ask(c, bare(e), how, more, {**o, "session": s})
                        if how in ("change", "delete", "place", "modify") or isinstance(want, str): s.abort_transaction(); s.start_transaction(read_concern=pymongo.read_concern.ReadConcern("snapshot"))
                        if busy and how in ("change", "delete", "place", "modify"): s.abort_transaction(); continue
                        got = ask(c, e, how, more, {**o, "session": s})
                        if s.in_transaction: s.abort_transaction()
                    except OperationFailure: continue
            else: want, got = both(c)
            if isinstance(want, str): failed += 1  # an expression that fails may do so only for a document that is not looked at now
            elif got != want: told("seed %d, run %d, %s%s" % (seed, runs, how, " while others write" if busy else ""), e, more, o, "sort %s limit %s" % (order, cut), specs, "want %s" % (want,), "got  %s" % (got,), "explain %s" % c.database.command("explain", {"find": c.name, "filter": {"$expr": e}, **o}, verbosity="queryPlanner")["queryPlanner"]["winningPlan"] if how != "lookup" else "")
            if them is not None and not busy and how in ("find", "sort") and not isinstance(want, str):
                real = ask(them[db.name][c.name], e, how, more, o)
                if real != got: real = ask(them[db.name][c.name], bare(e), how, more, o)  # its wildcard indexes miss documents that lack the field, and its counts some others
                if real != got and not isinstance(real, str): told("NOT AS MONGODB, seed %d, run %d, %s" % (seed, runs, how), e, more, o, order, specs, "MongoDB %s" % (real,), "got     %s" % (got,))
    finally:
        stop.set()
        if busy: w.join()
    for x in sides: x[db.name][f"t{n}"].drop()

# an $or in an expression has to look at few documents, whatever the machine: this is what Prisma's `in`, OR, null and pages rely on
c = db.big
c.insert_many([{"_id": i, "slug": "s%d" % i, "gone": None if i % 500 == 0 else i, "at": i, "few": i % 3, "half": i % 2 if i % 9 else None, "own": i} for i in range(20000)])
for k in ("slug", "gone", "at", "few"): c.create_index(k)
c.create_index([("half", 1), ("slug", 1), ("own", 1)])
def looks(e, sort=None, limit=0, **more):
    x = db.command("explain", {"aggregate": "big", "pipeline": [{"$match": {"$expr": e, **more}}, *([{"$sort": sort}] if sort else []), *([{"$limit": limit}] if limit else [])], "cursor": {}}, verbosity="executionStats")
    s = x.get("executionStats") or x["stages"][0]["$cursor"]["executionStats"]
    return s["totalDocsExamined"]
L = lambda v: {"$literal": v}
within = lambda f, vs: there(f, {"$or": [{"$eq": ["$" + f, L(v)]} for v in vs]})
CHEAP = [("in on _id", within("_id", range(5, 15)), None, 0, 10), ("in on a field", within("slug", ["s1", "s2", "none"]), None, 0, 3), ("in with 3,000 values", within("_id", range(3000)), None, 0, 3000),
    ("OR of two fields", {"$or": [there("slug", {"$eq": ["$slug", L("s7")]}), there("_id", {"$eq": ["$_id", L(9)]})]}, None, 0, 2), ("null", there("gone", {"$eq": ["$gone", L(None)]}), None, 0, 40),
    ("gte with lt", {"$and": [there("at", {"$gte": ["$at", L(9000)]}), there("at", {"$lt": ["$at", L(9050)]})]}, None, 0, 50), ("a page in the middle", {"$lte": ["$at", L(9000)]}, {"at": -1}, 10, 40),
    ("OR of many, by the order", {"$or": [there("few", {"$eq": ["$few", L(1)]}), there("gone", {"$eq": ["$gone", L(5)]})]}, {"at": -1}, 10, 200),
    # each alternative alone would have a third of the documents read
    ("OR of many that share documents", {"$or": [{"$and": [{"$eq": ["$few", L(i % 3)]}, {"$eq": ["$no", L(i)]}]} for i in range(90)]}, None, 0, 20000),
    # most documents have these values, but the same index tells which few of them match
    ("in on most, and a later field", {"$and": [within("half", [0, 1]), {"$eq": ["$own", L(5)]}]}, None, 0, 1)]
for name, e, sort, limit, most in CHEAP:
    k = looks(e, sort, limit)
    if k > most: told("%s looked at %d documents, not %d" % (name, k, most))
# a range in an expression must not hide what other conditions need
c.create_index([("few", 1), ("own", 1)])
for name, e, more, most in [("one field between", {"$gte": ["$few", L(0)]}, {"own": 5}, 1), ("one field between, by an order", {"$gte": ["$at", L(0)]}, {"own": 5, "sort": {"at": 1}}, 1), ("OR beside a range", {"$gte": ["$at", L(18900)]}, {"$or": [{"slug": "s7"}, {"gone": 9}]}, 2)]:
    k = looks(e, **more)
    if k > most: told("%s looked at %d documents, not %d" % (name, k, most))
# nor may what an expression implies: `fifth` leads to many documents, which something else finds with less
c.update_many({}, [{"$set": {"fifth": {"$mod": ["$_id", 5]}, "third": {"$cond": [{"$lt": [{"$mod": ["$_id", 5]}, 2]}, None, 1]}, "same": {"$cond": [{"$eq": [{"$mod": ["$_id", 400]}, 0]}, "$_id", 1]}}}])
for k in ("fifth", "third", "same"): c.create_index(k)
for name, e, more, most in [("OR beside a list", {"$in": ["$fifth", L([1, 4])]}, {"$or": [{"slug": "s7"}, {"slug": "s9"}, {"_id": 11}]}, 3), ("null beside a wide range", {"$eq": ["$third", L(None)]}, {"_id": {"$gt": 100}}, 8000),
                            ("a list beside what is unlike most", {"$in": ["$fifth", L([1, 2])]}, {"same": {"$ne": 1}}, 50), ("a list on most beside what is unlike most", {"$in": ["$fifth", L([1, 2, 3])]}, {"same": {"$ne": 1}}, 50)]:
    k = looks(e, **more)
    if k > most: told("%s looked at %d documents, not %d" % (name, k, most))
# in small collections, too, alternatives that share documents are not each read, but long lists of values are looked up
small = db.small
small.insert_many([{"_id": i, "k": 1, "at": i, "own": i, "s": i} for i in range(1200)])
small.create_index([("k", 1), ("at", 1)]), small.create_index("own")
for size in (1200, 900):
    small.delete_many({"_id": {"$gte": size}})
    for name, e, most in [("ranges that share documents", {"$or": [{"$and": [{"$eq": ["$k", L(1)]}, {"$gte": ["$at", L(i % 50)]}]} for i in range(100)]}, size), ("a long list", {"$in": ["$own", L(list(range(290)))]}, 2 * 290 + 1)]:
        x = db.command("explain", {"find": "small", "filter": {"$expr": e}}, verbosity="executionStats")["executionStats"]
        if x["totalKeysExamined"] + x["totalDocsExamined"] > most: told("%s, %d documents: read %d keys and %d documents, not %d in all" % (name, size, x["totalKeysExamined"], x["totalDocsExamined"], most))
# a long list beside an $or is looked at again for each of its branches: with so few documents that takes longer than reading them
x = db.command("explain", {"find": "small", "filter": {"own": {"$in": list(range(5000))}, "$or": [{"k": 1, "at": i} for i in range(20)], "$expr": {"$gte": ["$s", L(0)]}}}, verbosity="queryPlanner")
if "'OR'" in str(x["queryPlanner"]["winningPlan"]): told("an $or was planned beside a long list")
# a hint of a wildcard index holds for the $or that it can serve, whatever there is in the expression
small.create_index([("$**", 1)], name="all")
f = {"$or": [{"s": {"$lt": 5}}, {"s": {"$gt": 895}}], "$expr": {"$or": [{"$gte": ["$at", L(1)]}, {"$gte": ["$own", L(1)]}]}}
try: got = sorted(d["_id"] for d in small.find(f, hint="all"))
except OperationFailure as x: got = x.details["errmsg"]
if got != [1, 2, 3, 4, 896, 897, 898, 899]: told("the wildcard index hinted at", f, got)
us.drop_database(db.name)
if them is not None: them.drop_database(db.name)
print("seed %d: %d queries, %d differ (%d not compared, as their expressions failed)" % (seed, runs, bad, failed))
sys.exit(bad > 0)
