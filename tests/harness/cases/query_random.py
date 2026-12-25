"""Random filters, projections and sorts, on collections with and without indexes."""
import random
from oplib import *
from randlib import *

CASES = []
def projection(r):
    fields = r.sample(["n", "s", "l", "o", "x", "d", "w"], r.randint(1, 4)); keep = r.random() < .6; p = {}
    for f in fields: p[f + r.choice(["", ".k", ".p"]) if f in "ox" and r.random() < .6 else f] = 1 if keep else 0
    if r.random() < .3: p["w" if any(f.startswith("x") for f in p) else "x"] = r.choice([{"$slice": r.choice([1, -1, 2, [1, 2], [-2, 1]])}, {"$elemMatch": {"k": r.randrange(4)}}])
    if keep and r.random() < .3: p["z"] = Expr(r)(r.choice(["num", "str"]), 2)
    if r.random() < .3: p["_id"] = 0
    return p
def generate(seed):
    r = random.Random(seed)
    while True:
        docs = documents(r, r.choice([5, 15, 40]), r.choice([.1, .3])); steps, f = [], Filter(r)
        for _ in range(3):
            q = f(); by = {k: r.choice([1, -1]) for k in r.sample(["n", "s", "g", "l", "x.k", "o.p", "d"], r.randint(0, 2))}
            steps += [maybe(find(q, sort={**by, "_id": r.choice([1, -1])}, **({"projection": projection(r)} if r.random() < .5 else {}), **({"limit": r.randint(1, 6)} if r.random() < .3 else {}), **({"skip": r.randint(1, 4)} if r.random() < .2 else {}))), maybe({"count": "c", "query": q})]
        if not f.ops: continue
        yield nameless(case("Query and projection operators", f.ops[-1], "random", {"c": {"docs": docs, "indexes": indexes(r)} if r.random() < .5 else docs}, steps, state=False))
