"""The CRM with many users at once, while chunks move, shard keys change and servers die. Then every rule is checked.

python3 live.py kalki --seconds 40 --faults moves,reshard,kill,freeze,router,config,stepdown [--members 3] [--seed 1]      or mongo
"""
import argparse, collections, random, sys, threading, time, traceback
from bson import Int64, MinKey, MaxKey
from bson.son import SON
from pymongo import ReturnDocument, WriteConcern, InsertOne, UpdateOne, MongoClient
from pymongo.read_concern import ReadConcern
from pymongo.errors import PyMongoError, DuplicateKeyError, BulkWriteError, OperationFailure, ConnectionFailure
import servers

A = argparse.ArgumentParser(); A.add_argument("db"); A.add_argument("--seconds", type=float, default=40); A.add_argument("--faults", default="moves,reshard"); A.add_argument("--members", type=int, default=1)
A.add_argument("--seed", type=int, default=1); A.add_argument("--every", type=float, default=3); A.add_argument("--keep", action="store_true"); A.add_argument("--base", type=int)
REG, N, STILL = ["AP", "EU", "US"], 240, 3000

class Live:
    def __init__(self, a):
        self.a, self.R = a, random.Random(a.seed); self.F = set(a.faults.split(",")); self.stop = False
        self.c = servers.Cluster(a.db, members=a.members, base=a.base, params=["transactionLifetimeLimitSeconds=20"]); self.cl = [self.c.client(i, retryWrites=True, socketTimeoutMS=60000, maxPoolSize=200) for i in range(2)]
        self.err, self.bad, self.done = collections.Counter(), [], collections.Counter(); self.lock = threading.Lock(); self.examples = {}; self.lat = collections.defaultdict(list)
        self.acked, self.maybe = collections.defaultdict(set), collections.defaultdict(set); self.incs, self.incs_maybe = collections.Counter(), collections.Counter(); self.claims = {}; self.moved = 0
        self.setup()
    def wrong(self, *what):
        with self.lock: self.bad.append(what)
        if len(self.bad) <= 12: print(f"WRONG {time.time() - self.t0:.1f} s:", *(str(w)[:900] for w in what), flush=True)
    def setup(self):
        a, db = self.cl[0].admin, self.cl[0].crm; R = self.R
        for r in REG: a.command("updateZoneKeyRange", "crm.accounts", min={"region": r, "_id": MinKey()}, max={"region": r + "~", "_id": MinKey()}, zone=r)
        a.command("enableSharding", "crm", primaryShard="us")
        for coll, key in (("accounts", SON(region=1, _id=1)), ("activities", {"deal": "hashed"}), ("deals", SON(tenant=1, _id=1)), ("tasks", SON(tenant=1, owner=1)), ("contacts", {"email": 1}), ("still", {"k": 1}), ("still2", {"_id": "hashed"})):
            a.command("shardCollection", f"crm.{coll}", key=key, unique=coll == "contacts")
        db.accounts.insert_many([{"_id": i, "region": R.choice(REG), "tenant": "big" if i % 3 else f"t{i % 7}", "credit": 1000, "n": 0} for i in range(N)])
        db.deals.insert_many([{"_id": i, "tenant": "big" if i % 3 else f"t{i % 7}", "owner": f"u{i % 9}", "n": 0, "pad": "x" * 300} for i in range(2000)])
        db.tasks.insert_many([{"_id": i, "tenant": f"t{i % 7}", "owner": f"u{i % 9}", "state": "new"} for i in range(6000)])
        db.still.insert_many([{"_id": i, "k": i * 7 % STILL, "g": i % 11, "s": f"{i * 31 % 1000:04}"} for i in range(STILL)]); db.still2.insert_many([{"_id": i, "g": i % 11, "v": 1} for i in range(500)])
        db.deals.create_index("owner"); db.tasks.create_index("state"); db.still.create_index("s"); db.activities.create_index("at")
        for at in range(0, STILL, 300): a.command("split", "crm.still", middle={"k": at}); a.command("moveChunk", "crm.still", find={"k": at}, to=["eu", "us", "ap"][at // 300 % 3])
        for at in range(0, 2000, 400): a.command("split", "crm.deals", middle={"tenant": "big", "_id": at}); a.command("moveChunk", "crm.deals", find={"tenant": "big", "_id": at}, to=["eu", "us", "ap"][at // 400 % 3])
        for t in range(7): a.command("split", "crm.tasks", middle={"tenant": f"t{t}", "owner": MinKey()}); a.command("moveChunk", "crm.tasks", find={"tenant": f"t{t}", "owner": "u1"}, to=["eu", "us", "ap"][t % 3])
        for r in REG:
            try: a.command("split", "crm.accounts", middle={"region": r, "_id": MinKey()})
            except OperationFailure: pass
            a.command("moveChunk", "crm.accounts", find={"region": r, "_id": 1}, to=r.lower())
        if self.a.db == "mongo":                    # back to its default: with it, snapshots miss documents that moved twice
            for m in self.c.shards.values():
                for s in m: s.direct().admin.command("setParameter", 1, allowMigrationsToDropRecipientPITHistory=False)
        self.t0 = time.time()
    # --- the users. Each says what was confirmed, and what may have happened
    def u_transfer(self, R, c, me):
        x, y = R.sample(range(N), 2); n = R.randrange(1, 50)
        def f(s):
            db = c.crm; a = db.accounts.find_one({"_id": x}, session=s); b = db.accounts.find_one({"_id": y}, session=s)
            if a is None or b is None: self.wrong("an account is missing in a transaction", x, a, y, b)
            if a["credit"] < n: return
            r = db.accounts.update_one({"_id": x, "region": a["region"]}, {"$inc": {"credit": -n}}, session=s); q = db.accounts.update_one({"_id": y}, {"$inc": {"credit": n}}, session=s)
            if (r.modified_count, q.modified_count) != (1, 1): self.wrong("a transfer changed", r.modified_count, q.modified_count, x, y)
            db.activities.insert_one({"_id": f"x{me}-{self.done['transfer']}-{R.random()}", "deal": x, "at": time.time(), "kind": "transfer"}, session=s)
        with c.start_session() as s: s.with_transaction(f, ReadConcern(R.choice(["snapshot", "majority", "local"])), WriteConcern("majority"))
    def u_region(self, R, c, me):
        x, z = R.randrange(N), R.choice(REG)
        r = c.crm.accounts.find_one_and_update({"_id": x}, {"$set": {"region": z}, "$inc": {"moves": 1}}, return_document=ReturnDocument.AFTER)
        if r is None:                               # looked for without its shard key while it changes its shard: MongoDB misses it too now and then
            with self.lock: self.done["region, not found"] += 1
        elif r["region"] != z: self.wrong("an account did not move", x, z, r)
    def u_audit(self, R, c, me):
        with c.start_session(snapshot=True) as s:
            g = list(c.crm.accounts.aggregate([{"$group": {"_id": None, "sum": {"$sum": "$credit"}, "n": {"$sum": 1}, "ids": {"$addToSet": "$_id"}}}], session=s))[0]
        if (g["sum"], g["n"], len(g["ids"])) != (N * 1000, N, N): self.wrong("an audit in a snapshot", g["sum"], g["n"], len(g["ids"]))
    def u_audit_txn(self, R, c, me):
        def f(s): d = list(c.crm.accounts.find({}, {"credit": 1}, session=s)); return sum(x["credit"] for x in d), len(d), len({x["_id"] for x in d})
        with c.start_session() as s: g = s.with_transaction(f, ReadConcern("snapshot"), WriteConcern("majority"))
        if g != (N * 1000, N, N): self.wrong("an audit in a transaction", g)
    def u_activity(self, R, c, me):
        ids = [f"a{me}-{self.seq(me)}" for _ in range(R.randrange(1, 12))]; docs = [{"_id": i, "deal": R.randrange(2000), "at": time.time(), "kind": "call"} for i in ids]
        with self.lock: self.maybe["activities"].update(ids)
        try: c.crm.activities.insert_many(docs, ordered=R.random() < .5) if R.random() < .7 else c.crm.activities.bulk_write([InsertOne(d) for d in docs])
        except BulkWriteError as e:
            if any(w["code"] == 11000 for w in e.details["writeErrors"]): self.wrong("a new activity is said to be there already", e.details["writeErrors"][:2])
            raise
        with self.lock: self.acked["activities"].update(ids)
    def u_deal(self, R, c, me):
        x = R.randrange(2000); q = R.choice([{"_id": x}, {"_id": x, "tenant": "big" if x % 3 else f"t{x % 7}"}])
        with self.lock: self.incs_maybe[x] += 1
        how = R.randrange(3)
        if how == 0: n = c.crm.deals.update_one(q, {"$inc": {"n": 1}}).modified_count
        elif how == 1: n = c.crm.deals.bulk_write([UpdateOne(q, {"$inc": {"n": 1}})]).modified_count
        else: n = int(c.crm.deals.find_one_and_update(q, [{"$set": {"n": {"$add": ["$n", 1]}}}]) is not None)
        if n != 1: self.wrong("a deal could not be found", q, n, how)
        with self.lock: self.incs[x] += 1
    def u_owner(self, R, c, me):
        o = f"u{R.randrange(9)}"; n = c.crm.deals.update_many({"tenant": f"t{R.randrange(7)}", "_id": {"$lt": 60}}, {"$set": {"owner": o}}); n.modified_count
    def u_claim(self, R, c, me):
        t = f"t{R.randrange(7)}"; tag = f"{me}-{self.seq(me)}"
        r = c.crm.tasks.find_one_and_update({"state": "new", **R.choice([{}, {"tenant": t}])}, {"$set": {"state": "taken", "by": tag, "owner": f"u{R.randrange(9)}"}})
        if r:
            with self.lock:
                if r["_id"] in self.claims: self.wrong("a task was given out twice", r["_id"], self.claims[r["_id"]], tag)
                self.claims[r["_id"]] = tag
    def u_contact(self, R, c, me):
        e = f"p{R.randrange(100000)}@x"; i = f"c{me}-{self.seq(me)}"
        with self.lock: self.maybe["contacts"].add(i)
        try: c.crm.contacts.insert_one({"_id": i, "email": e, "by": me})
        except DuplicateKeyError: return
        with self.lock: self.acked["contacts"].add(i)
        if not c.crm.contacts.find_one({"email": e, "_id": i}): self.wrong("a contact is not there after it was confirmed", i, e)
    def u_still(self, R, c, me):
        """This collection never changes, however often it moves."""
        db = c.crm; how = R.randrange(7)
        if how == 0:
            d = [x["_id"] for x in db.still.find({}, {"_id": 1}).sort([("s", 1), ("_id", 1)]).batch_size(R.choice([50, 400]))]
            if len(d) != STILL or len(set(d)) != STILL: self.wrong("a sorted reading of what never changes", len(d), len(set(d)))
        elif how == 1:
            n = db.still.count_documents({"g": 3}); m = STILL // 11 + (3 < STILL % 11)
            if n != m: self.wrong("a count of what never changes", n, m)
        elif how == 2:
            g = list(db.still.aggregate([{"$group": {"_id": "$g", "n": {"$sum": 1}}}, {"$group": {"_id": None, "n": {"$sum": "$n"}, "g": {"$sum": 1}}}]))[0]
            if (g["n"], g["g"]) != (STILL, 11): self.wrong("groups of what never changes", g)
        elif how == 3:
            g = R.randrange(11); r = list(db.still.aggregate([{"$match": {"k": {"$lt": 200}, "g": g}}, {"$lookup": {"from": "still2", "localField": "g", "foreignField": "g", "as": "j"}}, {"$project": {"n": {"$size": "$j"}}}])); m = 500 // 11 + (g < 500 % 11)
            if any(x["n"] != m for x in r) or len(r) != len([i for i in range(STILL) if i * 7 % STILL < 200 and i % 11 == g]): self.wrong("a join of what never changes", len(r), m, r[:3])
        elif how == 4:
            k = R.randrange(STILL - 300); d = [x["k"] for x in db.still.find({"k": {"$gte": k, "$lt": k + 300}}).sort("k", 1)]
            if d != list(range(k, k + 300)): self.wrong("a range of what never changes", k, len(d))
        elif how == 5:
            k = R.randrange(STILL); d = list(db.still.find({"k": k}))
            if len(d) != 1: self.wrong("one document of what never changes", k, len(d))
        else:
            i = R.randrange(STILL); d = list(db.still.find({"_id": i}))
            if len(d) != 1: self.wrong("one _id of what never changes", i, len(d))
    def u_reports(self, R, c, me):
        db = c.crm; g = list(db.accounts.aggregate([{"$group": {"_id": "$region", "n": {"$sum": 1}}}]))    # not in a snapshot: an account that moves may be seen twice or not at all
        list(db.deals.aggregate([{"$match": {"tenant": "big"}}, {"$sort": {"n": -1, "_id": 1}}, {"$limit": 20}, {"$lookup": {"from": "activities", "localField": "_id", "foreignField": "deal", "as": "a"}}, {"$project": {"n": 1, "a": {"$size": "$a"}}}]))
        list(db.deals.aggregate([{"$group": {"_id": "$owner", "n": {"$sum": "$n"}}}, {"$merge": "board"}]))
    def seq(self, me):
        with self.lock: self.done[f"seq{me}"] += 1; return self.done[f"seq{me}"]
    def user(self, me):
        R = random.Random(self.a.seed * 1000 + me); jobs = [m for m in dir(self) if m.startswith("u_")]; w = [{"u_reports": .3, "u_audit": .5, "u_audit_txn": .5}.get(j, 1) for j in jobs]
        while not self.stop:
            j = R.choices(jobs, w)[0]; t = time.time()
            try:
                getattr(self, j)(R, self.cl[R.randrange(2)], me)
                with self.lock: self.done[j[2:]] += 1; self.lat[j[2:]].append(time.time() - t)
            except PyMongoError as e:
                k = (j[2:], type(e).__name__, getattr(e, "code", None), getattr(e, "_message", str(e))[:0])
                with self.lock: self.err[k[:3]] += 1; self.examples.setdefault(k[:3], f"{time.time() - t:.1f} s: {str(e)[:260]}")
                time.sleep(.05)
            except Exception as e: self.wrong("the program failed", j, traceback.format_exc()[-400:]); time.sleep(.1)
    # --- a listener that keeps its own copy
    def listen(self):
        self.copy, self.events, token, last = {c: {} for c in ("accounts", "deals", "contacts", "activities")}, 0, None, None; pipe = [{"$match": {"ns.coll": {"$in": list(self.copy)}}}]; self.start_at = self.cl[0].admin.command("ping")["$clusterTime"]["clusterTime"]
        for x in self.copy: self.copy[x] = {d["_id"]: d for d in self.cl[0].crm[x].find()}
        self.ready.set(); opts = {"start_at_operation_time": self.cl[0].admin.command("ping")["operationTime"]}; seen_end = False; t_end = None; self.resumes = 0
        while not seen_end:
            try:
                with self.cl[1].crm.watch(pipe, full_document="updateLookup", max_await_time_ms=300, batch_size=self.R.choice([5, 500]), **opts) as s:
                    n = 0
                    while True:
                        e = s.try_next()
                        if e is None:
                            if self.stop == "drain":
                                t_end = t_end or time.time()
                                if time.time() - t_end > 40: self.wrong("the change stream never gave the last event"); return
                            continue
                        k = (e["clusterTime"], e["_id"]["_data"])
                        if last and k[1] <= last[1]: self.wrong("an event came again or out of order", e["operationType"], e.get("documentKey"), last, k)
                        last = k; opts = {"resume_after": e["_id"]}; self.apply(e); n += 1; self.events += 1
                        if e.get("documentKey", {}).get("_id") == "the end": seen_end = True; break
                        if n > 3000: self.resumes += 1; break      # go on from the token
            except PyMongoError as e:
                with self.lock: self.err[("listen", type(e).__name__, getattr(e, "code", None))] += 1; self.examples.setdefault(("listen", type(e).__name__, getattr(e, "code", None)), str(e)[:260])
                if getattr(e, "code", None) in (286, 280, 222): self.wrong("the change stream cannot go on", str(e)[:300]); return
                time.sleep(.3)
    def apply(self, e):
        if e["ns"]["coll"] == "accounts": self.log = getattr(self, "log", collections.defaultdict(list)); self.log[e.get("documentKey", {}).get("_id")].append((e["operationType"], e.get("documentKey"), e["clusterTime"].time, e["clusterTime"].inc, "txn" if "txnNumber" in e else "", e.get("updateDescription", {}).get("updatedFields")))
        m, k, op = self.copy[e["ns"]["coll"]], e.get("documentKey", {}).get("_id"), e["operationType"]
        if op == "insert":
            # A document that changes its shard is deleted on one and inserted on the other. The two events have times of their own and come in any order, in MongoDB too
            if k in m and all(m[k].get(f) == v for f, v in e["documentKey"].items()): self.wrong("an insert of what is there", e["ns"]["coll"], k)
            m[k] = dict(e["fullDocument"])
        elif op == "delete":
            if k in m and all(m[k].get(f) == v for f, v in e["documentKey"].items()): del m[k]
            elif k not in m: self.wrong("a delete of what is not there", e["ns"]["coll"], k)
        elif op == "replace": m[k] = dict(e["fullDocument"])
        elif op == "update":
            if k not in m: return self.wrong("an update of what is not there", e["ns"]["coll"], k, self.log[k][-6:])
            for f, v in e["updateDescription"]["updatedFields"].items(): m[k][f] = v
            for f in e["updateDescription"]["removedFields"]: m[k].pop(f, None)
        elif op in ("invalidate",): self.wrong("the stream was ended", e)
    # --- what goes on behind it
    def admin(self, what, f):
        t = time.time()
        try: f(); self.done["did " + what] += 1; self.lat["did " + what].append(time.time() - t)
        except PyMongoError as e:
            k = ("did " + what, type(e).__name__, getattr(e, "code", None))
            with self.lock: self.err[k] += 1; self.examples.setdefault(k, f"{time.time() - t:.1f} s: {str(e)[:260]}")
    def mover(self, n):
        R = random.Random(self.a.seed + 77 + n); c = self.c.client(n % 2, socketTimeoutMS=60000)
        while not self.stop:
            coll = R.choice(["accounts", "deals", "activities", "tasks", "contacts", "still", "still", "still2"]); to = R.choice(list(servers.SHARDS))
            def f():
                d = c.config.collections.find_one({"_id": f"crm.{coll}"}); ch = list(c.config.chunks.find({"uuid": d["uuid"]})); x = R.choice(ch)
                if len(ch) < 14 and R.random() < .5: c.admin.command("split", f"crm.{coll}", bounds=[x["min"], x["max"]])
                elif len(ch) > 20: c.admin.command("mergeAllChunksOnShard", f"crm.{coll}", shard=R.choice(list(servers.SHARDS)))
                else: c.admin.command("moveChunk", f"crm.{coll}", bounds=[x["min"], x["max"]], to=to, _waitForDelete=R.random() < .2)
            self.admin("move", f); time.sleep(R.random() * .15)
    def resharder(self):
        R = random.Random(self.a.seed + 5); c = self.c.client(0, socketTimeoutMS=90000); i = 0
        jobs = [("reshard deals", lambda: c.admin.command("reshardCollection", "crm.deals", key=R.choice([{"_id": "hashed"}, SON(tenant=1, _id=1), {"owner": 1}]), numInitialChunks=6)), ("reshard still", lambda: c.admin.command("reshardCollection", "crm.still", key=R.choice([{"_id": 1}, {"k": 1}, SON(g=1, k="hashed")]), numInitialChunks=9)),
                ("reshard activities", lambda: c.admin.command("reshardCollection", "crm.activities", key=R.choice([{"_id": "hashed"}, {"deal": "hashed"}]), numInitialChunks=5)), ("move the report", lambda: c.admin.command("moveCollection", "crm.board", toShard=R.choice(list(servers.SHARDS)))),
                ("index", lambda: (c.crm.deals.create_index([("n", 1), ("owner", 1)]), c.crm.deals.drop_index("n_1_owner_1"))), ("move the primary", lambda: c.admin.command("movePrimary", "crm", to=R.choice(list(servers.SHARDS))))]
        while not self.stop: i += 1; self.admin(*jobs[i % len(jobs)]); time.sleep(.3)
    def breaker(self):
        R = random.Random(self.a.seed + 9); kinds = [k for k in ("kill", "freeze", "router", "config", "stepdown", "all") if k in self.F]
        while not self.stop:
            time.sleep(self.a.every * (.5 + R.random()))
            if self.stop: break
            k = R.choice(kinds); s = R.choice(self.c.shards[R.choice(list(servers.SHARDS))])
            try:
                if k == "kill": s.kill(); time.sleep(R.random()); s.start()
                elif k == "freeze": s.freeze(R.uniform(.3, 3))
                elif k == "router": x = R.choice(self.c.routers); x.kill(); time.sleep(.2); x.start()
                elif k == "config": self.c.config.kill(); time.sleep(R.random()); self.c.config.start()
                elif k == "all":
                    v = [x for m in self.c.shards.values() for x in m]; [x.kill() for x in v]; [x.start() for x in v]
                else:
                    p = self.c.primary(R.choice(list(servers.SHARDS)))
                    if p: p.direct().admin.command("replSetStepDown", 5, secondaryCatchUpPeriodSecs=3)
                self.done["broke: " + k] += 1
            except PyMongoError as e: self.err[("breaker " + k, type(e).__name__, getattr(e, "code", None))] += 1
    def run(self):
        self.ready = threading.Event(); T = [threading.Thread(target=self.listen, daemon=True)]; T[0].start(); self.ready.wait(20)
        W = [threading.Thread(target=self.user, args=(i,), daemon=True) for i in range(14)]
        if "moves" in self.F: W += [threading.Thread(target=self.mover, args=(i,), daemon=True) for i in range(2)]
        if "reshard" in self.F: W.append(threading.Thread(target=self.resharder, daemon=True))
        if self.F & {"kill", "freeze", "router", "config", "stepdown", "all"}: W.append(threading.Thread(target=self.breaker, daemon=True))
        for t in W: t.start()
        time.sleep(self.a.seconds); self.stop = True
        for t in W:
            t.join(100)
            if t.is_alive(): self.wrong("somebody still waits after 100 s", t.name)
        for k in range(20):
            try: self.cl[0].crm.contacts.with_options(write_concern=WriteConcern("majority")).insert_one({"_id": "the end", "email": "the end"}); break
            except DuplicateKeyError: break
            except PyMongoError as e: time.sleep(1)
        else: self.wrong("no write works after everything is over")
        self.stop = "drain"; T[0].join(60)
        if T[0].is_alive(): self.wrong("the listener still waits")
        self.check()
    def check(self):
        db = self.cl[0].crm.with_options(read_concern=ReadConcern("majority")); all_ = {x: list(db[x].find()) for x in ("accounts", "deals", "activities", "contacts", "tasks", "still", "still2")}
        for x, d in all_.items():
            if len({y["_id"] for y in d}) != len(d): self.wrong("the same _id twice at the end", x, [k for k, n in collections.Counter(y["_id"] for y in d).items() if n > 1][:5])
        a = all_["accounts"]
        if (len(a), sum(x["credit"] for x in a)) != (N, N * 1000): self.wrong("the credit at the end", len(a), sum(x["credit"] for x in a))
        for x in ("activities", "contacts"):
            have = {y["_id"] for y in all_[x]}; lost = self.acked[x] - have; extra = {i for i in have if i[0] in "ac"} - self.maybe[x]
            if lost or extra: self.wrong(f"{x}: confirmed and lost, or never sent", len(lost), sorted(lost)[:5], len(extra))
        e = collections.Counter(y["email"] for y in all_["contacts"]).most_common(1)
        if e and e[0][1] > 1: self.wrong("an e-mail address twice", e)
        for y in all_["deals"]:
            if not self.incs[y["_id"]] <= y["n"] <= self.incs_maybe[y["_id"]]: self.wrong("a deal counted wrong", y["_id"], y["n"], "confirmed", self.incs[y["_id"]], "sent", self.incs_maybe[y["_id"]])
        t = {y["_id"]: y for y in all_["tasks"]}
        for k, tag in self.claims.items():
            if t.get(k, {}).get("by") != tag: self.wrong("a claimed task is somebody else's", k, tag, t.get(k))
        if len(t) != 6000 or len(all_["still"]) != STILL or len(all_["deals"]) != 2000: self.wrong("documents are missing", len(t), len(all_["still"]), len(all_["deals"]))
        for x, m in self.copy.items():
            real = {y["_id"]: y for y in all_[x]}; mine = {k: {f: v for f, v in y.items() if f != "#"} for k, y in m.items()}
            diff = [k for k in set(real) | set(mine) if real.get(k) != mine.get(k)]
            if diff: self.wrong("the listener's copy differs", x, len(diff), diff[:3], real.get(diff[0]), mine.get(diff[0]))
        for x in all_:
            for hint in [i["name"] for i in db[x].list_indexes()]:
                try: n = len(list(db[x].find({}, {"_id": 1}).hint(hint)))
                except OperationFailure as e:
                    on = {k: sorted(i["name"] for i in self.c.primary(k).direct().crm[x].list_indexes()) for k in servers.SHARDS if self.c.primary(k).direct().crm[x].find_one()}
                    if hint == "n_1_owner_1" and any(k[0] == "did index" for k in self.err): print("an index was made or dropped on some shards only, and the client was told of an error", on)
                    else: self.wrong("an index is on some shards only", x, hint, str(e)[:120], on)
                    continue
                if n != len(all_[x]): self.wrong("an index has other documents", x, hint, n, len(all_[x]))
            v = self.cl[0].crm.command("validate", x)
            if not v["valid"]: self.wrong("not valid", x, str(v)[:400])
        inc = self.cl[0].admin.command("checkMetadataConsistency", 1)["cursor"]["firstBatch"]
        if inc: self.wrong("the metadata is inconsistent", inc[:3])
        # what was left behind by moves has to go
        t = time.time(); left = {}
        while time.time() - t < 40:
            left = {x: sum(s.direct(readPreference="secondaryPreferred").crm[x].count_documents({}) for n in servers.SHARDS for s in [self.c.primary(n)] if s) - len(all_[x]) for x in all_}
            if not any(left.values()): break
            time.sleep(1)
        if any(left.values()): self.wrong("copies of moved documents stay on the shards", left)
        if self.a.members > 1:
            for n, m in self.c.shards.items():
                h = [s.direct(readPreference="secondaryPreferred").crm.command("dbHash") for s in m]
                if len({x["md5"] for x in h}) > 1: time.sleep(3); h = [s.direct(readPreference="secondaryPreferred").crm.command("dbHash") for s in m]
                if len({x["md5"] for x in h}) > 1: self.wrong("members differ", n, [x["collections"] for x in h])
    def report(self):
        print({k: v for k, v in sorted(self.done.items()) if not k.startswith("seq")}, "events", getattr(self, "events", 0), "resumed", getattr(self, "resumes", 0))
        for k, v in sorted(self.lat.items()): v.sort(); print(f"  {k:22} {len(v):6} median {v[len(v) // 2] * 1000:7.1f} ms, 99% {v[int(len(v) * .99)] * 1000:8.1f} ms, most {v[-1] * 1000:8.1f} ms")
        for k, n in self.err.most_common(40): print(" ", n, k, self.examples.get(k, "")[:330])
        print("NOTHING WRONG" if not self.bad else f"{len(self.bad)} THINGS WRONG: {collections.Counter(b[0] for b in self.bad)}")

if __name__ == "__main__":
    a = A.parse_args(); l = Live(a)
    try: l.run()
    except Exception: traceback.print_exc()
    l.report()
    if a.keep: servers.KEEP.append(1); print("servers go on:", l.c.uri, l.c.dir)
    sys.exit(bool(l.bad))
