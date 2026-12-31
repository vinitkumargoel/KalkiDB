#!/usr/bin/env python3
"""How fast the airline is on each server. One server runs at a time, on cores and memory of its own (needs root, for control groups).
    python3 bench.py [--rounds 3] [--seconds 3] [--clients 8] [--out bench.json]     operations: per second, median and 99th percentile
    python3 bench.py --reports                                                       each report, one after the other"""
import argparse, json, multiprocessing as mp, os, random, statistics, subprocess, sys, time
from pymongo import MongoClient
from app import *
from reports import reports, names
import servers
START = day(2026, 3, 20); PAX = [f"{a}{b}" for a in "BCDFGHKLMNPRST" for b in ["aker", "ent", "ilva", "olsen", "ones", "ishra", "ang", "üller"]]

def cgroup(name, cores, mb):
    """Limits as a container would have them. Returns the words that start a program in there."""
    v2 = os.path.exists("/sys/fs/cgroup/cgroup.controllers"); d = {}
    for c, f, v in (("cpuset", "cpuset.cpus", cores), ("memory", "memory.max" if v2 else "memory.limit_in_bytes", str(mb << 20))):
        p = d[c] = f"/sys/fs/cgroup/{name}" if v2 else f"/sys/fs/cgroup/{c}/{name}"; os.makedirs(p, exist_ok=True)
        if c == "cpuset" and not v2: open(f"{p}/cpuset.mems", "w").write("0")
        open(f"{p}/{f}", "w").write(v)
    return ["sh", "-c", "".join(f"echo $$ > {p}/cgroup.procs; " for p in sorted(set(d.values()))) + 'exec "$@"', "sh"]
def memory(pid):
    m = dict(l.split(":", 1) for l in open(f"/proc/{pid}/smaps_rollup").read().splitlines()[1:]); kb = lambda k: int(m[k].split()[0]) / 1024
    return {"all": kb("Rss"), "own": kb("Anonymous") + kb("Swap")}
def folder(p): return sum(os.stat(os.path.join(a, f)).st_blocks * 512 for a, _, fs in os.walk(p) for f in fs if os.path.exists(os.path.join(a, f))) / 1e6

def big(e, n):
    """n bookings and twice as many entries of miles, the same for both."""
    r = random.Random(7)
    fl = list(e.flights.find({}, {"from": 1, "to": 1, "dep": 1, "arr": 1, "buckets.fc": 1, "buckets.price": 1, "cabins.c": 1}).sort("_id", 1)); by = {}
    for x in fl: by.setdefault(x["from"], []).append(x)
    sold, bs, ls, miles, ps = {}, [], [], {}, []
    for i in range(n):
        legs = [r.choice(fl)]
        if r.random() < .4: legs.append(r.choice(by[legs[0]["to"]]))
        st = "ticketed" if r.random() < .9 else "cancelled"; pax = [{"name": {"last": r.choice(PAX) + r.choice(["", "", "-Smith", "son"]) + (f" {r.randrange(400)}"), "first": r.choice(["Ana", "Bo", "Zoë", "Li"])}, "type": "ADT", **({"member": Int64(10_000_000 + r.randrange(5000))} if r.random() < .5 else {})} for _ in range(r.choice([1, 1, 2, 3]))]; made = START - dt.timedelta(minutes=r.randrange(100000)); segs = []
        for k, g in enumerate(legs):
            c = r.choice([b for b in g["buckets"] if b["fc"] in "YMKX"]); segs.append({"n": k + 1, "f": g["_id"], "fc": c["fc"], "st": "HK" if st == "ticketed" else "XX", "from": g["from"], "to": g["to"], "dep": g["dep"], "arr": g["arr"], "price": c["price"], "seats": {}})
            if st == "ticketed": s = sold.setdefault(g["_id"], {}); s[c["fc"]] = s.get(c["fc"], 0) + len(pax)
        t = dec(sum(s["price"].to_decimal() for s in segs) * len(pax)); bs.append({"_id": f"B{i:07}", "status": st, "pax": pax, "segs": segs, "made": made, "log": [{"at": made, "what": "made"}, {"at": made, "what": "paid", "amt": t}], "v": 2, "paid": t}); ps.append({"_id": f"Y{i:07}", "key": f"y{i}", "pnr": f"B{i:07}", "amt": t, "at": made, "kind": "sale"})
    for i in range(2 * n): m, k = Int64(10_000_000 + r.randrange(5000)), r.randrange(200, 9000); ls.append({"_id": f"l{i:07}", "member": m, "ref": f"l{i}", "kind": "fly", "miles": Int64(k), "left": Int64(k), "at": START - dt.timedelta(minutes=r.randrange(500000)), "expires": START + dt.timedelta(days=r.randrange(1, 700))})
    e.bookings.insert_many(bs); e.payments.insert_many(ps); e.ledger.insert_many(ls); order = [x for x, _, _ in CLASSES]
    e.members.insert_many([{"_id": Int64(10_000_000 + i), "name": {"last": r.choice(PAX), "first": "Li"}, "tier": "Base", "miles": Int64(50000), "home": "JFK", "born": day(1980, 1, 1 + i % 28), "prefs": {"seat": r.choice(["window", "aisle", None])}} for i in range(120, 5000)])
    ops = []
    for x, s in sold.items():
        inc = {"cabins.$[c].sold": sum(s.values())}; af = [{"c.c": "Y"}]
        for j, fc in enumerate("YMKX"): inc[f"buckets.$[b{j}].sold"] = sum(v for k, v in s.items() if order.index(k) <= order.index(fc)); af.append({f"b{j}.fc": fc})
        ops.append(UpdateOne({"_id": x}, {"$inc": inc}, array_filters=af))
    for i in range(0, len(ops), 1000): e.flights.bulk_write(ops[i:i + 1000], ordered=False)

class Ops:
    """The operations that are measured. Each picks its own arguments."""
    def __init__(self, uri, seed, n):
        self.e = e = Airline(MongoClient(uri), "bench", seed, True, START); self.r = random.Random(seed); self.n = n; k = [0]; tag = f"{seed}-{os.getpid()}-{time.time_ns() // 1000000 % 100000000}-"
        def new(kind): k[0] += 1; return f"{kind}{tag}{k[0]}"
        e.id = new; self.f = [x["_id"] for x in e.flights.find({"dep": {"$gt": START}}, {"_id": 1}).sort("_id", 1)]; self.dates = [(START + dt.timedelta(days=i)).strftime("%Y-%m-%d") for i in range(1, 60)]; self.mine = []
    def booking_by_code(self): self.e.bookings.find_one({"_id": f"B{self.r.randrange(self.n):07}"})
    def direct_flights(self): a, b, _ = self.r.choice(ROUTES); self.e.direct(a, b, self.r.choice(self.dates))
    def trips_with_changes(self): a, b = self.r.sample([x[0] for x in AIRPORTS], 2); self.e.connections(a, b, self.r.choice(self.dates))
    def seats_together(self): self.e.together(self.r.choice(self.f), "Y", 3)
    def passengers_of_a_flight(self): list(self.e.bookings.find({"segs": {"$elemMatch": {"f": self.r.choice(self.f), "st": "HK"}}}).sort([("made", 1), ("_id", 1)]))
    def passenger_by_name(self): names(self.e, f"{self.r.choice(PAX).upper()} {self.r.randrange(400)}")
    def miles_statement(self): self.e.statement(Int64(10_000_000 + self.r.randrange(5000)))
    def departures_board(self): t = START + dt.timedelta(hours=self.r.randrange(1200)); list(self.e.db.board.find({"from": self.r.choice(AIRPORTS)[0], "dep": {"$gte": t}}).sort([("dep", 1), ("_id", 1)]).limit(20))
    def missed_connections(self): self.e.missed(self.r.choice(self.f))
    def hold_and_pay(self):
        p = self.e.hold([(self.r.choice(self.f), "Y")], [{"name": {"last": "Test", "first": "T"}, "type": "ADT", "member": Int64(10_000_000)}])
        if p.startswith("P"): self.e.ticket(p, "k" + p); self.mine.append(p)
    def choose_a_seat(self):
        i = self.r.randrange(self.n); b = self.e.bookings.find_one({"_id": f"B{i:07}"}); self.e.seat(b["_id"], b["segs"][0]["f"], 0, self.r.randrange(3, 13), self.r.choice("ACDF"))
    def delay_a_flight(self): self.e.delay(self.r.choice(self.f), self.r.choice([5, -5]))
    def redeem_miles(self): self.e.redeem(Int64(10_000_000 + self.r.randrange(120, 5000)), 100, self.e.id("r"))
    def load_factor_report(self): p = LOAD(self.e); list(self.e.flights.aggregate(p))
    def booking_curve_report(self): p = CURVE(self.e); list(self.e.bookings.aggregate(p))
LOAD = lambda e: next(p for n, _, p in reports(e) if n == "load by route and local month"); CURVE = lambda e: next(p for n, _, p in reports(e) if n == "booking curve")
OPS = [k for k in vars(Ops) if not k.startswith("_")]; HEAVY = {"load_factor_report", "booking_curve_report"}

def client(uri, seed, n, op, go, seconds, q):
    os.sched_setaffinity(0, {2, 3}); o = Ops(uri, seed, n); f = getattr(o, op); t = []; bad = 0
    try: f()
    except Exception: pass
    go.wait(); end = time.perf_counter() + seconds
    while (a := time.perf_counter()) < end:
        try: f()
        except Exception as x:
            if not bad: print(op, repr(x)[:200], file=sys.stderr)
            bad += 1
        t.append(time.perf_counter() - a)
    q.put((t, bad))
def measure(uri, n, op, clients, seconds, seed):
    q, go = mp.Queue(), mp.Barrier(clients); ps = [mp.Process(target=client, args=(uri, seed * 100 + i, n, op, go, seconds, q)) for i in range(clients)]; [p.start() for p in ps]; t, bad = [], 0
    for _ in ps: a, b = q.get(); t += a; bad += b
    [p.join() for p in ps]; t.sort(); return {"per_s": len(t) / max(seconds, sum(t) / clients), "p50": t[len(t) // 2] * 1000, "p99": t[min(len(t) - 1, int(len(t) * .99))] * 1000, "n": len(t), "errors": bad}

def main():
    p = argparse.ArgumentParser(description=__doc__); p.add_argument("--rounds", type=int, default=3); p.add_argument("--seconds", type=float, default=3); p.add_argument("--clients", type=int, default=8); p.add_argument("--bookings", type=int, default=100000); p.add_argument("--days", type=int, default=120); p.add_argument("--mb", type=int, default=4096); p.add_argument("--out", default="/tmp/airline-bench.json"); p.add_argument("--reports", action="store_true"); p.add_argument("--ops", default=""); a = p.parse_args()
    os.sched_setaffinity(0, {2, 3}); s, out, wrap = {}, {}, cgroup("airline", "0-1", a.mb); kinds = ["mongodb", "kalkidb"]
    for k in kinds:   # the data, then a normal stop
        s[k] = servers.Server(k, wrap=wrap); e = Airline(MongoClient(s[k].uri), "bench", 1, True, START); t = time.time(); e.setup(schedules=200); e.publish(START, a.days); big(e, a.bookings); out[k] = {"load_s": time.time() - t, "flights": e.flights.estimated_document_count(), "ops": {}, "reports": {}, "memory": [], "disk": []}; time.sleep(5); out[k]["disk_after_load"] = folder(s[k].home + "/data"); s[k].close(keep=True); print(k, out[k], flush=True)
    for i in range(a.rounds):
        for k in kinds if i % 2 == 0 else kinds[::-1]:
            t = time.time(); s[k].start(); c = MongoClient(s[k].uri); c.bench.bookings.find_one(); e = Airline(MongoClient(s[k].uri), "bench", 1, True, START)
            for coll in ("flights", "bookings", "ledger", "payments", "members"): list(c.bench[coll].aggregate([{"$group": {"_id": None, "n": {"$sum": {"$bsonSize": "$$ROOT"}}}}]))
            if a.reports:
                for name, coll, pipe in reports(e):
                    v = []
                    for _ in range(4): t0 = time.perf_counter(); list(c.bench[coll].aggregate(pipe)); v.append((time.perf_counter() - t0) * 1000)
                    out[k]["reports"].setdefault(name, []).append(statistics.median(v[1:]))
            else:
                for op in a.ops.split(",") if a.ops else OPS:
                    for cl in (1, a.clients): out[k]["ops"].setdefault(op, {}).setdefault(str(cl), []).append(measure(s[k].uri, a.bookings, op, cl, a.seconds * (1 if cl > 1 else .5), i * 10 + cl))
            m = memory(s[k].pid()); time.sleep(2); out[k]["memory"].append(m); out[k]["disk"].append(folder(s[k].home + "/data")); c.close(); s[k].close(keep=True); json.dump(out, open(a.out, "w"), indent=1); print("round", i + 1, k, f"{time.time() - t:.0f} s", m, flush=True)
    show(out); [subprocess.run(["rm", "-rf", s[k].home]) for k in kinds]
def show(out):
    M, K = out["mongodb"], out["kalkidb"]; med = statistics.median
    for name in M["reports"]: x, y = med(M["reports"][name]), med(K["reports"][name]); print(f"{name:44} {x:9.1f} ms {y:9.1f} ms   {x / y:6.2f}x")
    for cl in sorted({c for o in M["ops"].values() for c in o}, key=int):
        print(f"\n| {cl} client{'s' * (cl != '1')} | MongoDB /s | KalkiDB /s | | median ms, MongoDB | KalkiDB | 99% ms, MongoDB | KalkiDB |\n| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |")
        for op in M["ops"]:
            x, y = ({f: med(r[f] for r in o["ops"][op][cl]) for f in ("per_s", "p50", "p99")} for o in (M, K)); g = y["per_s"] / x["per_s"]
            print(f"| {op.replace('_', ' ').capitalize()} | {x['per_s']:,.0f} | {y['per_s']:,.0f} | {'**' * (g < .95)}{g:.2f}x{'**' * (g < .95)} | {x['p50']:.2f} | {y['p50']:.2f} | {x['p99']:.2f} | {y['p99']:.2f} |")
    print(); [print(f"{k}: loaded in {o['load_s']:.0f} s, memory (own / all) {med(m['own'] for m in o['memory']):.0f} / {med(m['all'] for m in o['memory']):.0f} MB, disk {o['disk_after_load']:.0f} MB after loading, {o['disk'][-1]:.0f} MB at the end, errors {sum(r['errors'] for p in o['ops'].values() for c in p.values() for r in c)}") for k, o in out.items()]
if __name__ == "__main__": main()
