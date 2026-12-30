#!/usr/bin/env python3
"""The same user does the same work on KalkiDB and MongoDB, one step at a time, and every reply is compared.

    python3 lockstep.py mongodb://127.0.0.1:27101 mongodb://127.0.0.1:27102 --steps 1500 --seed 1

Both are single-member replica sets. The database `erp` is dropped on each. Exit code 1 if anything differs; `--out` gets the commands and both replies."""
import argparse, json, sys, time, traceback
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
import bson
from bson import json_util
from pymongo import monitoring
import modules, setup
from base import *
from checks import check
from reports import reports

NOISE = {"operationTime", "$clusterTime", "electionId", "opTime", "lastCommittedOpTime", "recoveryToken", "atClusterTime", "$configServerState", "topologyVersion"}

class Tape(monitoring.CommandListener):
    """All commands and replies of one connection."""
    def __init__(self): self.events, self.open = [], {}
    def started(self, e): self.open[e.request_id] = {k: v for k, v in e.command.items() if k not in ("lsid", "$clusterTime", "txnNumber", "$db", "readConcern")}
    def succeeded(self, e): self.events.append((e.command_name, self.open.pop(e.request_id, None), clean(e.reply), e.duration_micros))
    def failed(self, e): self.events.append((e.command_name, self.open.pop(e.request_id, None), {"FAILED": clean(e.failure)}, e.duration_micros))

def clean(x):
    if isinstance(x, dict): return {k: ("cursor" if x[k] else 0) if k == "id" and "ns" in x else clean(v) for k, v in x.items() if k not in NOISE}
    return [clean(v) for v in x] if isinstance(x, list) else x

def raw(x): return bson.encode({"x": x})
def rows(r):
    c = r.get("cursor") if isinstance(r, dict) else None
    return None if not c else c.get("firstBatch", c.get("nextBatch"))

def compare(a, b):
    """None if equal, else what kind of difference."""
    if raw(a) == raw(b): return None
    x, y = rows(a), rows(b)
    if x is not None and y is not None and len(x) == len(y) and sorted(map(raw, x)) == sorted(map(raw, y)): return "order of rows"
    if json_util.dumps(a, sort_keys=True) == json_util.dumps(b, sort_keys=True): return "order of fields, or types of numbers"
    return "answer"

class Pair:
    def __init__(self, uris, seed, out, name="erp"):
        self.tapes = [Tape(), Tape()]; self.pool = ThreadPoolExecutor(2)
        self.e = [Erp(u, name, seed, [t]) for u, t in zip(uris, self.tapes)]; self.kinds, self.out, self.n, self.time = Counter(), open(out, "w"), 0, {}
    def both(self, what, f):
        """Runs f(erp) on both at once; compares results and every reply on the way."""
        for t in self.tapes: t.events.clear()
        def go(e):
            t0 = time.perf_counter()
            try: r = f(e)
            except PyMongoError as x: r = f"{type(x).__name__} {getattr(x, 'code', None)}: {x}"[:400]
            return r, time.perf_counter() - t0
        (r0, t0), (r1, t1) = self.pool.map(go, self.e)
        k = self.time.setdefault(what, [0, 0, 0]); k[0] += 1; k[1] += t0; k[2] += t1; self.last = (t0, t1)
        if len(self.tapes[0].events) != len(self.tapes[1].events): self.tell(what, "number of commands", [x[0] for x in self.tapes[0].events], [x[0] for x in self.tapes[1].events], None)
        for (n, c, a, _), (_, _, b, _) in zip(self.tapes[0].events, self.tapes[1].events):
            self.n += 1; d = compare(a, b)
            if d == "order of rows" and "sort" not in str(c): continue       # nobody asked for an order
            if d: self.tell(what, d, a, b, c)
        if raw({"r": r0}) != raw({"r": r1}) and not isinstance(r0, list): self.tell(what, "result", r0, r1, None)
        return r0, r1
    def tell(self, what, kind, a, b, c):
        self.kinds[f"{what}: {kind}"] += 1
        if self.kinds[f"{what}: {kind}"] <= 5: self.out.write(json_util.dumps({"what": what, "kind": kind, "command": c, "mongodb": a, "kalkidb": b}) + "\n"); self.out.flush()
    def dump(self, what):
        """Every document of every collection, to the byte."""
        names = sorted(self.e[0].db.list_collection_names())
        for n in names:
            if not n.startswith("system."): self.both(f"{what}: all of {n}", lambda e: e.db[n].count_documents({}) and [None for _ in e.db[n].find().sort("_id", 1)] and None)
    def reports(self, what, times=1):
        e = self.e[0]
        for name, coll, p, *_ in reports(e.today):
            for _ in range(times): self.both(f"{what}: {name}", lambda e: e.agg(coll, p) and None)

def main():
    a = argparse.ArgumentParser(); a.add_argument("mongodb"); a.add_argument("kalkidb"); a.add_argument("--steps", type=int, default=1500); a.add_argument("--seed", type=int, default=1); a.add_argument("--out", default="/tmp/lockstep.jsonl"); a = a.parse_args()
    db = f"erp{a.seed}"; p = Pair([a.mongodb, a.kalkidb], a.seed, a.out, db)
    for e in p.e: e.client.drop_database(db)
    p.both("setup", lambda e: setup.schema(e.db)); p.both("master data", setup.master); p.both("opening stock", modules.open_books)
    import random
    r = random.Random(a.seed); fs, ws = zip(*modules.DAILY); closed = 0
    for n in range(a.steps):
        today = T0 + dt.timedelta(hours=n * 24 * 150 / a.steps); f = r.choices(fs, ws)[0]
        for e in p.e: e.today, e.lane = today, n % LANES
        p.both(f.__name__, lambda e: e.txn(f, e))
        if n % 100 == 99: p.both("check", lambda e: e.txn(check, e))
        if today.month - 1 > closed: per = PERIODS[closed]; closed += 1; p.both("close", lambda e: e.txn(modules.close, e, per))
        if n % 500 == 499: p.reports("report")
    p.reports("last report", 2); p.dump("dump")
    for e, n in zip(p.e, ("MongoDB", "KalkiDB")): print(n, dict(e.stats.most_common(12)), "broken rules:", e.txn(check, e))
    print(f"seed {a.seed}: {p.n:,} replies compared; differences: {dict(p.kinds) or 'none'}")
    slow = sorted(p.time.items(), key=lambda x: -x[1][2] / x[1][1])[:6]; print("slowest beside MongoDB:", {k: f"{v[2] / v[0] * 1000:.1f} ms, MongoDB {v[1] / v[0] * 1000:.1f}" for k, v in slow})
    sys.exit(bool(p.kinds))
if __name__ == "__main__": main()
