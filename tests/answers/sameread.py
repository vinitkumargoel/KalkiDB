#!/usr/bin/env python3
"""The same question gets the same answer however it is read. distinct, counts and groups are asked outside of a transaction, in one
that has just begun, again there once others have written, in a snapshot, and after own writes, which must then say what everyone sees
after the commit. Collections have indexes of all shapes or none, texts longer than an index key, arrays and missing fields, and some
have enough documents for columns. Values include null: whether distinct gives one for a missing field may depend on the
question and the indexes, but never on where it is asked.
usage: sameread.py <port> [seconds] [seed]      uses a database of its own, same<seed>, on a server with --replSet"""
import random, sys, time
import pymongo
from bson import encode
from bson.son import SON

port = int(sys.argv[1]); seconds = float(sys.argv[2]) if len(sys.argv) > 2 else 40
seed = int(sys.argv[3]) if len(sys.argv) > 3 else random.randrange(1 << 30)
R = random.Random(seed); client = pymongo.MongoClient(port=port, directConnection=True); db = client[f"same{seed}"]
LONG = "k" * 990
SIMPLE = lambda: R.choice([R.randrange(12), R.randrange(12), None, "ab"[R.randrange(2)], {"c": R.randrange(3)}, LONG[:300]])
KINDS = {"numbers": lambda: R.randrange(40), "simple": SIMPLE, "long": lambda: R.choice([SIMPLE, SIMPLE, lambda: LONG + "k" * R.choice([10, 13, 16, 17, 18, 20, 30, 34, 35, 2000]) + R.choice("  z").strip()])(),
         "lists": lambda: R.choice([SIMPLE, SIMPLE, SIMPLE, lambda: [SIMPLE() for _ in range(R.randrange(4))], lambda: [[1, [2]], 3]])()}
INDEXES = [[], [], [("a", 1)], [("a", -1)], [("a", 1), ("b", 1)], [("b", -1), ("a", 1)], [("a", 1), ("n", 1)], [("a.c", 1)]]
EN = {"locale": "en", "strength": 2}


def canon(v): return encode({"v": v})
def docs(first, count):
    out = []
    for i in range(first, first + count):
        d = {"_id": i, "n": R.randrange(9), **{k: value() for k in "ab" if R.random() < .9}}
        if isinstance(d.get("a"), list) and isinstance(d.get("b"), list): d["b"] = 1  # one index can't hold both
        out.append(d)
    return out
def condition():
    v = value()
    while isinstance(v, list): v = value()
    return R.choice([v, {"$ne": v}, {"$gte": v}, {"$lt": v}, {"$in": [v, 1, None]}, {"$nin": [v]}, {"$not": {"$gt": v}}, {"$exists": True}, {"$exists": False}, {"$nin": []}])
def query():
    always = [{"$and": [{}]}, {"$expr": True}, {"zz": {"$nin": []}}, {"$comment": "x"}]
    return R.choice([lambda: {}, lambda: None, lambda: R.choice(always), lambda: {"n": R.randrange(9)}, lambda: {"a": condition()}, lambda: {"a": condition()}, lambda: {"b": condition()}, lambda: {"a": condition(), "b": condition()}])()
def question():
    q = query(); f = {} if q is None else q
    kind = R.choice(["distinct"] * 4 + ["count", "group", "pairs", "sum", "facet", "top"])
    if kind == "distinct":
        return SON([("distinct", "t"), ("key", R.choice(["a", "a", "b", "n", "a.c", "_id"])), *([] if q is None else [("query", q)]), *([("collation", EN)] if R.random() < .1 else [])])
    if kind == "count":
        return SON([("aggregate", "t"), ("pipeline", [{"$match": f}, {"$count": "c"}]), ("cursor", {})])
    stages = {"group": [{"$group": {"_id": "$a", "c": {"$sum": 1}}}], "pairs": [{"$group": {"_id": {"a": "$a", "b": "$b"}}}, {"$count": "c"}], "sum": [{"$group": {"_id": "$n", "s": {"$sum": "$_id"}, "m": {"$max": "$_id"}}}]}
    stages["top"] = [{"$group": {"_id": "$b", "s": {"$sum": "$n"}}}, {"$sort": {"s": -1, "_id": 1}}, {"$limit": 3}, {"$project": {"_id": 0}}]
    stages["facet"] = [{"$facet": {"sum": [*stages["sum"], {"$sort": {"_id": 1}}], "all": [{"$count": "c"}]}}]
    return SON([("aggregate", "t"), ("pipeline", [{"$match": f}, *stages[kind]]), ("cursor", {"batchSize": 100000})])
def ask(q, session=None):
    r = db.command(SON(q), session=session)  # which adds to what it is given
    return sorted(map(canon, r["values"] if "values" in r else r["cursor"]["firstBatch"]))
def same(how, q, want, got, arrays_came=False):
    global bad
    # an index that has got its first array by now is read in another way
    if arrays_came and "distinct" in q: want, got = ([x for x in l if x != canon(None)] for l in (want, got))
    if want != got:
        bad += 1; cut = lambda l: [str(x[8:40]) for x in l][:5]
        print(f"{how}: {str(q)[:400]}\n  kind {kind}, indexes {index}, {size} documents: {len(want)} and {len(got)}, only outside {cut([x for x in want if x not in got])}, only here {cut([x for x in got if x not in want])}")
def write(session=None):
    global top
    ids = lambda: {"_id": {"$in": R.sample(range(top), min(top, R.choice([1, 5, 40])))}}
    for _ in range(R.randrange(1, 4)):
        R.choice([lambda: db.t.insert_many(docs(top, 5), session=session), lambda: db.t.delete_many(ids(), session=session), lambda: db.t.update_many(ids(), {"$set": {"n": R.randrange(9)}}, session=session),
                  lambda: db.t.update_many(ids(), {"$set": {"a": R.choice([5, "new", LONG * 2])}}, session=session), lambda: db.t.update_many(ids(), {"$unset": {"a": 1}}, session=session)])()
        top += 5


asked = bad = 0; until = time.time() + seconds
while time.time() < until and bad < 5:
    kind = R.choice(list(KINDS)); value = KINDS[kind]; index = R.sample(INDEXES, 2); size = R.choice([15, 300, 300, 5000])
    db.drop_collection("t"); db.create_collection("t", **R.choice([{}, {}, {"clusteredIndex": {"key": {"_id": 1}, "unique": True}}]))
    for k in index:
        if k: db.t.create_index(k)
    db.t.insert_many(docs(0, size)); top = size
    for _ in range(4):
        questions = [question() for _ in range(12)]; before = [ask(q) for q in questions]
        with client.start_session() as s, client.start_session(snapshot=True) as old:
            s.start_transaction(); db.t.find_one({}, session=old)
            for q, want in zip(questions, before): same("in a transaction", q, want, ask(q, s))
            for q, want in zip(questions, before): same("in a snapshot", q, want, ask(q, old))
            write()
            for q, want in zip(questions, before): same("in a transaction, after others wrote", q, want, ask(q, s), kind == "lists")
            for q, want in zip(questions, before): same("in a snapshot, after others wrote", q, want, ask(q, old), kind == "lists")
            s.abort_transaction()
            s.start_transaction(); write(s)
            mine = [ask(q, s) for q in questions]; s.commit_transaction()
            for q, got in zip(questions, mine): same("after own writes", q, ask(q), got, kind == "lists")
        asked += 6 * len(questions)
client.drop_database(db.name)
print(f"seed {seed}: {asked} questions, {bad} answers that differ")
sys.exit(bad > 0)
