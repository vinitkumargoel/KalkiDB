#!/usr/bin/env python3
"""Filters whose quick and slow conditions stand in any order: they must find what the conditions find one by one, and an
expression that fails must do so only for a document that the other conditions let through.

Usage: filterorder.py <port> [seconds] [seed]
"""
import random
import re
import sys
import time

from pymongo import MongoClient
from pymongo.errors import OperationFailure

port = int(sys.argv[1])
seconds = float(sys.argv[2]) if len(sys.argv) > 2 else 20
seed = int(sys.argv[3]) if len(sys.argv) > 3 else random.randrange(1 << 30)
R = random.Random(seed)
FAILS = {"$expr": {"$gt": [{"$divide": [1, "$z"]}, 0]}}


def word(): return "".join(R.choices("abc", k=R.randrange(1, 7)))
def text(): return R.choice([word, word, word, lambda: [word(), word()], lambda: None, lambda: 5])()
def point(): return R.choice([lambda: [R.uniform(-9, 9), R.uniform(-9, 9)], lambda: {"type": "Point", "coordinates": [R.uniform(-9, 9), R.uniform(-9, 9)]}])()
def document(i):
    o = {"_id": i, "n": R.randrange(6), "z": 0 if R.random() < .03 else 1, "s": text(), "g": point(), "e": [{"n": R.randrange(6), "s": word()} for _ in range(R.randrange(4))], "l": [R.randrange(6) for _ in range(R.randrange(4))]}
    return {k: v for k, v in o.items() if k in ("_id", "z") or R.random() < .9}


def quick():
    return R.choice([lambda: {"n": R.randrange(6)}, lambda: {"n": {R.choice(["$gt", "$lt", "$ne"]): R.randrange(6)}}, lambda: {"l": R.randrange(6)}, lambda: {"n": {"$in": [1, R.randrange(6)]}}, lambda: {"s": {"$exists": R.random() < .7}},
                     lambda: {"e.n": R.randrange(6)}, lambda: {"l": {"$size": R.randrange(4)}}, lambda: {"s": {"$type": "string"}}, lambda: {"s": re.compile("^" + R.choice("abc"))}, lambda: {"n": {"$not": {"$gt": R.randrange(6)}}}])()
def slow():
    return R.choice([lambda: {"s": re.compile(R.choice("abc") + ".*" + R.choice("abc") + "$")}, lambda: {"s": re.compile(R.choice("ABC"), re.I)}, lambda: {"s": {"$in": [re.compile("a.b"), word()]}}, lambda: {"e.s": re.compile("b.?c")},
                     lambda: {"s": {"$not": re.compile("a.*c")}}, lambda: {"e": {"$elemMatch": {"s": re.compile("a.*b"), "n": {"$gt": R.randrange(6)}}}}, lambda: {"l": {"$elemMatch": {"$gt": 1, "$lt": 4}}},
                     lambda: {"g": {"$geoWithin": {"$center": [[R.uniform(-5, 5), 0], 6]}}}, lambda: {"g": {"$geoWithin": {"$centerSphere": [[0, R.uniform(-5, 5)], .1]}}}])()
def fixed(): return R.choice([{"$expr": {"$lt": ["$n", 4]}}, {"$jsonSchema": {"properties": {"n": {"minimum": 1}}}}])


def ids(f, **k): return {d["_id"] for d in c.find(f, {"_id": 1}, **k)}
def conditions(d=0):
    """A list of conditions and what each finds."""
    v = []
    for _ in range(R.randrange(2, 6)):
        if d < 2 and R.random() < .25:
            op, sub = R.choice(["$and", "$or", "$nor"]), conditions(d + 1)
            found = [s for _, s in sub]
            v.append(({op: [f for f, _ in sub]}, set.intersection(*found) if op == "$and" else set.union(*found) if op == "$or" else everything - set.union(*found)))
        else:
            f = R.choices([quick, slow, fixed], [5, 5, 1])[0]()
            v.append((f, ids(f, hint=[("$natural", 1)])))
    return v


db = MongoClient("127.0.0.1", port, directConnection=True)[f"filterorder{seed}"]
end, tried, wrong, failed = time.time() + seconds, 0, 0, 0
while time.time() < end:
    db.drop_collection("c")
    c = db.c
    c.insert_many([document(i) for i in range(R.choice([20, 200, 1500]))])
    everything = ids({})
    zeros = {d["_id"] for d in c.find({"z": 0}, {"_id": 1})}
    for key in R.sample([[("n", 1)], [("s", 1), ("n", 1)], [("n", 1), ("s", 1)], [("e.n", 1)], [("l", 1), ("n", -1)]], R.randrange(4)): c.create_index(key)
    for _ in range(30):
        v = conditions()
        want = set.intersection(*[s for _, s in v])
        for _ in range(3):
            R.shuffle(v)
            f = {"$and": [x for x, _ in v]}
            guarded = {"$and": [x for x, _ in v]}
            guarded["$and"].insert(R.randrange(len(v) + 1), FAILS)
            tries = {
                "find": lambda: ids(f), "scan": lambda: ids(f, hint=[("$natural", 1)]), "sorted": lambda: {d["_id"] for d in c.find(f, sort=[("n", 1)])}, "count": lambda: c.count_documents(f),
                "later stage": lambda: {d["_id"] for d in c.aggregate([{"$limit": 100000}, {"$match": f}])}, "update": lambda: c.update_many(f, {"$set": {"y": 1}}).matched_count,
            }
            if "$expr" not in str(f): tries["fails"] = lambda: ids(guarded)  # expressions keep their order, so another one may let less through
            for name, run in tries.items():
                tried += 1
                try: got = run()
                except OperationFailure as e: got = e.code
                right = len(want) if name in ("count", "update") else want
                if name == "fails" and want & zeros: right, failed = 2, failed + 1
                if got != right:
                    wrong += 1
                    if wrong < 6: print(f"{name}: {guarded if name == 'fails' else f}: {got if isinstance(got, int) else sorted(got - want)[:5]} instead of {right if isinstance(right, int) else sorted(want - got)[:5] if isinstance(got, set) else len(right)}"[:900])
db.client.drop_database(db.name)
print(f"seed {seed}: {'OK' if not wrong else f'{wrong} WRONG'}, {tried} answers, {failed} of them errors")
sys.exit(wrong > 0)
