#!/usr/bin/env python3
"""Many users change the stock ledger at once, in transactions of which a third are undone, while reports run. Then all pause, and each report is
asked for in a transaction (which reads documents), with an index, and as usual (which may read columns): all must say the same.

    python3 selfcheck.py mongodb://127.0.0.1:27102 --seconds 50 --seed 1 [--crash "command"]
"""
import argparse, multiprocessing as mp, random, subprocess, sys, time
from bson import json_util
import setup
from base import *
from fuzz import Gen, history, near

def writer(uri, db, seed, go, idle, stop):
    e = Erp(uri, db, seed); g = Gen(seed); r = g.r; n = 0
    while not stop.is_set():
        if not go.is_set(): idle.release(); go.wait(); continue
        def body():
            nonlocal n
            for _ in range(r.randrange(1, 6)):
                k = r.randrange(6)
                if k < 3: f, u = g.write(); e.db.moves.update_many({"$and": [f, {"n": {"$gte": (z := r.randrange(1000)), "$lt": z + 40}}]}, u, session=e.s)
                elif k == 3: ds = list(e.db.moves.find({"n": r.randrange(1000)}, session=e.s).sort("_id", 1).limit(20)); n += 1; e.db.moves.insert_many([{**d, "_id": f"W{seed}-{n}-{i}", "n": r.randrange(1000)} for i, d in enumerate(ds)] or [{"_id": f"W{seed}-{n}"}], session=e.s)
                elif k == 4: e.db.moves.delete_many({"n": r.randrange(1000), "kind": "scrap"}, session=e.s)
                else: e.db.moves.find_one_and_update({"n": r.randrange(1000)}, {"$set": {"kind": r.choice(["ship", "new"]), "extra": "y" * r.randrange(600)}}, sort=[("_id", 1)], session=e.s)
            if r.random() < 0.33: raise Refused("changed their mind")
        try:
            if r.random() < 0.7: e.txn(body, tries=3)
            else: body()
        except Refused: pass
        except PyMongoError as x:
            if isinstance(x, ConnectionFailure) or getattr(x, "code", 0) in (11600, 91, 112, 251, 11000, 14, None): time.sleep(0.1)
            else: print("writer:", str(x)[:300], flush=True)

def reader(uri, db, seed, go, idle, stop):
    e = Erp(uri, db, seed); g = Gen(seed)
    while not stop.is_set():
        if not go.is_set(): idle.release(); go.wait(); continue
        c, p = g.report()
        try:
            for _ in range(3): list(e.db[c].aggregate(p))
        except ConnectionFailure: time.sleep(0.1)
        except PyMongoError as x:
            if x.code not in (11600, 91): print("reader:", str(x)[:300], str(p)[:500], flush=True)

def main():
    a = argparse.ArgumentParser(); a.add_argument("uri"); a.add_argument("--seconds", type=float, default=50); a.add_argument("--seed", type=int, default=1); a.add_argument("--rows", type=int, default=30000); a.add_argument("--crash"); a.add_argument("--out", default="/tmp/self.jsonl"); a = a.parse_args()
    db = f"self{a.seed}"; e = Erp(a.uri, db, 7); e.client.drop_database(db); setup.schema(e.db); setup.master(e); history(e, a.rows)
    go, stop, idle = mp.Event(), mp.Event(), mp.Semaphore(0); go.set(); ps = [mp.Process(target=f, args=(a.uri, db, a.seed * 100 + i, go, idle, stop), daemon=True) for i, f in enumerate([writer] * 4 + [reader] * 2)]
    for p in ps: p.start()
    g = Gen(a.seed); end = time.time() + a.seconds; bad = asked = rounds = 0; out = open(a.out, "w")
    while time.time() < end:
        time.sleep(3); rounds += 1; go.clear()
        for _ in ps: idle.acquire(timeout=60)
        if a.crash and rounds % 3 == 0: subprocess.run(a.crash, shell=True, check=True); time.sleep(1)
        for _ in range(35):
            c, p = g.report(); asked += 1
            if "$setWindowFields" in p[1]: continue      # copies share a time, so their order is not given
            def way(k):
                try:
                    if k == "txn":
                        with e.client.start_session() as s, s.start_transaction(): return list(e.db[c].aggregate(p, session=s))
                    for _ in range(3 if k == "usual" else 1): z = list(e.db[c].aggregate(p, **({"hint": {"$natural": 1}} if k == "scan" else {})))
                    return z
                except PyMongoError as x: return f"error {getattr(x, 'code', None)}"
            t, u, s = way("txn"), way("usual"), way("scan")
            for k, v in (("usual", u), ("scan", s)):
                if (t != v) if isinstance(t, str) or isinstance(v, str) else not near(t, v): bad += 1; out.write(json_util.dumps({"what": f"round {rounds} {k}", "kind": "rows", "command": {"pipeline": p, "aggregate": c}, "mongodb": t, "kalkidb": v}) + "\n"); out.flush()
        v = e.db.command("validate", "moves", full=True)
        if not v["valid"]: bad += 1; print("validate:", v["errors"])
        go.set()
    stop.set(); go.set(); [p.join(5) for p in ps]
    print(f"seed {a.seed}: {rounds} rounds, {asked} reports in three ways over {e.db.moves.estimated_document_count():,} rows: {bad or 'no'} differences"); sys.exit(bool(bad))
if __name__ == "__main__": main()
