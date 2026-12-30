#!/usr/bin/env python3
"""The ERP's reports over years of history, one at a time on each server: middle of several runs, as usual and inside a transaction.

    python3 speed.py mongodb://127.0.0.1:27101 mongodb://127.0.0.1:27102 --rows 200000
"""
import argparse, statistics, time
import modules, setup
from base import *
from checks import check
from fuzz import history
from reports import reports

def main():
    a = argparse.ArgumentParser(); a.add_argument("mongodb"); a.add_argument("kalkidb"); a.add_argument("--rows", type=int, default=200000); a.add_argument("--steps", type=int, default=6000); a.add_argument("--keep", action="store_true"); a = a.parse_args(); es = [Erp(u, "speed", 5) for u in (a.mongodb, a.kalkidb)]
    for e, name in zip(es, ("MongoDB", "KalkiDB")):
        if a.keep: continue
        e.client.drop_database("speed"); setup.schema(e.db); setup.master(e); modules.open_books(e); t = time.time(); r = random.Random(5); fs, ws = zip(*modules.DAILY)
        for n in range(a.steps): e.today = T0 + dt.timedelta(hours=n * 24 * 150 / a.steps); e.lane = n % LANES; e.txn(r.choices(fs, ws)[0], e)
        d = time.time() - t; t = time.time(); history(e, a.rows); print(f"{name}: {a.steps / d:.0f} steps a second by one user; {a.rows * 1.5 / (time.time() - t):.0f} rows of history a second")
    rs = [(n, c, p) for n, c, p, *_ in reports(T0 + dt.timedelta(days=100))] + [("one item's stock ledger, newest 50", "moves", [{"$match": {"item": "RAW007"}}, {"$sort": {"at": -1, "_id": 1}}, {"$limit": 50}]), ("journal by account and month", "journal", [{"$unwind": "$lines"}, {"$group": {"_id": {"a": "$lines.acct", "p": "$period"}, "dr": {"$sum": "$lines.dr"}, "cr": {"$sum": "$lines.cr"}}}, {"$sort": {"_id": 1}}]),
        ("moves by item with std cost", "moves", [{"$group": {"_id": "$item", "q": {"$sum": "$qty"}}}, {"$lookup": {"from": "items", "localField": "_id", "foreignField": "_id", "as": "i"}}, {"$project": {"v": {"$multiply": ["$q", {"$first": "$i.std"}]}}}, {"$sort": {"_id": 1}}]), ("items by period, distinct", "moves", [{"$group": {"_id": {"p": "$period", "i": "$item"}}}, {"$group": {"_id": "$_id.p", "n": {"$sum": 1}}}, {"$sort": {"_id": 1}}]), ("last move of each lot", "moves", [{"$sort": {"at": -1}}, {"$group": {"_id": "$lot", "f": {"$first": "$$ROOT"}}}, {"$count": "n"}]),
        ("last move of each lot by $top", "moves", [{"$group": {"_id": "$lot", "f": {"$top": {"sortBy": {"at": -1}, "output": "$value"}}}}, {"$count": "n"}]), ("moves joined to journal by ref", "moves", [{"$match": {"kind": "ship", "period": {"$gte": "2025-06"}}}, {"$lookup": {"from": "journal", "localField": "ref", "foreignField": "ref", "as": "j"}}, {"$unwind": "$j"}, {"$unwind": "$j.lines"}, {"$group": {"_id": "$j.lines.acct", "v": {"$sum": "$j.lines.dr"}}}, {"$sort": {"_id": 1}}])]
    print(f"{'report, ms':44}{'MongoDB':>9}{'KalkiDB':>9}{'in a transaction':>22}")
    for n, c, p in rs:
        row = []
        for tx in (False, True):
            for e in es:
                ts = []; end = time.time() + 1.2
                while len(ts) < 3 or time.time() < end and len(ts) < 9:
                    if tx and ("$merge" in p[-1] or any("$unionWith" in x for x in p)): ts = [0] * 3; break
                    with e.client.start_session() as s:
                        if tx: s.start_transaction(ReadConcern("snapshot"))
                        t = time.perf_counter()
                        try: list(e.db[c].aggregate(p, session=s))
                        except PyMongoError as x: ts = [float("nan")] * 3; print(n, tx, str(x)[:200]); break
                        ts.append(time.perf_counter() - t)
                        if ts[-1] > 4: ts = [ts[-1]] * 3; break
                row.append(statistics.median(ts) * 1000)
        print(f"{n:44}{row[0]:9.1f}{row[1]:9.1f}{row[2]:13.1f}{row[3]:9.1f}{'   <- slower' if row[1] > 1.3 * row[0] + 1 or row[3] > 1.3 * row[2] + 1 else ''}", flush=True)
if __name__ == "__main__": main()
