#!/usr/bin/env python3
"""Updates that change nothing: a larger document is then not copied. Each random update is made to a small document, which is always
copied, and to the same one with a long field more: replies, errors and what is stored afterwards must be the same. With the port of a
second server, such as MongoDB, that one has to say the same too.

Usage: idle.py <port> [seconds] [seed] [<port of another server>]
"""
import random
import sys
import time

import bson
from bson import Decimal128, Int64, Regex
from bson.raw_bson import RawBSONDocument
from pymongo import MongoClient
from pymongo.errors import OperationFailure

port = int(sys.argv[1])
seconds = float(sys.argv[2]) if len(sys.argv) > 2 else 20
seed = int(sys.argv[3]) if len(sys.argv) > 3 else random.randrange(1 << 30)
R = random.Random(seed)
servers = [MongoClient("127.0.0.1", int(p), directConnection=True, document_class=RawBSONDocument) for p in [port, *sys.argv[4:5]]]
name = f"idle{seed}"
VALUES = [None, 0, 1, 1.0, Int64(1), 2, -0.0, float("nan"), Decimal128("1"), Decimal128("1.0"), "a", "A", "b", "", True, {}, {"x": 1}, {"x": 1.0}, {"x": 1, "y": 2}, [], [1], [1, 2]]
PATHS = ["a", "b", "c", "d", "d.x", "d.y", "d.x.z", "a.x", "c.0", "c.1.x", "z", "z.y", "_id"]
PAD = "p" * 3000


def value(): return R.choice(VALUES)
def array(): return [value() for _ in range(R.choice([0, 1, 3, 20]))]
def document():
    d = {"a": value(), "b": value(), "c": array() if R.random() < .8 else value(), "d": {k: R.choice([value, array])() for k in "xy" if R.random() < .8} if R.random() < .8 else value()}
    d = {k: d[k] for k in R.sample("abcd", R.choice([4, 4, 3]))}
    b = bson.encode(d)
    if R.random() < .05 and len(servers) == 1:  # a name that is there twice, which MongoDB changes once only
        b = bson.encode({"a": value()})[4:-1] + b[4:]
        b = (len(b) + 4).to_bytes(4, "little") + b
    return b
def there(d, path):
    for k in path.split("."):
        d = d.get(k) if isinstance(d, dict) else d[int(k)] if isinstance(d, list) and k.isdigit() and int(k) < len(d) else None
    return d


def change(d):
    """An operator with its fields, which most often finds what it would make."""
    op = R.choice(["$set", "$set", "$min", "$max", "$addToSet", "$addToSet", "$pull", "$pull", "$pullAll", "$unset", "$setOnInsert", "$inc", "$rename", "$pop"])
    p = R.choice(PATHS)
    had = there(d, p)
    own = lambda: R.choice(had) if isinstance(had, list) and had and R.random() < .7 else value()
    v = {"$addToSet": lambda: own() if R.random() < .5 else {"$each": [own() for _ in range(R.choice([0, 2, 5, 20]))]}, "$pullAll": lambda: [value() for _ in range(R.choice([0, 1, 3, 20]))], "$unset": lambda: 1, "$inc": lambda: R.choice([0, 0.0, 1]), "$rename": lambda: R.choice("wz"),
         "$pull": lambda: R.choice([value, lambda: {"$gt": R.choice([1, 5])}, lambda: {"$in": ["q", Regex("^b")]}, lambda: {"x": R.choice([1, 9])}, lambda: {"$gte": 1, "$lt": 0}, lambda: "q"])(), "$pop": lambda: 1}.get(op, lambda: had if R.random() < .7 else value())()
    if op == "$set" and R.random() < .08: p = R.choice(["c.$[]", "c.$[f]", "c.$"])
    return op, p, v


def update(d):
    u = {}
    for _ in range(R.choice([1, 1, 1, 2, 3, 20])):
        op, p, v = change(d)
        u.setdefault(op, {})[p] = v
    return u


def outcome(db, doc, big, q, u, how, rule):
    """What a server says and has afterwards, without the long field."""
    db.drop_collection("c")
    if rule: db.create_collection("c", collation=rule)
    b = bson.encode({"_id": 5})[4:-1] + doc[4:-1] + (bson.encode({"pad": PAD})[4:-1] if big else b"") + b"\0"
    db.c.insert_one(RawBSONDocument((len(b) + 4).to_bytes(4, "little") + b))
    filters = [{"f": {"$type": "string"}}] if "$[f]" in str(u) else None
    try:
        if how in ("one", "many"):
            r = db.command({"update": "c", "updates": [{"q": q, "u": u, "multi": how == "many", **({"arrayFilters": filters} if filters else {})}]})
            said = [r["n"], r["nModified"], [e["code"] for e in r.get("writeErrors", [])]]
        else:
            r = db.command({"findAndModify": "c", "query": q, "update": u, "new": how == "new", "fields": {"pad": 0}, **({"arrayFilters": filters} if filters else {})}, codec_options=db.codec_options)
            said = [r["value"] and r["value"].raw.hex()]
    except OperationFailure as e: said = [e.code]
    return said, [x.raw.hex() for x in db.c.find({}, {"pad": 0})]


end, tried, same, wrong = time.time() + seconds, 0, 0, 0
while time.time() < end:
    doc = document()
    u, how, rule = update(bson.decode(doc)), R.choice(["one", "one", "many", "old", "new"]), R.choice([None, None, None, {"locale": "en", "strength": 1}])
    q = R.choice([{"_id": 5}, {"_id": 5}, {"_id": {"$gte": 5}}, {"c": 1}])
    all_ = [outcome(s[name], doc, big, q, u, how, rule) for s in servers for big in (False, True)]
    if len(servers) > 1 and all(a != all_[2] for a in all_[:2]):  # of two mistakes in one update either may be named
        blind = lambda a: ("error" if isinstance(a[0][0], int) and (len(a[0]) == 1 or a[0][2]) else a[0], a[1])
        all_ = [*map(blind, all_[2:]), *map(blind, all_[:2])]
    tried += 1
    same += how in ("one", "many") and all_[0][0][1:] == [0, []] and all_[0][0][0] == 1
    if any(a != all_[0] for a in all_):
        wrong += 1
        if wrong < 6: print("WRONG", how, q, u, rule, bson.decode(doc), *(f"\n   {a}" for a in all_), flush=True)
[s.drop_database(name) for s in servers]
print(f"seed {seed}: {'OK' if not wrong else f'{wrong} WRONG'}, {tried} updates, {same} or more of them changed nothing")
sys.exit(wrong > 0)
