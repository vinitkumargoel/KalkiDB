"""KalkiDB and MongoDB on a hard disk: 2 cores and 2 GB each, in the image mongo:9, so that both have the same system around them.
usage: hdd.py <results.jsonl> <round> <kalkidb|mongodb> <KalkiDB binary> <empty folder on the disk to test> [cached|larger|both]
  cached  1 million documents, which fit in memory: import, cold start, reads, and writes that wait for the disk or don't
  larger  16 million documents, 2.5 times the memory: import, index, cold start, scans, reads, and writes to documents that are on the disk
Needs Linux, Docker, root (it empties the system's file cache), 4 cores (the clients get 2 and 3), pip install pymongo, about 10 GB on the disk, and
  cc -O2 -pthread -o load load.c        beside this file: tests/bench/load.c, with its histogram (HB) up to 20 s and its epoll_wait up to 600 s
Use a disk with nothing else on it, and take turns: kalkidb, mongodb, then mongodb, kalkidb, at least three rounds.
"settle" is how long the server's fsync command takes after a run of writes that did not wait: work that the run left for later."""
import json, os, shutil, subprocess as sp, sys, time
import pymongo
out, rnd, name, exe, base = sys.argv[1], int(sys.argv[2]), sys.argv[3], os.path.abspath(sys.argv[4]), os.path.abspath(sys.argv[5]); phases = sys.argv[6] if len(sys.argv) > 6 else "both"
here = os.path.dirname(os.path.abspath(__file__)); P, BOX, data, MEM = 27100, "hdd-bench", f"{base}/data", os.environ.get("MEM", "2g"); QUICK = float(os.environ.get("QUICK", 1)); phase = N = None

def sh(*c, ok=True):
    r = sp.run(c, capture_output=True, text=True); assert r.returncode == 0 or not ok, (c, r.stderr); return r.stdout.strip()
def rec(work, **k):
    line = json.dumps(dict(disk=os.environ.get("DISK", "real"), phase=phase, db=name, round=rnd, work=work, **k)); print(line, flush=True); open(out, "a").write(line + "\n")
def start(work=None):
    """The server with nothing in the system's cache, and the time until it has found a document."""
    sh("docker", "rm", "-f", BOX, ok=False); os.sync(); open("/proc/sys/vm/drop_caches", "w").write("3"); time.sleep(1); t = time.time()
    cmd = ["mongod"] if name == "mongodb" else ["/kalkidb", *os.environ.get("OPTIONS", "").split()]
    sh("docker", "run", "-d", "--name", BOX, "--network", "host", "--cpuset-cpus", "0,1", "--memory", MEM, "--memory-swap", MEM, "--user", "root", "-v", f"{data}:/data/db", "-v", f"{exe}:/kalkidb:ro",
       "--entrypoint", cmd[0], "mongo:9", *cmd[1:], "--dbpath", "/data/db", "--port", str(P), "--bind_ip", "127.0.0.1")
    while True:
        c = pymongo.MongoClient("127.0.0.1", P, directConnection=True, serverSelectionTimeoutMS=300, retryWrites=False, retryReads=False)
        try: c.bench.docs.find_one({}); break
        except pymongo.errors.PyMongoError: assert sh("docker", "inspect", "-f", "{{.State.Running}}", BOX) == "true" and time.time() - t < 900, sh("docker", "logs", "--tail", "5", BOX, ok=False); c.close(); time.sleep(.02)
    if work: rec(work, secs=round(time.time() - t, 2))
    return c
def stop(c): c.close(); sh("docker", "stop", "-t", "300", BOX)
def memory():
    i = sh("docker", "inspect", "-f", "{{.Id}}", BOX); old = f"/sys/fs/cgroup/memory/docker/{i}/memory.stat"
    s = dict(l.split() for l in open(old if os.path.exists(old) else f"/sys/fs/cgroup/system.slice/docker-{i}.scope/memory.stat"))
    return dict(own=round(int(s.get("total_rss", s.get("anon"))) / 1e6, 1), cache=round(int(s.get("total_cache", s.get("file"))) / 1e6, 1))
def size(): return round(int(sh("du", "-s", "-B1", data).split()[0]) / 1e6)
def load(c, w, conns, secs=8, j=0, tag=None, settle=False):
    r = sp.run(["taskset", "-c", "2,3", here + "/load", str(P), w, str(conns), str(min(2, conns)), str(secs * QUICK), str(N), str(j)], capture_output=True, text=True, env={**os.environ, "ORDERED": "1"})
    assert r.returncode == 0, r.stderr; x = json.loads(r.stdout); x["ops_s"] = round(x["ops"] / x["secs"], 1)
    if settle: t = time.time(); c.admin.command("fsync"); x["settle"] = round(time.time() - t, 2); x["ops_s_settled"] = round(x["ops"] / (x["secs"] + x["settle"]), 1)
    rec(tag or f"{w}{'-j' if j else ''}-{conns}", **x)
def timed(work, f): t = time.time(); f(); rec(work, secs=round(time.time() - t, 3))
def begin(p, n):
    global phase, N; phase, N = p, int(n * QUICK); shutil.rmtree(data, ignore_errors=True); os.makedirs(data); c = start()
    load(c, "load", 8, tag="import", settle=True); timed("index", lambda: c.bench.docs.create_index([("group", 1), ("created", -1)])); c.admin.command("fsync"); time.sleep(3); rec("size", disk_mb=size(), **memory())
    stop(c); return start("cold start")
def scan(c, tag): timed(tag, lambda: c.bench.docs.count_documents({"username": "nobody"}))
def total(c, tag): timed(tag, lambda: list(c.bench.docs.aggregate([{"$group": {"_id": "$age", "t": {"$sum": "$balance"}}}])))

def cached():
    c = begin("cached", 1e6); scan(c, "first scan"); scan(c, "second scan"); load(c, "read", 64, 3, tag="warm")
    for w, k in ("read", 1), ("read", 64), ("query", 1), ("query", 64): load(c, w, k, 4)
    for w in "insert", "update":
        for k in 1, 16, 64: load(c, w, k, 10, j=1)
        for k in 1, 64: load(c, w, k, 10, settle=True)
    rec("after", disk_mb=size(), **memory()); stop(c)
def larger():
    c = begin("larger", 16e6); scan(c, "first scan"); scan(c, "second scan"); scan(c, "third scan"); total(c, "first total"); total(c, "second total"); total(c, "third total")
    if "ONLY_SCANS" in os.environ: stop(c); return
    for w, k in ("read", 1), ("read", 16), ("read", 64), ("page", 1), ("page", 16), ("many", 1): load(c, w, k, 12)
    load(c, "insert", 64, 15, settle=True); load(c, "insert", 64, 10, j=1); load(c, "update", 64, 15, settle=True); load(c, "update", 64, 12, j=1); load(c, "mixed", 16, 12, settle=True)
    rec("after", disk_mb=size(), **memory()); stop(c)

for p, f in (("cached", cached), ("larger", larger)):
    if phases in (p, "both"): f()
sh("docker", "rm", "-f", BOX, ok=False); shutil.rmtree(data)
