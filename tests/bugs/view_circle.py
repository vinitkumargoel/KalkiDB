"""Two views made at the same moment, each on the other. No circle may come of it, or at least none that hurts the server."""
from lab import *

s = Server()
a, b = Wire(s.port, 60), Wire(s.port, 60)
circles = 0
ROUNDS = 3000
for i in range(ROUNDS):
    for n in "vw":
        a.run({"drop": n}, "t")
    a.send({"create": "v", "viewOn": "w", "pipeline": [], "$db": "t"})
    b.send({"create": "w", "viewOn": "v", "pipeline": [], "$db": "t"})
    ra, rb = a.recv(), b.recv()
    if ra.get("ok") == rb.get("ok") == 1:
        circles += 1
        for cmd in ({"find": "v"}, {"count": "v"}, {"distinct": "v", "key": "x"}, {"listCollections": 1}, {"listIndexes": "v"}, {"explain": {"find": "v"}},
                    {"aggregate": 1, "pipeline": [{"$documents": [{}]}, {"$lookup": {"from": "v", "pipeline": [], "as": "x"}}], "cursor": {}}, {"collStats": "v"}, {"validate": "v"}, {"collMod": "v", "viewOn": "w", "pipeline": []}):
            r = attempt(a.run, cmd, "t")
            if circles == 1:
                print(next(iter(cmd)), r.get("errmsg", "ok")[:150])
        if circles > 5:
            break
verdict(circles > 0, f"{circles} circles")
