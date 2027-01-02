#!/usr/bin/env python3
"""Change streams that wait must be told of exactly what concerns them, and soon. Many streams on collections, databases and the whole server
wait while writers insert, update, delete, drop, rename and commit or abort transactions; each stream must then have given what one that
reads the log afterwards gives. Other checks: tailable cursors, readers of the oplog, a waiting hello, killed cursors, idle resume tokens.
Usage: streams.py <binary> [--port 27100] [--on set|three|cluster] [--seconds 10] [--seed n] [--streams 60]
three: also on a member that copies, and nothing may be told before a majority has it. cluster: through a router, while chunks move, and then bursts with nothing after them."""
import argparse, os, random, signal, sys, threading, time, uuid
from bson import Binary, Int64, Timestamp
sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
from common.wire import Wire
from common.servers import ALL, Server, keep_files, until
A = argparse.ArgumentParser(); A.add_argument("binary"); A.add_argument("--port", type=int, default=27100); A.add_argument("--on", default="set", choices=["set", "three", "cluster"])
A.add_argument("--seconds", type=float, default=10); A.add_argument("--seed", type=int, default=0); A.add_argument("--streams", type=int, default=60); a = A.parse_args()
SOON, LONG = 5, 60_000   # seconds until an event must be there, and the milliseconds a getMore would wait without one
seed = a.seed or random.randrange(1 << 30); print("seed", seed, flush=True)
bad = []
def wrong(s):
    bad.append(s); print(f"WRONG: {s}\n", end="", flush=True)
def start(port, *more): return Server(a.binary, *more, port=port)
def ask(port, cmd, db="admin"):
    w = Wire(port); r = w.run({**cmd, "$db": db}); w.close()
    if r.get("ok") != 1: raise RuntimeError(f"{next(iter(cmd))}: {r}")
    return r
def initiate(ports, name, **more):
    ask(ports[0], {"replSetInitiate": {"_id": name, "members": [{"_id": i, "host": f"127.0.0.1:{p}", "priority": 2 if i == 0 else 1} for i, p in enumerate(ports)], **more}})
    if not until(lambda: all(ask(p, {"hello": 1}).get("isWritablePrimary" if i == 0 else "secondary") for i, p in enumerate(ports)), 60): sys.exit("no primary")

class Stream(threading.Thread):
    """Reads a change stream until told to stop, with waits of random length, and sometimes goes on from its last token with a new cursor."""
    def __init__(self, port, db, coll, since, rnd):
        super().__init__(daemon=True); self.port, self.db, self.coll, self.since, self.rnd = port, db, coll, since, rnd
        self.got, self.resume, self.name, self.late, self.token, self.halt = [], None, f"{db}.{coll}" if db else "cluster", 0, None, False
        self.match = [{"$match": {**rnd.choice([{}, {"operationType": "insert"}]), "fullDocument.k": {"$in": [-1] + rnd.sample(range(1000), rnd.choice([1, 3, 200]))}}}] if coll and rnd.random() < .5 else []; self.expanded = rnd.random() < .3; self.lens = rnd.choice([[LONG], [LONG], [20, 300, LONG], [100]])
        self.ready = threading.Event()
    def open(self, w, first=0):
        spec = {**({} if self.db else {"allChangesForCluster": True}), **({"showExpandedEvents": True} if self.expanded else {}), **(self.resume or {"startAtOperationTime": self.since})}
        return w.run({"aggregate": self.coll or 1, "pipeline": [{"$changeStream": spec}, *self.match], "cursor": {"batchSize": first} if first is not None else {}, "$db": self.db or "admin", "$readPreference": {"mode": "secondaryPreferred"}})
    def take(self, c, live=True):
        for e in c.get("firstBatch", c.get("nextBatch")):
            self.got.append((e["_id"]["_data"], e["operationType"], e.get("ns"), e.get("to"), e.get("documentKey"), e.get("fullDocument"), str(e.get("updateDescription"))))
            sent = (e.get("fullDocument") or {}).get("at") or (((e.get("updateDescription") or {}).get("updatedFields")) or {}).get("at")
            if live and sent: self.late = max(self.late, time.time() - sent)
        t = c["postBatchResumeToken"]["_data"]
        if self.token and t < self.token: wrong(f"{self.name}: a resume token went back from {self.token} to {t}")
        self.token = t
        if c["id"] == 0:   # an invalidate
            self.resume = {"startAfter": {"_data": t}}
        return c["id"]
    def run(self):
        try:
            w = Wire(self.port, timeout=90); self.wire = w; id = 0
            while not self.halt:
                if not id:
                    r = self.open(w)
                    if r["ok"] != 1: return wrong(f"{self.name}: {r}")
                    id = self.take(r["cursor"]); self.ready.set(); continue
                r = w.run({"getMore": Int64(id), "collection": self.coll or "$cmd.aggregate", "maxTimeMS": self.rnd.choice(self.lens), "$db": self.db or "admin"})
                if r["ok"] != 1: return wrong(f"{self.name}: {r}")
                id = self.take(r["cursor"])
                if id and self.rnd.random() < .02:
                    w.run({"killCursors": self.coll or "$cmd.aggregate", "cursors": [Int64(id)], "$db": self.db or "admin"}); id = 0; self.resume = {"startAfter": {"_data": self.token}}
        except Exception as e:
            if not self.halt: wrong(f"{self.name}: {type(e).__name__}: {e}")
    def again(self, port, end):
        """The same events, read from the log in one go up to the last token."""
        s = Stream(port, self.db, self.coll, self.since, random.Random(1)); s.expanded, s.match = self.expanded, self.match; w = Wire(port, timeout=90); id = 0
        while not s.token or s.token < end:
            r = s.open(w, None) if not id else w.run({"getMore": Int64(id), "collection": self.coll or "$cmd.aggregate", "maxTimeMS": 50, "$db": self.db or "admin"})
            if r["ok"] != 1: wrong(f"{self.name} read again: {r}"); break
            id = s.take(r["cursor"], False)
        w.close(); return [e for e in s.got if e[0] <= end]

def write(port, k, stop, sent, moves):
    """One writer that dies has written less than it should: that fails the run."""
    try: changes(port, k, stop, sent, moves)
    except Exception as e: wrong(f"writer {k}: {type(e).__name__}: {e}")

def changes(port, k, stop, sent, moves):
    """Everything it changes says when, and it notes the inserts that were confirmed."""
    rnd = random.Random(seed * 100 + k); w = Wire(port, timeout=90); n = 0; lsid = {"id": Binary.from_uuid(uuid.UUID(int=seed * 100 + k))}
    num = 0
    def run(cmd, db, **more): return w.run({**cmd, **more, "$db": db})
    while time.time() < stop:
        db, c = rnd.choice("ab") + "_s", f"c{rnd.randrange(4)}"; id = f"{k}-{n}"; n += 1; x = rnd.random(); doc = lambda i: {"_id": i, "k": rnd.randrange(1000), "at": time.time()}
        if x < .5:
            r = run({"insert": c, "documents": [doc(id)]}, db)
            if r["ok"] == 1 and r.get("n") == 1: sent.append((db, c, id))
        elif x < .65: run({"update": c, "updates": [{"q": {}, "u": {"$set": {"at": time.time()}}}]}, db)
        elif x < .7: run({"delete": c, "deletes": [{"q": {}, "limit": 1}]}, db)
        elif x < .73: run({"insert": c, "documents": [doc(f"{id}-{i}") for i in range(rnd.choice([10, 700]))]}, db)
        elif x < .76: run({"drop": c}, db)
        elif x < .78 and a.on != "cluster": w.run({"renameCollection": f"{db}.{c}", "to": f"{db}.c{rnd.randrange(4)}", "dropTarget": rnd.random() < .5, "$db": "admin"})
        elif x < .785: run({"dropDatabase": 1}, db)
        elif x < .8: run({"createIndexes": c, "indexes": [{"key": {"k": 1}, "name": "k"}]}, db); run({"dropIndexes": c, "index": "k"}, db)
        elif x < .9:
            num += 1; t = {"lsid": lsid, "txnNumber": Int64(num), "autocommit": False}; did = []; fine = True
            for i in range(rnd.randint(1, 4)):
                d, e = rnd.choice("ab") + "_s", f"c{rnd.randrange(4)}"; r = run({"insert": e, "documents": [doc(f"{id}-{i}")]}, d, **t, **({"startTransaction": True} if i == 0 else {}))
                fine = r["ok"] == 1 and fine; did.append((d, e, f"{id}-{i}"))
                if not fine: break
                if rnd.random() < .2: time.sleep(.02)
            if fine and rnd.random() < .7: sent += did if w.run({"commitTransaction": 1, **t, "$db": "admin"})["ok"] == 1 else []
            else: w.run({"abortTransaction": 1, **t, "$db": "admin"})
        elif x < .96:   # the less common ways to change something
            other = rnd.choice("ab") + "_s"; e = f"c{rnd.randrange(4)}"; y = rnd.randrange(8)
            if y == 0: run({"aggregate": c, "pipeline": [{"$limit": 20}, {"$set": {"at": time.time(), "_id": {"$concat": [id, {"$toString": "$_id"}]}}}, {"$merge": {"into": {"db": other, "coll": e}}}], "cursor": {}}, db)
            elif y == 1: run({"aggregate": c, "pipeline": [{"$limit": 20}, {"$out": {"db": other, "coll": e}}], "cursor": {}}, db)
            elif y == 2: w.run({"bulkWrite": 1, "ops": [{"insert": 0, "document": doc(id)}, {"update": 1, "filter": {}, "updateMods": {"$set": {"at": time.time()}}}, {"insert": 1, "document": doc(id + "b")}], "nsInfo": [{"ns": f"{db}.{c}"}, {"ns": f"{other}.{e}"}], "$db": "admin"})
            elif y == 3: run({"findAndModify": c, "query": {"_id": id}, "update": {"$set": {"at": time.time()}}, "upsert": True}, db); run({"findAndModify": c, "query": {"_id": id}, "remove": True}, db)
            elif y == 4 and a.on != "cluster": w.run({"renameCollection": f"{db}.{c}", "to": f"{other}.{e}", "dropTarget": True, "$db": "admin"})
            elif y == 5 and a.on != "cluster": run({"convertToCapped": c, "size": 1 << 20}, db)
            elif y == 6: num += 1; [run({"insert": c, "documents": [doc(id)], "lsid": lsid, "txnNumber": Int64(num)}, db) for _ in range(2)]   # a repeated write is no second event
            else: run({"collMod": c, "validator": {}}, db); run({"create": e}, other)
        elif moves: moves(w, rnd)
        # pauses, so that all streams are asleep before the next write
        if rnd.random() < .3: time.sleep(rnd.choice([.001, .01, .1, .4]))
    w.close()

def wait_for(w, cmd, then, what, check):
    """Sends a command that waits, does something, and checks the answer and when it comes."""
    out = []
    def go():
        try: out.append(w.run(cmd))
        except Exception as e: out.append({"ok": 0, "code": 0, "lost": str(e)})
    t = threading.Thread(target=go, daemon=True); t.start(); time.sleep(.5)
    if out: return wrong(f"{what}: did not wait: {out}")
    then(); t.join(SOON)
    if not out: wrong(f"{what}: no answer in {SOON} seconds"); raise SystemExit(1)
    elif not check(out[0]): wrong(f"{what}: {out[0]}")
def more(r, ns, ms=LONG): db, c = ns.split(".", 1); return {"getMore": Int64(r["cursor"]["id"]), "collection": c, "maxTimeMS": ms, "$db": db}

def singles(port):
    """What waits besides change streams."""
    w, x = Wire(port), Wire(port); docs = lambda r: r.get("cursor", {}).get("nextBatch", [])
    add = lambda c, d: lambda: x.run({"insert": c, "documents": [d], "$db": "one"})
    x.run({"create": "cap", "capped": True, "size": 1 << 16, "$db": "one"}); add("cap", {"_id": 0})(); add("other", {"_id": 0})()
    # other writes do not disturb any of them; its own is told
    r = w.run({"find": "cap", "tailable": True, "awaitData": True, "$db": "one"})
    def both(c, d): return lambda: (add("other", {"n": 1})(), add(c, d)())
    for i in range(1, 20): wait_for(w, more(r, "one.cap"), both("cap", {"_id": i}), "tailable cursor", lambda r: [d["_id"] for d in docs(r)] == [i])
    wait_for(w, more(r, "one.cap"), lambda: x.run({"drop": "cap", "$db": "one"}), "tailable cursor of a dropped collection", lambda r: r["ok"] == 0 and r["code"] == 175)
    now = x.run({"ping": 1, "$db": "admin"})["operationTime"]
    r = w.run({"find": "oplog.rs", "filter": {"ts": {"$gt": now}, "ns": "one.x"}, "tailable": True, "awaitData": True, "$db": "local"})
    for i in range(5): wait_for(w, more(r, "local.oplog.rs"), both("x", {"_id": i}), "oplog", lambda r: [d["o"]["_id"] for d in docs(r)] == [i])
    s = w.run({"aggregate": "quiet", "pipeline": [{"$changeStream": {}}], "cursor": {}, "$db": "one"})
    for i in range(10): wait_for(w, more(s, "one.quiet"), both("quiet", {"_id": i}), "first event of a collection", lambda r: [d["documentKey"]["_id"] for d in docs(r)] == [i])
    # one that has slept through many writes to other places finds each of its own, however many come at once
    for n in (1, 40, 300):
        for i in range(500): add("other", {"n": 1})()
        got, out = [], []; t = threading.Thread(target=lambda: out.append(w.run(more(s, "one.quiet"))), daemon=True); t.start(); time.sleep(.2)
        for i in range(n): add("quiet", {"_id": f"{n}/{i}"})(); add("other", {"n": 1})()
        t.join(SOON)
        if not out: wrong(f"not told of {n} events in {SOON} seconds"); raise SystemExit(1)
        while out: got += [d["documentKey"]["_id"] for d in docs(out.pop())]; out += [w.run(more(s, "one.quiet", 300))] if len(got) < n else []
        if got != [f"{n}/{i}" for i in range(n)]: wrong(f"{n} events at once: got {len(got)}: {got[:5]}")
    # one that wants certain documents is told of each of them, whatever else is written, and of an update that may have made one
    for spec, match in (({}, {"operationType": "insert", "fullDocument.ch": 7}), ({"fullDocument": "updateLookup"}, {"fullDocument.ch": {"$in": ["x", 7]}}), ({"fullDocument": "updateLookup"}, {"fullDocument.a.ch": 7})):
        nest = "fullDocument.a.ch" in match; put = lambda ch: {"a": {"ch": ch}} if nest else {"ch": ch}; x.run({"drop": "keyed", "$db": "one"}); add("keyed", {"_id": "u", **put(1)})(); x.run({"createIndexes": "keyed", "indexes": [{"key": {"ch": 1}, "name": "c"}], "$db": "one"})
        k = w.run({"aggregate": "keyed", "pipeline": [{"$changeStream": spec}, {"$match": match}], "cursor": {}, "$db": "one"})
        def noise(f): return lambda: ([add("keyed", put(random.choice([1, "7", None, [1, 2]])))() for _ in range(random.choice([0, 1, 50]))], f())
        told = lambda i: lambda r: [(d["operationType"], d["documentKey"]["_id"]) for d in docs(r)] == [i]
        for i in range(12): wait_for(w, more(k, "one.keyed"), noise(add("keyed", {"_id": i, **put([7, 7.0, Int64(7), [1, 7]][i % 4])})), f"event of a document that {match} wants", told(("insert", i)))
        change = lambda u: lambda: x.run({"update": "keyed", "updates": [{"q": {"_id": "u"}, "u": u}], "$db": "one"})
        wait_for(w, more(k, "one.keyed"), noise(change({"$set": put(7)}) if spec else add("keyed", {"_id": "u2", **put(7)})), f"update that {match} wants", told(("update", "u") if spec else ("insert", "u2")))
        t = time.time(); r = w.run(more(k, "one.keyed", 300)); n = add("keyed", put(1))()["operationTime"]; r = w.run(more(k, "one.keyed", 300)); token = r["cursor"]["postBatchResumeToken"]["_data"]
        if docs(r) or token < f"82{n.time:08X}{n.inc:08X}": wrong(f"{match}: an idle stream's token is {token} after a write at {n}: {docs(r)}")
        wait_for(w, more(k, "one.keyed"), lambda: x.run({"drop": "keyed", "$db": "one"}), f"drop, {match}", lambda r: r["cursor"]["id"] == 0)
    # an idle token goes on, so that a resume does not need the old log
    last = ""
    for i in range(5):
        t = add("other", {"n": 1})()["operationTime"]; t = f"82{t.time:08X}{t.inc:08X}"; r = w.run(more(s, "one.quiet", 300))["cursor"]; token = r["postBatchResumeToken"]["_data"]
        if r["nextBatch"] or token <= last or token < t: wrong(f"an idle stream's token is {token} after {last} and a write at {t}")
        last = token
    wait_for(w, more(s, "one.quiet"), lambda: x.run({"renameCollection": "one.other", "to": "one.quiet", "dropTarget": True, "$db": "admin"}), "renamed onto", lambda r: docs(r)[:1] and docs(r)[0]["operationType"] in ("rename", "drop"))
    s = w.run({"aggregate": "quiet", "pipeline": [{"$changeStream": {}}], "cursor": {}, "$db": "one"})
    kill = lambda: x.run({"killCursors": "quiet", "cursors": [Int64(s["cursor"]["id"])], "$db": "one"})
    wait_for(w, more(s, "one.quiet"), kill, "killed cursor", lambda r: r["ok"] == 0 and r["code"] in (43, 237))
    # how long it may wait is no limit for its work
    s = w.run({"aggregate": 1, "pipeline": [{"$changeStream": {}}, {"$match": {"$expr": {"$eq": [{"$sum": {"$map": {"input": {"$range": [0, 2000]}, "in": "$$this"}}}, -1]}}}], "cursor": {}, "$db": "two"})
    x.run({"insert": "many", "documents": [{"n": k} for k in range(1000)], "$db": "two"})
    r = w.run(more(s, "two.$cmd.aggregate", 1))
    if r["ok"] != 1: wrong(f"a getMore of 1 ms that has much to read: {r}")
    # one that a write to another place must not wake, but its time does
    s = w.run({"aggregate": "quiet", "pipeline": [{"$changeStream": {}}], "cursor": {}, "$db": "one"}); t = time.time(); r = w.run(more(s, "one.quiet", 700))
    if docs(r) or not .6 < time.time() - t < SOON: wrong(f"an idle getMore of 700 ms took {time.time() - t:.2f} s: {r}")
    h = w.run({"hello": 1, "$db": "admin"})
    if "topologyVersion" in h and a.on == "set" and "bridge" not in a.binary:
        wait_for(w, {"hello": 1, "topologyVersion": h["topologyVersion"], "maxAwaitTimeMS": LONG, "$db": "admin"}, lambda: x.run({"replSetStepDown": 1, "force": True, "$db": "admin"}), "hello", lambda r: r["ok"] == 1 and not r["isWritablePrimary"])
        end = time.time() + 30
        while not ask(port, {"hello": 1})["isWritablePrimary"] and time.time() < end: time.sleep(.1)
    w.close(); x.close()

def tails(port):
    """Tailable cursors, also where no log is followed."""
    w, x = Wire(port), Wire(port); docs = lambda r: r.get("cursor", {}).get("nextBatch", []); add = lambda c, i: lambda: x.run({"insert": c, "documents": [{"_id": i}], "$db": "one"}); x.run({"drop": "cap", "$db": "one"})
    # a cursor that a command waits with is not taken for forgotten, however soon others are
    x.run({"create": "cap", "capped": True, "size": 1 << 16, "$db": "one"}); add("cap", 0)(); r = w.run({"find": "cap", "tailable": True, "awaitData": True, "$db": "one"})
    x.run({"setParameter": 1, "cursorTimeoutMillis": 1000, "$db": "admin"})
    wait_for(w, more(r, "one.cap"), lambda: (time.sleep(4), add("cap", 1)()), "a cursor that waits for longer than others live", lambda r: [d["_id"] for d in docs(r)] == [1])
    x.run({"setParameter": 1, "cursorTimeoutMillis": 600_000, "$db": "admin"})
    # an aggregation that writes is told like any other write, also where no log is followed
    add("source", 2)(); wait_for(w, more(r, "one.cap"), lambda: x.run({"aggregate": "source", "pipeline": [{"$merge": "cap"}], "cursor": {}, "$db": "one"}), "$merge into a capped collection", lambda r: [d["_id"] for d in docs(r)] == [2])
    w.close(); x.close()

def majority(port, others):
    """With the other members stopped a write is not safe, and no stream may tell of it."""
    w, x = Wire(port), Wire(port); x.run({"insert": "m", "documents": [{"_id": 0}], "$db": "one"}); s = w.run({"aggregate": "m", "pipeline": [{"$changeStream": {}}], "cursor": {}, "$db": "one"}); out = []
    t = threading.Thread(target=lambda: out.append((w.run(more(s, "one.m")), time.time())), daemon=True); t.start(); time.sleep(.3)
    for s_ in others: s_.p.send_signal(signal.SIGSTOP)
    r = x.run({"insert": "m", "documents": [{"_id": 1}], "writeConcern": {"w": 1}, "$db": "one"}); time.sleep(1.5); early = list(out)
    for s_ in others: s_.p.send_signal(signal.SIGCONT)
    t.join(SOON)
    if r.get("n") != 1: wrong(f"majority: {r}")
    if early: wrong(f"told of a write that no majority had: {early}")
    if not out or [d["documentKey"]["_id"] for d in out[0][0]["cursor"]["nextBatch"]] != [1]: wrong(f"not told once a majority had it: {out}")
    w.close(); x.close()

def bursts(port, router):
    """Through a router, with no other writes: every event of a burst must come before the next write, also when both shards have one at the
    same moment. A wake-up that is lost would show as one that comes seconds late. A router whose streams only wait must be idle."""
    x = Wire(port); x.run({"shardCollection": "burst.c", "key": {"_id": "hashed"}, "$db": "admin"}); rnd = random.Random(seed); got, ws, halt = {}, [], []
    def read(i, coll):
        w = Wire(port, timeout=90); ws.append(w); c = w.run({"aggregate": coll, "pipeline": [{"$changeStream": {}}], "cursor": {}, "$db": "burst"})["cursor"]["id"]; got[i] = []
        try:
            while True: got[i] += [(time.time(), e["documentKey"]["_id"]) for e in w.run({"getMore": Int64(c), "collection": coll if coll != 1 else "$cmd.aggregate", "maxTimeMS": LONG, "$db": "burst"})["cursor"]["nextBatch"]]
        except Exception as e:
            if not halt: wrong(f"burst: {type(e).__name__}: {e}")
    for i, coll in enumerate(["c", "c", 1]): threading.Thread(target=read, args=(i, coll), daemon=True).start()
    while len(got) < 3: time.sleep(.05)
    sent, worst = 0, 0
    for size in [rnd.choice([1, 1, 2, 3, 8]) for _ in range(400)] + [1000, 5000] * 6:
        ids = list(range(sent, sent + size)); sent += size; t = time.time()
        for k in range(0, size, 1000): r = x.run({"insert": "c", "documents": [{"_id": i} for i in ids[k:k + 1000]], "ordered": False, "$db": "burst"}); assert r.get("n") == len(ids[k:k + 1000]), r
        while any(len(g) < sent for g in got.values()) and time.time() - t < SOON: time.sleep(.0005)
        worst = max(worst, time.time() - t)
        if any(len(g) < sent for g in got.values()): wrong(f"a burst of {size}: after {SOON} seconds {[sent - len(g) for g in got.values()]} events are missing"); break
        if rnd.random() < .5: time.sleep(rnd.choice([.0002, .001, .003, .02]))
    for g in got.values():
        if not bad and sorted(i for _, i in g) != list(range(sent)): wrong(f"bursts: {len(g)} events of {sent} documents")
    spent = lambda: sum(map(int, open(f"/proc/{router.p.pid}/stat").read().rsplit(")", 1)[1].split()[11:13])) / os.sysconf("SC_CLK_TCK")
    time.sleep(1); t = spent(); time.sleep(3); t = spent() - t
    if t > 1: wrong(f"a router with three streams that wait used {t:.1f} s of processor time in 3 s")
    print(f"{sent} events of bursts, the slowest burst after {worst:.2f} s; idle for 3 s the router used {t:.2f} s", flush=True); halt.append(1); x.close()

def main():
    rnd, P = random.Random(seed), a.port; moves = None; ports = [P]
    if a.on == "cluster":
        start(P + 1, "--configsvr", "--replSet", "config"); initiate([P + 1], "config", configsvr=True)
        for i in (2, 3): start(P + i, "--shardsvr", "--replSet", f"shard{i}"); initiate([P + i], f"shard{i}")
        router = start(P, "--configdb", f"config/127.0.0.1:{P + 1}")
        for i in (2, 3): ask(P, {"addShard": f"shard{i}/127.0.0.1:{P + i}"})
        def moves(w, rnd):
            db = rnd.choice("ab") + "_s"; ns = f"{db}.c{rnd.randrange(4)}"; w.run({"shardCollection": ns, "key": {"_id": "hashed"}, "$db": "admin"})
            c = w.run({"find": "chunks", "limit": 1, "skip": rnd.randrange(3), "$db": "config"}).get("cursor", {}).get("firstBatch")   # an error has no cursor
            if c: w.run({"moveChunk": ns, "bounds": [c[0]["min"], c[0]["max"]], "to": rnd.choice(["shard2", "shard3"]), "$db": "admin"})
    else:
        n = 3 if a.on == "three" else 1; ports = [P + i for i in range(n)]
        for p in ports: start(p, "--replSet", "rs")
        initiate(ports, "rs")
    for d in "ab": ask(P, {"insert": "c0", "documents": [{"_id": "first"}]}, d + "_s")
    since = ask(P, {"ping": 1})["operationTime"]; since = Timestamp(since.time, since.inc + 1)
    places = [(None, None)] + [(d + "_s", c) for d in "ab" for c in [None, "c0", "c1", "c2", "c3", "never"]]
    streams = [Stream(ports[i % len(ports)], *places[i % len(places)], since, random.Random(rnd.random())) for i in range(a.streams)]
    for s in streams: s.start()
    for s in streams: s.ready.wait(30)
    sent = []; stop = time.time() + a.seconds; ws = [threading.Thread(target=write, args=(P, k, stop, sent, moves)) for k in range(4)]
    for t in ws: t.start()
    for t in ws: t.join()
    # the last event of all: every stream but those of "never" gets one, and soon
    time.sleep(1); marks = {}; wire = Wire(P)
    for d in "ab":
        for c in range(4): r = wire.run({"insert": f"c{c}", "documents": [{"_id": "last", "k": -1, "at": time.time()}], "$db": d + "_s"}); assert r.get("n") == 1, r
    end = time.time() + SOON; done = lambda s: s.coll == "never" or sum(1 for e in list(s.got) if e[4] and e[4]["_id"] == "last") == (1 if s.coll else 4 if s.db else 8)
    while not all(map(done, streams)) and time.time() < end: time.sleep(.02)
    for s in streams:
        if not done(s): wrong(f"{s.name} on {s.port}: not told of the last writes in {SOON} seconds")
        s.halt = True
    read, total = {}, 0
    for s in streams:
        got = list(s.got); key = (s.port, s.name, s.expanded, str(s.match)); total += len(got)
        if s.coll == "never": read[key] = []
        if key not in read: read[key] = s.again(s.port, max(e[0] for x in streams if (x.port, x.name, x.expanded, str(x.match)) == key for e in x.got))
        want = read[key]
        if got != want:
            i = next((i for i, (x, y) in enumerate(zip(got, want)) if x != y), min(len(got), len(want))); wrong(f"{s.name}: {len(got)} events, the log has {len(want)}; the first that differs is number {i}: {got[i:i + 1]} for {want[i:i + 1]}")
        if s.late > SOON: wrong(f"{s.name}: an event came {s.late:.1f} seconds late")
        if s.name == "cluster":
            have = {(e[2]["db"], e[2]["coll"], e[4]["_id"]) for e in got if e[1] == "insert"}; lost = [x for x in sent if x not in have]
            if lost: wrong(f"cluster: {len(lost)} confirmed inserts were not told, such as {lost[:3]}")
    print(f"{len(sent)} confirmed inserts, {total} events to {len(streams)} streams, the latest after {max(s.late for s in streams):.2f} s", flush=True)
    if a.on == "cluster": bursts(P, router)
    else: singles(P); tails(P)
    if a.on == "set": start(P + 1); tails(P + 1)
    if a.on == "three": majority(P, ALL[1:])
    for s in ALL:
        if not s.alive(): wrong(f"the server on port {s.port} ended")
signal.signal(signal.SIGTERM, lambda *_: sys.exit(1))
main()
if bad: keep_files()
print("FAILED" if bad else "fine"); sys.exit(bool(bad))
