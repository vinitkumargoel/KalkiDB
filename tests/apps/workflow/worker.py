"""A worker: python3 worker.py <uri> <name> <log file>. Takes steps from the queue, does them and writes down what follows."""
import datetime as dt, json, os, random, sys, time, traceback
import pymongo
from bson import Decimal128
from pymongo import ReturnDocument
from pymongo.errors import BulkWriteError, DuplicateKeyError, PyMongoError
from pymongo.read_concern import ReadConcern
from pymongo.write_concern import WriteConcern
import core

LEASE = 1.5
now = lambda: dt.datetime.now(dt.timezone.utc)
ms = lambda n: dt.timedelta(milliseconds=n)

class Lost(Exception): "somebody else has the step now"

class Worker:
    def __init__(self, uri, name, log):
        self.client = pymongo.MongoClient(uri, tz_aware=True, serverSelectionTimeoutMS=20000, socketTimeoutMS=20000)
        self.db = self.client.get_database("wf", write_concern=WriteConcern("majority"), read_concern=ReadConcern("majority"))
        self.name, self.log, self.n, self.defs = name, open(log, "a", buffering=1), 0, {}

    def write(self, **kv): self.log.write(json.dumps({"w": self.name, "at": time.time(), **kv}, default=str) + "\n")

    def definition(self, wf, ver):
        k = f"{wf}:{ver}"
        if k not in self.defs: self.defs[k] = self.db.defs.find_one({"_id": k})
        return self.defs[k]

    # ---- the queue

    def claim(self):
        self.n += 1
        token = f"{self.name}-{os.getpid()}-{self.n}"
        return self.db.tasks.find_one_and_update({"status": "ready", "at": {"$lte": now()}},
            {"$set": {"status": "leased", "token": token, "owner": self.name, "until": now() + dt.timedelta(seconds=LEASE)}, "$inc": {"claims": 1}},
            sort=[("prio", -1), ("at", 1)], return_document=ReturnDocument.AFTER)

    def put_back(self, t, wait, fails=0):
        self.db.tasks.update_one({"_id": t["_id"], "token": t["token"], "status": "leased"},
            [{"$set": {"status": "ready", "at": {"$dateAdd": {"startDate": "$$NOW", "unit": "millisecond", "amount": wait}}, "fails": {"$add": ["$fails", fails]}}}, {"$unset": ["token", "owner", "until"]}])

    def acquire(self, t):
        return self.db.limits.update_one({"_id": t["wf"], "holders.t": {"$ne": t["token"]}, "$expr": {"$lt": [{"$size": "$holders"}, "$max"]}},
            {"$push": {"holders": {"t": t["token"], "until": now() + dt.timedelta(seconds=LEASE * 4)}}}).modified_count == 1

    def release(self, t): self.db.limits.update_one({"_id": t["wf"]}, {"$pull": {"holders": {"t": t["token"]}}})

    def done(self, t, s=None):
        r = self.db.tasks.update_one({"_id": t["_id"], "token": t["token"], "status": "leased"}, {"$set": {"status": "done", "by": self.name}, "$currentDate": {"doneAt": True}}, session=s)
        if r.matched_count != 1: raise Lost()

    # ---- saving what a step did

    def dress(self, run, ts):
        """Tasks as they are stored."""
        return [{**{k: v for k, v in t.items() if k != "wait"}, "wf": run["wf"], "mode": run["mode"], "status": "ready", "at": now() + ms(t["wait"]), "prio": run["depth"], "fails": 0, "claims": 0} for t in ts]

    def pay(self, t, s=None):
        node = next(n for n in self.definition(t["wf"], self.ver)["nodes"] if n["id"] == t["n"])
        a, b = node["from"], node["to"]
        if t["kind"] == "undo": a, b = b, a
        id_ = f"{t['r']}/{t['n']}/{t['i']}/{t['kind']}"
        doc = {"_id": id_, "r": t["r"], "n": t["n"], "i": t["i"], "dir": t["kind"], "from": a, "to": b, "amt": node["amt"]}
        moves = [(a, -node["amt"]), (b, node["amt"])]
        if s:
            self.db.effects.insert_one(doc, session=s)
            for acc, x in moves: self.db.accounts.update_one({"_id": acc}, {"$inc": {"bal": x, "exact": Decimal128(f"{x}E-2"), "moves": 1}}, session=s)
        else:
            try: self.db.effects.insert_one(doc)
            except DuplicateKeyError: pass
            for side, (acc, x) in enumerate(moves):
                self.db.accounts.update_one({"_id": acc, "applied": {"$ne": f"{id_}#{side}"}}, {"$inc": {"bal": x, "exact": Decimal128(f"{x}E-2"), "moves": 1}, "$push": {"applied": f"{id_}#{side}"}})

    def step(self, t, ev, pays=False, cancel=None):
        run_id = ev["r"]
        if t["mode"] == "txn":
            def body(s):
                self.done(t, s)
                run = self.db.runs.find_one({"_id": run_id}, session=s)
                self.ver = run["ver"]
                rev = run["rev"]; ts, es = [], []
                if not core.advance(run, self.definition(run["wf"], run["ver"]), ev, ts, es): return rev
                run["rev"] += 1
                if self.db.runs.replace_one({"_id": run_id, "rev": rev}, run, session=s).modified_count != 1: raise RuntimeError("a run changed inside a transaction")
                if pays: self.pay(t, s)
                if ts: self.db.tasks.insert_many(self.dress(run, ts), session=s)
                if es: self.db.events.insert_many(es, session=s)
                if cancel: self.db.tasks.update_one({"_id": cancel, "status": "ready"}, {"$set": {"status": "cancelled"}}, session=s)
                return rev + 1
            with self.client.start_session() as s:
                return s.with_transaction(body, read_concern=ReadConcern("snapshot"), write_concern=WriteConcern("majority"))
        while True:
            run = self.db.runs.find_one({"_id": run_id})
            self.ver = run["ver"]
            rev = run["rev"]; ts, es = [], []
            d = self.definition(run["wf"], run["ver"])
            if pays:
                self.pay(t); pays = False
            if core.advance(run, d, ev, ts, es):
                run["rev"] += 1
                run["outbox"] += [{"k": x["_id"], "c": "tasks", "d": x} for x in self.dress(run, ts)] + [{"k": f"e{x['_id']['s']}", "c": "events", "d": x} for x in es]
                if self.db.runs.replace_one({"_id": run_id, "rev": rev}, run).modified_count != 1: continue
            self.flush(run)
            if cancel: self.db.tasks.update_one({"_id": cancel, "status": "ready"}, {"$set": {"status": "cancelled"}})
            self.done(t)
            return run["rev"]

    def flush(self, run):
        if not run["outbox"]: return
        for c in ("tasks", "events"):
            docs = [x["d"] for x in run["outbox"] if x["c"] == c]
            if not docs: continue
            try: self.db[c].insert_many(docs, ordered=False)
            except BulkWriteError as e:
                if any(x["code"] != 11000 for x in e.details["writeErrors"]) or e.details.get("writeConcernErrors"): raise
        keys = [x["k"] for x in run["outbox"]]
        self.db.runs.update_one({"_id": run["_id"], "outbox.k": {"$in": keys}}, {"$pull": {"outbox": {"k": {"$in": keys}}}, "$inc": {"rev": 1}})

    def begin(self, id_, d, mode, parent=None, depth=0, t=None):
        """Starts a run, once."""
        run = core.new_run(id_, d, mode, parent, depth)
        ts, es = [], []
        core.say(run, es, "begin"); core.schedule(run, d, ts, es)
        if mode == "txn":
            def body(s):
                if t: self.done(t, s)
                if self.db.runs.find_one({"_id": id_}, session=s): return
                self.db.runs.insert_one(run, session=s)
                self.db.tasks.insert_many(self.dress(run, ts), session=s)
                self.db.events.insert_many(es, session=s)
            with self.client.start_session() as s: s.with_transaction(body, read_concern=ReadConcern("snapshot"), write_concern=WriteConcern("majority"))
        else:
            run["outbox"] = [{"k": x["_id"], "c": "tasks", "d": x} for x in self.dress(run, ts)] + [{"k": f"e{x['_id']['s']}", "c": "events", "d": x} for x in es]
            try: self.db.runs.insert_one(run)
            except DuplicateKeyError: run = self.db.runs.find_one({"_id": id_})
            self.flush(run)
            if t: self.done(t)

    # ---- doing a step

    def do(self, t):
        kind, r, n, i = t["kind"], t["r"], t["n"], t["i"]
        ev = {"what": "step", "r": r, "n": n, "i": i}
        if kind in ("do", "undo"):
            if t["fails"] < core.hiccups(r, n, i, kind): return self.put_back(t, 20 << t["fails"], 1)
            if not self.acquire(t): return self.put_back(t, 15)
            try:
                if core.h(r, n, i, "slow") % 100 == 0:              # longer than the lease, so it has to be renewed
                    end = time.time() + LEASE * 1.4
                    while time.time() < end:
                        time.sleep(LEASE / 4)
                        if self.db.tasks.update_one({"_id": t["_id"], "token": t["token"]}, {"$max": {"until": now() + dt.timedelta(seconds=LEASE)}}).matched_count != 1: raise Lost()
                if kind == "do" and core.breaks(r, n, i): return self.step(t, {**ev, "out": "broken"})
                return self.step(t, {**ev, "out": "ok" if kind == "do" else "undone"}, pays=True)
            finally: self.release(t)
        if kind in ("choice", "wait", "late", "signal"):
            if kind == "choice":
                run = self.db.runs.find_one({"_id": r}, {"ver": 1, "wf": 1})
                out = core.way(r, next(x for x in self.definition(run["wf"], run["ver"])["nodes"] if x["id"] == n))
            else: out = {"wait": "ok", "late": "late", "signal": "yes"}[kind]
            return self.step(t, {**ev, "out": out}, cancel=f"{r}/{n}/0/late" if kind == "signal" else None)
        if kind == "child": return self.step(t, {**ev, "out": "ok" if t["out"] == "completed" else "undone"})
        if kind == "undosub": return self.step(t, {"what": "rollback", "r": f"{r}.{n}"})
        if kind == "start":
            run = self.db.runs.find_one({"_id": r})
            node = next(x for x in self.definition(run["wf"], run["ver"])["nodes"] if x["id"] == n)
            return self.begin(f"{r}.{n}", self.definition(node["child"], 1), run["mode"], {"r": r, "n": n}, run["depth"] + 1, t)
        raise ValueError(kind)

    def once(self):
        t = None
        try:
            t = self.claim()
            if not t: return False
            rev = self.do(t)
            if rev: self.write(ack=t["_id"], run=f"{t['r']}.{t['n']}" if t["kind"] == "undosub" else t["r"], rev=rev)
        except Lost: self.write(lost=t["_id"])
        except PyMongoError as e: self.write(err=type(e).__name__, code=getattr(e, "code", None), msg=str(e)[:300], kind=t and t["kind"], mode=t and t["mode"])
        except Exception as e: self.write(bug=repr(e), task=t, trace=traceback.format_exc()[-1500:])
        return True

if __name__ == "__main__":
    w = Worker(*sys.argv[1:4])
    while True:
        if not w.once(): time.sleep(0.01 + random.random() * 0.02)
