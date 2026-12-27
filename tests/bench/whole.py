#!/usr/bin/env python3
"""How long queries about a whole collection take, one after the other over one connection, on a server with CPUs 0-1.
usage: whole.py <results.jsonl> kalkidb <our binary> | mongodb <folder with MongoDB's root file system>   [indexed] [documents]
Each run loads its own server and appends one JSON line: for each query the first time and the median in milliseconds. With "indexed" there
is an index for each query that one can help, with all the fields that it reads. `whole.py <results.jsonl>` alone prints a table of all runs so far."""
import datetime, json, os, random, shutil, socket, statistics, subprocess, sys, tempfile, time
import pymongo

def table(lines):
    runs = {}
    for r in lines:
        for q, (first, ms) in r["ms"].items(): runs.setdefault(q, {}).setdefault(r["server"] + (" indexed" if r["indexed"] else ""), []).append(ms)
    names = ["mongodb", "mongodb indexed", "kalkidb", "kalkidb indexed"]
    print("| Query | " + " | ".join(names) + " | without indexes | against its index |\n|" + " --- |" * 7)
    for q, by in runs.items():
        m = [statistics.median(by[n]) if n in by else float("nan") for n in names]
        print(f"| {q} | " + " | ".join(f"{x:.2f} ms" for x in m) + f" | {m[0] / m[2]:.0f}x | {m[1] / min(m[2:]):.1f}x |")
if len(sys.argv) == 2: table([json.loads(l) for l in open(sys.argv[1])]); sys.exit()

out, server, where = sys.argv[1:4]; indexed = "indexed" in sys.argv; N = next((int(a) for a in sys.argv[4:] if a.isdigit()), 1_000_000)
with socket.socket() as s: s.bind(("127.0.0.1", 0)); port = s.getsockname()[1]
if server == "kalkidb": d = tempfile.mkdtemp(prefix="whole"); cmd = [where, "--dbpath", d, "--dashboard", "off"]
else: d = tempfile.mkdtemp(prefix="whole", dir=where + "/data"); cmd = ["chroot", where, "/usr/bin/mongod", "--dbpath", d[len(where):], "--bind_ip", "127.0.0.1"]
p = subprocess.Popen(["taskset", "-c", "0,1", *cmd, "--port", str(port)], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
os.sched_setaffinity(0, [2, 3])
try:
    c = pymongo.MongoClient("127.0.0.1", port, serverSelectionTimeoutMS=60000); c.admin.command("ping"); t = c.shop.orders
    R = random.Random(1); DAY = datetime.datetime(2020, 1, 1)
    doc = lambda i: {"_id": i, "username": f"user{i}", "email": f"user{i}@example.com", "age": 18 + R.randrange(60), "group": R.randrange(1000), "amount": R.randrange(10_000_000) / 100, "created": DAY + datetime.timedelta(seconds=i * 37),
                     "active": R.random() < 0.5, "address": {"city": f"city{R.randrange(500)}", "zip": str(R.randrange(100000))}, "bio": "x" * 80}
    for a in range(0, N, 10000): t.insert_many([doc(i) for i in range(a, min(N, a + 10000))])
    if indexed:
        for k in ["address.city", "amount", "active,age", "username", "address.city,age,active", "age", "address.city,amount,age", "active,age,group,amount", "created,amount", "active,amount", "group,age,amount"]: t.create_index([(f, 1) for f in k.split(",")])
    else: t.create_index("group")
    agg = lambda *s: lambda: list(t.aggregate(list(s)))
    Q = {
        "count, one of 500 cities": lambda: t.count_documents({"address.city": "city7"}),
        "count, a range of amounts": lambda: t.count_documents({"amount": {"$gte": 50000, "$lt": 60000}}),
        "count, two conditions": lambda: t.count_documents({"active": True, "age": {"$gte": 30, "$lt": 40}}),
        "find a name that isn't there": lambda: t.find_one({"username": "nobody"}),
        "find by three conditions": lambda: list(t.find({"address.city": "city7", "age": 33, "active": True})),
        "count by age": agg({"$group": {"_id": "$age", "n": {"$sum": 1}}}),
        "sum and average by city": agg({"$group": {"_id": "$address.city", "s": {"$sum": "$amount"}, "a": {"$avg": "$age"}}}),
        "total and maximum": agg({"$group": {"_id": None, "s": {"$sum": "$amount"}, "m": {"$max": "$amount"}}}),
        "sums by group of a tenth": agg({"$match": {"active": True, "age": {"$lt": 30}}}, {"$group": {"_id": "$group", "s": {"$sum": "$amount"}}}),
        "revenue with tax by month": agg({"$group": {"_id": {"$dateTrunc": {"date": "$created", "unit": "month"}}, "s": {"$sum": {"$multiply": ["$amount", 1.2]}}}}),
        "highest 10": lambda: list(t.find().sort("amount", -1).limit(10)),
        "highest 10 of a half": lambda: list(t.find({"active": True}).sort("amount", -1).limit(10)),
        "distinct cities": lambda: t.distinct("address.city"),
        "distinct ages of a half": lambda: t.distinct("age", {"active": True}),
        "averages by age of 1,000": lambda: list(t.aggregate([{"$match": {"group": R.randrange(1000)}}, {"$group": {"_id": "$age", "n": {"$sum": 1}, "b": {"$avg": "$amount"}}}])),
    }
    ms = {}
    for q, f in Q.items():
        l = []; e = time.time() + 2
        while time.time() < e or len(l) < 4: a = time.perf_counter(); f(); l.append((time.perf_counter() - a) * 1000)
        ms[q] = l[0], statistics.median(l[len(l) // 2:])
        print(f"{q:32s} first {l[0]:8.2f} ms, then {ms[q][1]:8.3f} ms", flush=True)
    with open(out, "a") as f: f.write(json.dumps({"server": server, "indexed": indexed, "documents": N, "ms": ms}) + "\n")
finally: p.terminate(); p.wait(); shutil.rmtree(d, ignore_errors=True)
