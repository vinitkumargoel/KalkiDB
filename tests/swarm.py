#!/usr/bin/env python3
"""Swarm test. Every round starts a server with random settings and lets many clients loose on it, with a random selection of
features each time: what always runs together hides what only goes wrong alone. Each client knows what its own documents
must look like and checks every answer; on top come index and collection changes, killed commands, vanishing clients,
time limits, user changes, and the server killed and started again in the middle.
usage: swarm.py <server binary> <free port> [seconds] [seed]"""
import copy, os, random, shutil, signal, subprocess, sys, tempfile, threading, time
import pymongo
from pymongo import DeleteOne, InsertOne, ReplaceOne, ReturnDocument, UpdateMany, UpdateOne
from pymongo.errors import AutoReconnect, BulkWriteError, ExecutionTimeout, OperationFailure, PyMongoError

binary, port = sys.argv[1], int(sys.argv[2])
secs = float(sys.argv[3]) if len(sys.argv) > 3 else 60
seed = int(sys.argv[4]) if len(sys.argv) > 4 else random.randrange(1 << 30)
S = random.Random(seed)
FEATURES = ["insert", "many", "set", "inc", "push", "unset", "replace", "delete", "fam", "multi", "bulk", "find", "sorted", "range", "count", "distinct", "group", "lookup", "cursor", "large", "pipeline", "unique",
            "index", "rename", "churn", "killop", "leave", "limit", "users", "profile", "ttl", "capped", "validate", "restart", "hide"]
bad = []
def wrong(what):
    if len(bad) < 8: bad.append(str(what)[:900])

class Round:
    def __init__(self, n):
        self.n = n; R = self.R = random.Random(seed * 1000 + n)
        self.on = {f for f in FEATURES if R.random() < R.choice([.3, .6, .9])} | {"insert", "find"}
        self.clients = R.choice([1, 2, 5, 12, 30]); self.auth = R.random() < .5; self.size = R.choice([10, 200, 3000]); self.ids = R.choice([5, 50, 500])
        self.flags = ["--threads", str(R.choice([1, 2, 4, 7]))] + (["--auth"] if self.auth else [])
        self.dir = tempfile.mkdtemp(prefix="swarm"); self.log = open(self.dir + ".log", "w+"); self.ops = 0; self.up = threading.Event(); self.gate = threading.RLock(); self.stops = 0; self.counts = {}
        self.start()
        if self.auth: self.client(False).admin.command("createUser", "root", pwd="r", roles=["root"])
    def start(self):
        self.p = subprocess.Popen([binary, "--port", str(port), "--dbpath", self.dir, *self.flags], stdout=self.log, stderr=self.log)
        for _ in range(400):
            try: pymongo.MongoClient("127.0.0.1", port, serverSelectionTimeoutMS=100, directConnection=True).admin.command("ping"); break
            except PyMongoError: time.sleep(.02)
        else: wrong("server does not start")
        self.up.set()
    def client(self, signed=True, **o):
        if self.auth and signed: o.update(username="root", password="r")
        return pymongo.MongoClient("127.0.0.1", port, directConnection=True, retryWrites=False, retryReads=False, serverSelectionTimeoutMS=15000, **o)
    def run(self, secs):
        self.end = time.time() + secs
        c = self.client(); 
        if "index" in self.on: c.sw.c.create_index([("o", 1), ("v", 1)])
        if "unique" in self.on: c.sw.c.create_index("u", unique=True, sparse=True)
        if "ttl" in self.on: c.sw.c.create_index("gone", expireAfterSeconds=0)
        if "capped" in self.on: c.sw.create_collection("cap", capped=True, size=50000)
        ts = [threading.Thread(target=Client(self, k).run) for k in range(self.clients)] + [threading.Thread(target=self.trouble, args=(k,)) for k in range(2)]
        [t.start() for t in ts]; [t.join() for t in ts]
        c = self.client()
        for n in c.sw.list_collection_names():
            v = c.sw.command("validate", n, full=True)
            if not v["valid"]: wrong(f"invalid {n}: {str(v)[:500]}")
        # every index must give the same documents as a scan
        docs = {repr(d["_id"]): d for d in c.sw.c.find()}
        for name, ix in c.sw.c.index_information().items():
            if ix.get("sparse") or ix.get("hidden") or name == "_id_": continue
            got = {repr(d["_id"]): d for d in c.sw.c.find().hint(name)}
            if got != docs: wrong(f"index {name} gives {len(got)} of {len(docs)}")
        if "capped" in self.on:
            s = c.sw.command("collStats", "cap")
            if s["size"] > 50000 + 5000: wrong(f"capped collection holds {s['size']}")
        r = c.admin.command("serverStatus")["mem"]["resident"]
        self.p.send_signal(signal.SIGTERM)
        try:
            if self.p.wait(30) != 0: wrong(f"exit code {self.p.returncode}")
        except subprocess.TimeoutExpired: wrong("does not stop"); self.p.kill()
        self.log.flush(); t = open(self.dir + ".log", errors="replace").read()
        if "panicked" in t or "fatal" in t: wrong("internal failure: " + "\n".join(l for l in t.splitlines() if "panicked" in l or "fatal" in l)[:600])
        shutil.rmtree(self.dir); os.unlink(self.dir + ".log"); return r
    def trouble(self, k):
        """What administrators and accidents do."""
        R = random.Random(seed * 77 + self.n * 10 + k); c = self.client(); d = c.sw
        kinds = [f for f in ("index", "rename", "churn", "killop", "leave", "users", "profile", "validate", "restart", "hide", "capped") if f in self.on]
        while time.time() < self.end and kinds:
            time.sleep(R.random() * .2); f = R.choice(kinds)
            try:
                if f == "index":
                    x = R.choice([[("v", 1)], [("v", -1), ("s", 1)], [("a", 1)], [("s", 1)], [("a", 1), ("v", 1)], [("n.x", 1)]])
                    if R.random() < .6: d.c.create_index(x)
                    else: d.c.drop_index(x)
                elif f == "rename":
                    x = d[f"r{k}"]; x.drop(); x.insert_many([{"_id": i, "v": i} for i in range(R.choice([3, 300]))]); x.create_index("v"); x.rename(f"q{k}", dropTarget=True); n = d[f"q{k}"].count_documents({"v": {"$gte": 0}})
                    if n not in (3, 300) or x.find_one() is not None: wrong(f"after a rename: {n}")
                elif f == "churn":
                    x = d[f"t{R.randrange(3)}"]; x.insert_many([{"v": i, "p": "x" * R.randrange(3000)} for i in range(200)]); x.drop() if R.random() < .8 else None
                elif f == "killop":
                    for o in c.admin.command("currentOp")["inprog"]:
                        if o["command"].get("comment") == "slow": c.admin.command("killOp", op=o["opid"])
                elif f == "leave":
                    x = self.client(socketTimeoutMS=30)
                    try: list(x.sw.c.aggregate([{"$lookup": {"from": "c", "pipeline": [], "as": "z"}}, {"$count": "n"}], comment="slow"))
                    except PyMongoError: pass
                    x.close()
                elif f == "users" and self.auth:
                    n = f"u{k}{R.randrange(3)}"
                    try: c.sw.command("createUser", n, pwd="x", roles=["read"])
                    except OperationFailure: c.sw.command("dropUser", n)
                    else:
                        u = pymongo.MongoClient("127.0.0.1", port, username=n, password="x", authSource="sw", directConnection=True, serverSelectionTimeoutMS=15000, retryReads=False); u.sw.c.find_one()
                        try: u.sw.c.insert_one({}); wrong("a reader wrote")
                        except OperationFailure as e:
                            if e.code != 13: wrong(e)
                        u.close()
                elif f == "profile": d.command("profile", R.choice([0, 2])); list(d["system.profile"].find().limit(5))
                elif f == "validate":
                    v = d.command("validate", "c")
                    if not v["valid"]: wrong(f"invalid: {str(v)[:400]}")
                elif f == "hide": d.command("collMod", "c", index={"keyPattern": {"v": 1}, "hidden": R.random() < .5})
                elif f == "capped": d.cap.insert_many([{"p": "x" * R.randrange(800)} for _ in range(50)])
                elif f == "restart" and k == 0 and R.random() < .15:
                    self.up.clear(); self.p.send_signal(R.choice([signal.SIGKILL, signal.SIGTERM])); self.p.wait(); self.stops += 1; self.start()
            except OperationFailure as e:
                if e.code not in (13, 18, 26, 27, 11, 48, 51003, 175, 43, 85, 11601, 20, 276): wrong(f"{f}: {e}")
            except AutoReconnect: self.up.wait(20)
            except PyMongoError as e: wrong(f"{f}: {e!r}")

class Client:
    def __init__(self, rnd, k):
        self.r, self.k = rnd, k; self.R = random.Random(seed * 13 + rnd.n * 100 + k); self.c = rnd.client(); self.t = self.c.sw.c; self.m = {}
        self.maybe = None  # a change whose answer never came: {id: what it may have made}
    def doc(self, i):
        R = self.R; d = {"_id": f"{self.k}/{i}", "o": self.k, "v": R.randrange(40), "s": "x" * R.randrange(self.r.size), "a": [R.randrange(9) for _ in range(R.randrange(4))], "n": {"x": R.randrange(5)}}
        if "large" in self.r.on and R.random() < .02: d["s"] = "L" * R.randrange(100_000, 900_000)
        if "unique" in self.r.on and R.random() < .3: d["u"] = f"{self.k}-{i}"
        return d
    def write(self, after, f):
        """Runs a change; the documents become as `after` says (None: deleted)."""
        self.maybe = after; f()
        for i, d in after.items():
            if d is None: self.m.pop(i, None)
            else: self.m[i] = d
        self.maybe = None
    def settle(self):
        """After a lost connection: each document is as before or as the change would have left it."""
        if maybe := self.maybe:
            have = {d["_id"]: d for d in self.t.find({"_id": {"$in": list(maybe)}})}
            for i, d in maybe.items():
                got = have.get(i)
                if got != d and got != self.m.get(i): wrong(f"after a restart {i} is {str(got)[:200]}, not {str(d)[:200]} or {str(self.m.get(i))[:200]}")
                if got is None: self.m.pop(i, None)
                else: self.m[i] = got
        self.maybe = None   # not before: the server can go away during the check too
        self.same(list(self.t.find({"o": self.k})), self.m.values(), "all of a client's documents after a restart")
    def same(self, got, want, what, ordered=False):
        want = list(want)
        if not ordered: got = sorted(got, key=lambda d: d["_id"]); want = sorted(want, key=lambda d: d["_id"])
        if got != want:
            g, w = {d["_id"]: d for d in got}, {d["_id"]: d for d in want}; diff = [i for i in g.keys() | w.keys() if g.get(i) != w.get(i)][:2]
            wrong(f"round {self.r.n} client {self.k}: {what}: {len(got)} documents, not {len(want)}; " + "; ".join(f"{i}: {str(g.get(i))[:150]} not {str(w.get(i))[:150]}" for i in diff))
            self.m = {d["_id"]: d for d in self.t.find({"o": self.k})}
    def run(self):
        kinds = [f for f in FEATURES[:22] if f in self.r.on and f not in ("large", "unique")] + ["limit"] * ("limit" in self.r.on)
        while time.time() < self.r.end and len(bad) < 8:
            try:
                if self.maybe is not None: self.settle()
                self.step(self.R.choice(kinds)); self.r.ops += 1
            except (AutoReconnect, pymongo.errors.NetworkTimeout): self.r.up.wait(20); time.sleep(.02); self.maybe = self.maybe or {}
            except Exception as e:
                import traceback
                if isinstance(e, OperationFailure) and e.code in (175, 43): self.maybe = self.maybe or {}; continue  # its index was dropped
                wrong(f"round {self.r.n}: " + traceback.format_exc()[-800:]); return
        for last in (False, False, True):  # trouble() may still stop the server once more
            try: self.settle() if self.maybe is not None else self.same(list(self.t.find({"o": self.k})), self.m.values(), "at the end"); break
            except PyMongoError as e:
                if last or not isinstance(e, AutoReconnect): wrong(repr(e)); break
                time.sleep(.1); self.r.up.wait(20)
    def step(self, f):
        R, t, m = self.R, self.t, self.m; i = f"{self.k}/{R.randrange(self.r.ids)}"; old = m.get(i); new = copy.deepcopy(old); mine = {"o": self.k}
        if f == "insert":
            d = self.doc(i.split("/")[1])
            if old:
                try: t.insert_one(d); wrong("a second document with the same _id")
                except pymongo.errors.DuplicateKeyError: pass
            else: self.write({i: d}, lambda: t.insert_one(d))
        elif f == "many":
            ds = [d for j in R.sample(range(self.r.ids), min(self.r.ids, 20)) if (d := self.doc(j))["_id"] not in m]
            if ds: self.write({d["_id"]: d for d in ds}, lambda: t.insert_many(ds, ordered=R.random() < .5))
        elif f in ("set", "inc", "push", "unset", "fam"):
            v = R.randrange(40); u = {"set": {"$set": {"v": v, "n.x": v}}, "inc": {"$inc": {"v": 1, "cnt": 2}}, "push": {"$push": {"a": v}}, "unset": {"$unset": {"s": ""}}, "fam": {"$set": {"v": v}, "$push": {"a": {"$each": [v, 1], "$slice": -5}}}}[f]
            if new:
                if f == "set": new["v"] = new["n"]["x"] = v
                if f == "inc": new["v"] += 1; new["cnt"] = new.get("cnt", 0) + 2
                if f == "push": new["a"].append(v)
                if f == "unset": new.pop("s", None)
                if f == "fam": new["v"] = v; new["a"] = (new["a"] + [v, 1])[-5:]
            if f == "fam":
                got = []; self.write({i: new} if new else {}, lambda: got.append(t.find_one_and_update({"_id": i, "o": self.k}, u, return_document=ReturnDocument.AFTER)))
                if got[0] != new: wrong(f"findAndModify gave {str(got[0])[:200]}, not {str(new)[:200]}")
            else:
                r = []; self.write({i: new} if new else {}, lambda: r.append(t.update_one({"_id": i} if R.random() < .6 else {"o": self.k, "_id": i}, u).matched_count))
                if r[0] != (new is not None): wrong(f"{f} matched {r}")
        elif f == "replace": d = self.doc(i.split("/")[1]); self.write({i: d}, lambda: t.replace_one({"_id": i}, d, upsert=True))
        elif f == "pipeline" and new: new["v"] = new["v"] * 2 % 41; new["w"] = len(new["a"]); self.write({i: new}, lambda: t.update_one({"_id": i}, [{"$set": {"v": {"$mod": [{"$multiply": ["$v", 2]}, 41]}, "w": {"$size": "$a"}}}]))
        elif f == "delete": self.write({i: None}, lambda: t.delete_one({"_id": i}))
        elif f == "multi":
            v = R.randrange(40); hit = [d for d in m.values() if d["v"] == v]
            if R.random() < .3: self.write({d["_id"]: None for d in hit}, lambda: t.delete_many({**mine, "v": v}))
            else:
                r = []; self.write({d["_id"]: {**d, "v": v + 1, "m": 1} for d in hit}, lambda: r.append(t.update_many({**mine, "v": v}, {"$inc": {"v": 1}, "$set": {"m": 1}}).matched_count))
                if r[0] != len(hit): wrong(f"multi update of {r} not {len(hit)}")
        elif f == "bulk":
            ops, after = [], {}
            for j in R.sample(range(self.r.ids), min(self.r.ids, 12)):
                x = f"{self.k}/{j}"; d = self.doc(j); k = R.randrange(3)
                if k == 0: ops.append(ReplaceOne({"_id": x}, d, upsert=True)); after[x] = d
                elif k == 1: ops.append(DeleteOne({"_id": x})); after[x] = None
                elif x in m: ops.append(UpdateOne({"_id": x}, {"$set": {"b": j}})); after[x] = {**m[x], "b": j}
            if ops: self.write(after, lambda: t.bulk_write(ops, ordered=R.random() < .5))
        elif f == "find":
            if R.random() < .5:
                got = t.find_one({"_id": i})
                if got != old: wrong(f"round {self.r.n} find {i}: {str(got)[:200]}, not {str(old)[:200]}")
            else: v = R.randrange(9); self.same(list(t.find({**mine, "a": v})), [d for d in m.values() if v in d["a"]], f"a: {v}")
        elif f == "sorted":
            lim, sk, s = R.randrange(1, 30), R.randrange(5), R.choice([1, -1]); w = sorted(m.values(), key=lambda d: d["_id"]); w.sort(key=lambda d: d["v"], reverse=s < 0)
            self.same(list(t.find(mine, batch_size=R.choice([0, 2, 7])).sort([("v", s), ("_id", 1)]).skip(sk).limit(lim)), w[sk:sk + lim], "sorted", True)
        elif f == "range": a = R.randrange(40); self.same(list(t.find({"o": self.k, "v": {"$gte": a, "$lt": a + 6}, "$or": [{"n.x": {"$lt": 3}}, {"a": 1}]})), [d for d in m.values() if a <= d["v"] < a + 6 and (d["n"]["x"] < 3 or 1 in d["a"])], "range")
        elif f == "count":
            n = t.count_documents({**mine, "v": {"$lt": 20}}); w = sum(d["v"] < 20 for d in m.values())
            if n != w: wrong(f"count {n} not {w}")
        elif f == "distinct":
            n = sorted(t.distinct("v", mine)); w = sorted({d["v"] for d in m.values()})
            if n != w: wrong(f"distinct {n} not {w}")
        elif f == "group":
            n = {d["_id"]: (d["n"], d["s"]) for d in t.aggregate([{"$match": mine}, {"$group": {"_id": "$n.x", "n": {"$sum": 1}, "s": {"$sum": "$v"}}}])}; w = {}
            for d in m.values(): x = w.get(d["n"]["x"], (0, 0)); w[d["n"]["x"]] = (x[0] + 1, x[1] + d["v"])
            if n != w: wrong(f"group {n} not {w}")
        elif f == "lookup":
            for d in t.aggregate([{"$match": {"_id": i}}, {"$lookup": {"from": "c", "localField": "o", "foreignField": "o", "pipeline": [{"$match": {"v": {"$lt": 9}}}, {"$project": {"v": 1}}], "as": "z"}}]):
                w = {x["_id"] for x in m.values() if x["v"] < 9}
                if {x["_id"] for x in d["z"]} != w: wrong(f"lookup {len(d['z'])} not {len(w)}")
        elif f == "cursor":
            c = t.find(mine, batch_size=3).sort("_id", 1); got = [d["_id"] for d, _ in zip(c, range(R.randrange(1, 60)))]
            if got != sorted(m)[:len(got)]: wrong(f"cursor {got[:5]}")
            if R.random() < .7: c.close()
        elif f == "limit":
            try: list(t.aggregate([{"$lookup": {"from": "c", "pipeline": [], "as": "z"}}, {"$unwind": "$z"}, {"$count": "n"}], maxTimeMS=R.choice([1, 5, 20]), comment="slow"))
            except OperationFailure as e:
                if e.code not in (50, 4568, 292, 175, 11601): raise

t0 = time.time(); n = ops = stops = 0; peak = 0
while time.time() - t0 < secs and not bad:
    r = Round(n)
    try: peak = max(peak, r.run(min(S.choice([2, 4, 8]), secs)) or 0)
    except Exception as e:
        import traceback; r.log.flush(); wrong(f"{traceback.format_exc()[-700:]}\nserver: {r.p.poll()} {open(r.dir + '.log').read()[-1500:]}"); r.p.kill(); print("data kept in", r.dir)
    n += 1; ops += r.ops; stops += r.stops
print(f"swarm seed {seed}: {n} rounds, {ops} operations, {stops} restarts, at most {peak} MB;", "OK" if not bad else f"last round {r.n}: {sorted(r.on)} {r.flags} {r.clients} clients\n" + "\n".join(bad))
sys.exit(bool(bad))
