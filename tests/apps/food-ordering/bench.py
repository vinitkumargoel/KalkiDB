"""The same operations from nine languages on both databases, one database at a time.
usage: bench.py run <round> [--langs go,rust] [--scale 1]     (writes results/bench-<round>.jsonl)     |  bench.py table
Each server is a replica set of one member with its default settings (writes are confirmed when they are on the disk), pinned to cores 0 and 1; clients have
cores 2 and 3 and 8 connections. Data: 200,000 orders with two more indexes, the same on both. Every round begins with empty servers; odd rounds begin with MongoDB."""
import argparse, collections, datetime as dt, json, os, statistics, subprocess, sys, time
from bson import Decimal128
from pymongo import MongoClient

HERE = os.path.dirname(os.path.abspath(__file__))
RES = os.environ.get("RESULTS", f"{HERE}/results")
LANGS = "python,node,go,java,csharp,php,ruby,rust,c"
OPS = ["insert", "find by id", "recent orders", "update", "find and modify", "transaction", "bulk insert 500", "report"]
os.environ.setdefault("SERVER_CPUS", "0,1")
D = os.environ.get("DATA", "/tmp/food")
sh = lambda *a: subprocess.run([f"{HERE}/servers.sh", *a], stdout=open("/dev/null", "w"), stderr=subprocess.STDOUT, check=False)


def server_pid(db):
    port = (27201 if db == "kalki" else 27301) + int(os.environ.get("OFF", 0))
    return [int(x) for x in subprocess.run(["pgrep", "-f", f"port {port} "], capture_output=True, text=True).stdout.split()][0]


def memory(db):
    s = open(f"/proc/{server_pid(db)}/status").read()
    g = lambda k: int(next(l for l in s.split("\n") if l.startswith(k)).split()[1]) / 1024
    return {"rss": g("VmRSS"), "peak": g("VmHWM"), "anon": g("RssAnon"), "disk": int(subprocess.run(["du", "-sm", f"{D}/{db}1"], capture_output=True, text=True).stdout.split()[0])}


def seed(uri):
    c = MongoClient(uri)
    db, base = c.bench, dt.datetime(2026, 1, 1, tzinfo=dt.timezone.utc)
    m = lambda x: Decimal128(f"{x // 100}.{x % 100:02d}")
    t = time.time()
    for a in range(0, 200000, 2000):
        db.orders.insert_many([{"_id": f"o{i}", "restaurant": i % 200, "customer": i * 7 % 5000, "status": ["placed", "cooking", "sent", "done"][i % 4], "placedAt": base + dt.timedelta(seconds=i), "total": m(1000 + i % 5000),
                                "lines": [{"item": i % 977, "qty": 1 + i % 3, "price": m(995)}, {"item": i % 499, "qty": 1, "price": m(450)}], "note": "n" * 100, "history": []} for i in range(a, a + 2000)], ordered=False)
    s = time.time() - t
    t = time.time()
    db.orders.create_index([("customer", 1), ("placedAt", -1)])
    db.orders.create_index([("restaurant", 1), ("status", 1)])
    x = time.time() - t
    db.counters.insert_many([{"_id": i, "n": 0} for i in range(1000)])
    db.accounts.insert_many([{"_id": f"{k}{i}", "balance": m(0)} for k, n in (("c", 5000), ("r", 1000)) for i in range(n)])
    return s, x


def run(o):
    out = open(f"{RES}/bench-{o.round}.jsonl", "w")
    say = lambda **k: print(json.dumps(k), file=out, flush=True)
    dbs = ["mongo", "kalki"] if o.round % 2 else ["kalki", "mongo"]
    for db in dbs:
        for x in ("mongo", "kalki"):
            sh("stop", x)
        sh("wipe", db)
        sh("start", db)
        uri = subprocess.run([f"{HERE}/servers.sh", "uri", db], capture_output=True, text=True).stdout.strip()
        ins, ix = seed(uri)
        time.sleep(3)
        say(db=db, what="seeded", insert_secs=ins, index_secs=ix, **memory(db))
        for l in o.langs.split(","):
            r = subprocess.run(["taskset", "-c", "2,3", f"{HERE}/run.sh", l, "bench", uri, "8", str(o.scale)], capture_output=True, text=True, env={**os.environ, "RUN": str(o.round)}, timeout=280)
            rows = [json.loads(x) for x in r.stdout.splitlines() if x.startswith("{")]
            if len(rows) != len(OPS):
                print(db, l, "failed", r.stderr[-500:])
            for x in rows:
                say(db=db, lang=l, **x)
        time.sleep(3)
        say(db=db, what="after", **memory(db))
        sh("stop", db)


def table():
    got, mem = collections.defaultdict(list), collections.defaultdict(list)
    n = 0
    for f in sorted(os.listdir(RES)):
        if f.startswith("bench-"):
            n += 1
            for x in map(json.loads, open(f"{RES}/{f}")):
                if "op" in x:
                    got[x["op"], x["lang"], x["db"]].append((x["n"] / x["secs"], x["p50"], x["p99"]))
                else:
                    for k in x.keys() - {"db", "what"}:
                        mem[x["what"], k, x["db"]].append(x[k])
    mid = lambda k: [statistics.median(v) for v in zip(*got[k])]
    f = lambda v: f"{v:,.0f}" if v >= 100 else f"{v:.1f}" if v >= 10 else f"{v:.2f}"
    print(f"Medians of {n} rounds.\n\n| Operation (all languages) | KalkiDB ops/s | MongoDB ops/s | KalkiDB p50 / p99 ms | MongoDB p50 / p99 ms | KalkiDB is |\n| --- | ---: | ---: | ---: | ---: | ---: |")
    gm = lambda xs: statistics.geometric_mean(xs)
    rows = []
    for op in OPS:
        ls = [l for l in LANGS.split(",") if got[op, l, "kalki"] and got[op, l, "mongo"]]
        k, m = [mid((op, l, "kalki")) for l in ls], [mid((op, l, "mongo")) for l in ls]
        a, b = [gm([x[i] for x in k]) for i in range(3)], [gm([x[i] for x in m]) for i in range(3)]
        r = a[0] / b[0]
        print(f"| {op} | {f(a[0])} | {f(b[0])} | {f(a[1])} / {f(a[2])} | {f(b[1])} / {f(b[2])} | {f'{r:.1f}× faster' if r >= 1 else f'{1 / r:.1f}× slower'} |")
        for l, x, y in zip(ls, k, m):
            r = x[0] / y[0]
            spread = max(max(v[0] for v in got[op, l, d]) / min(v[0] for v in got[op, l, d]) for d in ("kalki", "mongo"))
            rows.append(f"| {op} | {l} | {f(x[0])} | {f(y[0])} | {f(x[1])} / {f(x[2])} | {f(y[1])} / {f(y[2])} | {f'{r:.1f}× faster' if r >= 1 else f'{1 / r:.1f}× slower'} | {spread:.1f} |")
    print("\n| Memory and disk | KalkiDB | MongoDB |\n| --- | ---: | ---: |")
    for w, k, t in (("seeded", "insert_secs", "Loading 200,000 orders, s"), ("seeded", "index_secs", "Building two indexes, s"), ("seeded", "rss", "Memory after loading, MB"), ("seeded", "disk", "Disk after loading, MB"), ("after", "rss", "Memory after the round, MB"), ("after", "anon", "of it not files the system may drop, MB"), ("after", "peak", "Highest memory, MB"), ("after", "disk", "Disk after the round, MB")):
        print(f"| {t} | {f(statistics.median(mem[w, k, 'kalki']))} | {f(statistics.median(mem[w, k, 'mongo']))} |")
    print("\n| Operation | Language | KalkiDB ops/s | MongoDB ops/s | KalkiDB p50 / p99 ms | MongoDB p50 / p99 ms | KalkiDB is | Fastest round / slowest |\n| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |")
    print("\n".join(rows))


p = argparse.ArgumentParser(usage=__doc__)
p.add_argument("what"); p.add_argument("round", type=int, nargs="?"); p.add_argument("--langs", default=LANGS); p.add_argument("--scale", type=float, default=1)
o = p.parse_args()
os.makedirs(RES, exist_ok=True)
table() if o.what == "table" else run(o)
