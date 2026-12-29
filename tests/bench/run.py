"""Speed, memory and disk of one server, one JSON line per workload appended to the results file.
usage: run.py <results.jsonl> <round> kalkidb <our binary>
       run.py <results.jsonl> <round> mongodb <folder with MongoDB's root file system>
       run.py <results.jsonl> <round> documentdb <Docker image, such as ghcr.io/documentdb/documentdb/documentdb-local:latest>
       run.py <results.jsonl> <round> documentdb-tuned <Docker image>     with PostgreSQL's shared_buffers at a quarter of the memory
       run.py <results.jsonl> <round> sqlite <sqlite.c, built>     a table with a column for each field and the random ids that the others get;
                                                          sqlite-integer: with whole numbers as ids, its best case; sqlite-json: binary JSON documents
       run.py <results.jsonl> <round> inside <load.c, built with -DINSIDE>     KalkiDB as a library; inside-transactions: with that option
SQLite has no server: it runs in the threads of sqlite.c, on all four CPUs, so nothing is sent anywhere. Its first lines say how to build it.
The server gets CPUs 0-1 and the load generator CPUs 2-3 of the same machine. Build the generator first: cc -O2 -pthread -o load load.c
The servers confirm writes the same way: a power cut may lose the last 100 ms, except in "insertj", where a write is on disk before the answer.
DocumentDB would by default put every write on disk first, so its synchronous_commit is off outside "insertj".
SQLite has synchronous = normal outside "insertj", where a power cut may lose what was written since its last checkpoint, and full in it.
Workloads whose name ends in 1 have a single connection. "start" is the time from starting the program with 1M documents to its first answer."""
import json, os, shutil, socket, subprocess, sys, time
import pymongo
out, rnd, name, where = sys.argv[1], int(sys.argv[2]), sys.argv[3], sys.argv[4]
here = os.path.dirname(os.path.abspath(__file__)); load = os.environ.get("LOAD", here + "/load"); NDOCS, port = 1_000_000, 27700
only = os.environ.get("ONLY", "").split(",") if os.environ.get("ONLY") else None
sys.path.insert(0, os.path.dirname(here))
from common.wire import Wire

class Program:
    """A server that is one process of this machine."""
    user = None
    def __init__(self, cmd): self.p = subprocess.Popen(["taskset", "-c", "0,1", *cmd], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    def pids(self): return [self.p.pid]
    def cpu(self): f = open(f"/proc/{self.p.pid}/stat").read().rsplit(")", 1)[1].split(); return (int(f[11]) + int(f[12])) / 100
    def durable(self, on): pass
    def loaded(self): pass
    def stop(self): self.p.terminate(); self.p.wait()

class DocumentDB:
    """The official image: PostgreSQL with DocumentDB's extensions, and the gateway that speaks MongoDB's protocol."""
    user = ("bench", "bench-password", "admin")
    def __init__(self, image, tuned):
        self.id = self.docker("run", "-d", "--network", "host", "--cpuset-cpus", "0,1", "--shm-size", "8g", "-v", f"{d}:/data", "-e", "DOCUMENTDB_USAGE_TELEMETRY=false",
                              image, "--documentdb-port", str(port), "--username", self.user[0], "--password", self.user[1])
        self.wait()
        self.sql("alter system set wal_writer_delay = '100ms'")
        if tuned:
            mb = int(open("/proc/meminfo").readline().split()[1]) // 4096
            self.sql(f"alter system set shared_buffers = '{mb}MB'"); self.sql("alter system set max_wal_size = '4GB'")
            self.docker("restart", "-t", "60", self.id); self.wait()
        self.durable(False)
    def docker(self, *a): return subprocess.run(["docker", *a], check=True, capture_output=True, text=True).stdout.strip()
    def sql(self, q): return self.docker("exec", self.id, "psql", "-X", "-A", "-t", "-p", "9712", "-d", "postgres", "-c", q)
    def wait(self):
        for _ in range(300):
            try: Wire(port, self.user, 5).close(); return
            except Exception: time.sleep(.2)
        raise SystemExit("DocumentDB did not start:\n" + self.docker("logs", "--tail", "20", self.id))
    def pids(self):
        """PostgreSQL's processes and the gateway, without the scripts and log readers of the image."""
        l = [x.split(None, 1) for x in self.docker("top", self.id, "-eo", "pid,comm").splitlines()[1:]]
        return [int(p) for p, c in l if c.startswith(("postgres", "documentdb_gat"))]
    def cpu(self):
        cg = open(f"/proc/{self.pids()[0]}/cgroup").read().splitlines()
        v2 = next((x[3:] for x in cg if x.startswith("0::") and os.path.exists(f"/sys/fs/cgroup{x[3:]}/cpu.stat")), None)
        if v2 is not None: return int(open(f"/sys/fs/cgroup{v2}/cpu.stat").readline().split()[1]) / 1e6
        v1 = next(x.split(":")[2] for x in cg if "cpuacct" in x); return int(open(f"/sys/fs/cgroup/cpuacct{v1}/cpuacct.usage").read()) / 1e9
    def durable(self, on): self.sql(f"alter system set synchronous_commit = {'on' if on else 'off'}"); self.sql("select pg_reload_conf()"); time.sleep(.5)
    def loaded(self): self.sql("vacuum analyze")   # its own background job would do this a minute later, in the middle of the measurements
    def stop(self): self.docker("rm", "-f", self.id)

def in_process():
    """All workloads on a library, each in a new process that opens the database."""
    d = os.environ.get("DATA", "/tmp/bench-data"); shutil.rmtree(d, ignore_errors=True); os.makedirs(d)
    env = {**os.environ, "PRAGMAS": "pragma mmap_size = 2147418112", **({"TRANSACTIONS": "1"} if name == "inside-transactions" else {})}   # the largest there is; reads were a quarter faster with it, writes about the same
    for w, secs, j in [("load", 0, 0), ("open", 0, 0), ("read", 4, 0), ("read1", 2, 0), ("scan", 3, 0), ("scan1", 2, 0), ("index", 0, 0), ("query", 4, 0), ("query1", 2, 0), ("group", 3, 0), ("group1", 2, 0), ("drop", 0, 0),
                       ("insert", 4, 0), ("insertj", 4, 1), ("update", 4, 0), ("mixed", 4, 0), ("insert1", 2, 0), ("insertj1", 2, 1), ("update1", 2, 0), ("mixed1", 2, 0)]:
        if only and w not in only and w not in ("load", "index", "drop"): continue
        threads = 1 if w[-1] == "1" or w in ("load", "open", "index", "drop") else 4   # loading with several threads was no faster
        if name.startswith("inside") and w == "load": threads = 4   # here it is
        r = subprocess.run([where, d + "/db", *([] if name.startswith("inside") else [{"sqlite-integer": "integer", "sqlite-json": "json"}.get(name, "columns")]), w.rstrip("1j"), str(threads), *([str(threads)] if name.startswith("inside") else []), str(secs), str(NDOCS), str(j)], capture_output=True, text=True, env=env)
        if r.returncode: print(w, "FAILED", r.stderr[-300:]); break
        x = json.loads(r.stdout); x["mem"] = {"own": x.pop("own"), "VmRSS": x.pop("rss")}
        if w == "load": os.sync(); x["disk"] = sum(os.stat(os.path.join(r, f)).st_blocks * 512 for r, _, fs in os.walk(d) for f in fs)
        with open(out, "a") as f: f.write(json.dumps({"round": rnd, "server": name, "w": {"open": "start"}.get(w, w), **x}) + "\n")
        print(rnd, name, w, x.get("ops_s", x["secs"]), "p50", x.get("p50_us"), "p99", x.get("p99_us"), "own MB", round(x["mem"]["own"] / 1024, 1), flush=True)
if name.startswith(("sqlite", "inside")): in_process(); sys.exit()

d = os.environ.get("DATA", "/tmp/bench-data") if name != "mongodb" else where + "/data/bench"
if name.startswith("documentdb"): subprocess.run(["docker", "run", "--rm", "--user", "0", "-v", f"{os.path.dirname(d)}:/mnt", "--entrypoint", "rm", where, "-rf", f"/mnt/{os.path.basename(d)}"], check=True)
shutil.rmtree(d, ignore_errors=True); os.makedirs(d)
if name == "kalkidb": ours = [where, "--port", str(port), "--dbpath", d, "--threads", "2"]; server = Program(ours)
elif name == "mongodb": server = Program(["chroot", where, "/usr/bin/mongod", "--dbpath", "/data/bench", "--port", str(port), "--bind_ip", "127.0.0.1"])
else: server = DocumentDB(where, name.endswith("tuned"))
for _ in range(300):
    try: socket.create_connection(("127.0.0.1", port), 1).close(); break
    except OSError: time.sleep(.1)
time.sleep(.5 if name == "kalkidb" else 3)

def client(): return pymongo.MongoClient("127.0.0.1", port, directConnection=True, **(dict(username=server.user[0], password=server.user[1]) if server.user else {}))
def stolen(): return int(open("/proc/stat").readline().split()[8]) / 100  # time the host gave to other machines
def mem():
    """kB over all processes; pages that several share are counted once. Shared memory is PostgreSQL's own cache."""
    m = dict.fromkeys(("RssAnon", "RssShmem", "RssFile"), 0)
    for p in server.pids():
        try: l = {x.split(":")[0]: int(x.split()[1]) for x in open(f"/proc/{p}/smaps_rollup") if x.startswith("Pss_")}
        except (FileNotFoundError, ProcessLookupError): continue
        for k, v in (("RssAnon", "Pss_Anon"), ("RssShmem", "Pss_Shmem"), ("RssFile", "Pss_File")): m[k] += l[v]
    m["own"] = m["RssAnon"] + m["RssShmem"]; m["VmRSS"] = m["own"] + m["RssFile"]; return m
def disk(): return sum(os.stat(os.path.join(r, f)).st_blocks * 512 for r, _, fs in os.walk(d) for f in fs if os.path.exists(os.path.join(r, f)))
def rec(w, **k):
    k.update(mem=mem()); open(out, "a").write(json.dumps({"round": rnd, "server": name, "w": w, **k}) + "\n")
    print(rnd, name, w, k.get("ops_s", k.get("secs", "")), "p50", k.get("p50_us"), "p99", k.get("p99_us"), "errors", k.get("errs", 0), "cpu", k.get("cpu"), "stolen", k.get("stolen"), "own MB", k["mem"]["own"] // 1024, flush=True)
def generate(w, conns, threads, secs, j):
    """Runs the load generator. Connections that need a user are signed in here and handed over."""
    wires = [Wire(port, server.user) for _ in range(conns)] if server.user else []; fds = [x.sock.fileno() for x in wires]
    env = {**os.environ, **({"SOCKETS": ",".join(map(str, fds))} if fds else {})}
    r = subprocess.run(["taskset", "-c", "2,3", load, str(port), w, str(conns), str(threads), str(secs), str(NDOCS), str(j)], capture_output=True, text=True, pass_fds=fds, env=env)
    for x in wires: x.close()
    return r

def workloads(todo):
    for w, conns, threads, secs, j in todo:
        if only and w not in only and w not in ("load", "index", "drop"): continue   # as in_process() does
        if w == "drop": client().bench.docs.drop_indexes(); continue
        if w == "index":
            t = time.time(); client().bench.docs.create_index([("group", 1), ("created", -1)]); rec(w, secs=round(time.time() - t, 2)); continue
        if j: server.durable(True)
        c0, s0 = server.cpu(), stolen(); r = generate(w.rstrip("1j"), conns, threads, secs, j)
        if r.returncode: print(w, "FAILED", r.stderr[-300:]); break
        x = json.loads(r.stdout); x["cpu"], x["stolen"] = round(server.cpu() - c0, 2), round(stolen() - s0, 2)
        if j: server.durable(False)
        if w == "load": server.loaded(); os.sync(); x["disk"] = disk()
        rec(w, **x)
def start():
    """How long a start with 1M documents takes, until a document is found by _id."""
    global server
    server.stop(); shutil.rmtree(d); os.makedirs(d); server = Program(ours); wire().close(); generate("load", 8, 2, 0, 0); server.stop()
    t = time.time(); server = Program(ours); w = wire(); need = w.run({"find": "docs", "filter": {}, "limit": 1, "$db": "bench"}); secs = time.time() - t
    assert need["cursor"]["firstBatch"]; rec("start", secs=round(secs, 4))
def wire():
    while True:
        try: return Wire(port)
        except Exception: time.sleep(.001)

try:
    rec("idle")
    workloads([("load", 8, 2, 0, 0), ("ping", 64, 2, 2, 0), ("read", 64, 2, 4, 0), ("read1", 1, 1, 2, 0), ("scan", 2, 1, 3, 0), ("scan1", 1, 1, 2, 0), ("index", 0, 0, 0, 0), ("query", 64, 2, 4, 0), ("query1", 1, 1, 2, 0), ("group", 16, 2, 3, 0), ("group1", 1, 1, 2, 0), ("drop", 0, 0, 0, 0), ("insert", 64, 2, 4, 0), ("insertj", 64, 2, 4, 1), ("update", 64, 2, 4, 0), ("mixed", 64, 2, 4, 0)])
    time.sleep(1); rec("end", disk=disk())
    workloads([("insert1", 1, 1, 2, 0), ("insertj1", 1, 1, 2, 1), ("update1", 1, 1, 2, 0), ("mixed1", 1, 1, 2, 0)])
    if name == "kalkidb" and not only: start()
finally: server.stop()
