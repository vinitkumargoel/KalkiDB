#!/usr/bin/env python3
"""Runs the test suite of PyMongo, MongoDB's own driver for Python, on a real MongoDB and on KalkiDB, and lists the tests that
only MongoDB passes. The suite holds the specification tests that all official drivers share.

  python3 tests/driverspecs/run.py                         # everything that talks to a server
  python3 tests/driverspecs/run.py change_stream cursor    # these files
  python3 tests/driverspecs/run.py --failed last.json      # only the files with failures in that run

MongoDB's results are kept in ~/.cache, so only the first run needs both servers. See README.md."""
import argparse, collections, concurrent.futures, glob, io, json, os, re, shutil, subprocess, sys, tarfile, tempfile, threading, time, xml.etree.ElementTree as ET
HERE = os.path.dirname(os.path.abspath(__file__)); ROOT = os.path.dirname(os.path.dirname(HERE)); sys.path.insert(0, f"{ROOT}/tests/harness")
import mongodb
from servers import Process, initiate

PYMONGO = "4.20.3"
# Files that never talk to a server like ours, or need an account or a service somewhere else
OTHER = {"auth_aws", "auth_oidc", "azure_helpers", "binary", "bson", "bson_binary_vector", "bson_corpus", "code", "daemon", "data_lake", "decimal128", "default_exports", "dns", "errors", "event_loggers",
         "fork", "fuzz_capture", "gcp_helpers", "json_util", "kms_connect", "kms_connect_prose", "mongos_load_balancing", "objectid", "ocsp_cache", "ocsp_support", "on_demand_csfle", "pyopenssl_context",
         "saslprep", "sfp", "son", "srv_polling", "ssl_support", "subinterpreters", "timestamp", "typing", "typing_strict", "uri_spec"}

def source():
    """PyMongo's source code with its tests, and a place to run them, both made once."""
    d = f"{mongodb.HOME}/pymongo-{PYMONGO}"
    if not os.path.exists(f"{d}/venv/ready"):
        print(f"Downloading PyMongo {PYMONGO}...", file=sys.stderr); shutil.rmtree(d, ignore_errors=True); os.makedirs(d)
        data = mongodb.fetch(f"https://codeload.github.com/mongodb/mongo-python-driver/tar.gz/refs/tags/{PYMONGO}")
        with tarfile.open(fileobj=io.BytesIO(data)) as t: t.extractall(d, filter="data")
        os.rename(glob.glob(f"{d}/mongo-python-driver-*")[0], f"{d}/source")
        subprocess.run([sys.executable, "-m", "venv", f"{d}/venv"], check=True)
        subprocess.run([f"{d}/venv/bin/pip", "-q", "install", "dnspython", "pytest", "pytest-asyncio", "pytest-timeout"], check=True); open(f"{d}/venv/ready", "w").close()
    return d

class Server:
    """A replica set of one member for one lane, made anew for each file."""
    def __init__(self, who, args): self.who, self.args, self.server = who, args, None
    def fresh(self):
        self.close(); home = tempfile.mkdtemp(prefix="driverspecs-", dir=self.args.tmp); more = ["--dbpath", "{data}", "--port", "{port}", "--replSet", "rs", "--setParameter", "enableTestCommands=true"]
        cmd = [*mongodb.program("mongod"), "--wiredTigerCacheSizeGB", "0.5", "--oplogSize", "990"] if self.who == "mongodb" else [self.args.binary]
        self.server = Process(self.who, cmd + more, home); initiate([self.server])
    def close(self):
        if self.server: self.server.stop(9); shutil.rmtree(self.server.home, ignore_errors=True)
        self.server = None
    def tests(self, name, only=()):
        """{test: [status, why]} for a file, or for some tests of it."""
        self.fresh(); out = f"{self.server.home}/out.xml"; src = f"{self.args.source}/source"
        cmd = [f"{self.args.source}/venv/bin/python", "-m", "pytest", "-q", *(only or [f"test/test_{name}.py"]), "-m", "default", "--timeout", str(self.args.timeout), "-p", "no:cacheprovider", "--junitxml", out]
        env = {**os.environ, "DB_IP": "127.0.0.1", "DB_PORT": str(self.server.port), "PYTHONDONTWRITEBYTECODE": "1"}
        p = subprocess.run(cmd, cwd=src, env=env, capture_output=True, text=True); r = {}
        crashed = self.server.proc.poll() is not None
        if os.path.exists(out):
            for c in ET.parse(out).iter("testcase"):
                key, status, why = f"{c.get('classname').split('.')[-1]}::{c.get('name')}", "pass", ""
                for x in c:
                    if x.tag in ("failure", "error"): status, why = "fail", re.sub(r"\s+", " ", f"{x.get('message')} {x.text or ''}")[:600]
                    elif x.tag == "skipped" and status == "pass": status, why = "skip", x.get("message") or ""
                r[key] = [status, why]
        if crashed or not r: r["(whole file)"] = ["fail", "the server crashed: " + self.server.log(5) if crashed else (p.stdout + p.stderr)[-600:]]
        return r

def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("files", nargs="*", help="names without test_ and .py"); ap.add_argument("--binary", default=f"{ROOT}/target/release/kalkidb"); ap.add_argument("--jobs", type=int, default=os.cpu_count())
    ap.add_argument("--timeout", type=float, default=45); ap.add_argument("--json", help="write every result to this file"); ap.add_argument("--failed", help="run the files with failures in this result file")
    ap.add_argument("--again", action="store_true", help="run MongoDB again too"); ap.add_argument("--tmp", default="/dev/shm" if os.path.isdir("/dev/shm") else None)
    args = ap.parse_args(); args.source = source(); args.binary = os.path.abspath(args.binary); begin = time.time()
    names = args.files or sorted({os.path.basename(f)[5:-3] for f in glob.glob(f"{args.source}/source/test/test_*.py")} - OTHER)
    if args.failed: names = sorted({r["test"].split("::")[0] for r in json.load(open(args.failed)) if r["mongodb"] == "pass" and r["ours"] != "pass"})
    cache_file = f"{mongodb.HOME}/driverspecs-{mongodb.VERSION}-{PYMONGO}.json"; cache = json.load(open(cache_file)) if os.path.exists(cache_file) and not args.again else {}
    lock, results, took = threading.Lock(), [], cache.setdefault("(seconds)", {}); names.sort(key=lambda n: -took.get(n, 5)); queue = list(names)
    def lane(_):
        servers = {w: Server(w, args) for w in ("mongodb", "ours")}
        try:
            while True:
                with lock:
                    if not queue: return
                    name = queue.pop(0)
                if name not in cache: real = servers["mongodb"].tests(name)
                else: real = cache[name]
                servers["mongodb"].close(); start = time.time(); ours = servers["ours"].tests(name); took[name] = round(time.time() - start, 1)
                worse = lambda: [t for t, r in ours.items() if r[0] != "pass" and real.get(t, ["pass"])[0] == "pass"]
                # what fails is tried once more on its own: some of these tests depend on how fast the machine is
                bad = [t for t in worse() if "::" in t and ours[t][0] == "fail"]
                if 0 < len(bad) <= 40: ours.update(servers["ours"].tests(name, [f"test/test_{name}.py::{t}" for t in bad]))
                with lock:
                    if "(whole file)" not in real: cache[name] = real
                    for t in {**real, **ours}: results.append({"test": f"{name}::{t}", "mongodb": real.get(t, ["", ""])[0], "ours": ours.get(t, ["", ""])[0], "why": ours.get(t, ["", ""])[1]})
                    for t in worse(): print(f"{ours[t][0].upper():5}{name}::{t}: {ours[t][1][:300]}", flush=True)
        finally:
            for s in servers.values(): s.close()
    with concurrent.futures.ThreadPoolExecutor(args.jobs) as pool: list(pool.map(lane, range(args.jobs)))
    old = json.load(open(cache_file)) if os.path.exists(cache_file) else {}; json.dump({**old, **cache}, open(cache_file, "w"))
    if args.json: json.dump(sorted(results, key=lambda r: r["test"]), open(args.json, "w"), indent=1)
    n = collections.Counter(r["ours"] == "pass" for r in results if r["mongodb"] == "pass")
    print(f"\n{n[True]} of the {n[True] + n[False]} tests that MongoDB passes pass here too, in {time.time() - begin:.0f} s. {sum(r['mongodb'] not in ('pass', '') for r in results)} are not for this kind of server, or fail on MongoDB as well.")
    if not n and (names or not args.failed):   # a broken venv or a wrong name fails on both servers, and would count as nothing
        print("Nothing was compared: no test passed on MongoDB."); return 1
    return 1 if n[False] else 0

if __name__ == "__main__": sys.exit(main())
