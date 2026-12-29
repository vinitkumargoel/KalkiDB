"""KalkiDB and MongoDB as one collection grows, both in the image mongo:9.0.9 with CPUs 0-1 and 4 GiB; clients on CPUs 2-3.
usage: growth.py <results.jsonl> <round> <kalkidb|mongodb> <documents>     Built on tests/bench/small.py and load.c (unchanged)."""
import json, os, shutil, subprocess as sp, sys, time
import pymongo
out, rnd, name, N = sys.argv[1], int(sys.argv[2]), sys.argv[3], int(sys.argv[4])
here = "/home/user/w"; LOAD, exe = here + "/load", here + "/kalkidb-21a66c9-tuned"; data = f"{here}/data/{name}"
P, BOX, LIMIT, SECS = 27100, "growth", "4096m", float(os.environ.get("SECS", 5 if N <= 1_000_000 else 8))
def sh(*c, ok=True):
    r = sp.run(c, capture_output=True, text=True); assert r.returncode == 0 or not ok, (c, r.stderr); return r.stdout.strip()
def rec(work, **k):
    line = json.dumps(dict(n=N, db=name, round=rnd, work=work, **k)); print(line, flush=True); open(out, "a").write(line + "\n")
def drop(): os.sync(); open("/proc/sys/vm/drop_caches", "w").write("3")
def start():
    sh("docker", "rm", "-f", BOX, ok=False); drop(); cmd = ["mongod"] if name == "mongodb" else ["/kalkidb"]; t = time.time()
    sh("docker", "run", "-d", "--name", BOX, "--network", "host", "--cpuset-cpus", "0,1", "--memory", LIMIT, "--memory-swap", LIMIT, "--user", "root", "-v", f"{data}:/data/db",
       "-v", f"{exe}:/kalkidb:ro", "--entrypoint", cmd[0], "mongo:9.0.9", *cmd[1:], "--dbpath", "/data/db", "--port", str(P), "--bind_ip", "127.0.0.1")
    while True:
        c = pymongo.MongoClient("127.0.0.1", P, directConnection=True, serverSelectionTimeoutMS=300, retryWrites=False, retryReads=False)
        try: c.admin.command("ping"); c.bench.docs.find_one(); return c, time.time() - t
        except pymongo.errors.PyMongoError:
            assert sh("docker", "inspect", "-f", "{{.State.Running}}", BOX) == "true" and time.time() - t < 900, sh("docker", "logs", "--tail", "5", BOX, ok=False); c.close(); time.sleep(.02)
def cg(ctl, f): i = sh("docker", "inspect", "-f", "{{.Id}}", BOX); return open(f"/sys/fs/cgroup/{ctl}/docker/{i}/{f}").read()
def memory():
    s = dict(l.split() for l in cg("memory", "memory.stat").splitlines()); return dict(own=round(int(s["total_rss"]) / 1e6, 1), cache=round(int(s["total_cache"]) / 1e6, 1))
def files():
    r = {}
    for d, _, fs in os.walk(data):
        for f in fs:
            try: b = os.stat(os.path.join(d, f)).st_blocks * 512
            except FileNotFoundError: continue
            k = "log" if "journal" in d or "diagnostic" in d else "idx" if f.endswith(".idx") else "rest"; r[k] = r.get(k, 0) + b
    return {k: round(v / 1e6, 1) for k, v in r.items()}
def counters():
    v = open("/sys/block/vda/stat").read().split(); s = open("/proc/stat").readline().split()
    return [int(v[0]), int(v[2]) * 512, int(v[4]), int(v[6]) * 512, int(cg("cpuacct", "cpuacct.usage")) / 1e9, int(s[8]) / 100]
def io(a, secs):
    d = [y - x for x, y in zip(a, counters())]
    return dict(disk_reads_s=round(d[0] / secs), disk_read_mb_s=round(d[1] / 1e6 / secs, 1), disk_write_mb_s=round(d[3] / 1e6 / secs, 1), server_cpu=round(d[4] / secs, 2), stolen_s=round(d[5], 2))
def load(w, conns, secs=SECS, n=N, j=0, tag=None):
    a = counters(); r = sp.run(["taskset", "-c", "2,3", LOAD, str(P), w, str(conns), str(min(2, conns)), str(secs), str(n), str(j)], capture_output=True, text=True, env={**os.environ, "ORDERED": "1"})
    if r.returncode: rec(tag or f"{w}-{conns}", failed=r.stderr[-300:]); return
    x = json.loads(r.stdout); rec(tag or f"{w}-{conns}", **x, **io(a, x["secs"]), **memory())
def settle(c): c.admin.command("fsync"); os.sync(); time.sleep(3)

shutil.rmtree(data, ignore_errors=True); os.makedirs(data); c, _ = start(); d = c.bench.docs; time.sleep(2); rec("idle", **memory())
if os.environ.get("SMOKE"): rec("info", version=c.server_info()["version"], opts=str(c.admin.command("getCmdLineOpts").get("parsed")))
load("load", 8, tag="import"); settle(c); assert d.estimated_document_count() == N
rec("loaded", files=files(), **memory())
a = counters(); t = time.time(); d.create_index([("group", 1), ("created", -1)]); s = time.time() - t; rec("index", secs=round(s, 2), **io(a, s), **memory()); settle(c)
st = c.bench.command("collStats", "docs"); rec("size", files=files(), index_sizes=st["indexSizes"], storage=st["storageSize"], data=st["size"], count=st["count"], **memory())
warm = 3 if N <= 1_000_000 else 20
load("read", 64, warm, tag="warm")
load("read", 64); load("read", 1, 5)
H = min(N, 1_000_000); load("read", 64, 5, H, tag="warm-hot"); load("read", 64, n=H, tag="readhot-64")
load("query", 16); load("page", 16, warm, tag="warm-page"); load("page", 16); load("page", 1, 5)
load("update", 64); load("insert", 64); load("insert", 1, 5)
settle(c); rec("end", files=files(), count=d.estimated_document_count(), **memory())
c.close(); sh("docker", "stop", "-t", "600", BOX); c, s = start(); rec("start", secs=round(s, 2), **memory()); load("read", 64, tag="read-after-start")
c.close(); sh("docker", "rm", "-f", BOX, ok=False); shutil.rmtree(data)
