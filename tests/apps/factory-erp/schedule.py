#!/usr/bin/env python3
"""Four clerks with open transactions on the same few lots, step by step in the same random order on both servers: who sees what, who gets a conflict,
who may commit, and what is there afterwards must be alike.

    python3 schedule.py mongodb://127.0.0.1:27101 mongodb://127.0.0.1:27102 --seconds 40 --seed 1
"""
import argparse, random, sys, time
from concurrent.futures import ThreadPoolExecutor
from bson import json_util
from pymongo import MongoClient, UpdateOne, InsertOne, DeleteOne
from base import *
from fuzz import near

N = 24
def main():
    a = argparse.ArgumentParser(); a.add_argument("mongodb"); a.add_argument("kalkidb"); a.add_argument("--seconds", type=float, default=40); a.add_argument("--seed", type=int, default=1); a.add_argument("--out", default="/tmp/schedule.jsonl"); a = a.parse_args()
    r = random.Random(a.seed); cs = [MongoClient(u, directConnection=True) for u in (a.mongodb, a.kalkidb)]; dbs = [c[f"sched{a.seed}"] for c in cs]; pool = ThreadPoolExecutor(2); out = open(a.out, "w"); kinds = Counter(); seen = Counter(); steps = 0
    end = time.time() + a.seconds
    while time.time() < end and sum(kinds.values()) < 25:
        for c, d in zip(cs, dbs):
            c.drop_database(d.name); d.lots.create_index("bin", unique=True, partialFilterExpression={"bin": {"$gt": 0}}); d.lots.create_index([("item", 1), ("qty", 1)]); d.lots.create_index("tags"); d.lots.insert_many([{"_id": i, "item": i % 5, "qty": i, "bin": i + 1, "tags": [i % 3, i % 4]} for i in range(N)])
        ss = [[c.start_session() for _ in range(4)] for c in cs]; log = []; alive = [False] * 4
        def both(f, what):
            nonlocal steps; steps += 1
            def go(k):
                try: return f(dbs[k], ss[k])
                except PyMongoError as x:
                    d = getattr(x, "details", None) or {}; return {"error": getattr(x, "code", None), "labels": sorted(x._error_labels), "write": [w.get("code") for w in d.get("writeErrors", [])]}
            x, y = pool.map(go, (0, 1)); log.append([what, x]); seen[what.split()[0] + (f" {x['error']}" if isinstance(x, dict) and "error" in x else "")] += 1
            if not near(x, y): kinds[what.split()[0]] += 1; out.write(json_util.dumps({"what": what, "kind": f"seed {a.seed} step {steps}", "command": {"before": [str(l)[:160] for l in log[-14:]]}, "mongodb": x, "kalkidb": y}) + "\n"); out.flush(); return x, False
            return x, True
        for _ in range(r.randrange(20, 70)):
            k = r.randrange(5); t = k < 4; i, j, q = r.randrange(N + 4), r.randrange(N), r.randrange(1, 40); up = r.random() < .2
            if t and not alive[k]:
                lvl = r.choice(["snapshot", "majority", "local"]); [s[k].start_transaction(ReadConcern(lvl)) for s in ss]; alive[k] = True; log.append([f"begin {k} {lvl}"])
            if t and r.random() < .13:
                c = r.random() < .7; _, ok = both(lambda d, s: (s[k].commit_transaction() if c else s[k].abort_transaction()), f"{'commit' if c else 'abort'} {k}"); alive[k] = False
                if not ok: break
                continue
            S = lambda s: {"session": s[k]} if t else {}
            w = r.randrange(13); W = {} if t else {"maxTimeMS": 120}; res = lambda x: [x["n"], x.get("nModified"), x.get("upserted"), [e["code"] for e in x.get("writeErrors", [])]]
            def upd(q_, u, multi=False, **o): return lambda d, s: res(d.command("update", "lots", updates=[{"q": q_, "u": u, "multi": multi, **o}], **S(s), **W))
            what, f = [
                lambda: (f"inc {i}", upd({"_id": i}, {"$inc": {"qty": q}}, upsert=up)), lambda: (f"bin {i} to {j}", upd({"_id": i}, {"$set": {"bin": j}})), lambda: (f"moveitem {q % 5}", upd({"item": q % 5, "qty": {"$gt": q}}, {"$inc": {"qty": -1}, "$set": {"tags": [q % 7]}}, True)),
                lambda: (f"delete {i}", lambda d, s: d.command("delete", "lots", deletes=[{"q": {"_id": i}, "limit": 1}], **S(s), **W)["n"]), lambda: (f"insert {i} bin {j}", lambda d, s: (lambda x: [x["n"], [e["code"] for e in x.get("writeErrors", [])]])(d.command("insert", "lots", documents=[{"_id": i, "item": q % 5, "qty": q, "bin": j, "tags": []}], **S(s), **W))),
                lambda: ("find by item", lambda d, s: list(d.lots.find({"item": q % 5}, **S(s)).sort([("qty", 1), ("_id", 1)]))), lambda: ("all", lambda d, s: list(d.lots.find({}, **S(s)).sort("_id", 1))), lambda: ("tags", lambda d, s: sorted(x["_id"] for x in d.lots.find({"tags": q % 4}, **S(s)))),
                lambda: ("sum", lambda d, s: list(d.lots.aggregate([{"$group": {"_id": "$item", "q": {"$sum": "$qty"}, "n": {"$sum": 1}}}, {"$sort": {"_id": 1}}], **S(s)))), lambda: (f"take from {q % 5}", lambda d, s: d.command("findAndModify", "lots", query={"item": q % 5, "qty": {"$gte": 5}}, sort={"qty": -1, "_id": 1}, update={"$inc": {"qty": -5}}, new=True, **S(s), **W)["value"]),
                lambda: (f"upsertbin {j}", upd({"bin": j}, {"$set": {"item": 9}, "$setOnInsert": {"_id": 100 + q}}, upsert=True)), lambda: (f"nochange {j}", upd({"_id": j}, {"$min": {"qty": 10 ** 6}})), lambda: (f"replace {j}", upd({"_id": j}, {"item": 1, "qty": q, "bin": j + 1}))][w]()
            x, ok = both(f, f"{what} by {k if t else 'plain'}")
            if t and isinstance(x, dict) and "error" in x: [s[k].abort_transaction() for s in ss if s[k].in_transaction]; alive[k] = False
            if not ok: break
        for s in ss: [y.end_session() for y in s]
        time.sleep(0); both(lambda d, s: list(d.lots.find({}).sort("_id", 1)), "after all")
    print(f"seed {a.seed}: {steps:,} steps; differences: {dict(kinds) or 'none'}; seen: {dict(seen.most_common(40))}"); sys.exit(bool(kinds))
if __name__ == "__main__": main()
