"""Once a collMod has confirmed a validator, no write may leave a document that breaks it, not even one that began before."""
from lab import *

s = Server()
# the old rule lets everything through, but takes its time
SLOW = {"$expr": {"$gte": [{"$reduce": {"input": {"$range": [0, 3000000]}, "initialValue": 0, "in": {"$add": ["$$value", 1]}}}, 0]}}
SHAPES = {
    "insert": {"insert": "c", "documents": [{"_id": 1, "bad": 1}]},
    "upsert": {"update": "c", "updates": [{"q": {"_id": 1}, "u": {"$set": {"bad": 1}}, "upsert": True}]},
    "update": {"update": "c", "updates": [{"q": {"_id": 1}, "u": {"$set": {"bad": 1}}}]},
    "findAndModify": {"findAndModify": "c", "query": {"_id": 1}, "update": {"$set": {"bad": 1}}, "upsert": True},
}
bad = []
for what, cmd in SHAPES.items():
    s.c.t.c.drop()
    s.c.t.create_collection("c")
    if what == "update":
        s.c.t.c.insert_one({"_id": 1})
    a, x = Wire(s.port, 30), Wire(s.port, 30)
    x.ok({"collMod": "c", "validator": SLOW}, "t")
    t = time.time()
    a.send({**cmd, "$db": "t"})
    time.sleep(.1)
    x.ok({"collMod": "c", "validator": {"bad": {"$exists": False}}}, "t")
    confirmed, there = time.time() - t, s.c.t.c.find_one({"bad": 1})
    got = a.recv()
    took = time.time() - t
    broken = not there and s.c.t.c.find_one({"bad": 1})
    print(f"{what}: collMod confirmed after {confirmed:.2f} s, the write after {took:.2f} s: {'it got in' if broken else 'done before' if there else 'refused'}")
    if broken:
        bad.append(what)
verdict(bool(bad), f"after the validator was confirmed, a document that breaks it got in by {', '.join(bad)}" if bad else "none got in")
