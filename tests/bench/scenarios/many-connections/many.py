"""One round of one server with many connections; a JSON line per measurement is appended to the results.
usage: many.py <results.jsonl> <round> kalkidb|kalkidb-2threads|mongodb
Both servers run from the same image (mongo:9.0.9; KalkiDB's program is mounted in it) with the same limits: CPUs 0-1, 8 GB, 20,000 open files.
The generator (conns.c) has CPUs 2-3. Only one server runs at a time, on new data: 1M documents of about 290 bytes, w: 1, j: false."""
import json, os, shutil, subprocess, sys, time
out, rnd, name = sys.argv[1], int(sys.argv[2]), sys.argv[3]
W = os.path.dirname(os.path.abspath(__file__)); PORT = "27701"; N = "1000000"; d = f"{W}/d/{name}"
def sh(*a): return subprocess.run(a, check=True, capture_output=True, text=True).stdout.strip()
def rm(): subprocess.run(["docker", "rm", "-f", "bench-many"], capture_output=True)
rm(); shutil.rmtree(d, ignore_errors=True); os.makedirs(d)
prog = ["/kalkidb", "mongo:9.0.9", "--port", PORT, "--dbpath", "/data/db", "--dashboard", "off"] + (["--threads", "2"] if name.endswith("2threads") else [])
if name == "mongodb": prog = ["mongod", "mongo:9.0.9", "--port", PORT, "--dbpath", "/data/db", "--bind_ip", "127.0.0.1", "--logpath", "/data/db/log"]
cid = sh("docker", "run", "-d", "--name", "bench-many", "--network", "host", "--security-opt", "seccomp=unconfined", "--cpuset-cpus", "0,1", "--memory", "8g", "--memory-swap", "8g",
         "--ulimit", "nofile=20000:20000", "-v", f"{W}/kalkidb:/kalkidb:ro", "-v", f"{d}:/data/db", "--entrypoint", *prog)
def pid(): return sh("docker", "inspect", "-f", "{{.State.Pid}}", cid)
def up():
    import socket
    for _ in range(600):
        try: socket.create_connection(("127.0.0.1", int(PORT)), 1).close(); break
        except OSError: time.sleep(.1)
    else: raise SystemExit("did not start: " + sh("docker", "logs", cid))
    time.sleep(2)
def cg(f, sub="memory"): return int(open(f"/sys/fs/cgroup/{sub}/docker/{cid}/{f}").read())
def cpu(): return cg("cpuacct.usage", "cpuacct") / 1e9
def stolen(): return int(open("/proc/stat").readline().split()[8]) / 100
def mem():
    s = {l.split(":")[0]: int(l.split()[1]) for l in open(f"/proc/{pid()}/status") if l.startswith(("RssAnon", "VmRSS", "Threads"))}
    return {"own_kb": s["RssAnon"], "rss_kb": s["VmRSS"], "threads": s["Threads"], "kernel_kb": cg("memory.kmem.usage_in_bytes") // 1024, "tcp_kb": cg("memory.kmem.tcp.usage_in_bytes") // 1024}
def rec(kind, **k):
    k = {"round": rnd, "server": name, "kind": kind, **k}; open(out, "a").write(json.dumps(k) + "\n")
    print(" ".join(f"{a}={b}" for a, b in k.items() if a not in ("round", "errs", "ops", "p95_us", "p999_us")), flush=True)
def run(kind, w, conns, active, rate=0, warm=1, secs=3):
    p = subprocess.Popen(["taskset", "-c", "2,3", f"{W}/conns", PORT, w, str(conns), str(active), "2", str(warm), str(secs), N, str(rate)], stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    if p.stdout.readline() != "go\n": rec(kind, w=w, conns=conns, active=active, rate=rate, failed=p.stderr.read()[-200:]); return
    t0, c0, s0 = time.time(), cpu(), stolen(); time.sleep(secs * .8); m = mem(); p.stdout.readline(); c1, t1, s1 = cpu(), time.time(), stolen(); last = p.stdout.read(); err = p.stderr.read(); p.wait()
    if p.returncode: rec(kind, w=w, conns=conns, active=active, rate=rate, failed=err[-200:]); return
    rec(kind, w=w, conns=conns, active=active, rate=rate, **json.loads(last), server_cpu=round((c1 - c0) / (t1 - t0), 3), stolen=round(s1 - s0, 2), **m)
def idle(n):
    b = mem(); p = subprocess.Popen(["taskset", "-c", "2,3", f"{W}/conns", PORT, "idle", str(n), "0", "2", "0", "0", N, "0"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    l = p.stdout.readline()
    if not l: rec("idle", conns=n, failed=p.stderr.read()[-200:]); return
    o = json.loads(l)["open_s"]; time.sleep(2); h = mem(); p.stdin.write("\n"); p.stdin.flush(); p.stdout.readline(); time.sleep(2); r = mem()
    c, t = cpu(), time.time(); time.sleep(4); c = (cpu() - c) / (time.time() - t); p.stdin.write("\n"); p.stdin.flush(); p.wait(); time.sleep(3); a = mem()
    rec("idle", conns=n, open_s=o, idle_cpu=round(c, 4), before=b, after_hello=h, after_read=r, after_close=a, **{f"{x}_kb_per_conn": round((r[y] - b[y]) / n, 2) for x, y in (("own", "own_kb"), ("kernel", "kernel_kb"), ("tcp", "tcp_kb"))})
try:
    up(); l = json.loads(sh("taskset", "-c", "2,3", f"{W}/load", PORT, "load", "8", "2", "0", N)); assert not l["errs"]; os.sync(); run("warm", "read", 64, 64)
    if name.endswith("2threads"):
        for w in "read", "update":
            for n in 64, 1000, 7500: run("closed", w, n, n)
    else:
        levels = [1, 16, 64, 256, 1000, 4000, 7500]; run("ping", "ping", 64, 64)
        for n in levels: run("closed", "read", n, n)
        run("crowd", "read", 7500, 64)
        for n in 100, 1000, 7500: run("paced", "read", n, n, 7500)
        for n in levels: run("closed", "update", n, n)
        for n in 100, 1000, 7500: run("paced", "update", n, n, 5000)
        for n in levels: run("closed", "insert", n, n)
        sh("docker", "stop", "-t", "60", cid); sh("docker", "start", cid); up(); run("warm", "read", 64, 64, 0, 1, 5); time.sleep(2)
        for n in 1000, 7500: idle(n)
finally: rm(); shutil.rmtree(d, ignore_errors=True)
