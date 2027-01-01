#!/usr/bin/env python3
"""$vectorSearch by the bits kept of all vectors must find what comparing all documents finds, but for one in a hundred: for each kind of
similarity, after changes, deletions and growth, in snapshots and transactions, with several vectors in a document, with others that are
no vectors, beside writers, and after a restart and a kill. The same with filters, of which only what passes may come. And with exact: true just what this program
finds itself.
usage: vectors.py <server binary, built with --features tiny-segments> <free port> [seconds] [seed]"""
import math, os, random, struct, sys, threading, time
from bson.binary import Binary
from pymongo.operations import SearchIndexModel
sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
from common.servers import Server, until
binary, port, secs, seed = sys.argv[1], int(sys.argv[2]), float((sys.argv[3:4] or [8])[0]), int((sys.argv[4:5] or [random.randrange(1 << 30)])[0])
server = Server(binary, "--replSet", "rs", port=port)
R = random.Random(seed)
DIMS = 24
CENTERS = [[R.gauss(0, 1) for _ in range(DIMS)] for _ in range(12)]
KINDS = ["cosine", "euclidean", "dotProduct"]
bad, found, wanted = [], [0], [0]


def vector(r):
    return [x + r.gauss(0, .4) for x in r.choice(CENTERS)]


def stored(r, v):
    """One of the forms that a vector can have. Halves are right in all of them."""
    v = [round(x * 64) / 64 for x in v]
    return Binary(b"\x27\x00" + struct.pack(f"<{len(v)}f", *v), 9) if r.random() < .5 else v


def doc(r, i):
    d = {"_id": i, "g": r.randrange(5), "e": stored(r, vector(r))}
    if r.random() < .8: d["n"] = r.random()
    k = r.random()
    if k < .02: d["e"] = r.choice([None, "x", [1.0] * (DIMS - 1), [0.0] * DIMS, [math.nan] * DIMS, []])
    elif k < .03: del d["e"]
    elif k < .04: d["e"] = [{"v": 1}]
    d["l"] = [{"v": stored(r, vector(r))} for _ in range(r.choice([0, 1, 1, 1, 1, 1, 1, 2]))]
    return d


def numbers(x):
    v = list(struct.unpack(f"<{(len(x) - 2) // 4}f", x[2:])) if isinstance(x, bytes) else x
    return v if isinstance(v, list) and len(v) == DIMS and all(isinstance(n, float) and math.isfinite(n) for n in v) else None


def score(kind, a, b):
    dot = sum(map(float.__mul__, a, b))
    if kind == "dotProduct": return (1 + dot) / 2
    if kind == "euclidean": return 1 / (1 + math.dist(a, b))
    n = math.hypot(*a) * math.hypot(*b)
    return (1 + dot / n) / 2 if n else None


# filters, and what they mean here. Some documents have no "n"
FILTERS = [lambda r, g: ({"g": g}, lambda d: d["g"] == g), lambda r, g: ({"g": {"$ne": g}}, lambda d: d["g"] != g), lambda r, g: ({"g": {"$in": [g, 0]}}, lambda d: d["g"] in (g, 0)),
           lambda r, g: ({"n": {"$lt": g / 10}}, lambda d: "n" in d and d["n"] < g / 10), lambda r, g: ({"n": {"$exists": False}, "g": {"$lte": g}}, lambda d: "n" not in d and d["g"] <= g),
           lambda r, g: ({"$or": [{"g": g}, {"n": {"$gte": .9}}]}, lambda d: d["g"] == g or d.get("n", 0) >= .9), lambda r, g: ({"n": {"$gt": .5, "$lt": .52}}, lambda d: .5 < d.get("n", 0) < .52),
           lambda r, g: ({"g": 77}, lambda d: False)]


def model(docs, path, kind, q, k, passes=lambda d: True):
    all = []
    for d in docs:
        if not passes(d): continue
        for x in ([d.get("e")] if path == "e" else [x["v"] for x in d["l"]]):
            v = numbers(x)
            s = score(kind, q, v) if v else None
            if s is not None: all.append((s, d["_id"]))
    return sorted(all, reverse=True)[:k]


def ask(c, path, kind, q, k, s=None, **more):
    p = {"index": kind, "path": path if path == "e" else "l.v", "queryVector": q, "limit": k, **more}
    if not more.get("exact"): p["numCandidates"] = max(k, 100)
    return [(d["s"], d["_id"]) for d in c.aggregate([{"$vectorSearch": p}, {"$project": {"s": {"$meta": "vectorSearchScore"}}}], session=s)]


def same(a, b):
    return len(a) == len(b) and all(abs(x[0] - y[0]) < 1e-9 for x, y in zip(a, b))


def check(what, c, s=None, rounds=4):
    """All ways to ask, against what the documents say."""
    docs = list(c.find(session=s))
    for _ in range(rounds):
        path, kind, q, k, (f, passes) = R.choice("eel"), R.choice(KINDS), vector(R), R.choice([1, 5, 10, 50]), R.choice(FILTERS)(R, R.randrange(5))
        want = model(docs, path, kind, q, k)
        if not same(ask(c, path, kind, q, k, s, exact=True), want): bad.append(f"{what}: exact {path} {kind} {k}")
        some = model(docs, path, kind, q, k, passes)
        if not same(ask(c, path, kind, q, k, s, filter=f, exact=True), some): bad.append(f"{what}: exact {f} {path} {kind} {k}")
        fit = {d["_id"]: d for d in docs if passes(d)}
        for want, more in ((want, {}), (some, {"filter": f})):
            got = ask(c, path, kind, q, k, s, **more)
            if len(got) != len(want) or any(x[0] < y[0] for x, y in zip(got, got[1:])): bad.append(f"{what}: {more}: {len(got)} of {len(want)}, or not in order")
            if more and any(i not in fit for _, i in got): bad.append(f"{what}: {f} doesn't let this pass")
            if any(abs(score(kind, q, numbers(fit[i]["e"])) - x) > 1e-9 for x, i in got if i in fit and path == "e"): bad.append(f"{what}: wrong scores")
            # equals may come in any order, so the scores decide
            least = want[-1][0] if want else 0
            found[0] += sum(x[0] >= least - 1e-9 for x in got); wanted[0] += len(want)


def reads(a):
    return a.admin.command("serverStatus")["kalkidb"]["vectorReads"]


def ready(a, c):
    """Waits until searches use the bits, all kinds of them."""
    end = time.time() + 30
    for path in ("e", "l"):
        for kind in KINDS:
            while True:
                n = reads(a); ask(c, path, kind, vector(R), 1)
                if reads(a) > n: break
                if time.time() > end: bad.append(f"no bits for {path} {kind}"); return
                time.sleep(.02)


def client():
    a = server.client(socketTimeoutMS=60000)
    if not until(lambda: a.admin.command("hello")["isWritablePrimary"]): raise Exception("no primary")
    return a


def index(c):
    for kind in KINDS:
        c.create_search_index(SearchIndexModel(name=kind, type="vectorSearch", definition={"fields": [{"type": "vector", "path": p, "numDimensions": DIMS, "similarity": kind} for p in ("e", "l.v")] + [{"type": "filter", "path": p} for p in "gn"]}))


try:
    server.initiate(); a = server.client(socketTimeoutMS=60000); c = a.t.c
    c.insert_many([doc(R, i) for i in range(300)]); index(c); ready(a, c); check("new", c)
    c.insert_many([doc(R, i) for i in range(300, 2500)]); check("grown", c); ready(a, c); check("grown", c, rounds=10)
    time.sleep(1); check("in groups", c, rounds=10); parts = a.admin.command("serverStatus")["kalkidb"]["vectorReadsInPart"]
    if not parts: bad.append("no search was spared a part of the groups")
    for i in R.sample(range(2500), 200): c.replace_one({"_id": i}, doc(R, i))
    check("replaced", c)
    c.update_many({"g": 1}, {"$set": {"e": stored(R, vector(R))}}); c.delete_many({"g": 2}); check("changed and deleted", c)
    c.insert_many([doc(R, i) for i in range(3000, 3400)]); check("in the places of others", c)
    # one that is its own nearest is seen at once
    for i in range(20):
        v = vector(R); c.insert_one({"_id": 5000 + i, "g": 0, "e": v, "l": []})
        if ask(c, "e", "euclidean", v, 1) != [(1.0, 5000 + i)]: bad.append("an insert is not seen")
        c.update_one({"_id": 5000 + i}, {"$set": {"e": vector(R)}})
        if ask(c, "e", "euclidean", v, 1) == [(1.0, 5000 + i)]: bad.append("a change is not seen")
    with a.start_session() as s, s.start_transaction():
        check("in a transaction", c, s); c.insert_many([doc(R, i) for i in range(6000, 6050)], session=s); c.delete_many({"g": 3}, session=s); check("with its own writes", c, s)
    with a.start_session(snapshot=True) as s:
        old = list(c.find(session=s)); c.delete_many({"g": 4}); q = vector(R)
        if not same(ask(c, "e", "cosine", q, 10, s), model(old, "e", "cosine", q, 10)): bad.append("not the snapshot")
    check("after them", c)
    ready(a, c)
    server.stop(); kept = [f for f in os.listdir(server.dir) if f.endswith(".vec")]
    if len(kept) != 1: bad.append(f"files: {kept}")
    server.start(); a = client(); c = a.t.c
    check("after a restart", c); ready(a, c); c.insert_many([doc(R, i) for i in range(7000, 7100)]); c.delete_many({"g": 0}); check("changed after a restart", c)
    ready(a, c); server.stop()
    for f in os.listdir(server.dir):
        if f.endswith(".vec"):
            with open(f"{server.dir}/{f}", "r+b") as x: x.seek(R.randrange(os.path.getsize(x.name))); b = x.read(1); x.seek(-1, 1); x.write(bytes([b[0] ^ 255]))
    server.start(); a = client(); c = a.t.c; ready(a, c); check("after damage", c)
    server.kill(); server.start(); a = client(); c = a.t.c
    check("after a kill", c); ready(a, c); check("after a kill", c)
    # beside writers: each search finds the document that nobody changes
    stop, v = time.time() + secs, [9.0] * DIMS
    c.insert_one({"_id": -1, "g": 9, "e": v, "l": [{"v": v}]})
    slow, done = {}, {}
    def go(name, f, k):
        x, r = server.client(socketTimeoutMS=60000).t.c, random.Random(seed * 100 + k)
        while time.time() < stop:
            t = time.time(); f(x, r); slow[name] = max(slow.get(name, 0), time.time() - t); done[name] = done.get(name, 0) + 1
    def write(x, r):
        i = r.randrange(8000, 12000); k = r.random()
        if k < .4: x.replace_one({"_id": i}, doc(r, i), upsert=True)
        elif k < .5: x.delete_many({"_id": {"$gte": i, "$lt": i + r.choice([1, 100])}})
        elif k < .6: x.update_many({"g": r.randrange(5)}, {"$set": {"e": stored(r, vector(r))}})
        else: x.update_one({"_id": i}, {"$set": {"n": r.random()}})
    def search(x, r):
        p = r.choice("el"); k = r.choice([1, 10]); g = ask(x, p, "euclidean", v, k)
        if g[0] != (1.0, -1) or len(g) != k or p == "e" and len({i for _, i in g}) != k: bad.append(f"beside writers: {g}")
    def remake(x, r):
        x.drop_search_index("dotProduct"); time.sleep(r.random() * .3)
        x.create_search_index(SearchIndexModel(name="dotProduct", type="vectorSearch", definition={"fields": [{"type": "vector", "path": p, "numDimensions": DIMS, "similarity": "dotProduct"} for p in ("e", "l.v")] + [{"type": "filter", "path": p} for p in "gn"]})); time.sleep(r.random() * .3)
    ts = [threading.Thread(target=go, args=(n, f, k)) for k, (n, f) in enumerate([("write", write)] * 3 + [("search", search)] * 3 + [("remake", remake)])]
    [t.start() for t in ts]; [t.join() for t in ts]
    if min(done.values(), default=0) == 0 or len(done) != 3: bad.append(f"someone stopped: {done}")
    check("after writers", c); ready(a, c); check("after writers", c, rounds=10)
    c.delete_many({}); check("empty", c); c.insert_many([doc(R, i) for i in range(400)]); ready(a, c); check("filled again", c, rounds=8)
    for kind in KINDS: c.drop_search_index(kind)
    end = time.time() + 20
    while (used := a.admin.command("serverStatus")["kalkidb"]["vectorBytes"]) and time.time() < end: time.sleep(.05)
    if used: bad.append(f"{used} bytes are left without an index")
    share = found[0] / wanted[0]
    if share < .99: bad.append(f"found only {share:.4f}")
    print("seed", seed, f"found {share:.4f} of {wanted[0]}", "in part", parts, "slowest", {k: round(x, 2) for k, x in slow.items()}, "done", done)
    print("FAILED" if bad else "fine", len(bad), bad[:6])
except BaseException: print(server.log()[-1500:]); raise
finally: server.kill()
sys.exit(bool(bad))
