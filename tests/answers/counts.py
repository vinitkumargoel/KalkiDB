#!/usr/bin/env python3
"""Counts that an index can tell without the documents: random filters on up to three fields, with numbers of several types, null, missing
fields and arrays that come later, must count what going through the collection counts.

Usage: counts.py <port> [seconds] [seed]
"""
import datetime
import random
import sys
import time

from bson import Int64
from pymongo import MongoClient

port = int(sys.argv[1])
seconds = float(sys.argv[2]) if len(sys.argv) > 2 else 20
seed = int(sys.argv[3]) if len(sys.argv) > 3 else random.randrange(1 << 30)
R = random.Random(seed)
KINDS = {"int": int, "long": Int64, "half": lambda x: x + .5, "text": str, "date": lambda x: datetime.datetime(2020, 1, 1) + datetime.timedelta(x),
         "bool": lambda x: x % 2 == 0, "null": lambda x: None, "nan": lambda x: float("nan"), "infinite": lambda x: float("inf")}
# what a field may hold: indexes know which types of numbers they have met, and what is missing in keys looks like null
MIXES = [["int"], ["int", "half"], ["int", "long"], ["null", "int"], ["int", "missing"], ["text", "missing"], ["date", "missing", "null"], ["int", "bool", "infinite"],
         ["int", "null", "missing", "nan", "half", "long", "text"]]


def value(mix): return KINDS[R.choice([k for k in mix if k != "missing"])](R.randrange(-5, 40))
def document(i, mixes):
    kinds = {f: R.choice(m) for f, m in mixes.items()}
    return {"_id": i} | {f: value([k]) for f, k in kinds.items() if k != "missing"}
def condition(mix):
    return R.choice([lambda: {R.choice(["$lt", "$lte", "$gt", "$gte", "$eq", "$ne"]): value(mix)}, lambda: {"$gte": value(mix), "$lt": value(mix)}, lambda: {R.choice(["$in", "$nin"]): [value(mix) for _ in range(3)]},
                     lambda: {"$not": {R.choice(["$lt", "$gt", "$gte", "$eq"]): value(mix)}}, lambda: {"$exists": R.random() < .5}])()


db = MongoClient("127.0.0.1", port, directConnection=True)[f"counts{seed}"]
end, tried, wrong = time.time() + seconds, 0, 0
while time.time() < end:
    db.drop_collection("c")
    mixes = {f: R.choice(MIXES) for f in "abc"}
    db.c.insert_many([document(i, mixes) for i in range(R.choice([50, 1500]))])
    for key in ("abc", "ba", "c"): db.c.create_index([(f, R.choice([1, -1])) for f in key])
    late = R.randrange(200)
    for n in range(80):
        if n == late: db.c.insert_one({"_id": "late", "a": [1, 2, 3], "b": 1, "c": 2})
        f = {x: condition(mixes[x]) for x in R.sample("abc", R.randrange(1, 4))}
        part = {k: R.randrange(1, 30) for k in ("limit", "skip") if R.random() < .2}
        got, want = db.command({"count": "c", "query": f, **part})["n"], db.c.count_documents(f, hint=[("$natural", 1)], **part)
        tried += 1
        if got != want:
            wrong += 1
            if wrong < 6: print(f"{f} {part}: {got} instead of {want}")
db.client.drop_database(db.name)
print(f"seed {seed}: {'OK' if not wrong else f'{wrong} WRONG'}, {tried} counts")
sys.exit(wrong > 0)
