#!/usr/bin/env python3
"""A few weeks of the airline, the same on both servers, step by step; every reply and all data at the end are compared.
    python3 run.py --seed 1 --steps 1500 [--start 2026-03-20] [--plain]"""
import argparse, sys, random
from both import Both
from app import *
from reports import reports, names, check
import servers

def pick_pax(e, r, k=None):
    out = []
    for i in range(k or r.choice([1, 1, 1, 2, 2, 3, 4, 6])):
        t = "ADT" if i == 0 else r.choice(["ADT", "CHD", "INF"]); m = r.randrange(120)
        out.append({"name": {"last": r.choice(NAMES), "first": r.choice(["Ana", "Bo", "Zoë", "zoe", "Li"])}, "type": t, **({"member": Int64(10_000_000 + m)} if r.random() < .6 else {}), **({"needs": r.choice([["WCHR"], ["VGML", "PETC"], None])} if r.random() < .2 else {})})
    return out

def step(b, r):
    e = b.e[0]; live = lambda **q: list(e.flights.find({"status": {"$in": ["open", "delayed"]}, "dep": {"$gt": e.now, "$lt": e.now + dt.timedelta(days=6)}, **q}, {"_id": 1, "from": 1, "to": 1, "date": 1, "no": 1, "cabins": 1}).sort([("dep", 1), ("_id", 1)]).limit(150))
    pnrs = [x["_id"] for x in e.bookings.find({"status": {"$in": ["held", "ticketed"]}}, {"_id": 1}).sort("_id", -1).limit(200)]
    x = r.random(); date = (e.now + dt.timedelta(days=r.randrange(0, 5))).strftime("%Y-%m-%d"); a, z = r.sample([q[0] for q in AIRPORTS], 2)
    if x < .10: fr, to, _ = r.choice(ROUTES); b("direct", lambda e: e.direct(fr, to, date, r0, cab)) if (r0 := r.randrange(1, 5)) and (cab := r.choice("YYWJ")) else 0
    elif x < .16: k = r.randrange(1, 4); b("connections", lambda e: e.connections(a, z, date, k))
    elif x < .46:
        fs = live()
        if fs:
            hot = fs[:12] if r.random() < .6 else fs; f = r.choice(hot); legs = [f]
            while r.random() < .45 and len(legs) < 3:
                n = [y for y in live(**{"from": legs[-1]["to"]}) if y["date"] >= legs[-1]["date"]]
                if not n: break
                legs.append(r.choice(n[:6]))
            legs = [(y["_id"], r.choice("YMKXKXMYJDWP" if len(y["cabins"]) > 2 else "YMKX")) for y in legs]; pax = pick_pax(e, r); p, _ = b("hold", lambda e: e.hold(legs, pax, r1)) if (r1 := r.choice([3, 24, 48])) else 0
            if r.random() < .8: b("ticket", lambda e: e.ticket(p, "key" + p)); 
            if r.random() < .2: b("ticket again", lambda e: e.ticket(p, "key" + p))
    elif x < .60 and pnrs:
        p = r.choice(pnrs); bk = e.bookings.find_one({"_id": p}); g = r.choice(bk["segs"]); i, row, l = r.randrange(len(bk["pax"])), r.randrange(1, 15), r.choice("ACDFGK"); b("seat", lambda e: e.seat(p, g["f"], i, row, l))
    elif x < .64: 
        fs = live(); 
        if fs: f = r.choice(fs)["_id"]; k = r.randrange(1, 4); b("together", lambda e: e.together(f, "Y", k)); b("picture", lambda e: e.picture(f))
    elif x < .70 and pnrs: p = r.choice(pnrs); only = r.choice([None, None, [1], [2], [1, 3]]); b("cancel", lambda e: e.cancel(p, only))
    elif x < .75 and pnrs:
        bk = e.bookings.find_one({"_id": r.choice(pnrs)}); g = r.choice(bk["segs"]); alt = live(**{"from": g["from"], "to": g["to"]})
        if alt: f = r.choice(alt)["_id"]; fc = r.choice("YMK"); b("rebook", lambda e: e.rebook(bk["_id"], g["n"], f, fc)); b("wait", lambda e: e.wait(bk["_id"], g["n"], f, fc, i)) if (i := r.randrange(5)) else 0
    elif x < .77 and (fs := live()): f = r.choice(fs[:30])["_id"]; b("cancel flight", lambda e: e.cancel_flight(f))
    elif x < .80 and (fs := live()): f = r.choice(fs[:30])["_id"]; m = r.choice([20, 45, 90, 200, 600]); b("delay", lambda e: e.delay(f, m)); b("missed", lambda e: e.missed(f))
    elif x < .82 and (fs := live()): f = r.choice(fs)["_id"]; p = r.choice(list(PLANES)); b("swap aircraft", lambda e: e.swap(f, p))
    elif x < .84 and (fs := live()): f = r.choice(fs)["_id"]; b("clear waitlist", lambda e: e.clear_waitlist(f))
    elif x < .85: n = f"KA{r.randrange(100, 170)}"; h, m = r.randrange(24), r.choice([0, 15, 30]); b("new times", lambda e: e.retime(n, h, m))
    elif x < .88: m = Int64(10_000_000 + r.randrange(120)); k = r.choice([500, 3000, 12000]); ref = f"ref{r.randrange(300)}"; b("redeem", lambda e: e.redeem(m, k, ref))
    elif x < .91: m = Int64(10_000_000 + r.randrange(120)); b("statement", lambda e: e.statement(m))
    elif x < .93: n = r.choice(NAMES); b("names", lambda e: names(e, n, f)) if (f := r.choice(["ana", "ZOE"])) else 0
    elif x < .95: k = r.randrange(4); b("reach", lambda e: e.reach(a, k)); b("nearby", lambda e: e.nearby(a, 3000))
    else:
        h = r.choice([1, 3, 6, 12]); now = e.now + dt.timedelta(hours=h)
        def tick(e): e.now = now; return True
        b("time", tick); b("expire", lambda e: e.expire())
        for f in [y["_id"] for y in e.flights.find({"status": {"$in": ["open", "delayed"]}, "dep": {"$lte": now}}, {"_id": 1}).sort([("dep", 1), ("_id", 1)])]: b("depart", lambda e: e.depart(f))
        if r.random() < .3: b("tiers", lambda e: e.tiers()); b("lapse", lambda e: e.lapse())

def main():
    p = argparse.ArgumentParser(); p.add_argument("--seed", type=int, default=1); p.add_argument("--steps", type=int, default=1500); p.add_argument("--start", default="2026-03-20"); p.add_argument("--days", type=int, default=24); p.add_argument("--plain", action="store_true", help="without transactions"); p.add_argument("--keep", action="store_true"); a = p.parse_args()
    uris, own = servers.pair(); r = random.Random(a.seed); start = dt.datetime.fromisoformat(a.start).replace(tzinfo=UTC); name = f"airline{a.seed}"
    b = Both(uris, lambda c: Airline(c, name, a.seed, not a.plain, start))
    try:
        b("setup", lambda e: e.setup()); print("flights", b("publish", lambda e: e.publish(start, a.days)))
        for i in range(a.steps):
            step(b, r)
            if i % 250 == 249:
                for what, coll, pipe in reports(b.e[0]): b("report: " + what, lambda e: list(e.db[coll].aggregate(pipe)))
                print(i + 1, b.n, sum(b.kinds.values()), b.e[0].now, [len(check(e)) for e in b.e], flush=True)
        for _ in range(4):
            def later(e): e.now += dt.timedelta(days=40); return e.lapse()
            b("lapse", later)
        b.data(name)
        for e in b.e:
            for x in [] if a.plain else check(e)[:8]: print("BROKEN RULE", e.client.address[1], x)
        for k, (n, x, y) in sorted(b.time.items(), key=lambda t: -t[1][2])[:14]: print(f"  {k:34} {n:5} times, MongoDB {x / n * 1000:8.2f} ms, KalkiDB {y / n * 1000:8.2f} ms")
        return b.end()
    finally:
        if not a.keep:
            for s in own: s.close()
if __name__ == "__main__": sys.exit(main())
