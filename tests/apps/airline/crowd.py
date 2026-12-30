#!/usr/bin/env python3
"""Many agents sell the same few flights at once on one server, while flights are cancelled, delayed and moved, and the server is killed.
    python3 crowd.py kalkidb|mongodb [--seconds 40] [--clients 12] [--kills 3]
Checks: no seat sold twice, no class over its limit, seats = bookings, miles = ledger, nothing confirmed is lost, in snapshots during the run as well as at the end.
A copy made from the change stream, which goes on after each kill, must equal the collection."""
import argparse, multiprocessing as mp, random, sys, threading, time
from collections import Counter
from pymongo import MongoClient
from pymongo.errors import PyMongoError
from both import raw
from app import *
from reports import check
from run import pick_pax
import servers
START = day(2026, 3, 28)

def agent(uri, i, until, q):
    e = Airline(MongoClient(uri, retryWrites=True, serverSelectionTimeoutMS=20000), "crowd", i, True, START); r = random.Random(i); e.id = lambda k, n=[0]: (n.__setitem__(0, n[0] + 1), f"{k}{i:02}{n[0]:05}")[1]
    told, c = {}, Counter(); hot = [f["_id"] for f in e.flights.find({"dep": {"$gt": START}}, {"_id": 1}).sort([("dep", 1), ("_id", 1)]).limit(60)]; mine = []
    while time.time() < until:
        x = r.random(); t0 = time.perf_counter(); what = "?"
        try:
            if x < .45 or not mine:
                what = "hold"; legs = [(f, r.choice("YMKX")) for f in r.sample(hot, r.choice([1, 1, 2]))]; p = e.hold(legs, pick_pax(e, r))
                if p.startswith("P"):
                    mine.append(p); told[p] = "held"; t = e.ticket(p, "k" + p)
                    if t != "Refuse": told[p] = "ticketed"
            elif x < .62: what = "seat"; p = r.choice(mine); b = e.bookings.find_one({"_id": p}); e.seat(p, r.choice(b["segs"])["f"], r.randrange(len(b["pax"])), r.randrange(1, 14), r.choice("ACDF"))
            elif x < .74: what = "cancel"; p = r.choice(mine); told[p] = "?"; e.cancel(p, r.choice([None, [1]]))
            elif x < .86: what = "rebook"; e.rebook(r.choice(mine), 1, r.choice(hot), r.choice("YMK"), r.random() < .5)
            elif x < .88: what = "delay"; e.delay(r.choice(hot), 10)
            elif x < .89: what = "swap"; e.swap(r.choice(hot), "B789")
            elif x < .895: what = "cancel flight"; told = {p: "?" for p in told}; e.cancel_flight(r.choice(hot[20:]))
            elif x < .90 and i == 0: what = "depart"; e.depart(r.choice(hot[:20]))
            elif x < .95: what = "redeem"; e.redeem(Int64(10_000_000 + r.randrange(120)), 500, f"r{i}-{c['redeem']}")
            else: what = "search"; a, b, _ = r.choice(ROUTES); e.connections(a, b, "2026-03-29")
            c[what] += 1
        except PyMongoError as x: c[f"{what}: {type(x).__name__} {getattr(x, 'code', '')}"] += 1; time.sleep(.05)
    q.put((told, c))
def auditor(uri, until, q):
    e = Airline(MongoClient(uri, serverSelectionTimeoutMS=20000), "crowd", 99, True, START); n, bad = 0, []
    while time.time() < until:
        try:
            with e.client.start_session(snapshot=True) as s: bad += check(e, s)[:3]; n += 1
        except PyMongoError: time.sleep(.1)
    q.put((n, bad))
def follow(uri, q, stop):
    c = MongoClient(uri, tz_aware=True, serverSelectionTimeoutMS=20000).crowd.bookings; copy, token, n = {}, None, 0
    started = False
    while True:
        try:
            with c.watch(full_document_before_change="whenAvailable", **({"resume_after": token} if token else {}), max_await_time_ms=200) as w:
                if not started: started = True; q.put("open")
                while True:
                    x = w.try_next(); token = w.resume_token
                    if x is None:
                        if stop.is_set(): q.put((n, copy)); return
                        continue
                    n += 1; k = x["documentKey"]["_id"]
                    if x["operationType"] in ("insert", "replace"): copy[k] = x["fullDocument"]
                    elif x["operationType"] == "update":
                        d = copy[k]; u = x["updateDescription"]
                        if x.get("fullDocumentBeforeChange") is not None and raw(x["fullDocumentBeforeChange"]) != raw(d): q.put((n, f"before image of {k} is not what the copy has")); return
                        for a in u["truncatedArrays"]: del walk(d, a["field"])[a["newSize"]:]
                        for p, v in u["updatedFields"].items(): put(d, p.split("."), v)
                        for p in u["removedFields"]: put(d, p.split("."), None, True)
                    else: copy.pop(k)
        except PyMongoError: time.sleep(.1)
def walk(d, p):
    for k in p.split("."): d = d[int(k)] if isinstance(d, list) else d[k]
    return d
def put(d, p, v, gone=False):
    for k in p[:-1]: d = d[int(k)] if isinstance(d, list) else d[k]
    k = p[-1]
    if isinstance(d, list): d.append(v) if int(k) == len(d) else d.__setitem__(int(k), v)
    elif gone: d.pop(k)
    else: d[k] = v

def main():
    p = argparse.ArgumentParser(); p.add_argument("server"); p.add_argument("--seconds", type=float, default=40); p.add_argument("--clients", type=int, default=12); p.add_argument("--kills", type=int, default=3); a = p.parse_args()
    s = servers.Server(a.server); e = Airline(MongoClient(s.uri, tz_aware=True), "crowd", 1, True, START); e.setup(); e.publish(START, 6); q, fq, aq, stop = mp.Queue(), mp.Queue(), mp.Queue(), mp.Event(); until = time.time() + a.seconds
    f = mp.Process(target=follow, args=(s.uri, fq, stop)); f.start(); fq.get(); time.sleep(.3)
    ps = [mp.Process(target=agent, args=(s.uri, i, until, q)) for i in range(a.clients)]; au = mp.Process(target=auditor, args=(s.uri, until, aq)); [x.start() for x in ps + [au]]
    for _ in range(a.kills): time.sleep(a.seconds / (a.kills + 1)); s.kill(); s.start()
    told, c = {}, Counter()
    for _ in ps: t, k = q.get(); told.update(t); c.update(k)
    audits, bad = aq.get(); time.sleep(1); stop.set(); n, copy = fq.get(); f.join()
    print(a.server, dict(c.most_common()), f"\n{audits} audits in snapshots, {n} change events")
    bad += check(e); have = {b["_id"]: b for b in e.bookings.find()}
    bad += [(k, v, "but", have.get(k, {}).get("status")) for k, v in told.items() if k not in have or v == "ticketed" and have[k]["status"] not in ("ticketed", "flown", "cancelled") or v == "ticketed" and have[k]["status"] == "cancelled" and c["cancel flight"] == 0]
    bad += [("stream", copy)] if isinstance(copy, str) else [("stream", k) for k in have.keys() | copy.keys() if k not in have or k not in copy or raw(have[k]) != raw(copy[k])]
    bad += [("over the limit", x["_id"]) for x in e.flights.aggregate([{"$unwind": "$cabins"}, {"$match": {"$expr": {"$gt": [{"$add": ["$cabins.sold", "$cabins.held"]}, {"$add": ["$cabins.auth", 2]}]}}}])]
    v = e.db.command("validate", "bookings", full=True)["valid"] and e.db.command("validate", "flights", full=True)["valid"]
    print("valid" if v else "NOT VALID", len(have), "bookings;", len(bad), "broken rules", *bad[:8], sep="\n  "); s.close(); return bool(bad) or not v
if __name__ == "__main__": sys.exit(main())
