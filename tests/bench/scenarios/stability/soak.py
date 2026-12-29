"""KalkiDB and MongoDB under sustained inserts, updates and deletes: one turn of one server.
usage: soak.py <out.jsonl> <round> <kalkidb|mongodb> <our binary> <folder>    Both run in the image mongo:9 with 2 cores and 4 GB, the client has the other 2 cores."""
import json, os, shutil, subprocess as sp, sys, time, pymongo
out, rnd, name, exe, base = sys.argv[1], int(sys.argv[2]), sys.argv[3], os.path.abspath(sys.argv[4]), os.path.abspath(sys.argv[5])
E = lambda k, d: int(os.environ.get(k, d))
DOCS, FULL, PACED, RATE, QUIET = E("DOCS", 2_000_000), E("FULL", 900), E("PACED", 420), E("RATE", 8000), E("QUIET", 120)
here = os.path.dirname(os.path.abspath(__file__)); P, BOX, data = 27100, "soak", f"{base}/{name}"
def sh(*c, ok=True):
    r = sp.run(c, capture_output=True, text=True); assert r.returncode == 0 or not ok, (c, r.stderr); return r.stdout.strip()
sh("docker", "rm", "-f", BOX, ok=False); shutil.rmtree(data, ignore_errors=True); os.makedirs(data); os.sync(); open("/proc/sys/vm/drop_caches", "w").write("3")
cmd = ["mongod"] if name == "mongodb" else ["/kalkidb"]
sh("docker", "run", "-d", "--name", BOX, "--network", "host", "--cpuset-cpus", "0,1", "--memory", "4g", "--memory-swap", "4g", "--user", "root", "-v", f"{data}:/data/db", "-v", f"{exe}:/kalkidb:ro",
   "--entrypoint", cmd[0], "mongo:9", *cmd[1:], "--dbpath", "/data/db", "--port", str(P), "--bind_ip", "127.0.0.1")
cid = sh("docker", "inspect", "-f", "{{.Id}}", BOX); began = time.time()
for _ in range(300):
    try: c = pymongo.MongoClient("127.0.0.1", P, directConnection=True, serverSelectionTimeoutMS=300); c.admin.command("ping"); break
    except pymongo.errors.PyMongoError: time.sleep(.1)
c = pymongo.MongoClient("127.0.0.1", P, directConnection=True, socketTimeoutMS=600000); d = c.bench.docs
def state():
    s = dict(l.split() for l in open(f"/sys/fs/cgroup/memory/docker/{cid}/memory.stat")); f = j = 0
    for r, _, fs in os.walk(data):
        for x in fs:
            try: z = os.stat(os.path.join(r, x)).st_blocks * 512; f += z; j += z if "journal" in r else 0
            except FileNotFoundError: pass
    io = next(l.split() for l in open("/proc/diskstats") if l.split()[2] == "vda")
    return dict(at=round(time.time() - began, 1), own_mb=round(int(s["total_rss"]) / 1e6, 1), cache_mb=round(int(s["total_cache"]) / 1e6, 1), disk_mb=round(f / 1e6, 1), journal_mb=round(j / 1e6, 1),
                cpu_s=round(int(open(f"/sys/fs/cgroup/cpuacct/docker/{cid}/cpuacct.usage").read()) / 1e9, 2), written_mb=round(int(io[9]) * 512 / 1e6), stolen_s=int(open("/proc/stat").readline().split()[8]) / 100)
def rec(phase, **k):
    line = dict(db=name, round=rnd, phase=phase, **k, **state()); open(out, "a").write(json.dumps(line) + "\n"); a = k.get("all") or {}
    print(name, rnd, phase, k.get("t", ""), round(a["ops"] / max(k["secs"], .001)) if a else {x: y for x, y in k.items() if x != "hist"}, "p99", a.get("p99"), "max", a.get("max"), "own", line["own_mb"], "cache", line["cache_mb"], "disk", line["disk_mb"], flush=True)
    assert shutil.disk_usage(data).free > 5e9, "disk nearly full"
cl = sp.Popen(["taskset", "-c", "2,3", here + "/churn", str(P), "64", "2", "5"], stdin=sp.PIPE, stdout=sp.PIPE, text=True)
def phase(tag, line):
    cl.stdin.write(line + "\n"); cl.stdin.flush()
    for l in cl.stdout:
        x = json.loads(l)
        if "done" in x: rec(tag + "-done", **x); return x
        if "all" in x: rec(tag, **x)
    raise SystemExit("client ended")
def quiet(tag, secs):
    end = time.time() + secs
    while time.time() < end: rec(tag); time.sleep(5)
def reusable():
    if name != "mongodb": return None
    s = c.bench.command("collStats", "docs"); b = lambda x: x["block-manager"]["file bytes available for reuse"]
    return round((b(s["wiredTiger"]) + sum(b(x) for x in s["indexDetails"].values())) / 1e6, 1)
try:
    rec("idle", version=c.server_info()["version"]); phase("load", f"load {DOCS}"); d.create_index([("group", 1), ("created", -1)]); c.admin.command("fsync"); time.sleep(10); rec("loaded", stats=reusable())
    phase("full", f"mix {FULL} 0"); time.sleep(5); phase("paced", f"mix {PACED} {RATE}"); rec("before-delete", reusable_mb=reusable())
    x = phase("delete", f"delete {DOCS * 8 // 10}"); quiet("quiet", QUIET); rec("after-quiet", reusable_mb=reusable())
    t = time.time()
    try: r = c.bench.command("compact", "docs"); r = {k: v for k, v in r.items() if k in ("ok", "bytesFreed")}
    except pymongo.errors.PyMongoError as e: r = str(e)
    rec("compact", secs=round(time.time() - t, 2), result=r); quiet("quiet2", QUIET // 4)
    s = c.bench.command("dbStats"); rec("end", expected=x["documents"], counted=d.count_documents({}), data_mb=round(s["dataSize"] / 1e6, 1), avg_doc=round(s["avgObjSize"]), reusable_mb=reusable(), running=sh("docker", "inspect", "-f", "{{.State.Running}} {{.State.OOMKilled}}", BOX))
finally:
    cl.stdin.close(); open(f"{base}/{name}-{rnd}.log", "w").write(sp.run(["docker", "logs", BOX], capture_output=True, text=True).stdout[-200000:]); sh("docker", "rm", "-f", BOX, ok=False); shutil.rmtree(data, ignore_errors=True)
