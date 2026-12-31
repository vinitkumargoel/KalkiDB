"""How fast the supplier's work is on each server. One server runs at a time, on cores 0 and 1 and with 4 GB (a cgroup, so root is needed); the clients have cores 2 and 3.
Same readings, indexes and write concern (w: majority, j: true) for both.
usage: bench.py <kalkidb binary> [--rounds 3] [--customers 1000] [--seconds 6] [--out bench.json]"""
import argparse, json, multiprocessing as mp, os, random, shutil, signal, statistics, subprocess, sys, time
from decimal import Decimal
import pymongo
from base import OPT, D, UTC, Decimal128, dt
from billing import *
from servers import ours, start
import servers
ap = argparse.ArgumentParser(); ap.add_argument("binary"); ap.add_argument("--rounds", type=int, default=3); ap.add_argument("--customers", type=int, default=1000); ap.add_argument("--seconds", type=float, default=6); ap.add_argument("--memory", type=int, default=4 << 30); ap.add_argument("--out", default="bench.json")
PORT, PATH, GROUP = 27521, "/tmp/electricity-bench", "/sys/fs/cgroup/memory/electricity"
FIRST, DAYS, MONTH, NOW = dt.datetime(2026, 9, 29, tzinfo=UTC), 36, "2026-10", dt.datetime(2026, 11, 2, tzinfo=UTC)
A, B = dt.datetime(2026, 10, 1, tzinfo=UTC), dt.datetime(2026, 11, 1, tzinfo=UTC); L = None


def connect(): return pymongo.MongoClient(f"mongodb://127.0.0.1:{PORT}/?replicaSet=rs&w=majority&journal=true").get_database("bench", codec_options=OPT)


def load(part, parts, n, solar, q):
    """The readings, meter day by meter day in the order of time, as they come in, 1,000 in a batch."""
    os.sched_setaffinity(0, {2, 3}); d = connect(); r = random.Random(part); lat = []; batch = []; count = 0
    prices = [D(Decimal(i).scaleb(-3)) for i in range(1, 1400)]
    def send():
        nonlocal batch, count
        t = time.perf_counter(); d.readings.insert_many(batch, ordered=False); lat.append(time.perf_counter() - t); count += len(batch); batch = []
    for h in range(0, DAYS * 4):      # six hours of all meters of this part
        for c in range(part, n, parts):
            for k in range(12):
                t = FIRST + dt.timedelta(hours=6 * h, minutes=30 * k); batch.append({"t": t, "m": {"meter": f"M{c}", "ch": "import"}, "kwh": r.choice(prices), "q": "A", "v": 1})
                if c in solar and 8 <= t.hour <= 17: batch.append({"t": t, "m": {"meter": f"M{c}", "ch": "export"}, "kwh": r.choice(prices), "q": "A", "v": 1})
            if len(batch) >= 1000: send()
    if batch: send()
    q.put((lat, count))


def ops(n):
    day = lambda r: A + dt.timedelta(days=r.randrange(30)); W = {"m.ch": "import"}
    rep = reports(A, B, "Europe/Berlin")
    def new_reading(d, r, i): d.readings.insert_one({"t": NOW + dt.timedelta(milliseconds=r.randrange(10**9)), "m": {"meter": f"M{r.randrange(n)}", "ch": "import"}, "kwh": D("0.5"), "q": "A", "v": 1})
    def curve(d, r, i): a = day(r); list(d.readings.find({"m.meter": f"M{r.randrange(n)}", "m.ch": "import", "t": {"$gte": a, "$lt": a + dt.timedelta(days=1)}}, {"_id": 0, "t": 1, "kwh": 1}).sort("t", 1))
    def pays(d, r, i): c = r.randrange(n); x = d.invoices.find_one({"customer": c, "period": MONTH, "status": {"$ne": "cancelled"}}, {"number": 1}); pay(d, x["number"], Decimal("1.25"), f"b{os.getpid()}-{i}", NOW)
    def one_day(d, r, i): a = day(r); list(d.readings.aggregate(outages(d, a, a + dt.timedelta(days=1))))
    agg = lambda name: lambda d, r, i: list(d[rep[name][0]].aggregate(rep[name][1], allowDiskUse=True))
    all_ = [      # name, clients, what it does
        ("insert one late reading", 8, new_reading), ("newest reading of a meter", 8, lambda d, r, i: d.readings.find_one({"m.meter": f"M{r.randrange(n)}", "m.ch": "import"}, sort=[("t", -1)])),
        ("load curve of a meter, one day", 8, curve), ("invoice by number", 8, lambda d, r, i: d.invoices.find_one({"number": f"R{r.randrange(n):04d}-001"})),
        ("roll-up of a customer's month", 2, lambda d, r, i: rollup(d, r.randrange(n // 2) * 2 + (os.getpid() % 2), MONTH)), ("bill worked out, not stored", 2, lambda d, r, i: list(d.intervals.aggregate(bill_lines(r.randrange(n), MONTH)))),
        ("bill again (transaction)", 2, lambda d, r, i: bill(d, r.randrange(n), MONTH, NOW, "again")), ("payment (transaction)", 8, pays),
        ("correct a reading", 2, lambda d, r, i: correct(d, f"M{r.randrange(n)}", day(r) + dt.timedelta(minutes=30 * r.randrange(48)), "0.75", NOW + dt.timedelta(microseconds=1000 * (i * 1000 + os.getpid() % 1000)))),
        ("open bills, 50 by due date", 8, lambda d, r, i: list(d.invoices.find({"status": {"$in": ["draft", "issued"]}}, {"lines": 0}).sort([("due", 1), ("_id", 1)]).limit(50))),
        ("outages of one day, all meters", 1, one_day), ("report: load curve of all, a month", 1, agg("load curve")), ("report: peak half hour of each day", 1, agg("peak half hour of each day")), ("report: import less export by hour", 1, agg("net of the sun")),
        ("report: rolling day by meter", 1, agg("rolling day by meter")), ("report: money (facets)", 1, agg("money")), ("report: books (balance and rank)", 1, agg("books")),
        ("delete the oldest six hours of readings", 1, lambda d, r, i: d.readings.delete_many({"t": {"$lt": FIRST + dt.timedelta(hours=6 * (i + 1))}}))]
    writes = ("insert", "bill again", "payment", "correct", "roll-up", "delete")      # last, for the faster server would else have more to read afterwards
    return sorted(all_, key=lambda x: x[0].startswith(writes))


def worker(*a):
    try: work(*a)
    except BaseException: import traceback; traceback.print_exc(); a[4].put(([1e9], 1e9)); raise


def work(k, me, n, seconds, q, go):
    os.sched_setaffinity(0, {2, 3}); d = connect(); f = ops(n)[k][2]; r = random.Random(me * 77 + k); lat = []; d.client.admin.command("ping"); go.wait(); end = time.perf_counter() + seconds; i = 0
    while (t := time.perf_counter()) < end and not (ops_limit.get(k) and i >= ops_limit[k]): f(d, r, i); lat.append(time.perf_counter() - t); i += 1
    q.put((lat, time.perf_counter() - (end - seconds)))


ops_limit = {}
def run(k, clients, n, seconds):
    q, go = mp.Queue(), mp.Event(); ps = [mp.Process(target=worker, args=(k, m, n, seconds, q, go)) for m in range(clients)]; [p.start() for p in ps]; time.sleep(.4); go.set(); out = [q.get() for _ in ps]; [p.join() for p in ps]
    return figures([x for l, _ in out for x in l], sum(len(l) / t for l, t in out))


def figures(lat, rate): lat.sort(); return {"per_second": rate, "median_ms": statistics.median(lat) * 1000, "p99_ms": lat[min(len(lat) - 1, int(len(lat) * .99))] * 1000, "n": len(lat)}


def memory(pid):
    s = open(f"/proc/{pid}/status").read(); g = lambda k: int(s.split(k + ":")[1].split()[0]) / 1024
    return {"own_mb": g("RssAnon"), "with_files_mb": g("VmRSS")}


def disk(): return sum(os.stat(os.path.join(p, f)).st_blocks * 512 for p, _, fs in os.walk(PATH) for f in fs) / 1e6


def one(which, o):
    shutil.rmtree(PATH, ignore_errors=True); os.makedirs(GROUP, exist_ok=True); open(f"{GROUP}/memory.limit_in_bytes", "w").write(str(o.memory))
    program = ours("mongodb" if which == "MongoDB" else o.binary); popen = subprocess.Popen
    def limited(*a, **k): return popen(*a, **k, preexec_fn=lambda: (open(f"{GROUP}/tasks", "w").write(str(os.getpid())), os.sched_setaffinity(0, {0, 1})))
    servers.subprocess.Popen = limited
    try: p = start("s", PORT, program, PATH, [] if which == "MongoDB" else ["--dashboard", "off"])
    finally: servers.subprocess.Popen = popen
    out = {}; db = connect(); r = random.Random(4); n = o.customers; schema(db); cs, ms, ks, grid = customers(r, n)
    for name, docs in (("customers", cs), ("meters", ms), ("contracts", ks), ("grid", grid), ("tariffs", tariffs())): db[name].insert_many(docs)
    solar = {c["_id"] for c in cs if c["solar"]}; q = mp.Queue(); t = time.perf_counter(); ps = [mp.Process(target=load, args=(i, 4, n, solar, q)) for i in range(4)]; [x.start() for x in ps]; got = [q.get() for _ in ps]; [x.join() for x in ps]; took = time.perf_counter() - t
    lat = [x for l, _ in got for x in l]; out["readings"] = sum(c for _, c in got); out["ops"] = {"insert readings, 1,000 at a time": figures(lat, len(lat) / took)}
    out["memory after load"] = memory(p.pid); time.sleep(5); out["disk after load, MB"] = disk()
    ps = [mp.Process(target=prepare, args=(i, 4, n)) for i in range(4)]; t = time.perf_counter(); [x.start() for x in ps]; [x.join() for x in ps]; out["bill run of all customers, s"] = time.perf_counter() - t
    for k, (name, clients, _) in enumerate(ops(n)):
        if "delete" in name: ops_limit[k] = 4
        out["ops"][name] = run(k, clients, n, o.seconds); out["ops"][name]["clients"] = clients
    out["memory at the end"] = memory(p.pid); p.send_signal(signal.SIGTERM); p.wait(); out["disk after a stop, MB"] = disk()
    return out


def prepare(part, parts, n):
    os.sched_setaffinity(0, {2, 3}); d = connect()
    for c in range(part, n, parts): rollup(d, c, MONTH); bill(d, c, MONTH, NOW)


if __name__ == "__main__":
    o = ap.parse_args(); res = {"MongoDB": [], "KalkiDB": []}
    for i in range(o.rounds):
        for which in (("MongoDB", "KalkiDB") if i % 2 == 0 else ("KalkiDB", "MongoDB")):
            t = time.time(); res[which].append(one(which, o)); json.dump(res, open(o.out, "w"), indent=1); print(which, "round", i + 1, f"{time.time() - t:.0f} s", flush=True)
    med = lambda which, f: statistics.median(f(x) for x in res[which])
    print("| Operation | Clients | MongoDB: per second | median ms | p99 ms | KalkiDB: per second | median ms | p99 ms | KalkiDB is |\n| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | --- |")
    for name in res["KalkiDB"][0]["ops"]:
        v = {w: [med(w, lambda x: x["ops"][name][k]) for k in ("per_second", "median_ms", "p99_ms")] for w in res}; x = v["KalkiDB"][0] / v["MongoDB"][0]; f = lambda y: f"{y:,.0f}" if y >= 100 else f"{y:.3g}"
        print(f"| {name} | {res['KalkiDB'][0]['ops'][name].get('clients', 4)} | " + " | ".join(f(y) for w in ("MongoDB", "KalkiDB") for y in v[w]) + " | " + ("as fast" if .95 < x < 1.05 else f"{x:.1f} times as fast" if x >= 1 else f"{(1 / x - 1) * 100:.0f}% slower" if x > .5 else f"{1 / x:.1f} times slower") + " |")
    for k in ("bill run of all customers, s", "disk after load, MB", "disk after a stop, MB"): print(k, *(f"{w} {med(w, lambda x: x[k]):,.1f}" for w in res))
    for k in ("memory after load", "memory at the end"): print(k, *(f"{w} own {med(w, lambda x: x[k]['own_mb']):,.0f} MB, with files {med(w, lambda x: x[k]['with_files_mb']):,.0f} MB;" for w in res))
    print("readings", res["KalkiDB"][0]["readings"])
