"""SandpiperDB and MongoDB on the smallest server one can rent: 1 core and 1 GB, of which Linux gets 150 MB. docs/small-servers.md has the results.
usage: small.py <results.jsonl> <round> <sandpiperdb|mongodb> <our binary> <data folder> [fits|larger]
  fits    500,000 documents: requests one by one, in batches and by many clients, beside a report, and through a web app in the same box
  larger  8 million documents, 2.5 GB: the same from the disk, restarts, a kill, large queries, and indexes until memory is full
Both servers run in the image mongo:9, so that they have the same system around them. Needs Docker, 4 cores (the clients get 2 and 3), root, and
  cc -O2 -pthread -o load load.c        beside this file, or LOAD=<path>
  NODE=<folder of a Node.js installation> MODULES=<folder with node_modules/mongodb>        for the web app, which is left out otherwise
The data folder decides what disk is measured. THREADS=1 gives our server that option."""
import json, os, shutil, statistics, subprocess as sp, sys, threading, time
import pymongo
out, rnd, name, exe, base = sys.argv[1], int(sys.argv[2]), sys.argv[3], os.path.abspath(sys.argv[4]), os.path.abspath(sys.argv[5]); phase = sys.argv[6] if len(sys.argv) > 6 else "fits"
here = os.path.dirname(os.path.abspath(__file__)); LOAD = os.environ.get("LOAD", here + "/load"); NODE, MODULES = os.environ.get("NODE"), os.environ.get("MODULES")
P, BOX, SECS = 27100, "small-server", float(os.environ.get("SECS", 3)); data = f"{base}/{name}"; N = 500_000 if phase == "fits" else 8_000_000
REPORT = [{"$group": {"_id": "$age", "t": {"$sum": "$balance"}}}]

def sh(*c, ok=True):
    r = sp.run(c, capture_output=True, text=True); assert r.returncode == 0 or not ok, (c, r.stderr); return r.stdout.strip()
def rec(work, **k):
    line = json.dumps(dict(phase=phase, db=name, round=rnd, work=work, **k)); print(line, flush=True); open(out, "a").write(line + "\n")
def start():
    """The server in its box with nothing in the system's cache, and the time until it answers."""
    sh("docker", "rm", "-f", BOX, ok=False); os.sync(); open("/proc/sys/vm/drop_caches", "w").write("3")
    more = ["-v", f"{NODE}:/node:ro", "-v", f"{MODULES}:/app:ro", "-v", f"{here}:/bench:ro"] if NODE and MODULES else []
    cmd = ["mongod"] if name == "mongodb" else ["/sandpiperdb", *(["--threads", os.environ["THREADS"]] if "THREADS" in os.environ else [])]; t = time.time()
    sh("docker", "run", "-d", "--name", BOX, "--network", "host", "--cpuset-cpus", "0", "--memory", "874m", "--memory-swap", "874m", "--user", "root", "-v", f"{data}:/data/db",
       "-v", f"{exe}:/sandpiperdb:ro", *more, "--entrypoint", cmd[0], "mongo:9", *cmd[1:], "--dbpath", "/data/db", "--port", str(P), "--bind_ip", "127.0.0.1")
    while True:
        c = pymongo.MongoClient("127.0.0.1", P, directConnection=True, serverSelectionTimeoutMS=300, retryWrites=False, retryReads=False)
        try: c.admin.command("ping"); return c, time.time() - t
        except pymongo.errors.PyMongoError: assert alive() and time.time() - t < 400, sh("docker", "logs", "--tail", "5", BOX, ok=False); c.close(); time.sleep(.02)
def alive(): return sh("docker", "inspect", "-f", "{{.State.Running}}", BOX) == "true"
def stop(): sh("docker", "stop", "-t", "100", BOX)
def memory():
    """The program's own memory and the files that the system caches for it, in MB."""
    i = sh("docker", "inspect", "-f", "{{.Id}}", BOX); old = f"/sys/fs/cgroup/memory/docker/{i}/memory.stat"
    s = dict(l.split() for l in open(old if os.path.exists(old) else f"/sys/fs/cgroup/system.slice/docker-{i}.scope/memory.stat"))
    return dict(own=round(int(s.get("total_rss", s.get("anon"))) / 1e6, 1), cache=round(int(s.get("total_cache", s.get("file"))) / 1e6, 1))
def disk(): return round(int(sh("du", "-s", "-B1", data).split()[0]) / 1e6)
def load(w, conns, secs=SECS, j=0, tag=None):
    r = sp.run(["taskset", "-c", "2,3", LOAD, str(P), w, str(conns), str(min(2, conns)), str(secs), str(N), str(j)], capture_output=True, text=True, env={**os.environ, "ORDERED": "1"})
    assert r.returncode == 0, r.stderr; rec(tag or f"{w}-{conns}", **json.loads(r.stdout))
def timed(work, f):
    t = time.time(); f(); rec(work, secs=round(time.time() - t, 3))
def hit(conns, secs): return json.loads(sh("taskset", "-c", "2,3", f"{NODE}/bin/node", here + "/webapp.js", "ask", str(conns), str(secs)))

def fits(c):
    d = c.bench.docs; time.sleep(2); rec("idle", **memory())
    load("load", 1, tag="import"); timed("index", lambda: d.create_index([("group", 1), ("created", -1)])); c.admin.command("fsync"); time.sleep(1); load("read", 16, tag="warm")
    for k in 1, 4, 16, 64, 256: load("read", k)
    for w, k in ("query", 1), ("query", 16), ("group", 1), ("many", 1), ("bulkup", 1), ("update", 1), ("update", 64), ("insert", 1), ("insert", 64), ("mixed", 64): load(w, k)
    load("insert", 1, j=1, tag="insertj-1"); load("insert", 64, j=1, tag="insertj-64"); rec("after", disk=disk(), **memory())
    done, end = [], []
    def reports():
        k = pymongo.MongoClient("127.0.0.1", P)
        while not end: t = time.time(); list(k.bench.docs.aggregate(REPORT)); done.append(time.time() - t)
    th = threading.Thread(target=reports); th.start(); time.sleep(.5); load("read", 4, 6, tag="read-beside-report"); end.append(1); th.join()
    rec("report-beside-reads", secs=round(statistics.median(done), 3)); timed("report-alone", lambda: list(d.aggregate(REPORT)))
    if NODE and MODULES:
        app = sp.Popen(["docker", "exec", "-e", "NODE_PATH=/app/node_modules", BOX, "/node/bin/node", "/bench/webapp.js", "serve", str(P)]); time.sleep(3); hit(16, 3)
        for k in 1, 16: rec(f"webapp-{k}", **hit(k, 4))
        stop(); app.wait()

def larger(c):
    d = c.bench.docs; load("load", 4, tag="import"); timed("index", lambda: d.create_index([("group", 1), ("created", -1)])); c.admin.command("fsync"); time.sleep(3); rec("size", disk=disk(), **memory())
    c.close(); stop(); c, s = start(); d = c.bench.docs; rec("start", secs=round(s, 2)); load("read", 32, 8, tag="warm")
    for w, k in ("read", 1), ("read", 16), ("read", 64), ("page", 1), ("page", 16), ("many", 1), ("update", 64), ("insert", 64), ("insert", 1), ("mixed", 16): load(w, k, 5)
    rec("after", **memory()); timed("scan", lambda: d.count_documents({"username": "nobody"})); timed("report", lambda: list(d.aggregate(REPORT)))
    timed("group-8M", lambda: list(d.aggregate([{"$group": {"_id": "$username", "t": {"$sum": "$balance"}}}, {"$count": "n"}], allowDiskUse=True)))
    seq = c.bench.seq; told = [0]
    def insert():
        try:
            while True: seq.insert_one({"_id": told[0] + 1}); told[0] += 1
        except pymongo.errors.PyMongoError: pass
    th = threading.Thread(target=insert); th.start(); time.sleep(3); sh("docker", "kill", "-s", "KILL", BOX); th.join(); c.close(); c, s = start(); d = c.bench.docs
    rec("kill", secs=round(s, 2), confirmed=told[0], lost=max(0, told[0] - c.bench.seq.count_documents({})))
    for n, f in enumerate(("username", "email", "balance", "created", "bio", "address.zip"), 2):
        t = time.time()
        try: d.create_index(f); rec("one more index", indexes=n, secs=round(time.time() - t, 1), **memory())
        except pymongo.errors.OperationFailure as e: rec("one more index", indexes=n, refused=str(e)[:120]); break
    load("insert", 16, 5, tag="insert-many-indexes")

shutil.rmtree(data, ignore_errors=True); os.makedirs(data); c, _ = start(); dict(fits=fits, larger=larger)[phase](c)
sh("docker", "rm", "-f", BOX, ok=False)
