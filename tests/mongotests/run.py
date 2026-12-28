#!/usr/bin/env python3
"""Runs MongoDB's own server tests (jstests) on a real MongoDB and on KalkiDB, and lists those that only MongoDB passes.

  python3 tests/mongotests/run.py core aggregation            # directories or files under jstests/
  python3 tests/mongotests/run.py --failed last.json          # only those that failed in that run

MongoDB's results are kept in ~/.cache, so only the first run needs both servers. See README.md."""
import argparse, collections, concurrent.futures, glob, json, os, re, shutil, signal, subprocess, sys, tempfile, threading, time
HERE = os.path.dirname(os.path.abspath(__file__)); ROOT = os.path.dirname(os.path.dirname(HERE)); sys.path.insert(0, f"{ROOT}/tests/harness")
import mongodb
from servers import free_port

TAG = f"r{mongodb.VERSION}"
def source():
    """MongoDB's source code, fetched once: only the tests and the JavaScript part of its test shell."""
    if os.environ.get("MONGO_SOURCE"): return os.path.abspath(os.environ["MONGO_SOURCE"])
    d = f"{mongodb.HOME}/mongo-{TAG}"
    if not os.path.exists(f"{d}/jstests/core"):
        print(f"Downloading MongoDB's tests, {TAG}...", file=sys.stderr); shutil.rmtree(d, ignore_errors=True)
        env = {**os.environ, "GIT_LFS_SKIP_SMUDGE": "1"}
        subprocess.run(["git", "clone", "-q", "--depth", "1", "--branch", TAG, "--filter=blob:none", "--sparse", "https://github.com/mongodb/mongo", d], check=True, env=env)
        subprocess.run(["git", "-C", d, "sparse-checkout", "set", "jstests", "src/mongo/shell", "src/mongo/base", "src/mongo/scripting/mozjs/common", "src/third_party/fast_check"], check=True, env=env)
    return d

# How the servers of a directory are started. MongoDB runs the same directories in more ways than this (its "suites").
REPLSET = ("change_streams", "core/txns", "core/query/query_settings", "write_path", "core/administrative/block_replica_set_writes")
ALONE = ("noPassthrough", "replsets", "disk", "auth", "readonly", "product_limits", "slow1", "serial_run")   # these start their own servers
# Tags of tests that are about something else than a server like ours
OTHER = {"requires_sharding", "requires_mongobridge", "requires_mongot", "featureFlagExtensionsAPI", "uses_transitioning_replica_set", "requires_latch_analyzer"}

def kind(test):
    if any(test.startswith(d) for d in REPLSET): return "replset"
    return "own" if test.split("/")[0] in ALONE else "single"

def tags(text):
    m = re.search(r"@tags:\s*\[(.*?)\]", text, re.S)
    return set(re.findall(r"[\w:]+", re.sub(r"(//|#).*|^\s*\*", "", m.group(1), flags=re.M))) if m else set()

class Server:
    """One server for one lane, with its own directory, that is started again when a test has killed it."""
    def __init__(self, who, kind, args):
        self.who, self.kind, self.args, self.home, self.proc, self.used = who, kind, args, tempfile.mkdtemp(prefix="mongotests-", dir=args.tmp), None, 0
    def command(self):
        if self.who == "mongodb": return [*mongodb.program("mongod"), "--setParameter", "enableTestCommands=1", "--wiredTigerCacheSizeGB", "0.5"]
        return [self.args.binary, *self.args.option]
    def shell(self): return [os.environ.get("NODE", "node"), "--experimental-vm-modules", "--no-warnings", "--stack-size=4000", f"{HERE}/shell.mjs"]
    def env(self): return {**os.environ, "MONGO_SOURCE": self.args.source, "MONGOD": json.dumps(self.command()), "MONGO_DATA": f"{self.home}/own", "MONGO_TOOLS": json.dumps(mongodb.program("{name}")), **({"MONGO_LENIENT": "1"} if self.who == "ours" else {})}
    def start(self):
        self.stop(); shutil.rmtree(self.home, ignore_errors=True); os.makedirs(f"{self.home}/data"); os.makedirs(f"{self.home}/own"); self.used = 0
        if self.kind == "own": return
        self.port = free_port(); more = ["--replSet", "rs", "--oplogSize", "990"] if self.kind == "replset" else []
        self.log = open(f"{self.home}/log", "wb"); self.proc = subprocess.Popen([*self.command(), "--dbpath", f"{self.home}/data", "--port", str(self.port), *more], stdout=self.log, stderr=self.log)
        ready = "for (let i = 0; i < 300; i++) { if (db.hello().isWritablePrimary) quit(0); sleep(50); } quit(1)"
        if self.kind == "replset": ready = f"db.adminCommand({{replSetInitiate: {{_id: 'rs', members: [{{_id: 0, host: '127.0.0.1:{self.port}'}}]}}}}); " + ready
        for _ in range(100):
            if subprocess.run([*self.shell(), "--port", str(self.port), "--eval", ready], env=self.env(), capture_output=True).returncode == 0: return
            if self.proc.poll() is not None: break
            time.sleep(.1)
        raise SystemExit(f"{self.who} did not start: {open(self.home + '/log', errors='replace').read()[-2000:]}")
    def stop(self):
        if self.proc and self.proc.poll() is None: self.proc.kill(); self.proc.wait()
        self.proc = None
    def close(self): self.stop(); shutil.rmtree(self.home, ignore_errors=True)
    def run(self, test):
        """(status, seconds, output)"""
        if self.kind == "own" or self.proc is None or self.used >= 25: self.start()
        self.used += 1; name = os.path.basename(test)[:-3]; data = {"testName": name, "enableTestCommands": True, "testingDiagnosticsEnabled": True, "setParameters": {}, "setParametersMongos": {}, "storageEngine": "wiredTiger", "enableOTELTracing": False, "traceExceptions": False, "skipCheckOrphans": True}
        where = ["--nodb"] if self.kind == "own" else ["--port", str(self.port)]; begin = time.time()
        p = subprocess.Popen([*self.shell(), *where, "--testData", json.dumps(data), f"jstests/{test}"], cwd=self.home, env=self.env(), stdout=subprocess.PIPE, stderr=subprocess.STDOUT, start_new_session=True)
        try: out, _ = p.communicate(timeout=self.args.timeout); status = "pass" if p.returncode == 0 else "fail"
        except subprocess.TimeoutExpired: os.killpg(p.pid, signal.SIGKILL); out, _ = p.communicate(); status = "timeout"
        out = out.decode("utf8", "replace")
        if self.proc and self.proc.poll() is not None: status = "crash"; out += f"\n*** the server ended with exit code {self.proc.returncode}\n" + open(f"{self.home}/log", errors="replace").read()[-3000:]
        if status != "pass": self.stop() if self.kind != "own" else None; self.proc = None if self.kind != "own" else self.proc
        else: self.clean()
        if status == "pass" and re.search(r"^(Skipping|jsTestLog.*[Ss]kipping) (this )?test", out, re.M): status = "pass"
        return status, round(time.time() - begin, 1), out
    def clean(self):
        """What a test leaves behind must not disturb the next one."""
        if self.kind == "own": return
        code = "db.getMongo().getDBNames().forEach(n => { if (!['admin','local','config'].includes(n)) db.getSiblingDB(n).dropDatabase(); })"
        if subprocess.run([*self.shell(), "--port", str(self.port), "--eval", code], env=self.env(), capture_output=True, timeout=120).returncode: self.stop(); self.proc = None

def reason(out):
    """The line that says why a test failed."""
    m = re.search(r"^uncaught exception: (.*(?:\n(?!    at ).*){0,6})", out, re.M)
    return re.sub(r"\s+", " ", m.group(1))[:600] if m else out.strip()[-300:]

def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("tests", nargs="*", default=[]); ap.add_argument("--binary", default=f"{ROOT}/target/release/kalkidb"); ap.add_argument("--jobs", type=int, default=os.cpu_count())
    ap.add_argument("--timeout", type=float, default=90); ap.add_argument("--json"); ap.add_argument("--failed", help="run again what failed in this result file"); ap.add_argument("--logs", help="directory for the output of tests that fail on ours")
    ap.add_argument("--option", action="append", default=[], help="an option for our server"); ap.add_argument("--again", action="store_true", help="run MongoDB again too"); ap.add_argument("--all", action="store_true", help="also those in skip.txt"); ap.add_argument("--only-mongodb", action="store_true"); ap.add_argument("--tmp", default="/dev/shm" if os.path.isdir("/dev/shm") else None)
    args = ap.parse_args(); args.source = source(); args.binary = os.path.abspath(args.binary); base = f"{args.source}/jstests"
    tests = []
    for t in args.tests:
        p = f"{base}/{t}"; tests += [p] if p.endswith(".js") else sorted(glob.glob(f"{p}/**/*.js", recursive=True))
    tests = [os.path.relpath(t, base) for t in tests]
    if args.failed: tests += [r["test"] for r in json.load(open(args.failed))["results"] if r["ours"] not in ("pass", "") and r["mongodb"] == "pass"]
    known, chosen = {l.split()[0]: l.split(None, 1)[1].strip() for l in open(f"{HERE}/skip.txt") if l.strip() and l[0] != "#"} if not args.all else {}, []
    skipped = collections.Counter()
    for t in dict.fromkeys(tests):
        text = open(f"{base}/{t}", errors="replace").read(); g = tags(text)
        why = next((w for k, w in known.items() if t == k or k.endswith("/") and t.startswith(k)), None)
        if "/libs/" in t or "/extras/" in t or "/data/" in t: continue
        if re.search(r"new (ShardingTest|QueryableEncryption|MongotMock)\b", text): why = why or "sharding, or a server of another kind"
        if g & OTHER: why = why or ", ".join(sorted(g & OTHER))
        if why: skipped[why] += 1
        else: chosen.append(t)
    cache_file = f"{mongodb.HOME}/mongotests-{TAG}.json"; cache = json.load(open(cache_file)) if os.path.exists(cache_file) and not args.again else {}
    results, lock, begin = [], threading.Lock(), time.time(); queues = collections.defaultdict(list)
    for t in chosen: queues[kind(t)].append(t)
    if args.logs: os.makedirs(args.logs, exist_ok=True)
    def lane(k, queue):
        servers = {}
        def on(who, t):
            if who not in servers: servers[who] = Server(who, k, args)
            return servers[who].run(t)
        try:
            while True:
                with lock:
                    if not queue: return
                    t = queue.pop(0)
                r = {"test": t}
                if t in cache: r["mongodb"], r["mongodb_s"], r["mongodb_why"] = cache[t]
                else:
                    r["mongodb"], r["mongodb_s"], out = on("mongodb", t); r["mongodb_why"] = "" if r["mongodb"] == "pass" else reason(out)
                    with lock:
                        cache[t] = [r["mongodb"], r["mongodb_s"], r["mongodb_why"]]
                        if args.logs and r["mongodb"] != "pass": open(f"{args.logs}/{t.replace('/', '__')}.mongodb", "w").write(out[-200000:])
                r["ours"], r["why"] = "", ""
                if r["mongodb"] == "pass" and not args.only_mongodb:
                    r["ours"], r["ours_s"], out = on("ours", t)
                    if r["ours"] != "pass":
                        r["why"] = reason(out)
                        if args.logs: open(f"{args.logs}/{t.replace('/', '__')}", "w").write(out[-200000:])
                with lock:
                    results.append(r)
                    if r["ours"] not in ("pass", ""): print(f"{r['ours'].upper():8}{t}: {r['why'][:300]}", flush=True)
                    if len(results) % 100 == 0: print(f"... {len(results)} of {len(chosen)} in {time.time() - begin:.0f} s", file=sys.stderr, flush=True)
        finally:
            for s in servers.values(): s.close()
    with concurrent.futures.ThreadPoolExecutor(args.jobs) as pool:
        for k, q in queues.items(): list(pool.map(lambda _: lane(k, q), range(args.jobs)))
    os.makedirs(mongodb.HOME, exist_ok=True)
    old = json.load(open(cache_file)) if os.path.exists(cache_file) else {}; json.dump({**old, **cache}, open(cache_file, "w"))
    results.sort(key=lambda r: r["test"]); n = collections.Counter((r["mongodb"] == "pass", r["ours"]) for r in results); ok = sum(r["mongodb"] == "pass" for r in results)
    if args.json: json.dump({"results": results, "skipped": skipped}, open(args.json, "w"), indent=1)
    print(f"\n{n[True, 'pass']} of the {ok} tests that MongoDB passes pass here too" + "".join(f", {v} {k[1]}" for k, v in sorted(n.items()) if k[0] and k[1] not in ("pass", "")) + f". {len(results) - ok} need something this shell or machine doesn't have. Left out: {sum(skipped.values())}.")
    if not ok and (tests or not args.failed):   # a mistyped directory runs nothing; a result file without failures may
        print("Nothing was compared: no test passed on MongoDB."); return 1
    return 1 if any(k[0] and k[1] not in ("pass", "") for k in n) else 0

if __name__ == "__main__": sys.exit(main())
