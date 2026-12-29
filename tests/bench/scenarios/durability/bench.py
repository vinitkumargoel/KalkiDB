"""usage: bench.py <out.jsonl> <round> <kalkidb|mongodb|path to another kalkidb binary> [quick] ; each cell gets an empty data folder and 200,000 documents first.
Server on CPUs 0-1, generator on 2-3, as tests/bench/run.py does."""
import json, os, shutil, subprocess, sys, time, resource, pymongo
H = "/home/user/w"; PORT = 27700; PRE = 200_000; SECS = float(os.environ.get("SECS", 3))
OURS = H + "/kalkidb-21a66c9-tuned"
class Server:
    def __init__(s, kind, repl=False, env=None, pre=(), fresh=True, cpus="0,1"):
        s.mongo = kind == "mongodb"; s.d = H + ("/mongo/data/b" if s.mongo else "/data"); s.inner = "/data/b" if s.mongo else s.d
        if fresh: shutil.rmtree(s.d, ignore_errors=True); os.makedirs(s.d)
        e = {**os.environ, **(env or {})}
        c = ["chroot", H + "/mongo", "/usr/bin/mongod", "--dbpath", s.inner, "--port", str(PORT), "--bind_ip", "127.0.0.1"] if s.mongo else [OURS if kind == "kalkidb" else kind, "--port", str(PORT), "--dbpath", s.d, "--threads", "2"]
        if repl: c += ["--replSet", "r"]
        if env and "LD_PRELOAD" in env:   # only for the server, not for chroot or taskset
            e.pop("LD_PRELOAD"); c = c[:2] + ["/usr/bin/env", "LD_PRELOAD=" + env["LD_PRELOAD"]] + c[2:] if s.mongo else ["env", "LD_PRELOAD=" + env["LD_PRELOAD"]] + c
        s.p = subprocess.Popen([*pre, "taskset", "-c", cpus, *c], stdout=open(H + "/server.log", "w"), stderr=subprocess.STDOUT, env=e)
        s.c = pymongo.MongoClient("127.0.0.1", PORT, directConnection=True, serverSelectionTimeoutMS=15000); s.c.admin.command("ping")
        if repl:
            if fresh: s.c.admin.command("replSetInitiate", {"_id": "r", "members": [{"_id": 0, "host": f"127.0.0.1:{PORT}"}]})
            while not s.c.admin.command("hello").get("isWritablePrimary"): time.sleep(.05)
    def syncs(s):
        x = s.c.admin.command("serverStatus")
        if s.mongo: return x["wiredTiger"]["log"]["log sync operations"]
        return find(x, "flushes")
    def pid(s):
        import re
        for p in os.listdir("/proc"):
            if p.isdigit():
                try: c = open(f"/proc/{p}/cmdline").read().split("\0"); 
                except OSError: continue
                if str(PORT) in c and os.path.basename(os.readlink(f"/proc/{p}/exe")).startswith(("mongod", "kalkidb", "sandpiperdb")): return int(p)
    def stop(s): s.c.close(); s.p.terminate(); s.p.wait()
def find(x, k):
    if isinstance(x, dict):
        for a, b in x.items():
            if a == k: return b
            r = find(b, k)
            if r is not None: return r
def dirty(): return {l.split(":")[0]: int(l.split()[1]) for l in open("/proc/meminfo")}["Dirty"]
def vda(): f = next(l for l in open("/proc/diskstats") if " vda " in l).split(); return int(f[7]), int(f[9]), int(f[18])   # writes, sectors, flush requests
def stolen(): return int(open("/proc/stat").readline().split()[8]) / 100
def load(w, conns, secs, n, level, batch):
    env = {**os.environ, "BATCH": str(batch), **({"MAJORITY": "1"} if level == "majority" else {})}
    a = resource.getrusage(resource.RUSAGE_CHILDREN); t = min(conns, 2)
    r = subprocess.run(["taskset", "-c", "2,3", H + "/load2", str(PORT), w, str(conns), str(t), str(secs), str(n), "1" if level == "j" else "0"], capture_output=True, text=True, env=env)
    b = resource.getrusage(resource.RUSAGE_CHILDREN)
    if r.returncode: raise SystemExit(f"load failed {w} {conns} {level} {batch}: {r.stderr[-300:]} " + open(H + "/server.log").read()[-500:])
    return {**json.loads(r.stdout), "client_cpu": round(b.ru_utime + b.ru_stime - a.ru_utime - a.ru_stime, 2)}
CELLS = [("insert", lv, repl, c, b) for lv, repl in (("w1", False), ("j", False), ("w1", True), ("majority", True)) for b in (1, 100, 1000) for c in (1, 8, 64, 256)] \
      + [("update", lv, False, c, 1) for lv in ("w1", "j") for c in (1, 64)]
def cell(kind, w, lv, repl, c, b, env=None, name=None, rnd=0, **more):
    s = Server(kind, repl, env)
    try:
        load("load", 8, 0, PRE, "w1", 500); time.sleep(.3); os.sync(); time.sleep(.2)
        s0, v0, st = s.syncs(), vda(), stolen(); pid = s.pid(); cpu = lambda: sum(map(int, open(f"/proc/{pid}/stat").read().rsplit(")", 1)[1].split()[11:13])) / 100
        c0 = cpu(); x = load(w, c, SECS, PRE, lv, b); c1 = cpu(); v1, s1 = vda(), s.syncs()
        x.update(round=rnd, server=name or kind, w=w, level=lv, repl=repl, clients=c, batch=b, syncs=(s1 - s0) if s1 is not None else None, disk_writes=v1[0] - v0[0], disk_mb=round((v1[1] - v0[1]) / 2048, 1), disk_flush_cmds=v1[2] - v0[2], server_cpu=round(c1 - c0, 2), stolen=round(stolen() - st, 2), **more)
        return x
    finally: s.stop()
if __name__ == "__main__":   # usage: bench.py out.jsonl first_round last_round kinds,...
    out = sys.argv[1]; kinds = sys.argv[4].split(","); T = time.time()
    for rnd in range(int(sys.argv[2]), int(sys.argv[3]) + 1):
        for i, k in enumerate(CELLS):
            for kind in (kinds if (rnd + i) % 2 else kinds[::-1]):   # who goes first alternates
                x = cell(kind, *k, rnd=rnd); x["at"] = round(time.time() - T)
                open(out, "a").write(json.dumps(x) + "\n"); print(rnd, kind, *k, x["ops_s"], "p50", x["p50_us"], "p99", x["p99_us"], "errs", x["errs"], "syncs", x["syncs"], "cpu", x["server_cpu"], x["client_cpu"], "stolen", x["stolen"], x["at"], flush=True)
