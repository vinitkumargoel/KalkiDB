#!/usr/bin/env python3
"""Reads with the read concerns majority and snapshot beside writers that never pause, on disks that take long to flush (fail.c). Each read must
get an answer after a flush or two, hold what a majority had confirmed before it began, and be of one moment; and once nobody reads, no old
version may be kept, also when reads were given up, killed or cut off while they waited.
one: a set of one member. grow: it gets two more while reads wait, elects others again and again, and is alone again at the end.
usage: majority.py <server binary, or target/bridge for the library> <fail.so> [--port 27400] [--on one|grow] [--seconds 10] [--slow 30: ms for a flush]"""
import argparse, os, shutil, signal, struct, subprocess, sys, tempfile, threading, time
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "harness"))
import bson
from bson import Binary, Int64
from wire import Lost, Wire
A = argparse.ArgumentParser(); A.add_argument("binary"); A.add_argument("shim"); A.add_argument("--port", type=int, default=27400); A.add_argument("--on", default="one", choices=["one", "grow"])
A.add_argument("--seconds", type=float, default=10); A.add_argument("--slow", type=int, default=30); a = A.parse_args()
LONG = 10   # seconds in which a busy machine must manage a few flushes
library = "bridge" in os.path.basename(a.binary); home = tempfile.mkdtemp(prefix="majority-", dir=os.environ.get("TMPDIR")); procs, bad = {}, []
CHANGED = {91, 189, 10107, 11600, 11602, 13435, 13436}   # no primary at the moment, or another one
def wrong(s): bad.append(s); print(f"WRONG: {s}\n", end="", flush=True)
def start(port):
    os.makedirs(f"{home}/{port}", exist_ok=True)
    # no snapshots are kept for later reads, so what is still readable is held by something
    more = [] if library else ["--dashboard", "off", "--setParameter", "minSnapshotHistoryWindowInSeconds=0"]
    procs[port] = subprocess.Popen([a.binary, "--dbpath", f"{home}/{port}", "--port", str(port), "--replSet", "rs", *more], stdout=open(f"{home}/{port}.log", "ab"), stderr=subprocess.STDOUT, env={**os.environ, "LD_PRELOAD": os.path.abspath(a.shim), "SLOW": str(a.slow)})
    Wire(port).close()
def ask(port, cmd, db="admin"):
    w = Wire(port); r = w.run({**cmd, "$db": db}); w.close()
    if r.get("ok") != 1: raise RuntimeError(f"{next(iter(cmd))}: {r}")
    return r
ports = [a.port + i for i in range(3 if a.on == "grow" else 1)]
def primary():
    end = time.time() + 60
    while time.time() < end:
        for p in ports:
            try:
                if p in procs and ask(p, {"hello": 1}).get("isWritablePrimary"): return p
            except (Lost, OSError, RuntimeError): pass
        time.sleep(.05)
    raise SystemExit("no primary")

at, stop, quiet = [a.port], threading.Event(), threading.Event(); confirmed = [0]; counts = {}; slowest = [0]
class Client:
    """Goes to the primary, also when that is another one by now. None: the command has to be sent again."""
    def __init__(self, port=None): self.port, self.w, self.to = port, None, None
    def run(self, cmd):
        try:
            p = self.port or at[0]
            if self.w is None or self.to != p: self.w, self.to = Wire(p, timeout=60), p
            r = self.w.run(cmd)
        except (Lost, OSError) as e:
            self.w = None
            if a.on == "one": wrong(f"{next(iter(cmd))}: {e}")
            time.sleep(.05); return None
        if r.get("ok") != 1 and r.get("code") in CHANGED or (r.get("writeConcernError") or {}).get("code") in CHANGED: time.sleep(.05); return None
        return r
def noise(k):
    c, n = Client(), 0
    while not stop.is_set():
        n += 1; c.run({"update": "noise", "updates": [{"q": {"_id": n % 50}, "u": {"$set": {"n": n, "by": k}}, "upsert": True}], "writeConcern": {"w": 1}, "$db": "other"})
def pairs():
    """First goes ahead of second by one at most."""
    c, n = Client(), 0
    while not stop.is_set():
        n += 1
        for x in "ab":
            while not stop.is_set():
                r = c.run({"update": "t", "updates": [{"q": {"_id": x}, "u": {"$set": {"n": n}}, "upsert": True}], "writeConcern": {"w": "majority"} if x == "b" else {"w": 1}, "$db": "t"})
                if r is None:   # what an old primary took may be gone, and a came first
                    if x == "b": c.run({"update": "t", "updates": [{"q": {"_id": "a"}, "u": {"$max": {"n": n}}, "upsert": True}], "writeConcern": {"w": "majority"}, "$db": "t"})
                    continue
                if r.get("ok") != 1 or r.get("writeErrors") or r.get("writeConcernError"): wrong(f"update: {r}"); return
                break
        else: confirmed[0] = n
KINDS = ["find", "aggregate", "distinct", "count", "snapshot", "after", "pages"]
def reads(k, port=None):
    c, seen, time_ = Client(port), 0, None; i = k
    while not stop.is_set():
        kind = KINDS[i % len(KINDS)]; i += 1; least = 0 if port else confirmed[0]; t = time.time(); rc = {"level": "majority"}
        pipe = [{"$group": {"_id": None, "a": {"$max": {"$cond": [{"$eq": ["$_id", "a"]}, "$n", 0]}}, "b": {"$max": {"$cond": [{"$eq": ["$_id", "b"]}, "$n", 0]}}}}]
        cmd = {"aggregate": "t", "pipeline": pipe, "cursor": {}} if kind == "aggregate" else {"distinct": "t", "key": "n"} if kind == "distinct" else {"count": "t", "query": {"n": {"$gte": least}}} if kind == "count" else {"find": "t", "sort": {"_id": 1}}
        if kind == "snapshot": rc = {"level": "snapshot"}
        if kind == "after" and time_: rc["afterClusterTime"] = time_
        if kind == "pages": cmd["batchSize"] = 1
        r = c.run({**cmd, "readConcern": rc, "maxTimeMS": LONG * 1000, "$readPreference": {"mode": "secondaryPreferred"}, "$db": "t"})
        if r is None: continue
        took = time.time() - t
        if r.get("ok") != 1:
            if a.on == "grow" and r.get("code") in (246, 239, 237, 43): continue   # a new primary does not know older times
            wrong(f"{kind}: {r}"); continue
        slowest[0] = max(slowest[0], took); counts[kind] = counts.get(kind, 0) + 1; time_ = r.get("operationTime", time_)
        if kind == "distinct": v = sorted(r["values"]) or [0]; x, y = v[-1], v[0]
        elif kind == "count":
            if least and r["n"] != 2: wrong(f"count: {r['n']} of 2 documents with {least} or more, which was confirmed before")
            continue
        else:
            docs = r["cursor"]["firstBatch"]
            if kind == "pages" and r["cursor"]["id"]:
                time.sleep(a.slow / 1000); m = c.run({"getMore": r["cursor"]["id"], "collection": "t", "$db": "t"})
                if m is None or a.on == "grow" and m.get("ok") != 1: continue
                if m.get("ok") != 1: wrong(f"getMore: {m}"); continue
                docs += m["cursor"]["nextBatch"]
            x, y = (docs[0]["a"], docs[0]["b"]) if kind == "aggregate" and docs else (next((d["n"] for d in docs if d["_id"] == z), 0) for z in "ab")
        if not 0 <= x - y <= 1: wrong(f"{kind}: a is {x} and b is {y}, which never was so")
        if y < least: wrong(f"{kind}: read {y} when {least} was confirmed")
        if y < seen and not port: wrong(f"{kind}: read {y} after {seen}")
        seen = max(seen, y)
def leaves():
    """Reads that nobody waits for in the end: out of time, killed, or their client is gone."""
    n = 0; k = Wire(a.port) if a.on == "one" else None
    while not stop.is_set():
        n += 1
        try:
            w = Wire(at[0], timeout=60); cmd = {"find": "t", "readConcern": {"level": ("majority", "snapshot")[n % 2]}, "$db": "t"}
            if n % 3 == 0:
                r = w.run({**cmd, "maxTimeMS": 1 + n % 5})
                if r.get("ok") != 1 and r.get("code") not in {50, *CHANGED}: wrong(f"out of time: {r}")
                idle.append(w); idle[:-20] = []   # it stays connected
            else:
                w.id += 1; body = struct.pack("<Ix", 0) + bson.encode(cmd); w.sock.sendall(struct.pack("<iiii", 16 + len(body), 1, 0, 2013) + body); time.sleep(n % 7 / 1000); w.close()
        except (Lost, OSError) as e:
            if a.on == "one": wrong(f"leaves: {e}")
        time.sleep(.01)
idle = []
def readable(port, ts):
    r = Wire(port).run({"find": "t", "readConcern": {"level": "snapshot", "atClusterTime": ts}, "maxTimeMS": 5000, "$db": "t"})
    return r.get("ok") == 1 or r.get("code") != 239 and r
def config(change):
    end = time.time() + 60
    while True:
        try:
            p = primary(); c = ask(p, {"replSetGetConfig": 1})["config"]; change(c); c["version"] += 1; ask(p, {"replSetReconfig": c}); return
        except (Lost, OSError, RuntimeError) as e:
            if time.time() > end: raise SystemExit(f"cannot change the set: {e}")
            time.sleep(.2)
def second(p):
    try: return ask(p, {"hello": 1}).get("secondary")
    except (Lost, OSError): return False
def grow():
    def add(p): return lambda c: c["members"].append({"_id": max(m["_id"] for m in c["members"]) + 1, "host": f"127.0.0.1:{p}"})
    for _ in range(2):
        for p in ports[1:]:
            start(p) if p not in procs else None; config(add(p)); end = time.time() + 60
            while not second(p):   # it starts over once it has copied everything
                if time.time() > end: raise SystemExit(f"{p} does not become a secondary")
                time.sleep(.1)
        others = [threading.Thread(target=reads, args=(i, p), daemon=True) for i, p in enumerate(ports)]; [t.start() for t in others]
        for _ in range(3):
            time.sleep(a.seconds / 6); p = primary()
            try: ask(p, {"replSetStepDown": 5, "secondaryCatchUpPeriodSecs": 4})
            except (Lost, OSError, RuntimeError): pass
            time.sleep(.3); at[0] = primary()
        while (p := primary()) != a.port:   # the first one is to stay
            at[0] = p
            try: ask(p, {"replSetStepDown": 5, "secondaryCatchUpPeriodSecs": 4})
            except (Lost, OSError, RuntimeError): pass
            time.sleep(.3)
        at[0] = a.port
        for _ in ports[1:]: config(lambda c: c["members"].remove(next(m for m in c["members"] if not m["host"].endswith(f":{a.port}"))))
        time.sleep(a.seconds / 6)

try:
    start(a.port)
    if not library: ask(a.port, {"replSetInitiate": {"_id": "rs", "members": [{"_id": 0, "host": f"127.0.0.1:{a.port}"}], "settings": {"electionTimeoutMillis": 2000, "heartbeatIntervalMillis": 500}}})
    primary(); ask(a.port, {"insert": "t", "documents": [{"_id": "a", "n": 0}, {"_id": "b", "n": 0}], "writeConcern": {"w": "majority"}}, "t")
    ts = ask(a.port, {"hello": 1})["operationTime"]
    all_ = [threading.Thread(target=f, args=x, daemon=True) for f, x in [(noise, (1,)), (noise, (2,)), (noise, (3,)), (pairs, ()), (leaves, ()), *[(reads, (i,)) for i in range(4)]]]; [t.start() for t in all_]
    if a.on == "grow": grow()
    else: time.sleep(a.seconds)
    if not all(p.poll() is None for p in procs.values()): wrong("a server has ended")
    # Nobody reads any more, others go on writing: everything old must go.
    stop.set(); [t.join(30) for t in all_]
    if any(t.is_alive() for t in all_): wrong("a client still waits for its answer")
    stop.clear(); more = [threading.Thread(target=noise, args=(k,), daemon=True) for k in range(2)]; [t.start() for t in more]
    later = ask(a.port, {"hello": 1})["operationTime"]; time.sleep(1)
    if not library:
        # reads that a new primary cut off have left cursors, which may keep what they read
        w = Wire(a.port); left = [o["cursor"]["cursorId"] for o in w.run({"aggregate": 1, "pipeline": [{"$currentOp": {"idleCursors": True, "allUsers": True}}], "cursor": {"batchSize": 10_000}, "$db": "admin"})["cursor"]["firstBatch"] if o.get("type") == "idleCursor"]
        if left: print(len(left), "cursors were left"); w.run({"killCursors": "t", "cursors": left, "$db": "t"})
        time.sleep(1)
        for what, t in ("the start", ts), ("the last read", later):
            if r := readable(a.port, t): wrong(f"what was replaced since {what} is still kept: {r}")
        # would it be noticed? An open transaction does keep it
        w2, txn = Wire(a.port), {"lsid": {"id": Binary(bytes(16), 4)}, "txnNumber": Int64(1), "autocommit": False}
        r = w2.run({"find": "t", "readConcern": {"level": "snapshot"}, "startTransaction": True, **txn, "$db": "t"}); now = ask(a.port, {"hello": 1})["operationTime"]; time.sleep(.5)
        if readable(a.port, now) is not True: wrong(f"this test does not see what is kept: {r}")
        w2.run({"abortTransaction": 1, **txn, "$db": "admin"})
    stop.set(); [t.join(30) for t in more]
    if slowest[0] > LONG / 2: wrong(f"a read took {slowest[0]:.1f} s")
    if len(counts) < len(KINDS): wrong(f"not every kind of read had an answer: {counts}")
finally:
    for p in procs.values(): p.send_signal(signal.SIGTERM)
    for p in procs.values():
        try: p.wait(30)
        except subprocess.TimeoutExpired: p.kill(); wrong("a server does not stop")
print(f"{confirmed[0]} pairs confirmed, reads {counts}, the slowest took {slowest[0] * 1000:.0f} ms; {len(bad)} wrong")
if bad: print("logs in", home); sys.exit(1)
shutil.rmtree(home)
