#!/usr/bin/env python3
"""Compound indexes whose later fields have conditions while a field before them has none, a range or many values: keys that can't match
are passed over, and what is found must be what a scan finds, in the right order. In both directions, with arrays, null and missing
fields, collations, $or under a shared field, cursors, snapshots and transactions beside writers. With the port of a second server, of
an older version, both also have to give the same documents in the same order when told which index to use.

Usage: seekscan.py <port> [seconds] [seed] [<port of another server>]
"""
import datetime
import random
import sys
import threading
import time
import os
sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
from common import threads as thread_errors
thread_errors.watch()

from bson import Decimal128, Int64, MaxKey, MinKey, ObjectId, Regex
from bson.codec_options import CodecOptions
from pymongo import MongoClient
from pymongo.errors import OperationFailure

port = int(sys.argv[1])
seconds = float(sys.argv[2]) if len(sys.argv) > 2 else 20
seed = int(sys.argv[3]) if len(sys.argv) > 3 else random.randrange(1 << 30)
R = random.Random(seed)
client = MongoClient("127.0.0.1", port, directConnection=True)
# sort keys under a collation are no valid text
db = client.get_database(f"seekscan{seed}", codec_options=CodecOptions(unicode_decode_error_handler="surrogateescape"))
other = MongoClient("127.0.0.1", int(sys.argv[4]), directConnection=True)[db.name] if len(sys.argv) > 4 else None
member = "setName" in client.admin.command("hello")
DAY = [datetime.datetime(2026, 1, 1) + datetime.timedelta(days=d) for d in range(6)]
VALUES = [None, None, 0, 1, 2, 3, -1, 2.5, Int64(2**60), float("nan"), "", "a", "ab", "B", "b", "é", "a\0b", True, False, *DAY, ObjectId("0" * 24), "x" * 300]
ODD = [Decimal128("1.5"), {"x": 1}, b"bin", "y" * 1500, "y" * 1500 + "z", Regex("^a"), MinKey(), MaxKey(), [], [None], [[1]]]  # keys that do not tell where they end, or are cut short
NATURAL = [("$natural", 1)]
wrong = tried = less = 0


def check(ok, *what):
    global wrong
    if not ok:
        wrong += 1
        if wrong < 6: print("WRONG", *[str(w)[:600] for w in what], "index", key, "collation", rule, flush=True)


def value(k): return R.choice(pool[k])
def document(i):
    d = {"_id": i, "n": 0}
    for k in "abcd":
        if R.random() < .93: d[k] = R.randrange(wide) if k == many else value(k)
    if arrays and R.random() < .1: d[R.choice(arrays)] = [value("c") for _ in range(R.randrange(1, 4))]
    if nested: d["e"] = [{"x": R.randrange(5), "y": R.randrange(5)} for _ in range(R.randrange(3))] if nested == 2 and R.random() < .3 else {"x": R.randrange(5), "y": R.randrange(5)}
    return d


def condition(k):
    v = (lambda: R.randrange(wide)) if k == many else (lambda: R.randrange(5)) if "." in k else (lambda: value(k))
    span = lambda: {"$gte": (x := R.randrange(wide)), "$lt": x + R.choice([1, wide // 20 + 1, wide])}
    return R.choice([v, v, lambda: {"$in": [v() for _ in range(R.randrange(1, 5))]}, lambda: {R.choice(["$gt", "$gte", "$lt", "$lte"]): v()}, lambda: {R.choice(["$gt", "$gte", "$lt", "$lte"]): v()}, span, lambda: None, lambda: {"$ne": v()}, lambda: {"$nin": [v(), v()]},
                     lambda: {"$exists": R.random() < .7}, lambda: {"$type": R.choice(["number", "string", "date", "bool"])}, lambda: {"$regex": R.choice(["^a", "b"])}, lambda: {"$not": {"$gt": v()}}, lambda: {"$elemMatch": {"$gte": v()}}])()


def query():
    names = [k for k, _ in key]
    q = {k: condition(k) for k in names[1:] if R.random() < .6}
    if R.random() < .7: q[names[0]] = value(names[0]) if names[0] in "abcd" and R.random() < .7 else condition(names[0])
    if R.random() < .15: q["n"] = 0
    if R.random() < .4:
        ways = [{k: condition(k) for k in R.sample(names, R.randrange(1, min(4, len(names) + 1)))} for _ in range(R.choice([2, 2, 3]))]
        q = {**q, "$or": ways} if R.random() < .5 else {"$and": [q or {"n": 0}, {"$or": ways}]}
    return q


def sorts():
    k = R.choice([None, key, key, [(p, -w) for p, w in key], key[1:], [(p, -w) for p, w in key[1:]], [(R.choice("abcd"), R.choice([1, -1]))]])
    return k or None


def ids(c, q, **o): return [d["_id"] for d in c.find(q, **o)]
def ordered(c, q, by, limit, **o):
    try: return [d["k"] for d in c.find(q, {"_id": 0, "k": {"$meta": "sortKey"}}, sort=by, limit=limit, **o)]
    except OperationFailure as e: return e.code
def same(a, b): return repr(a) == repr(b)
def plain(ks):
    """Without what makes no difference to an order: the types of numbers. Texts that a collation takes for equal have the same key."""
    f = lambda v: repr(float(v)) if isinstance(v, (int, float)) and not isinstance(v, bool) else repr(v)
    return ks if isinstance(ks, int) else [[f(v) for v in k] for k in ks]


def keys(x, q, **o):
    e = x.command({"explain": {"find": "c", "filter": q, **o}, "verbosity": "executionStats"})["executionStats"]
    return e["totalKeysExamined"], e["nReturned"]


def beside(c, n, stop):
    """Changes documents from n / 2 on, and others that come and go."""
    r, at = random.Random(R.random()), n
    while not stop.is_set():
        k = r.choice("bcd")
        try:
            if r.random() < .3: c.update_one({"_id": r.randrange(n // 2, n)}, {"$unset": {k: 1}} if r.random() < .2 else {"$set": {k: r.choice(pool[k])}})
            elif r.random() < .5: c.insert_one({"_id": (at := at + 1), **{k: r.choice(pool[k]) for k in "abcd"}})
            else: c.delete_one({"_id": r.randrange(n, at + 1)})
        except OperationFailure as e:
            if e.code != 171: raise   # two arrays in one index: this change is refused, the next may not be


end = time.time() + seconds
while time.time() < end:
    db.drop_collection("c")
    rule = R.choice([None, None, None, {"locale": "en", "strength": 1}, {"locale": "sv", "numericOrdering": True}])
    c = db.create_collection("c", **({"collation": rule} if rule else {}))
    wide, many, nested = R.choice([5, 50, 5000]), R.choice("bbcd-"), R.choice([0, 0, 0, 1, 2])
    arrays = R.choice(["", "", "", "b", "c", "d", "bcd"])
    odd = R.random() < .12
    pool = {k: R.sample(VALUES, R.choice([1, 2, 3, 8])) + (R.sample(ODD, 2) if odd else []) for k in "abcd"}
    way = lambda: R.choice([1, 1, -1])
    names = list(R.choice(["abc", "abcd", "abcd", "acbd", "bc", "bcd"])) if not nested else R.choice([["a", "b", "e.x", "e.y"], ["a", "e.x", "c", "e.y"], ["e.x", "b", "e.y"]])
    key = [(k, way()) for k in names]
    more = R.choice([{}, {}, {}, {}, {"sparse": True}, {"partialFilterExpression": {names[-1]: {"$exists": True}}}])
    n = R.choice([300, 1500, 4000])
    docs = [document(i) for i in range(n)]
    try:
        c.insert_many(docs)
        name = c.create_index(key, **more)
    except OperationFailure: continue  # two arrays in one index
    if other is not None:
        other.drop_collection("c")
        if rule: other.create_collection("c", collation=rule)
        other.c.insert_many(docs)
        other.c.create_index(key, **more)
    for _ in range(20):
        q, by, most = query(), sorts(), R.choice([0, 0, 1, 3, 20])
        try: want = ids(c, q, hint=NATURAL)
        except OperationFailure: continue
        hint = {"hint": name} if not more and R.random() < .5 else {}
        full = set(want)
        got = ids(c, q, **hint)
        check(len(got) == len(full) and set(got) == full, "find", q, hint, len(got), len(full), list(full ^ set(got))[:5])
        got = ids(c, q, limit=most, batch_size=R.choice([2, 7, 1000]), **hint)
        check(len(got) == min(most or n, len(full)) == len(set(got)) and set(got) <= full, "limit", q, most, hint)
        check(c.count_documents(q, **hint) == len(full), "count", q, hint)
        if by:
            a, b = ordered(c, q, by, most, **hint), ordered(c, q, by, most, hint=NATURAL)
            check(plain(a) == plain(b), "order", q, by, most, hint, a, b)
            got = ids(c, q, sort=by, limit=most, **hint)
            check(len(got) == min(most or n, len(full)) == len(set(got)) and set(got) <= full, "sorted", q, by, most, hint)
        first = key[0][0]
        a, b = [sorted(map(repr, c.distinct(first, q, **h))) for h in (hint, {"hint": NATURAL})]
        # an index may give null for a missing field, as MongoDB's does
        check(rule is not None or [x for x in a if x != "None"] == [x for x in b if x != "None"], "distinct", q, a, b)
        cover = [sum(1 for _ in c.find(q, {"_id": 0, first: 1}, **hint)), len(full)]
        check(cover[0] == cover[1], "covered", q, cover)
        tried += 6
        if other is not None and not more:
            o = {"hint": name, "limit": most, **({"sort": by} if by else {})}
            a, b = [ids(x, q, **o) for x in (c, other.c)]
            check(a == b, "the other server", q, o, a[:9], b[:9])
            k, k2 = [keys(x, q, hint=name)[0] for x in (db, other)]
            check(k <= k2, "more keys than before", q, k, k2)
            less += k < k2
        if R.random() < .25 and not odd:
            # documents that nobody touches have to be found once, whatever changes beside
            quiet = {i for i in full if i < n // 2}
            stop = threading.Event()
            t = threading.Thread(target=beside, args=(c, n, stop))
            t.start()
            try:
                for o in {}, hint, *([{"sort": by}] if by else []):
                    got = [i for i in ids(c, q, batch_size=5, **o) if i < n // 2]
                    check(len(got) == len(set(got)) and set(got) == quiet, "beside writers", q, o, len(got), len(quiet))
                if member:
                    for kind in "snapshot", "transaction":
                        with client.start_session(snapshot=kind == "snapshot") as s:
                            if kind == "transaction": s.start_transaction()
                            try:
                                a = ids(c, q, session=s, batch_size=9, **hint, **({"sort": by} if by else {}))
                                b = ids(c, q, session=s, hint=NATURAL)
                                check(len(a) == len(set(a)) and set(a) == set(b), kind, q, by, hint, len(a), len(b))
                            except OperationFailure as e:
                                if e.code not in (246, 112, 251, 239): raise
                            if kind == "transaction": s.abort_transaction()
            finally:
                stop.set()
                t.join()
            c.delete_many({})
            c.insert_many(docs)
        if R.random() < .1 and other is None:
            r = c.find_one_and_update(q, {"$inc": {"n": 0}}, sort=by)
            check((r is None) == (not full) and (r is None or r["_id"] in full), "findAndModify", q, by)
            check(c.update_many(q, {"$set": {"m": 1}}).matched_count == len(full), "update", q)
# many keys that can't match, which must not be read one by one
rule, key = None, [("name", 1), ("at", 1), ("lock", 1)]
db.drop_collection("c")
db.c.insert_many([{"_id": i, "name": f"job{i % 2}", "at": None, "lock": None} for i in range(20_000)] + [{"_id": -1, "name": "job1", "at": 5, "lock": None}])
db.c.create_index(key)
for q, some in ({"name": "job1", "lock": {"$lt": 5}}, 0), ({"name": "job1", "$or": [{"lock": None, "at": {"$lte": 9}}, {"lock": {"$lt": 5}}]}, 1), ({"name": {"$gte": "job"}, "at": {"$gt": 3}}, 1):
    for by in {"at": 1}, {"at": -1}, {"name": 1}, {"name": -1}:
        k = keys(db, q, sort=by, hint=dict(key))
        check(k[0] < 100 and k[1] == some, "keys read", q, by, k)
# many alternatives and many long values: what is found out about each must not add up, while the cursor is open
db.drop_collection("c")
db.c.insert_many([{"_id": i, "k": 1, "f": i % 5, "d": i, "z": {"s": "s" * 900 if i in (5, 9990) else f"s{i}"}} for i in range(10_000)])
db.c.create_index([("k", 1), ("d", 1), ("z.s", 1)])
mem = lambda: client.admin.command("serverStatus")["mem"]["resident"]
had = mem()
cu = db.c.find({"z.s": {"$in": ["s" * 900] + [f"x{i}" + "y" * 900 for i in range(900)]}, "$or": [{"k": 1, "f": i} for i in range(300)]}, batch_size=1)
check(next(cu)["_id"] in (5, 9990) and mem() - had < 300, "memory of an open cursor", mem() - had)
cu.close()
client.drop_database(db.name)
if other is not None: other.client.drop_database(db.name)
wrong += len(thread_errors.failed())
print(f"seed {seed}: {'OK' if not wrong else f'{wrong} WRONG'}, {tried} answers" + (f", {less} times fewer keys than the other server" if other is not None else ""))
sys.exit(wrong > 0)
