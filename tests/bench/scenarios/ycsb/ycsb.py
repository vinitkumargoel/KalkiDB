"""YCSB workloads A to F on one server, by go-ycsb 1.0.3. One JSON line per workload.
usage: ycsb.py <results.jsonl> <round> <kalkidb|mongodb> <server CPUs> <client CPUs> [threads=64] [target ops/s=0] [workloads=abcfd,e] [seconds=15] [records=1000000]
Both servers run in the image mongo:9 with the same CPUs and memory limit, and default settings. Data is new at the start of each comma-separated group."""
import json, os, re, shutil, signal, subprocess as sp, sys, time
import pymongo
out, rnd, name, scpu, ccpu = sys.argv[1], int(sys.argv[2]), *sys.argv[3:6]
a = sys.argv[6:]; threads = int(a[0]) if a else 64; target = int(a[1]) if len(a) > 1 else 0; groups = (a[2] if len(a) > 2 else "abcfd,e").split(","); secs = int(a[3]) if len(a) > 3 else 15; N = int(a[4]) if len(a) > 4 else 1_000_000
P, BOX, WARM, MEM = 27100, "ycsb-server", 5, "6g"; data = f"/opt/b/data/{name}"; W = "/opt/goy/dl/github.com/pingcap/go-ycsb@v1.0.3/workloads/workload"
def sh(*c, ok=True):
    r = sp.run(c, capture_output=True, text=True); assert r.returncode == 0 or not ok, (c, r.stderr); return r.stdout.strip()
def client(): return pymongo.MongoClient("127.0.0.1", P, directConnection=True, serverSelectionTimeoutMS=300)
def start():
    sh("docker", "rm", "-f", BOX, ok=False); shutil.rmtree(data, ignore_errors=True); os.makedirs(data); os.sync(); open("/proc/sys/vm/drop_caches", "w").write("3")
    exe = "mongod" if name == "mongodb" else "/kalkidb"
    sh("docker", "run", "-d", "--name", BOX, "--network", "host", "--cpuset-cpus", scpu, "--memory", MEM, "--memory-swap", MEM, "--user", "root", "-v", f"{data}:/data/db", "-v", "/opt/k/kalkidb-21a66c9-tuned:/kalkidb:ro",
       "--entrypoint", exe, "mongo:9", "--dbpath", "/data/db", "--port", str(P), "--bind_ip", "127.0.0.1")
    for _ in range(600):
        try: client().admin.command("ping"); break
        except pymongo.errors.PyMongoError: time.sleep(.05)
    time.sleep(2)
def cg(sub, f): return open(f"/sys/fs/cgroup/{sub}/docker/{cid}/{f}").read()
def cpu(): return int(cg("cpuacct", "cpuacct.usage")) / 1e9
def mem(): s = dict(l.split() for l in cg("memory", "memory.stat").splitlines()); return dict(own_mb=round(int(s["total_rss"]) / 1e6, 1), cache_mb=round(int(s["total_cache"]) / 1e6, 1))
def ccpus(pid): f = open(f"/proc/{pid}/stat").read().rsplit(")", 1)[1].split(); return (int(f[11]) + int(f[12])) / 100
def stolen(): return int(open("/proc/stat").readline().split()[8]) / 100
def disk(): return round(int(sh("du", "-s", "-B1", data).split()[0]) / 1e6)
def ycsb(cmd, w, **props):
    props = {"recordcount": N, "measurement.interval": 1000, "outputstyle": "json", "threadcount": threads, "mongodb.url": f"mongodb://127.0.0.1:{P}/ycsb?w=1", **props}
    c = ["taskset", "-c", ccpu, "/opt/goy/go-ycsb", cmd, "mongodb", "-P", W + w]
    for k, v in props.items(): c += ["-p", f"{k}={v}"]
    return sp.Popen(c, stdout=sp.PIPE, stderr=sp.STDOUT, text=True)
def parse(text):
    j = next(l for l in reversed(text.splitlines()) if l.startswith("[{")); return {r["Operation"]: r for r in json.loads(j)}
def rec(w, **k):
    line = json.dumps(dict(db=name, round=rnd, workload=w, server_cpus=scpu, client_cpus=ccpu, threads=threads, target=target, **k)); open(out, "a").write(line + "\n")
    print(rnd, name, w, {x: k[x] for x in ("secs", "ops_s", "server_cpu", "client_cpu", "stolen", "own_mb", "cache_mb", "disk_mb") if x in k}, {o: (v["p50_us"], v["p99_us"]) for o, v in k.get("ops", {}).items()}, "errors", k.get("errors"), flush=True)
def ops(r): return {k.lower(): dict(count=int(v["Count"]), ops_s=float(v["OPS"]), avg_us=int(v["Avg(us)"]), p50_us=int(v["50th(us)"]), p95_us=int(v["95th(us)"]), p99_us=int(v["99th(us)"]), p999_us=int(v["99.9th(us)"]), max_us=int(v["Max(us)"])) for k, v in r.items() if k != "TOTAL" and not k.endswith("_ERROR")}
def load():
    c0, t = cpu(), time.time(); p = ycsb("load", "a", dropdata="false"); text = p.communicate()[0]; s = time.time() - t; c1 = cpu(); r = parse(text)
    n = client().ycsb.usertable.estimated_document_count(); assert n == N, (n, text[-500:]); os.sync(); time.sleep(5)
    rec("load", ops_s=round(N / s), secs=round(s, 1), server_cpu=round((c1 - c0) / s, 2), ops=ops(r), errors=sum(int(v["Count"]) for k, v in r.items() if k.endswith("_ERROR")), disk_mb=disk(), **mem())
def run(w):
    if w == "e": t = time.time(); assert len(list(client().ycsb.usertable.find({"_id": {"$gte": "user5"}}).sort("_id", 1).limit(100))) == 100; rec("first-range", secs=round(time.time() - t, 3))
    props = {"operationcount": 2_000_000 if w == "e" else 1_000_000_000, "warmuptime": WARM}
    if w != "d": props["requestdistribution"] = "zipfian"     # go-ycsb's files say uniform, YCSB's own say zipfian
    if w == "e": props["maxscanlength"] = 100                 # 1 in go-ycsb's file, 100 in YCSB's own
    if target:   # go-ycsb would catch up after a warm-up at full speed, so the warm-up is a run of its own, without inserts, whose keys would collide
        props.update(target=target, warmuptime=0); q = ycsb("run", "e", operationcount=2_000_000, requestdistribution="zipfian", maxscanlength=100, scanproportion=1, insertproportion=0) if w == "e" else ycsb("run", "c", operationcount=1_000_000_000, requestdistribution="zipfian")
        time.sleep(WARM); q.send_signal(signal.SIGINT); q.communicate()
    p = ycsb("run", w, **props); time.sleep((0 if target else WARM) + .3)
    t, c0, k0, s0 = time.time(), cpu(), ccpus(p.pid), stolen(); time.sleep(secs); s = time.time() - t; c1, k1, s1 = cpu(), ccpus(p.pid), stolen(); p.send_signal(signal.SIGINT); text = p.communicate()[0]; r = parse(text)
    main = {"a": ("READ", "UPDATE"), "b": ("READ", "UPDATE"), "c": ("READ",), "d": ("READ", "INSERT"), "e": ("SCAN", "INSERT"), "f": ("READ",)}[w]  # in F every operation has one read
    el = max(float(r[k]["Takes(s)"]) for k in main); n = sum(int(r[k]["Count"]) for k in main)
    rec(w, ops_s=round(n / el), secs=round(el, 2), server_cpu=round((c1 - c0) / s, 2), client_cpu=round((k1 - k0) / s, 2), stolen=round(s1 - s0, 2), ops=ops(r), errors=sum(int(v["Count"]) for k, v in r.items() if k.endswith("_ERROR")), disk_mb=disk(), **mem())
    open(f"/opt/b/raw/{os.path.basename(out)}-{rnd}-{name}-{w}.txt", "w").write(text)
for g in groups:
    start(); cid = sh("docker", "inspect", "-f", "{{.Id}}", BOX)
    if name == "mongodb" and g is groups[0]: print("wiredTiger cache MB", client().admin.command("serverStatus")["wiredTiger"]["cache"]["maximum bytes configured"] / 1e6)
    load()
    for w in g: run(w)
sh("docker", "rm", "-f", BOX); shutil.rmtree(data)
