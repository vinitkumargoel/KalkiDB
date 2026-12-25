"""Speed, memory and disk of one server, one JSON line per workload appended to the results file.
usage: run.py <results.jsonl> <round> sandpiperdb <our binary>   or   run.py <results.jsonl> <round> mongodb <folder with MongoDB's root file system>
The server gets CPUs 0-1 and the load generator CPUs 2-3 of the same machine. Build the generator first: cc -O2 -pthread -o load load.c"""
import json, os, shutil, socket, subprocess, sys, time
import pymongo
out, rnd, name, where = sys.argv[1], int(sys.argv[2]), sys.argv[3], sys.argv[4]
here = os.path.dirname(os.path.abspath(__file__)); load = os.environ.get("LOAD", here + "/load"); NDOCS, port = 1_000_000, 27700
only = os.environ.get("ONLY", "").split(",") if os.environ.get("ONLY") else None
if name == "sandpiperdb":
    d = os.environ.get("DATA", "/tmp/bench-data"); cmd = [where, "--port", str(port), "--dbpath", d, "--threads", "2"]
else:
    d = where + "/data/bench"; cmd = ["chroot", where, "/usr/bin/mongod", "--dbpath", "/data/bench", "--port", str(port), "--bind_ip", "127.0.0.1"]
shutil.rmtree(d, ignore_errors=True); os.makedirs(d)
p = subprocess.Popen(["taskset", "-c", "0,1", *cmd], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
for _ in range(300):
    try: socket.create_connection(("127.0.0.1", port), 1).close(); break
    except OSError: time.sleep(.1)
time.sleep(3 if name == "mongodb" else .5)
def cpu(): f = open(f"/proc/{p.pid}/stat").read().rsplit(")", 1)[1].split(); return (int(f[11]) + int(f[12])) / 100
def stolen(): return int(open("/proc/stat").readline().split()[8]) / 100  # time the host gave to other machines
def mem(): return {l.split(":")[0]: int(l.split()[1]) for l in open(f"/proc/{p.pid}/status") if l.startswith(("RssAnon", "RssFile", "VmRSS"))}
def disk(): return sum(os.stat(os.path.join(r, f)).st_blocks * 512 for r, _, fs in os.walk(d) for f in fs)
def rec(w, **k):
    k.update(mem=mem()); open(out, "a").write(json.dumps({"round": rnd, "server": name, "w": w, **k}) + "\n")
    print(rnd, name, w, k.get("ops_s", k.get("secs", "")), "p50", k.get("p50_us"), "p99", k.get("p99_us"), "errors", k.get("errs", 0), "cpu", k.get("cpu"), "stolen", k.get("stolen"), "private MB", k["mem"]["RssAnon"] // 1024, flush=True)
rec("idle")
for w, conns, threads, secs, j in [("load", 8, 2, 0, 0), ("ping", 64, 2, 2, 0), ("read", 64, 2, 4, 0), ("read1", 1, 1, 2, 0), ("scan", 2, 1, 3, 0), ("index", 0, 0, 0, 0), ("query", 64, 2, 4, 0), ("group", 16, 2, 3, 0), ("drop", 0, 0, 0, 0), ("insert", 64, 2, 4, 0), ("insertj", 64, 2, 4, 1), ("update", 64, 2, 4, 0), ("mixed", 64, 2, 4, 0)]:
    if only and w not in only and w != "load": continue
    c0, s0 = cpu(), stolen()
    if w == "drop": pymongo.MongoClient("127.0.0.1", port, directConnection=True).bench.docs.drop_indexes(); continue
    if w == "index":
        t = time.time(); pymongo.MongoClient("127.0.0.1", port, directConnection=True).bench.docs.create_index([("group", 1), ("created", -1)]); rec(w, secs=round(time.time() - t, 2)); continue
    r = subprocess.run(["taskset", "-c", "2,3", load, str(port), w.rstrip("1j"), str(conns), str(threads), str(secs), str(NDOCS), str(j)], capture_output=True, text=True)
    if r.returncode: print(w, "FAILED", r.stderr[-300:]); break
    x = json.loads(r.stdout); x["cpu"], x["stolen"] = round(cpu() - c0, 2), round(stolen() - s0, 2)
    if w == "load": os.sync(); x["disk"] = disk()
    rec(w, **x)
time.sleep(1); rec("end", disk=disk())
p.terminate(); p.wait()
