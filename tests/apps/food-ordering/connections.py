"""Many clients at once: opens n connections, says hello and reads on each, then lets half of them go without a word and asks the rest again.
usage: connections.py <port of MongoDB> <port of KalkiDB> [n]"""
import re, resource, subprocess, sys, time
from probes import Conn

n = int(sys.argv[3]) if len(sys.argv) > 3 else 5000
resource.setrlimit(resource.RLIMIT_NOFILE, (min(n + 200, resource.getrlimit(resource.RLIMIT_NOFILE)[1]),) + resource.getrlimit(resource.RLIMIT_NOFILE)[1:])


def rss(port):
    p = subprocess.run(["pgrep", "-f", f"port {port} "], capture_output=True, text=True).stdout.split()
    return max((int(m[1]) for x in p if (m := re.search(r"VmRSS:\s+(\d+)", open(f"/proc/{x}/status").read()))), default=0) // 1024


for name, port in (("MongoDB", int(sys.argv[1])), ("KalkiDB", int(sys.argv[2]))):
    was = rss(port); t = time.time(); cs = []; bad = 0
    try:
        for _ in range(n): cs.append(Conn(port))
    except OSError as e: print(name, "stopped at", len(cs), e)
    ask = lambda c: isinstance(r := c.ask({"find": "a", "$db": "many"}), dict) and r["ok"] == 1
    bad = sum(not (c.ask({"hello": 1, "$db": "admin"}) and ask(c)) for c in cs); took = time.time() - t; full = rss(port)
    for c in cs[::2]: c.s.close()
    bad += sum(not ask(c) for c in cs[1::2]); time.sleep(1); left = Conn(port).ask({"serverStatus": 1, "$db": "admin"})["connections"]["current"]
    for c in cs[1::2]: c.s.close()
    print(f"{name}: {len(cs)} connections, {bad} without an answer, {took:.1f} s, memory {was} -> {full} MB, {left} counted after half have gone")
