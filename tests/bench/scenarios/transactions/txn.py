"""One round of one server: txn.py <results.jsonl> <round> kalkidb|mongodb [seconds per case]     ONLY=name,name limits the cases.
Both servers run in the same Docker image (mongo:9.0.9) with the same limits, on CPUs 0-1; the load generator has CPUs 2-3."""
import json, os, random, shutil, subprocess, sys, threading, time
import pymongo
from bson import Int64
out, rnd, name = sys.argv[1], int(sys.argv[2]), sys.argv[3]; secs = sys.argv[4] if len(sys.argv) > 4 else "3"
here = os.path.dirname(os.path.abspath(__file__)); port, N, START, MEM = 27700, 100_000, 1000, "8g"
d = f"{here}/data-{name}"; box = f"txn-{name}"
def sh(*a, **k): return subprocess.run(a, check=True, capture_output=True, text=True, **k).stdout
subprocess.run(["docker", "rm", "-f", box], capture_output=True)
shutil.rmtree(d, ignore_errors=True); os.makedirs(d)
cmd = {"kalkidb": ["/b/kalkidb", "--port", str(port), "--dbpath", "/d", "--threads", "2", "--replSet", "rs0", "--dashboard", "off"],
       "mongodb": ["mongod", "--port", str(port), "--dbpath", "/d", "--bind_ip", "127.0.0.1", "--replSet", "rs0"]}[name]
sh("docker", "run", "-d", "--name", box, "--user", "0", "--network", "host", "--cpuset-cpus", "0,1", "--memory", MEM, "--memory-swap", MEM, "--security-opt", "seccomp=unconfined",
   "-v", f"{here}:/b:ro", "-v", f"{d}:/d", "--entrypoint", cmd[0], "mongo:9.0.9", *cmd[1:])
def pid(): return int(sh("docker", "inspect", "-f", "{{.State.Pid}}", box))
def cpu(): f = open(f"/proc/{P}/stat").read().rsplit(")", 1)[1].split(); return (int(f[11]) + int(f[12])) / 100
def stolen(): return int(open("/proc/stat").readline().split()[8]) / 100
def own(): return next(int(l.split()[1]) for l in open(f"/proc/{P}/status") if l.startswith("RssAnon")) // 1024
def flushes():
    f = open("/sys/block/vda/stat").read().split(); return int(f[15]) if len(f) > 15 else 0

def case(kind, size, conns, hot, wc, retry): return dict(kind=kind, size=size, clients=conns, hot=hot, wc=wc, retry=retry)
def cases():
    for wc in ("majority", "w1"):
        for c in (1, 4, 16, 64, 128): yield case("updates", 2, c, 0, wc, "now")
        for s in (10, 100): yield case("updates", s, 16, 0, wc, "now")
        yield case("batch", 100, 16, 0, wc, "now")
        yield case("transfer", 2, 64, 0, wc, "now")
        for h in (1000, 100, 10, 2): yield case("updates", 2, 64, h, wc, "now")
    for h in (100, 10, 2): yield case("updates", 2, 64, h, "majority", "driver")
    yield case("updates", 10, 64, 1000, "majority", "now")
def label(c): return "-".join(str(c[k]) for k in ("kind", "size", "clients", "hot", "wc", "retry"))

def audit():
    """Not timed: how often each durability asks the disk, and whether readers with a snapshot ever see a total that is off while 64 clients move money."""
    def load(*a): r = subprocess.run(["taskset", "-c", "2,3", here + "/txn", str(port), *map(str, a)], capture_output=True, text=True); assert r.returncode == 0, r.stderr; return json.loads(r.stdout)
    changes = 0
    for wc in ("majority", "w1"):
        t = subprocess.Popen(["strace", "-f", "-c", "-e", "trace=fdatasync,fsync,sync_file_range,pwritev2,msync,io_uring_enter", "-p", str(P)], stderr=subprocess.PIPE, text=True); time.sleep(2)
        x = load("updates", 2, 1, 1, 3, N, 0, wc, "now"); t.send_signal(2); e = t.communicate()[1]; changes += x["all"] * 2
        print(name, wc, "1 client:", x["all"], "commits while traced;", [l.split()[3:4] + l.split()[-1:] for l in e.splitlines() if l.strip()[:1].isdigit()], flush=True)
    seen, stop = [], threading.Event()
    def reader():
        with m.start_session() as s:
            while not stop.is_set():
                with s.start_transaction(read_concern=pymongo.read_concern.ReadConcern("snapshot")):
                    a = sum(d["balance"] for d in db.accounts.find({"_id": {"$lt": 500}}, {"balance": 1}, session=s))
                    b = next(db.accounts.aggregate([{"$match": {"_id": {"$gte": 500}}}, {"$group": {"_id": None, "b": {"$sum": "$balance"}}}], session=s))["b"]
                seen.append(a + b)
    ts = [threading.Thread(target=reader) for _ in range(2)]; [t.start() for t in ts]
    x = load("updates", 2, 64, 2, 8, N, 1000, "majority", "now"); stop.set(); [t.join() for t in ts]; changes += x["all"] * 2
    t = next(db.accounts.aggregate([{"$group": {"_id": None, "b": {"$sum": "$balance"}, "c": {"$sum": "$changes"}}}]))
    print(name, "snapshot readers:", len(seen), "sums during", x["all"], "commits,", sum(v != N * START for v in seen), "wrong; at the end", "CORRECT" if t["b"] == N * START and t["c"] == changes else "WRONG", flush=True)

def readers():
    """Two pymongo clients on CPUs 2-3 add up all accounts in snapshot transactions, first alone, then beside 64 clients that move money among 1,000 accounts."""
    os.sched_setaffinity(0, {2, 3}); changes = 0; res = dict(round=rnd, server=name)
    def load(): r = subprocess.run([here + "/txn", str(port), "updates", "2", "64", "2", "5", str(N), "1000", "majority", "now"], capture_output=True, text=True); assert r.returncode == 0, r.stderr; return json.loads(r.stdout)
    def total(s, sums, lat):
        t = time.time()
        with s.start_transaction(read_concern=pymongo.read_concern.ReadConcern("snapshot")):
            a = sum(d["balance"] for d in db.accounts.find({"_id": {"$lt": 500}}, {"balance": 1}, session=s))
            b = next(db.accounts.aggregate([{"$match": {"_id": {"$gte": 500}}}, {"$group": {"_id": None, "b": {"$sum": "$balance"}}}], session=s))["b"]
        lat.append(time.time() - t); sums.append(a + b)
    for phase in ("readers_alone", "writers_alone", "both"):
        sums, lat, stop = [], [], threading.Event()
        def go():
            with m.start_session() as s:
                while not stop.is_set(): total(s, sums, lat)
        ts = [threading.Thread(target=go) for _ in range(2)] if phase != "writers_alone" else []; t0 = time.time(); [t.start() for t in ts]
        if phase == "readers_alone": time.sleep(5); x = None
        else: x = load(); changes += x["all"] * 2
        stop.set(); el = time.time() - t0; [t.join() for t in ts]; lat.sort()
        res[phase] = dict(sums_s=round(len(sums) / el, 1), sum_p50_ms=round(lat[len(lat) // 2] * 1000, 1) if lat else None, sums=len(sums), wrong=sum(v != N * START for v in sums), commits_s=x and x["commits_s"], commit_p99_ms=x and x["p99_us"] / 1000)
    t = next(db.accounts.aggregate([{"$group": {"_id": None, "b": {"$sum": "$balance"}, "c": {"$sum": "$changes"}}}]))
    res["correct"] = t["b"] == N * START and t["c"] == changes; open(out, "a").write(json.dumps(res) + "\n"); print(json.dumps(res), flush=True)

try:
    for _ in range(300):
        try: m = pymongo.MongoClient("127.0.0.1", port, directConnection=True, serverSelectionTimeoutMS=500); m.admin.command("ping"); break
        except pymongo.errors.PyMongoError: time.sleep(.1)
    m = pymongo.MongoClient("127.0.0.1", port, directConnection=True)
    m.admin.command("replSetInitiate", {"_id": "rs0", "members": [{"_id": 0, "host": f"127.0.0.1:{port}"}]})
    while not m.admin.command("hello").get("isWritablePrimary"): time.sleep(.1)
    m.close(); m = pymongo.MongoClient("127.0.0.1", port, directConnection=True)   # connections made before the set existed know of no sessions
    P = pid(); db = m.bench
    pad = "".join(random.Random(1).choice("abcdefghijklmnopqrstuvwxyz") for _ in range(160))
    db.create_collection("ledger")
    for lo in range(0, N, 5000): db.accounts.insert_many([{"_id": i, "owner": f"user{i:012}", "balance": Int64(START), "changes": Int64(0), "note": pad} for i in range(lo, lo + 5000)])
    m.admin.command("fsync")
    todo = list(cases()); random.Random(rnd).shuffle(todo)   # the same order for both servers in a round
    if os.environ.get("ONLY"): todo = [c for c in todo if label(c) in os.environ["ONLY"].split(",")]
    changes = ledger = 0
    if os.environ.get("READERS"): readers(); sys.exit()
    if os.environ.get("AUDIT"): audit(); sys.exit()
    for c in todo:
        c0, s0, f0 = cpu(), stolen(), flushes()
        r = subprocess.run(["taskset", "-c", "2,3", here + "/txn", str(port), c["kind"], str(c["size"]), str(c["clients"]), "2", secs, str(N), str(c["hot"]), c["wc"], c["retry"]], capture_output=True, text=True, timeout=180)
        if r.returncode: print(rnd, name, label(c), "FAILED", r.stderr[-300:], flush=True); open(out, "a").write(json.dumps(dict(round=rnd, server=name, **c, failed=r.stderr[-300:])) + "\n"); sys.exit(1)
        x = json.loads(r.stdout); x["cpu"], x["stolen"], x["flushes"], x["own_mb"] = round(cpu() - c0, 2), round(stolen() - s0, 2), flushes() - f0, own()
        changes += x["all"] * c["size"]; ledger += x["all"] if c["kind"] == "transfer" else 0
        t = next(db.accounts.aggregate([{"$group": {"_id": None, "b": {"$sum": "$balance"}, "c": {"$sum": "$changes"}, "n": {"$sum": 1}}}]))
        x["correct"] = t["b"] == N * START and t["c"] == changes and t["n"] == N and db.ledger.count_documents({}) == ledger
        open(out, "a").write(json.dumps(dict(round=rnd, server=name, **c, **x)) + "\n")
        print(rnd, name, label(c), x["commits_s"], "p50", x["p50_us"], "p99", x["p99_us"], "conflicts", x["conflicts"], "cpu", x["cpu"], "flushes", x["flushes"], "stolen", x["stolen"], "CORRECT" if x["correct"] else f"WRONG {t} expected {changes}", flush=True)
finally:
    log = subprocess.run(["docker", "logs", "--tail", "5", box], capture_output=True, text=True); open(f"{here}/{name}-{rnd}.log", "w").write(log.stdout + log.stderr)
    subprocess.run(["docker", "stop", "-t", "60", box], capture_output=True); subprocess.run(["docker", "rm", "-f", box], capture_output=True)
