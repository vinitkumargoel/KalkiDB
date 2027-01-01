"""A time limit ends comparisons of large documents that are made over and over, and the calls of a script that go through a large value."""
from lab import *

N = 20_000   # (this build keeps no document that is much larger)
s = Server()
s.c.t.c.insert_one({"_id": 1, "a": list(range(N))})
LIMIT, MOST = 400, 4


def script(body, before):
    body = "function() { " + before + " let n = 0; for (let i = 0; i < 1e6; i++) { n += " + body + " } return n }"
    return {"$project": {"r": {"$function": {"body": body, "args": [], "lang": "js"}}}}


B = "const b = new BinData(0, 'A'.repeat(4e6));"
O = "const o = {}; for (let i = 0; i < 20000; i++) { o['k' + i] = i }"
tries = {
    "$eq": {"$project": {"r": {"$size": {"$map": {"input": {"$range": [0, 100_000]}, "in": {"$eq": ["$a", {"$range": [0, N]}]}}}}}},
    "length": script("b.length()", B),
    "hex": script("b.hex().length", B),
    "base64": script("b.base64().length", B),
    "tojson": script("tojson(b).length", B),
    "bsonsize": script("Object.bsonsize(o)", O),
    "bsonWoCompare": script("bsonWoCompare({ a: o }, { a: o })", O),
    "bsonBinaryEqual": script("bsonBinaryEqual({ a: b }, { a: b })", B),
    "slice": script("s.slice(1).length", "const s = 'a'.repeat(2e7);"),
    "description": script("s.description.length", "const s = Symbol('a'.repeat(5e6));"),
}
slow = []
for name, stage in tries.items():
    began = time.time()
    try:
        code = s.run({"aggregate": "c", "pipeline": [stage], "cursor": {}, "maxTimeMS": LIMIT}, "t", MOST).get("code")
    except TimeoutError:
        code = "no answer"
    took = time.time() - began
    print(f"{name}: {took:.1f} s, {code}")
    if code != 50:
        slow.append(f"{name}: {took:.1f} s, {code}")
verdict(slow, f"the limit does not hold: {slow}" if slow else "every one ends in time")
