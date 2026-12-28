#!/usr/bin/env python3
"""Heavy random writes on a collection with every kind of index, with the server killed (kill -9) in the middle, and a full
check of every index afterwards. Each writer owns its documents and knows what they must look like, so the check covers
three things: every answered write is there, every index holds exactly the documents of a full scan, and in the right order.
usage: churn.py <server binary> [--seconds 60] [--seed N] [--docs 20000] [--writers 4] [--no-kill] [--keep]
Prints one JSON object per kind of index, and one for the writes; exits with 1 if anything was wrong."""
import argparse, collections, json, os, random, shutil, signal, socket, subprocess, sys, tempfile, threading, time
import pymongo
from pymongo import DeleteMany, DeleteOne, InsertOne, ReplaceOne, UpdateMany, UpdateOne
from pymongo.errors import BulkWriteError, OperationFailure, PyMongoError

P = argparse.ArgumentParser(usage=__doc__)
P.add_argument("binary"); P.add_argument("--seconds", type=float, default=60); P.add_argument("--seed", type=int, default=random.randrange(1 << 30))
P.add_argument("--docs", type=int, default=20000, help="how many documents the collection grows to"); P.add_argument("--writers", type=int, default=4)
P.add_argument("--no-kill", action="store_true"); P.add_argument("--keep", action="store_true", help="keep the data after a failure")
args = P.parse_args(); R = random.Random(args.seed)
AREA = "Index types and options"

# name -> (feature, key, options, which documents it holds, whether it can give all of them back in key order)
some = lambda d: d["n"] >= 0
KINDS = {
    "single": ("Single field", {"n": 1}, {}, None), "down": ("Single field", {"s": -1}, {}, None), "nested": ("Single field", {"o.x": 1}, {}, None),
    "compound": ("Compound", {"g": 1, "n": -1, "s": 1}, {}, None), "few": ("Compound", {"g": 1, "_id": -1}, {}, None),
    "multikey": ("Multikey (arrays)", {"a": 1}, {}, None), "multikey2": ("Multikey (arrays)", {"g": 1, "l.k": 1, "l.v": -1}, {}, None),
    "hashed": ("Hashed", {"s": "hashed"}, {}, None), "unique": ("Unique", {"u": 1}, {"unique": True}, None),
    "sparse": ("Sparse", {"p": 1}, {"sparse": True}, lambda d: "p" in d), "partial": ("Partial", {"n": 1, "g": 1}, {"partialFilterExpression": {"n": {"$gte": 0}}}, some),
    "hidden": ("Hidden", {"n": -1, "_id": 1}, {"hidden": True}, None), "ttl": ("Expiring (TTL)", {"t": 1}, {"expireAfterSeconds": 3600}, None),
    "wildcard": ("Wildcard", {"o.$**": 1}, {}, lambda d: bool(d.get("o"))), "collation": ("Collation", {"s": 1}, {"collation": {"locale": "en", "strength": 2}}, None),
    "text": ("Text", {"w": "text"}, {}, None), "sphere": ("2dsphere", {"at": "2dsphere"}, {}, None), "flat": ("2d", {"xy": "2d"}, {}, None),
}
bad, missing, checks, broken = collections.defaultdict(list), set(), collections.Counter(), threading.Event()
def wrong(kind, what, minor=False):
    """A minor fault is reported, but the run goes on; after any other the state can't be trusted."""
    if not minor: broken.set()
    if what in bad[kind] or minor and bad[kind]: return
    if len(bad[kind]) < 5: bad[kind].append(str(what)[:600]); print(f"WRONG {kind}: {str(what)[:600]}", file=sys.stderr, flush=True)

class Server:
    def __init__(self):
        with socket.socket() as s: s.bind(("127.0.0.1", 0)); self.port = s.getsockname()[1]
        self.dir = tempfile.mkdtemp(prefix="churn"); self.log = open(self.dir + "/log", "a"); self.start()
    def start(self):
        self.p = subprocess.Popen([args.binary, "--port", str(self.port), "--dbpath", self.dir + "/data"], stdout=self.log, stderr=self.log)
        self.c = pymongo.MongoClient("127.0.0.1", self.port, directConnection=True, retryWrites=False, retryReads=False, serverSelectionTimeoutMS=120_000)
        self.c.admin.command("ping"); self.t = self.c.churn.c
    def stop(self, how):
        # closed first: close() of a client whose server is gone looks for it for two minutes
        if self.p.poll() is None: self.c.close()
        if self.p.poll() is not None: wrong("writes", f"the server ended by itself, code {self.p.returncode}")   # the signal would hide it
        self.p.send_signal(how); self.p.wait()
    def client(self): return pymongo.MongoClient("127.0.0.1", self.port, directConnection=True, retryWrites=False, serverSelectionTimeoutMS=300).churn.c

class Writer:
    """Changes only its own documents. `maybe` holds what a write that was never answered may have done."""
    def __init__(self, k): self.k = k; self.docs = {}; self.maybe = None; self.next = 0; self.R = random.Random(f"{args.seed}/{k}"); self.style = "random"; self.apart = False; self.ops = 0
    def key(self):
        """Keys that arrive in order, in reverse, in clumps or at random split and empty the tree's nodes differently."""
        R = self.R; self.next += 1
        return {"random": R.randrange(-10**6, 10**6), "rising": self.next, "falling": -self.next, "clumps": R.randrange(5) * 1000 + R.randrange(3), "same": 7}[self.style] + (self.k * 10_000_000 if self.apart else 0)
    def doc(self, i):
        R = self.R; n = self.key()
        d = {"_id": i, "k": self.k, "n": n, "s": R.choice(["a", "A", "é", "k" * 60, ""]) + str(n % 1000 if R.random() < .5 else n), "g": R.randrange(8), "o": {"x": R.randrange(100), "y": n}, "u": f"{self.k}/{i}/{R.randrange(3)}",
             "a": [R.randrange(500) for _ in range(R.choice([0, 1, 2, 5]))], "l": [{"k": R.randrange(5), "v": R.randrange(50)} for _ in range(R.randrange(3))], "w": f"w{n % 50} common w{R.randrange(50)}", "xy": [n % 100, R.randrange(100)], "at": {"type": "Point", "coordinates": [n % 170, R.randrange(80)]}}
        if R.random() < .4: d["p"] = R.randrange(1000)
        return d
    def id(self): return self.k * 10_000_000 + self.R.randrange(args.docs // args.writers)
    def plan(self, grow):
        """One write to send, and what each document it touches must be afterwards (None: gone)."""
        R = self.R; k = R.random(); after = {}
        if k < (.6 if grow else .2):
            ids = {self.id() for _ in range(R.choice([1, 20, 500]))}; after = {i: self.doc(i) for i in ids}; ops = [ReplaceOne({"_id": i}, d, upsert=True) for i, d in after.items()]
        elif k < (.65 if grow else .45):   # empty a stretch of keys, so that whole nodes disappear, often at the left edge
            ns = sorted(d["n"] for d in self.docs.values())
            if not ns: return None
            x = R.choice([0, 0, R.randrange(len(ns))]); lo, hi = ns[x], ns[min(len(ns) - 1, x + R.choice([1, 100, 2000]))]
            q = {"k": self.k, "n": {"$gte": lo, "$lte": hi}}; after = {i: None for i, d in self.docs.items() if lo <= d["n"] <= hi}; ops = [DeleteMany(q)]
        elif k < .75:
            ops = []
            for i in {self.id() for _ in range(R.choice([1, 30, 300]))}:
                d = self.docs.get(i)
                if d is None: continue
                j = R.randrange(6); v = self.key()
                u, new = [({"$set": {"n": v, "o.y": v}}, {"n": v, "o": {**d["o"], "y": v}}), ({"$push": {"a": v % 500}}, {"a": d["a"] + [v % 500]}), ({"$set": {"a": []}}, {"a": []}), ({"$set": {"p": v % 1000}}, {"p": v % 1000}), ({"$set": {"s": str(v)}}, {"s": str(v)}), ({"$inc": {"n": 1}}, {"n": d["n"] + 1})][j]
                ops.append(UpdateOne({"_id": i}, u)); after[i] = {**d, **new}
        elif k < .85:
            g = R.randrange(8); ops = [UpdateMany({"k": self.k, "g": g}, {"$inc": {"n": 1000}, "$set": {"g": (g + 1) % 8}})]; after = {i: {**d, "n": d["n"] + 1000, "g": (g + 1) % 8} for i, d in self.docs.items() if d["g"] == g}
        elif k < .95:
            g = R.randrange(8); ops = [UpdateMany({"k": self.k, "g": g}, {"$unset": {"p": ""}})]; after = {i: {a: b for a, b in d.items() if a != "p"} for i, d in self.docs.items() if d["g"] == g}
        else: ids = {self.id() for _ in range(50)}; ops = [DeleteOne({"_id": i}) for i in ids]; after = {i: None for i in ids}
        return (ops, after) if ops else None
    def run(self, stop, grow, failed):
        t = server.client()
        try:
            while not stop.is_set():
                p = self.plan(grow)
                if p is None: continue
                self.maybe = p[1]; t.bulk_write(p[0], ordered=False)
                for i, d in p[1].items():
                    if d is None: self.docs.pop(i, None)
                    else: self.docs[i] = d
                self.maybe = None; self.ops += 1
        except (BulkWriteError, OperationFailure) as e: wrong("writes", f"a write was refused: {str(e)[:400]}"); failed.set()
        except PyMongoError: pass   # the server was killed
        finally: t.database.client.close()

def show(ids): return f"{len(ids)}, such as {sorted(ids)[:4]}"
def settle(docs):
    """After a kill, a document is as its writer left it, or as the unanswered write would have made it."""
    for w in writers:
        have = {i: d for i, d in docs.items() if d["k"] == w.k}; maybe = w.maybe or {}
        for i in set(have) | set(w.docs) | set(maybe):
            if have.get(i) != w.docs.get(i) and not (i in maybe and have.get(i) == maybe[i]): wrong("writes", f"document {i} is {str(have.get(i))[:200]}, not {str(w.docs.get(i))[:200]}"); break
        w.docs, w.maybe = have, None
    checks["writes"] += len(docs)

def ordered(kind, docs):
    """Whether documents come in the index's order; only for keys that Python orders the same way."""
    if kind not in ("single", "few", "hidden", "ttl", "unique"): return True
    k = {"single": lambda d: d["n"], "few": lambda d: (d["g"], -d["_id"]), "hidden": lambda d: (-d["n"], d["_id"]), "unique": lambda d: d["u"].encode(), "ttl": lambda d: 0}[kind]
    ks = [k(d) for d in docs]; return all(a <= b for a, b in zip(ks, ks[1:]))
def queries(kind, docs):
    """Questions for an index, with the documents that answer them, worked out from the full scan."""
    n, s, g, a = R.choice(docs)["n"], R.choice(docs)["s"], R.randrange(8), R.randrange(500); hi = n + R.choice([0, 10, 5000, 10**6])
    has = lambda f: {d["_id"] for d in docs if f(d)}
    return {
        "single": [({"n": n}, has(lambda d: d["n"] == n)), ({"n": {"$gte": n, "$lt": hi}}, has(lambda d: n <= d["n"] < hi)), ({"n": {"$lt": n}}, has(lambda d: d["n"] < n))],
        "down": [({"s": s}, has(lambda d: d["s"] == s)), ({"s": {"$gt": s}}, has(lambda d: d["s"].encode() > s.encode()))],
        "nested": [({"o.x": a % 100}, has(lambda d: d["o"]["x"] == a % 100)), ({"o.x": {"$lte": a % 100}}, has(lambda d: d["o"]["x"] <= a % 100))],
        "compound": [({"g": g, "n": {"$gte": n}}, has(lambda d: d["g"] == g and d["n"] >= n)), ({"g": {"$in": [g, 0]}, "n": n}, has(lambda d: d["g"] in (g, 0) and d["n"] == n)), ({"g": g, "s": s}, has(lambda d: d["g"] == g and d["s"] == s))],
        "few": [({"g": g}, has(lambda d: d["g"] == g)), ({"g": g, "_id": {"$gt": 10_000_000}}, has(lambda d: d["g"] == g and d["_id"] > 10_000_000))],
        "multikey": [({"a": a}, has(lambda d: a in d["a"])), ({"a": {"$gte": a, "$lt": a + 9}}, has(lambda d: any(x >= a for x in d["a"]) and any(x < a + 9 for x in d["a"]))), ({"a": {"$elemMatch": {"$gte": a, "$lt": a + 9}}}, has(lambda d: any(a <= x < a + 9 for x in d["a"]))), ({"a": []}, has(lambda d: d["a"] == []))],
        "multikey2": [({"g": g, "l": {"$elemMatch": {"k": a % 5, "v": {"$lt": a % 50}}}}, has(lambda d: d["g"] == g and any(x["k"] == a % 5 and x["v"] < a % 50 for x in d["l"]))), ({"g": g, "l.k": a % 5}, has(lambda d: d["g"] == g and any(x["k"] == a % 5 for x in d["l"])))],
        "hashed": [({"s": s}, has(lambda d: d["s"] == s))], "unique": [({"u": R.choice(docs)["u"]}, None), ({"u": {"$gte": "1/"}}, has(lambda d: d["u"] >= "1/"))],
        "sparse": [({"p": {"$gte": a}}, has(lambda d: d.get("p", -1) >= a)), ({"p": a}, has(lambda d: d.get("p") == a))],
        "partial": [({"n": {"$gte": abs(n)}}, has(lambda d: d["n"] >= abs(n))), ({"n": {"$gte": 0}, "g": g}, has(lambda d: d["n"] >= 0 and d["g"] == g))],
        "wildcard": [({"o.x": a % 100}, has(lambda d: d["o"]["x"] == a % 100)), ({"o.y": {"$gte": n}}, has(lambda d: d["o"]["y"] >= n))],
        "text": [({"$text": {"$search": f"w{a % 50}"}}, has(lambda d: f"w{a % 50}" in d["w"].split()))],
        "flat": [({"xy": {"$geoWithin": {"$box": [[5, 5], [30, 40]]}}}, has(lambda d: 5 <= d["xy"][0] <= 30 and 5 <= d["xy"][1] <= 40))],
        "sphere": [({"at": {"$geoIntersects": {"$geometry": R.choice(docs)["at"]}}}, None)],
    }.get(kind, [])

def check():
    t = server.t; docs = list(t.find().hint([("$natural", 1)])); ids = {d["_id"]: d for d in docs}
    if len(ids) != len(docs): wrong("writes", f"a full scan gives {len(docs)} documents with {len(ids)} different _ids")
    settle(ids)
    v = server.c.churn.command("validate", "c", full=True)
    if not v["valid"]: wrong("writes", f"validate: {str(v)[:500]}")
    us = collections.Counter(d["u"] for d in docs)
    if us and max(us.values()) > 1: wrong("unique", "two documents hold the same unique value")
    if not docs: return
    for kind, (_, key, opts, holds) in KINDS.items():
        if kind in missing: continue
        if kind == "hidden": server.c.churn.command("collMod", "c", index={"name": kind, "hidden": False})
        col = {"collation": opts["collation"]} if "collation" in opts else {}
        try:
            if kind not in ("wildcard", "text", "sphere", "flat"):
                got = list(t.find({}, **col).hint(kind)); want = {i for i, d in ids.items() if holds is None or holds(d)}; checks[kind] += 1
                have = [d["_id"] for d in got]
                if len(have) != len(set(have)): wrong(kind, f"gives {len(have) - len(set(have))} documents twice")
                if set(have) != want: wrong(kind, f"of {len(want)} documents it lacks {show(want - set(have))}; it has too many: {show(set(have) - want)}")
                if any(ids.get(d["_id"]) != d for d in got): wrong(kind, "gives a document that a full scan doesn't")
                if not ordered(kind, got): wrong(kind, "its order is wrong")
                n = t.count_documents({}, hint=kind, **col)
                if n != len(want): wrong(kind, f"counts {n} of {len(want)}", minor=True)
            for q, want in [x for _ in range(1 if kind == "text" else 3) for x in queries(kind, docs)]:   # new questions each time
                want = {d["_id"] for d in t.find(q).hint([("$natural", 1)])} if want is None else want
                cur = t.find(q, {"_id": 1}, **col); got = [d["_id"] for d in (cur if kind == "text" else cur.hint(kind))]; checks[kind] += 1
                if sorted(got) != sorted(want): wrong(kind, f"{q}: {len(got)} documents, not {len(want)}; lacks {show(want - set(got))}, too many {show(set(got) - want)}")
        except OperationFailure as e: wrong(kind, f"{e.code}: {e}")
        if kind == "hidden": server.c.churn.command("collMod", "c", index={"name": kind, "hidden": True})

def build(kinds):
    for kind in kinds:
        _, key, opts, _ = KINDS[kind]
        try: server.t.create_index(list(key.items()), name=kind, **opts)
        except OperationFailure as e:
            if e.code in (67, 115): missing.add(kind)
            else: wrong(kind, f"cannot be made: {e.code}: {e}")

server = Server(); writers = [Writer(k) for k in range(args.writers)]; end = time.time() + args.seconds; rounds = kills = 0
build(KINDS)
while time.time() < end and not broken.is_set():
    grow = rounds % 3 != 2; style = R.choice(["random", "random", "rising", "falling", "clumps", "same"]); stop, failed = threading.Event(), threading.Event()
    apart = R.random() < .5   # each writer in its own range of keys, so that its deletes empty whole nodes
    for w in writers: w.style, w.apart = style, apart
    ts = [threading.Thread(target=w.run, args=(stop, grow, failed)) for w in writers]; [t.start() for t in ts]
    remake = R.random() < .4; secs = R.choice([.05, .5, 2, 4]); until = time.time() + secs
    while time.time() < until and not failed.is_set():
        time.sleep(min(.1, secs))
        if remake and R.random() < .3:   # builds and drops while others write
            kind = R.choice([k for k in KINDS if k not in missing])
            try: server.t.drop_index(kind)
            except OperationFailure as e: wrong(kind, f"cannot be dropped: {e}")
            build([kind])
    if server.p.poll() is not None:   # a kill below would hide it
        wrong("writes", f"the server ended by itself, code {server.p.returncode}"); stop.set(); [t.join() for t in ts]; break
    kill = not args.no_kill and R.random() < .4   # a restart builds the indexes anew, so let them age as well
    if kill: server.stop(signal.SIGKILL); kills += 1
    stop.set(); [t.join() for t in ts]
    if not kill and R.random() < .15: server.stop(signal.SIGTERM); kill = True
    if kill: server.start(); build([k for k in KINDS if k not in missing])   # a kill between a drop and a build leaves one out
    check(); rounds += 1
alive = server.p.poll() is None; size = rss = 0
if alive: size = server.t.estimated_document_count(); rss = next(int(l.split()[1]) // 1024 for l in open(f"/proc/{server.p.pid}/status") if l.startswith("VmRSS"))
server.stop(signal.SIGTERM); server.log.close()
if "panicked" in open(server.dir + "/log", errors="replace").read(): wrong("writes", "the server's log has a panic: " + next(l for l in open(server.dir + "/log", errors="replace") if "panicked" in l))
about = f"seed {args.seed}: {rounds} rounds, {kills} kills, {sum(w.ops for w in writers)} writes, {size} documents at the end, {rss} MB"
for kind in ["writes", *KINDS]:
    out = {"id": f"churn-{kind}", "area": AREA if kind != "writes" else "Reading and writing", "feature": KINDS[kind][0] if kind != "writes" else "update", "status": "skipped" if kind in missing else "fail" if bad[kind] else "pass"}
    print(json.dumps({**out, "detail": "not supported yet" if kind in missing else "; ".join(bad[kind]) + f" ({about})" if bad[kind] else f"{checks[kind]} checks, {about}"}))
failures = [k for k, v in bad.items() if v]
if failures and args.keep: print("files kept in", server.dir, file=sys.stderr)
else: shutil.rmtree(server.dir)
sys.exit(bool(failures))
