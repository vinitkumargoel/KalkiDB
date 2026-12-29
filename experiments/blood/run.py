#!/usr/bin/env python3
"""Runs the programs in turns, each in a container of its own with 2 GB and 2 cores. run.py parts|server ROUNDS NAME... > results
The directory /tmp/bench has the programs, docs.bin and text.bin; README.md says how they are made."""
import json, os, subprocess, sys, time

BOX = ["docker", "run", "--rm", "--memory=2g", "--memory-swap=2g", "--cpuset-cpus=0,1", "--network=host", "-v", "/tmp/bench:/b:ro"]
PARTS = [["index", "num", "1000000"], ["index", "text", "1000000"], ["fields", "/b/docs.bin", "20"], ["squeeze", "/b/docs.bin", "docs", "8"], ["squeeze", "/b/text.bin", "text", "20"]]

def cgroup_peak(pid):
    # version 1 of cgroups, as here
    path = [l.split(":")[2].strip() for l in open(f"/proc/{pid}/cgroup") if ":memory:" in l][0]
    return int(open(f"/sys/fs/cgroup/memory{path}/memory.max_usage_in_bytes").read()) // 1024

def status(pid):
    f = dict(l.split(":", 1) for l in open(f"/proc/{pid}/status"))
    t = open(f"/proc/{pid}/stat").read().rsplit(")", 1)[1].split()
    return {"rss": int(f["VmRSS"].split()[0]), "peak": int(f["VmHWM"].split()[0]), "cpu": (int(t[11]) + int(t[12])) / os.sysconf("SC_CLK_TCK")}

def parts(name, round):
    for p in PARTS:
        out = subprocess.run(BOX + ["ubuntu:24.04", f"/b/{name}", *p], capture_output=True, text=True, check=True).stdout
        for l in out.splitlines():
            print(json.dumps({"name": name, "round": round, "row": l.split()}), flush=True)

def server(name, round, conns=64, count=500000, secs=4):
    box = f"kb-{name}-{round}"
    port = str(29000 + os.getpid() % 1000)
    subprocess.run(BOX + ["-d", "--name", box, "ubuntu:24.04", f"/b/{name}", "serve", port], check=True, capture_output=True)
    try:
        time.sleep(1)
        pid = int(subprocess.run(["docker", "inspect", "-f", "{{.State.Pid}}", box], capture_output=True, text=True, check=True).stdout)
        say = lambda row: print(json.dumps({"name": name, "round": round, "conns": conns, "row": row}), flush=True)
        say(["idle", status(pid)])
        load = subprocess.Popen(["taskset", "-c", "2,3", "/tmp/bench/load", f"127.0.0.1:{port}", str(count), str(conns), str(secs)], stdout=subprocess.PIPE, text=True)
        before = status(pid)
        for l in load.stdout:
            now = status(pid)
            say(l.split() + [{**now, "cpu": round_(now["cpu"] - before["cpu"])}])
            before = now
        assert load.wait() == 0
        say(["cgroup_peak", cgroup_peak(pid)])
    finally:
        subprocess.run(["docker", "rm", "-f", box], capture_output=True)

round_ = lambda x: __builtins__.round(x, 2)
if __name__ == "__main__":
    what, rounds, names = sys.argv[1], int(sys.argv[2]), sys.argv[3:]
    for r in range(rounds):
        for n in names[r % len(names):] + names[:r % len(names)]:
            parts(n, r) if what == "parts" else server(n, r, *map(int, os.environ.get("LOAD", "64 500000 4").split()))
