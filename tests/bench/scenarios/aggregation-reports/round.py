"""round.py <out.jsonl> <round> <kalkidb|mongodb> [app] [report] [crowd] [writes]: one round of one server, each part on freshly loaded data."""
import bson, json, multiprocessing as M, os, pickle, random, statistics, subprocess, sys, threading, time
import pymongo; from bson.raw_bson import RawBSONDocument
import shop
out, rnd, server = sys.argv[1], int(sys.argv[2]), sys.argv[3]; parts = sys.argv[4:] or ["app", "report", "crowd", "writes"]
ROOT = "/home/user/b"; PORT = 27700; MEM = os.environ.get("MEM", "8g"); NAME = "bench-" + server; DIR = f"{ROOT}/data/{server}"
sh = lambda *a: subprocess.run(a, check=True, capture_output=True, text=True).stdout.strip()
def client(): return pymongo.MongoClient("127.0.0.1", PORT, directConnection=True, serverSelectionTimeoutMS=60000)
def rec(part, **k): open(out, "a").write(json.dumps({"round": rnd, "server": server, "part": part, "at": time.strftime("%FT%TZ", time.gmtime()), **k}) + "\n")
def stolen(): return int(open("/proc/stat").readline().split()[8]) / 100
def up():
    subprocess.run(["docker", "rm", "-f", NAME], capture_output=True)
    subprocess.run(["docker", "run", "--rm", "-v", f"{ROOT}/data:/d", "--entrypoint", "rm", "mongo:9.0.9", "-rf", "/d/" + server], check=True); os.makedirs(DIR)
    a = ["docker", "run", "-d", "--name", NAME, "--network", "host", "--cpuset-cpus", "0,1", "--memory", MEM, "--memory-swap", MEM, "--ulimit", "nofile=20000:20000", "-v", f"{DIR}:/data/db"]
    if server == "kalkidb": a += ["-v", f"{ROOT}/kalkidb:/kalkidb:ro", "--entrypoint", "/kalkidb", "mongo:9.0.9", "--dbpath", "/data/db", "--port", str(PORT), "--dashboard", "off"]
    else: a += ["--user", "0", "--entrypoint", "mongod", "mongo:9.0.9", "--dbpath", "/data/db", "--port", str(PORT), "--bind_ip", "127.0.0.1"]
    sh(*a); return ready()
def ready():
    while True:
        try: c = client(); c.admin.command("ping"); return c
        except pymongo.errors.PyMongoError: time.sleep(.02)
def again():
    """A new start with an empty cache of the server's own, and the files in the system's cache."""
    sh("docker", "stop", "-t", "120", NAME); subprocess.run(f"find {DIR} -type f -exec cat {{}} + > /dev/null", shell=True, check=True)
    sh("docker", "start", NAME); c = ready(); time.sleep(1); return c
def mem():
    p = sh("docker", "inspect", "-f", "{{.State.Pid}}", NAME); return next(int(l.split()[1]) // 1024 for l in open(f"/proc/{p}/status") if l.startswith("RssAnon"))
def load(indexes):
    c = up(); db = c.shop; t = time.time()
    for name in ("products", "customers", "orders"):
        batch = []
        for raw in bson.decode_file_iter(open(f"{ROOT}/data/{name}.bson", "rb"), bson.CodecOptions(RawBSONDocument)):
            batch.append(raw)
            if len(batch) == 5000: db[name].insert_many(batch, ordered=False); batch = []
        if batch: db[name].insert_many(batch, ordered=False)
    a = time.time(); [db.orders.create_index(i) for i in indexes]; rec("load", indexes=len(indexes), load_s=round(a - t, 2), index_s=round(time.time() - a, 2), mem=mem()); return c
def ms(f): a = time.perf_counter(); r = f(); return (time.perf_counter() - a) * 1000, r
def answers(db, label):
    with open(f"{ROOT}/answers/{label}-{server}-{rnd}.pkl", "wb") as f: pickle.dump({q: shop.answer(db, q) for q in shop.REPORTS}, f)
def explain(db, q):
    try: return db.command({"explain": {"aggregate": "orders", "pipeline": [s for s in shop.REPORTS[q][1] if "$merge" not in s], "cursor": {}}, "verbosity": "queryPlanner"})
    except Exception as e: return str(e)
def singles(part, indexes):
    load(indexes); 
    for q in shop.REPORTS:
        c = again(); db = c.shop; s0 = stolen(); l = [ms(lambda: shop.run(db, q))[0]]; end = time.time() + 2
        while len(l) < 5 or time.time() < end and len(l) < 2000: l.append(ms(lambda: shop.run(db, q))[0])
        rec(part, q=q, first=l[0], second=l[1], third=l[2], steady=statistics.median(l[2:]), fastest=min(l), slowest_steady=max(l[2:]), runs=len(l), stolen=round(stolen() - s0, 2), mem=mem(), plan=json.loads(json.dumps(explain(db, q), default=str)) if rnd == 1 else None); c.close()
        print(rnd, server, part, f"{q:45s} first {l[0]:9.2f}  second {l[1]:9.2f}  then {statistics.median(l[2:]):9.2f}  mem {mem()}", flush=True)
    # a morning's reports: every one once after a start, then all again, twice
    c = again(); db = c.shop; passes = [ms(lambda: [shop.run(db, q) for q in shop.REPORTS])[0] for _ in range(4)]; rec(part + "-pass", passes=passes, mem=mem()); print(rnd, server, part, "all reports, passes", [round(x) for x in passes], flush=True)
    answers(db, part); return c
CROWD = ["Orders and revenue by status", "Revenue by month, two years", "Revenue by country and channel", "Revenue by day, last 30 days", "Average order by payment, delivered only", "Key figures, four conditions", "20 largest orders of one country", "Top 10 products, with names", "Revenue by category, last 30 days", "Whole dashboard in one $facet"]
def viewer(i, end, q):
    os.sched_setaffinity(0, [2, 3]); db = client().shop; l = []; k = i
    while time.time() < end: k += 1; r = CROWD[k % len(CROWD)]; l.append((r, ms(lambda: shop.run(db, r))[0]))
    q.put(l)
def crowd(c):
    for _ in range(3): [shop.run(c.shop, q) for q in CROWD]
    for people in (1, 8, 32):
        q = M.Queue(); t = time.time(); ps = [M.Process(target=viewer, args=(i, t + 20, q)) for i in range(people)]; [p.start() for p in ps]; l = sum((q.get() for _ in ps), []); [p.join() for p in ps]; secs = time.time() - t
        v = sorted(x for _, x in l); rec("crowd", people=people, reports_s=len(l) / secs, p50=statistics.median(v), p95=v[int(len(v) * .95)], worst=v[-1], n=len(l)); print(rnd, server, "crowd", people, "reports/s", round(len(l) / secs, 1), "p95", round(v[int(len(v) * .95)], 1), flush=True)
LIVE = CROWD + ["Top 10 customers, with names", "20 largest orders"]; W = 4
def writer(w, first, count, rate, t0, q):
    """Writes on a timetable; the time of each counts from when it was due, so that waiting is not hidden."""
    os.sched_setaffinity(0, [3]); db = client().shop; db.command("ping"); ops = [shop.write(random.Random(w * 10**8 + i), w, W, i) for i in range(first, first + count)]; late, own = [], []
    if time.time() > t0: t0 = time.time()
    for i, op in enumerate(ops):
        due = t0 + i / rate; d = due - time.time()
        if d > 0: time.sleep(d)
        a = time.time()
        if op[0] == "i": db.orders.insert_one(op[1])
        else: assert db.orders.update_one({"_id": op[1]}, op[2]).matched_count == 1
        b = time.time(); late.append((b - due) * 1000); own.append((b - a) * 1000)
    q.put((t0, time.time(), late, own))
def writes(c):
    os.sched_setaffinity(0, [2]); db = c.shop
    for _ in range(3): [shop.run(db, q) for q in LIVE]
    def loop(until):
        l = {q: [] for q in LIVE}
        while until(): 
            for q in LIVE: l[q].append(ms(lambda: shop.run(db, q))[0])
            if len(l[LIVE[0]]) > 5000: break
        return {q: {"p50": statistics.median(v), "min": min(v), "max": max(v), "n": len(v)} for q, v in l.items()}
    e = time.time() + 15; rec("live", rate=0, reports=True, ms=loop(lambda: time.time() < e)); done = 0
    for rate, secs in ((1000, 20), (5000, 15)):
        for reports in (False, True):
            each = rate * secs // W; q = M.Queue(); t0 = time.time() + 4 + each / 2500; ps = [M.Process(target=writer, args=(w, done, each, rate / W, t0, q)) for w in range(W)]; done += each; [p.start() for p in ps]; time.sleep(max(0, t0 - time.time()))
            got = []; th = threading.Thread(target=lambda: got.extend(q.get() for _ in ps)); th.start(); r = loop(th.is_alive) if reports else None; th.join(); [p.join() for p in ps]
            span = max(g[1] for g in got) - min(g[0] for g in got); late = sorted(sum((g[2] for g in got), [])); own = sorted(sum((g[3] for g in got), [])); p = lambda v, x: v[int(len(v) * x)]
            rec("live", rate=rate, reports=reports, done_s=rate * secs / span, late_p50=p(late, .5), late_p99=p(late, .99), late_max=late[-1], write_p50=p(own, .5), write_p99=p(own, .99), write_max=own[-1], ms=r, mem=mem())
            print(rnd, server, "live", rate, reports, "writes/s", round(rate * secs / span), "write p50/p99", round(p(own, .5), 2), round(p(own, .99), 2), {k[:18]: (round(v["p50"], 1), v["n"]) for k, v in (r or {}).items()}, flush=True)
    answers(db, "after-writes")
if __name__ == "__main__":
    os.makedirs(ROOT + "/answers", exist_ok=True); os.sched_setaffinity(0, [2, 3]); c = None
    if "app" in parts: c = singles("app", shop.APP_INDEXES)
    if "crowd" in parts: c = c or load(shop.APP_INDEXES); crowd(c)
    if "writes" in parts: c = c or load(shop.APP_INDEXES); writes(c)
    if "report" in parts: singles("report2", shop.APP_INDEXES + shop.REPORT_INDEXES)
    sh("docker", "stop", "-t", "120", NAME); sh("docker", "rm", NAME)
