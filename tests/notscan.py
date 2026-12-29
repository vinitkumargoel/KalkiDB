#!/usr/bin/env python3
"""Filters with $ne, $nin, $not, $exists and $mod over values of every type: an index must find what a scan finds, whatever
its options are.

Usage: notscan.py <port> [seconds] [seed]
"""
import datetime
import decimal
import random
import re
import sys
import time

from bson import Binary, Code, Decimal128, Int64, MaxKey, MinKey, ObjectId, Regex, Timestamp
from bson.codec_options import CodecOptions
from pymongo import MongoClient
from pymongo.errors import OperationFailure

port = int(sys.argv[1])
seconds = float(sys.argv[2]) if len(sys.argv) > 2 else 20
seed = int(sys.argv[3]) if len(sys.argv) > 3 else random.randrange(1 << 30)
R = random.Random(seed)
NUMBERS = [0, -0.0, 1, 2, 2.5, 3, Int64(2), Decimal128("2.5"), Decimal128("1.0"), float("nan"), Decimal128("NaN"), float("inf"), float("-inf"), Decimal128("-Infinity"), 2**53 + 1, float(2**53), Decimal128("0.1"), 0.1]
OTHERS = [None, True, False, "", "a", "A", "ab", "b", "é", "a\0b", "x" * 1500, {}, {"x": 1}, {"x": None}, [], [None], [[]], [1, 2], [2, 3], ["a", 1], [[1]], [{"x": 1}], ObjectId("0" * 24), ObjectId("f" * 24),
          datetime.datetime(2024, 1, 1), datetime.datetime(1960, 1, 1), Timestamp(1, 1), Binary(b"a"), Binary(b"ab", 5), Regex("a"), Code("f"), MinKey(), MaxKey()]
SCALARS = [v for v in OTHERS if not isinstance(v, list)]


def plain(v):
    """Without what makes no difference to a sort, such as the types of numbers."""
    if isinstance(v, (list, tuple)): return [plain(x) for x in v]
    if isinstance(v, dict): return {k: plain(x) for k, x in v.items()}
    if isinstance(v, Decimal128): v = v.to_decimal()
    if isinstance(v, bool) or not isinstance(v, (int, float, decimal.Decimal)): return repr(v)
    return "nan" if v != v else decimal.Decimal(v)


def value(arrays):
    return R.choice(NUMBERS) if R.random() < .5 else R.choice(OTHERS if arrays else SCALARS)


def operator():
    k = R.random()
    if k < .3: return {"$ne": operand()}
    if k < .45: return {"$nin": [operand() for _ in range(R.randrange(4))] + ([re.compile("^a")] if R.random() < .1 else [])}
    if k < .6: return {"$exists": R.random() < .6}
    if k < .9:
        return {"$not": R.choice([lambda: {R.choice(["$gt", "$gte", "$lt", "$lte", "$eq", "$ne"]): operand()}, lambda: {"$in": [operand(), operand()]}, lambda: {"$gte": R.choice(NUMBERS), "$lt": R.choice(NUMBERS)},
                                  lambda: {"$exists": R.random() < .5}, lambda: re.compile("^a"), lambda: {"$type": "number"}, lambda: {"$mod": [2, 0]}, lambda: {"$elemMatch": {"$gt": 1}}, lambda: {"$size": 2}])()}
    if k < .95: return {"$mod": [R.choice([1, 2, 3]), R.choice([0, 1])]}
    return {R.choice(["$gt", "$gte", "$lt", "$lte"]): operand()}


def operand():
    while True:
        v = value(True)
        if not isinstance(v, Regex): return v


def condition():
    c = operator()
    if R.random() < .3:
        c.update(operator())
    return c


def filter_():
    f = {k: condition() for k in R.sample("abc", R.choice([1, 1, 2, 3]))}
    if R.random() < .15: f = {"$nor": [f]}
    if R.random() < .15: f = {"$or": [f, {R.choice("abc"): condition()}]}
    if R.random() < .1: f = {"$and": [f, {R.choice("abc"): condition()}]}
    return f


db = MongoClient("127.0.0.1", port, directConnection=True).get_database(f"notscan{seed}", codec_options=CodecOptions(unicode_decode_error_handler="surrogateescape"))   # sort keys under a collation are no valid text
end, tried, used, wrong, refused = time.time() + seconds, 0, 0, 0, 0
while time.time() < end:
    db.drop_collection("c")
    rule = R.choice([None, None, None, {"locale": "en", "strength": R.choice([1, 2])}])
    c = db.create_collection("c", collation=rule) if rule and R.random() < .5 else db.c
    arrays = R.random() < .4
    c.insert_many([{"_id": i, **{k: value(arrays) for k in "abc" if R.random() < .85}} for i in range(R.choice([20, 150, 1500]))])
    names = []
    for _ in range(R.choice([1, 2, 3])):
        key = [(k, R.choice([1, -1])) for k in R.sample("abc", R.choice([1, 1, 2, 3]))]
        more = R.choice([{}, {}, {}, {"sparse": True}, {"partialFilterExpression": {R.choice("abc"): R.choice([{"$exists": True}, {"$gt": 1}])}}]) | ({"collation": rule} if rule and R.random() < .7 else {})
        try: names.append(c.create_index(key, **more))
        except OperationFailure: refused += 1
    if R.random() < .3:
        try: c.update_many({"_id": {"$mod": [7, 0]}}, {"$set": {"a": value(arrays)}})
        except OperationFailure: refused += 1  # two arrays in one index
    if R.random() < .3: c.delete_many({"_id": {"$mod": [5, 0]}})
    for _ in range(40):
        f = filter_()
        o = {"collation": rule} if rule and R.random() < .6 else {}
        try: want = {d["_id"] for d in c.find(f, hint=[("$natural", 1)], **o)}
        except OperationFailure: refused += 1; continue
        tries = {"alone": lambda: [d["_id"] for d in c.find(f, **o)], "count": lambda: [c.count_documents(f, **o)],
                 "limit": lambda: [d["_id"] for d in c.find(f, limit=5, **o)], "removes": lambda: [c.update_many(f, {"$set": {"z": 1}}, **o).matched_count]}
        for n in names: tries[f"with {n}"] = lambda n=n: [d["_id"] for d in c.find(f, hint=n, **o)]
        by, most = [(R.choice("abc"), R.choice([1, -1]))], R.choice([0, 0, 3, 30])
        try:
            keys = {d["_id"]: plain(d["k"]) for d in c.find(f, {"k": {"$meta": "sortKey"}}, sort=by, hint=[("$natural", 1)], **o)}
        except OperationFailure: refused += 1   # no order by this field, whatever the plan
        else:
            order = list(keys.values())[:most or None]
            try: got = [keys.get(d["_id"], "not one of them") for d in c.find(f, sort=by, limit=most, **o)]
            except OperationFailure as e: got = [str(e)]   # the planner's index must not refuse what the scan could do
            if got != order:
                wrong += 1
                if wrong < 6: print(f"sorted by {by} limit {most}: {next(((n, a, b) for n, (a, b) in enumerate(zip(got, order)) if a != b), (len(got), len(order)))} {f} {o} indexes {[(i['key'], [k for k in i if k not in ('v', 'key')]) for i in c.index_information().values()]}"[:900])
        for name, run in tries.items():
            tried += 1
            try: got = run()
            except OperationFailure as e: got = [str(e)]
            if name in ("count", "removes"): ok = got == [len(want)]
            elif name == "limit": ok = len(got) == min(5, len(want)) and set(got) <= want
            else:
                info = c.index_information()
                part = name.startswith("with ") and ("sparse" in info[name[5:]] or "partialFilterExpression" in info[name[5:]])
                ok = len(got) == len(set(got)) and (set(got) <= want if part else set(got) == want)
            if not ok:
                wrong += 1
                if wrong < 6: print(f"{name}: {f} {o} indexes {c.index_information()}: missing {[d for d in c.find({'_id': {'$in': list(want - set(got))[:2]}})] if name not in ('count', 'removes') else (got, len(want))}, too many {list(set(got) - want)[:3]}"[:900])
print(f"seed {seed}: {'OK' if not wrong else f'{wrong} WRONG'}, {tried} answers, {refused} refused")
sys.exit(wrong > 0)
