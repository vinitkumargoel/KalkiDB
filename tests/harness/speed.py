#!/usr/bin/env python3
"""Compares the speed and memory of two builds, or of a build and MongoDB, on the same machine at the same time.
usage: speed.py <before> <after> [options]     <before> and <after> are server binaries; "mongodb" is the real MongoDB 9.0.9
  python3 speed.py /tmp/main/kalkidb target/release/kalkidb     is this change slower, or bigger? Exit code 1 if so
  python3 speed.py mongodb target/release/kalkidb --queries         which kinds of query are slower than in MongoDB?
Both servers run all the time and take turns in short slices, so that a busy moment of the machine hits both. The servers use
the first half of the CPUs and the clients the other half. Work runs on several servers of each build, because how the
system happened to lay out one server's data can alone make 30% difference."""
import argparse, json, os, signal, statistics, subprocess, sys, tempfile, time
HERE = os.path.dirname(os.path.abspath(__file__)); sys.path[:0] = [HERE]; sys.dont_write_bytecode = True
import mongodb, queries
from servers import Lab
from common.wire import Lost, Wire

P = argparse.ArgumentParser(usage=__doc__.replace("%", "%%"))
P.add_argument("before"); P.add_argument("after")
P.add_argument("--queries", action="store_true", help="only the queries"); P.add_argument("--load", action="store_true", help="only the load, memory and disk")
P.add_argument("--only", default="", help="only work with this text in its name"); P.add_argument("--rounds", type=int, default=8)
P.add_argument("--docs", type=int, default=200_000); P.add_argument("--tolerance", type=float, default=7, help="percent"); P.add_argument("--json")

CPUS = os.cpu_count(); SERVER = f"0-{max(CPUS // 2 - 1, 0)}"; CLIENT = f"{min(CPUS // 2, CPUS - 1)}-{CPUS - 1}"
LOAD = [("read by id, 64 clients", "read", 64), ("read by id, 1 client", "read", 1), ("no work (ping)", "ping", 64), ("indexed query", "query", 64), ("group by", "group", 16), ("full scan", "scan", 2),
        ("update", "update", 64), ("mixed reads and writes", "mixed", 64), ("insert", "insert", 64), ("insert confirmed on disk", "insertj", 64)]

class Speed(Lab):
    """Servers on a real disk, held to their half of the CPUs."""
    def __init__(self): self.home = None; super().__init__("/bin/true"); os.rmdir(self.home); self.home = tempfile.mkdtemp(prefix="speed-", dir="/var/tmp")
    def server(self, name, what):
        threads = str(max(CPUS // 2, 1))
        cmd = [*mongodb.program("mongod"), "--bind_ip", "127.0.0.1"] if what == "mongodb" else [os.path.abspath(what), "--threads", threads]
        return self.add(name, ["taskset", "-c", SERVER, *cmd, "--dbpath", "{data}", "--port", "{port}"])
def generator():
    """The load generator of tests/bench, built when its source is newer."""
    src, out = f"{HERE}/../bench/load.c", f"{mongodb.HOME}/load"
    if not os.path.exists(src): sys.exit("tests/bench/load.c is missing: run this from a checkout of the repository")
    os.makedirs(mongodb.HOME, exist_ok=True)
    if not os.path.exists(out) or os.path.getmtime(out) < os.path.getmtime(src): subprocess.run(["cc", "-O2", "-pthread", "-o", out, src], check=True)
    return out
def memory(p):
    """The server's own memory in MB, without files that the system caches for it."""
    with open(f"/proc/{p.proc.pid}/status") as f: return next(int(l.split()[1]) for l in f if l.startswith("RssAnon")) / 1024
def disk(p): return sum(os.stat(os.path.join(r, f)).st_blocks * 512 for r, _, fs in os.walk(p.home) for f in fs) / 1e6
def must(w, cmd, db="bench"):
    r = w.run({**cmd, "$db": db})
    if r.get("ok") != 1 or r.get("writeErrors"): raise SystemExit(f"{next(iter(cmd))} failed: {str(r)[:300]}")
    return r

class Report:
    """Collects pairs of figures. For rates more is better, for times and sizes less."""
    def __init__(self, tolerance): self.rows, self.tolerance = [], tolerance / 100
    def measure(self, name, take, unit, more_is_better=False, slack=0):
        """take() gives two lists of figures taken in turns. What looks worse is measured twice more, because one of many figures always looks bad by chance."""
        a, b = take()
        if not a or not b: self.rows.append({"name": name, "before": a and statistics.median(a), "after": b and statistics.median(b), "unit": unit, "verdict": "not in both"}); self.show(); return
        verdict, times = self.judge(a, b, more_is_better, slack)
        for _ in range(2):
            if verdict == "WORSE": a, b = take(); verdict, times = self.judge(a, b, more_is_better, slack)
        self.rows.append({"name": name, "before": statistics.median(a), "after": statistics.median(b), "unit": unit, "times": times, "verdict": verdict}); self.show()
    def judge(self, a, b, more_is_better, slack):
        """Worse only if the median and the best are, and three quarters of the pairs agree."""
        ratios = sorted((x / y if more_is_better else y / x) if x and y else 1.0 for x, y in zip(a, b)); mid = statistics.median(ratios)   # above 1: worse
        best = max(a) / max(b) if more_is_better else min(b) / min(a); limit = 1 + self.tolerance
        if min(mid, best) > limit and ratios[len(ratios) // 4] > 1 and abs(statistics.median(b) - statistics.median(a)) > slack: return "WORSE", 1 / mid
        return ("better" if max(mid, best) < 1 / limit and ratios[-1 - len(ratios) // 4] < 1 else "same"), 1 / mid
    def show(self):
        r = self.rows[-1]; f = lambda v: "-" if v in (None, []) else f"{v:,.0f}" if v >= 100 else f"{v:,.3g}"
        print(f"{r['name']:42} {f(r['before']):>12} {f(r['after']):>12} {r['unit']:7} {('%.2fx' % r['times']) if 'times' in r else '':>8}  {r['verdict']}", flush=True)

COPIES = 4
def load_test(lab, report, args):
    run = generator(); order = [("before", "after"), ("after", "before")] * (COPIES // 2); servers = {"before": [], "after": []}
    def go(p, work, conns, secs):
        r = subprocess.run(["taskset", "-c", CLIENT, run, str(p.port), work.removesuffix("j"), str(conns), str(min(conns, max(CPUS // 2, 1))), str(secs), str(args.docs), str(int(work.endswith("j")))], capture_output=True, text=True)
        if r.returncode: raise SystemExit(f"{p.name}: {work} failed: {r.stderr[-300:]}\n{p.log()}")
        x = json.loads(r.stdout)
        if x["errs"]: raise SystemExit(f"{p.name}: {work}: {x['errs']} wrong answers")
        return x
    def turns(name, f, unit, more_is_better=False, slack=0, rounds=COPIES):
        """The same on every pair of servers, now one build first and then the other."""
        def take():
            got = {"before": [], "after": []}
            for i in range(rounds):
                for side in order[i % COPIES]: got[side].append(f(servers[side][i % COPIES]))
            return got["before"], got["after"]
        report.measure(name, take, unit, more_is_better, slack)
    def fresh(p, cmd): w = Wire(p.port); w.run({**cmd, "$db": "bench"}); w.close()   # may be the first time, so any answer will do
    def fill(p): fresh(p, {"drop": "docs"}); return go(p, "load", 8, 0)["ops_s"]
    def index(p):
        fresh(p, {"dropIndexes": "docs", "index": "ix"}); w = Wire(p.port); start = time.time(); must(w, {"createIndexes": "docs", "indexes": [{"key": {"group": 1, "created": -1}, "name": "ix"}]}); w.close(); return time.time() - start
    def connections(p):
        held = memory(p); idle = [Wire(p.port) for _ in range(500)]; [must(w, {"ping": 1}) for w in idle]; kb = (memory(p) - held) * 1024 / 500; [w.close() for w in idle]; return max(kb, .01)
    def restart(p):
        p.stop(); start = time.time(); p.start(); w = Wire(p.port); must(w, {"count": "docs"}); w.close(); return time.time() - start
    for pair in order:
        for side in pair: servers[side].append(lab.server(side, getattr(args, side)))
    time.sleep(1); turns("memory, idle", memory, "MB", slack=1); turns("bulk load", fill, "docs/s", True)
    time.sleep(1); os.sync(); turns(f"memory, {args.docs:,} documents", memory, "MB", slack=1); turns("disk", disk, "MB", slack=5)
    turns("build an index", index, "s", slack=.02); turns("memory, with a second index", memory, "MB", slack=1)
    for name, work, conns in LOAD:
        if args.only not in name: continue
        for p in servers["before"] + servers["after"]: go(p, work, conns, .1)
        turns(name, lambda p: go(p, work, conns, .3)["ops_s"], "/s", True, rounds=args.rounds)
        if name == LOAD[0][0]: turns("memory, after 64 clients", memory, "MB", slack=1)
    turns("memory for each of 500 connections", connections, "KB", slack=2); turns("start again with the data", restart, "s", slack=.05)
    for p in servers["before"] + servers["after"]: p.stop()

def query_test(lab, report, args):
    pairs = [{side: lab.server(side, getattr(args, side)) for side in order} for order in (("before", "after"), ("after", "before"))]
    everyone = [p for pair in pairs for p in pair.values()]; wires = {p: Wire(p.port) for p in everyone}
    docs, few = list(queries.documents()), list(queries.small())
    for p in everyone:
        for i in range(0, len(docs), 5000): must(wires[p], {"insert": "d", "documents": docs[i:i + 5000]})
        must(wires[p], {"insert": "small", "documents": few})
    def once(p, cmd): start = time.perf_counter(); wires[p].raw({**cmd, "$db": "bench"}); return (time.perf_counter() - start) * 1000
    def ready(p, indexes, cmd):
        """Makes the indexes and warms up. Gives how many runs fill a slice of about 20 ms, or 0 if the server can't do it."""
        wires[p].run({"dropIndexes": "d", "index": "*", "$db": "bench"})
        for i, key in enumerate(indexes):
            if wires[p].run({"createIndexes": "d", "indexes": [{"key": key, "name": f"i{i}"}], "$db": "bench"}).get("ok") != 1: return 0
        return max(1, min(200, int(20 / min(once(p, cmd) for _ in range(3))))) if wires[p].run({**cmd, "$db": "bench"}).get("ok") == 1 else 0
    os.sched_setaffinity(0, range(CPUS // 2, CPUS) if CPUS > 1 else [0])
    for name, indexes, cmd in queries.QUERIES:
        if args.only not in name: continue
        runs = {p: ready(p, indexes, cmd) for p in everyone}
        def take():
            got = {"before": [], "after": []}
            for i in range(args.rounds):
                pair = pairs[i % 2]
                for side in pair if i // 2 % 2 else reversed(pair):
                    if n := runs[pair[side]]: got[side].append(statistics.median(once(pair[side], cmd) for _ in range(n)))
            return got["before"], got["after"]
        report.measure(name, take, "ms", slack=.01)
    for p in everyone: wires[p].close(); p.stop()

def main():
    args = P.parse_args(); report = Report(args.tolerance); lab = Speed(); signal.signal(signal.SIGTERM, lambda *_: sys.exit(1))
    print(f"{'':42} {'before':>12} {'after':>12} {'':7} {'after is':>8}  (above 1x is faster or smaller)")
    try:
        if not args.queries: load_test(lab, report, args)
        if not args.load: query_test(lab, report, args)
    except Lost as e: sys.exit(f"a server stopped answering: {e}\n" + "\n".join(p.log() for p in lab.procs))
    finally: lab.close()
    worse = [r["name"] for r in report.rows if r["verdict"] == "WORSE"]; missing = [r["name"] for r in report.rows if r["verdict"] == "not in both"]
    print(f"\n{len(worse)} worse" + (f": {', '.join(worse)}" if worse else "") + (f"\nNot in both: {', '.join(missing)}" if missing else ""))
    if args.json:
        with open(args.json, "w") as f: json.dump(report.rows, f, indent=1)
    return int(bool(worse))
if __name__ == "__main__": sys.exit(main())
