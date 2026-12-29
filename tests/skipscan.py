#!/usr/bin/env python3
"""Filters on later fields of an index only: hopping from one value of the first fields to the next must find what a scan
finds, in the right order, also with writes between the batches of a cursor.

Usage: skipscan.py <port> [seconds] [seed]
"""
import random
import sys
import time

from bson import Decimal128, Int64, ObjectId
from bson.codec_options import CodecOptions
from pymongo import MongoClient
from pymongo.errors import OperationFailure

port = int(sys.argv[1])
seconds = float(sys.argv[2]) if len(sys.argv) > 2 else 20
seed = int(sys.argv[3]) if len(sys.argv) > 3 else random.randrange(1 << 30)
R = random.Random(seed)
FIRST = [None, 0, 1, -1, 2.5, Int64(7), 2**60, float("nan"), "", "a", "ab", "a\0b", "Ab", "é", True, False, ObjectId("0" * 24), "x" * 300]
ODD = [Decimal128("0.1"), {"x": 1}, b"bin", "y" * 1500, []]  # keys that do not tell where they end, or are cut short
db = MongoClient("127.0.0.1", port, directConnection=True).get_database(f"skipscan{seed}", codec_options=CodecOptions(unicode_decode_error_handler="surrogateescape"))   # sort keys under a collation are no valid text


def plain(v):
    """Without what makes no difference to a sort: the types of numbers. Texts that a collation takes for equal have the same key."""
    return repr(float(v)) if isinstance(v, (int, float)) and not isinstance(v, bool) else repr(v)


def plan(q, **o):
    p = db.command({"explain": {"find": "c", "filter": q, **o}, "verbosity": "queryPlanner"})["queryPlanner"]["winningPlan"]
    while "inputStage" in p: p = p["inputStage"]
    b = p.get("indexBounds")
    return b is not None and len(b) > 1 and list(b.values())[0] in (["[MinKey, MaxKey]"], ["[MaxKey, MinKey]"]) and any(v not in (["[MinKey, MaxKey]"], ["[MaxKey, MinKey]"]) for v in b.values())


def document(i, firsts, wide, arrays):
    d = {"_id": i, "c": R.randrange(wide), "d": R.randrange(40), "n": 0}
    for k in "ab":
        if R.random() < .95: d[k] = R.choice(firsts[k])
    if arrays and R.random() < .2: d[R.choice("ac")] = [R.randrange(wide) for _ in range(R.randrange(1, 4))]
    if R.random() < .03: del d["c"]
    return d


def condition(wide):
    v = lambda: R.randrange(wide)
    lo = v()
    return R.choice([lambda: v(), lambda: {"$in": [v() for _ in range(R.randrange(1, 5))]}, lambda: {"$gte": lo, "$lt": lo + wide // 100 + 1}, lambda: {"$gt": wide - wide // 100 - 2},
                     lambda: {"$lte": wide // 100}, lambda: None, lambda: wide + 5, lambda: {"$elemMatch": {"$gt": lo, "$lt": lo + 5}}])()


end, tried, hops, wrong = time.time() + seconds, 0, 0, 0


def check(ok, *what):
    global wrong
    if not ok:
        wrong += 1
        if wrong < 6: print(*what, "indexes", [i["key"] for i in db.c.index_information().values()])


while time.time() < end:
    db.drop_collection("c")
    rule = R.choice([None, None, None, {"locale": "en", "strength": 1}])
    c = db.create_collection("c", collation=rule) if rule else db.c
    wide, arrays = R.choice([30, 300, 3000, 3000]), R.random() < .25
    odd = R.random() < .1
    firsts = {k: R.sample(FIRST, R.choice([1, 2, 4])) + (R.sample(ODD, 1) if odd else []) for k in "ab"}
    n = R.choice([1500, 6000, 15000])
    c.insert_many([document(i, firsts, wide, arrays) for i in range(n)])
    way = lambda: R.choice([1, -1])
    fields = R.choice(["ac", "ac", "bc", "abc", "acd", "acb"])
    more = R.choice([{}, {}, {}, {"sparse": True}, {"partialFilterExpression": {"c": {"$exists": True}}}])
    try: name = c.create_index([(k, way()) for k in fields], **more)
    except OperationFailure: continue  # two arrays in one index
    key = c.index_information()[name]["key"]
    for _ in range(25):
        q = {"c": condition(wide)}
        if R.random() < .3: q["d"] = {"$lt": R.randrange(40)}
        if R.random() < .1: q["$or"] = [{"d": R.randrange(40)}, {"n": 0}]
        by = R.choice([None, None, [(k, w) for k, w in key], [(k, -w) for k, w in key], [(R.choice("abcd"), way())], [key[0], ("_id", 1)]])
        o = {"sort": by} if by else {}
        nat = [("$natural", 1)]
        want = {d["_id"] for d in c.find(q, hint=nat)}
        hops += plan(q, **({"sort": dict(by)} if by else {}))
        got = [d["_id"] for d in c.find(q, **o)]
        check(len(got) == len(want) and set(got) == want, "find", q, by, len(got), len(want))
        check(c.count_documents(q) == len(want), "count", q)
        if not more:
            got = [d["_id"] for d in c.find(q, hint=name)]
            check(len(got) == len(want) and set(got) == want, "hint", q, len(got), len(want))
        check(sorted(map(repr, c.distinct("d", q))) == sorted(map(repr, c.distinct("d", q, hint=nat))), "distinct", q)
        most = R.choice([0, 1, 3, 50])
        if by:
            keys = [[[plain(v) for v in x["k"]] for x in c.find(q, {"k": {"$meta": "sortKey"}}, sort=by, limit=most, **h)] for h in ({}, {"hint": nat})]
            check(keys[0] == keys[1], "order", q, by, most, rule)
        got = [d["_id"] for d in c.find(q, limit=most)]
        check(len(got) == min(most or n, len(want)) and set(got) <= want, "limit", q, most)
        tried += 6
        if R.random() < .3:
            # documents that nobody touches have to be found, whatever comes and goes between two batches
            fresh = n + tried * 1000
            cur = c.find(q, batch_size=2, **({"hint": name} if not more and R.random() < .3 else {}))
            seen = [d["_id"] for _, d in zip(range(3), cur)]
            touched = set(R.sample(range(n), 30))
            c.delete_many({"_id": {"$in": list(touched)[:10]}})
            try: c.update_many({"_id": {"$in": list(touched)[10:]}}, {"$set": {"a": R.choice(FIRST[:16] + (ODD if R.random() < .05 else []))}})
            except OperationFailure as e:  # an array beside another one of the same index
                if e.code != 171: raise
            c.insert_many([document(fresh + i, {"a": FIRST[:17], "b": FIRST[:17]}, wide, False) for i in range(20)])
            seen += [d["_id"] for d in cur]
            check(want - touched <= set(seen) and all(i in want or i >= fresh for i in seen), "with writes", q, sorted(want - touched - set(seen))[:5], [i for i in seen if i not in want and i < fresh][:5])
        if R.random() < .2:
            many = c.count_documents(q, hint=nat)
            r = c.update_many(q, [{"$set": {"a": {"$add": [{"$cond": [{"$isNumber": "$a"}, "$a", 0]}, 1]}, "n": {"$add": ["$n", 1]}}}]) if not arrays else c.update_many(q, {"$inc": {"n": 1}})
            check(r.matched_count == many, "update", q, r.matched_count, many)
            check(c.count_documents({"n": {"$gt": 1}}, hint=nat) == 0, "updated twice", q)
            c.update_many({"n": 1}, {"$set": {"n": 0}})
db.client.drop_database(db.name)
check(hops > 0 or seconds < 5, "no query hopped")
print(f"seed {seed}: {'OK' if not wrong else f'{wrong} WRONG'}, {tried} answers, {hops} queries read an index in hops")
sys.exit(wrong > 0)
