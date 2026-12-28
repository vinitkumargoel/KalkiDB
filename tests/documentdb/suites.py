#!/usr/bin/env python3
"""Runs two suites that others wrote for servers which speak MongoDB's protocol: DocumentDB's driver tests (Python) and
FerretDB's integration tests (Go). Prints what fails and isn't in known.txt. README.md tells more."""
import argparse, glob, json, os, re, subprocess, sys, tempfile, threading, time
HERE = os.path.dirname(os.path.abspath(__file__)); sys.path[:0] = [f"{HERE}/../harness"]; sys.dont_write_bytecode = True
import mongodb
from servers import Lab, command, initiate

SUITES = {"drivers": ("https://github.com/documentdb/functional-tests.git", "e8ef0c167b018d7ccd8ff72c225cf3536038d2ba"),
          "ferretdb": ("https://github.com/FerretDB/FerretDB.git", "799235dab9e350655e72e65a0b24d849f7d68143"),
          "sql": ("https://github.com/documentdb/documentdb.git", "27aedcc60b0ef91a304bbed0cac28b3a2f18b312")}   # sql.py's
ABORTED = []   # runs that ended early: what failed in them is no full list
KNOWN = f"{HERE}/known.txt"
# these need the separate search service that MongoDB sells
SEARCH = ("operator/stages/search", "operator/stages/searchMeta", "operator/stages/vectorSearch")

def run(*a, **k): return subprocess.run(a, check=True, **k)
def source(name):
    """The suite's own repository at the commit that known.txt was made with. Nothing of it is kept in this one."""
    url, commit = SUITES[name]; at = f"{mongodb.HOME}/{name}-{commit[:12]}"
    if not os.path.exists(f"{at}/.complete"):
        print(f"Downloading {url}...", file=sys.stderr, flush=True); run("git", "init", "-q", at)
        run("git", "-C", at, "fetch", "-q", "--depth", "1", url, commit); run("git", "-C", at, "checkout", "-q", "FETCH_HEAD"); open(f"{at}/.complete", "w").close()
    return at

def drivers(a, server, _, home):
    at = source("drivers"); venv = f"{at}/.venv"
    if not os.path.exists(f"{venv}/.complete"):
        run(sys.executable, "-m", "venv", venv); run(f"{venv}/bin/pip", "install", "-q", "-r", f"{at}/requirements.txt"); open(f"{venv}/.complete", "w").close()
    command(server, {"setParameter": 1, "ttlMonitorSleepSecs": 1})   # some tests wait for documents to expire
    tests = "documentdb_tests/compatibility/tests"; paths = [f"{tests}/{x}" for x in a.path] or [tests]; out = f"{home}/results"; env = {**os.environ, "RECORD": out, "PYTHONPATH": f"{HERE}:{at}", "COLUMNS": "200"}
    for x in paths:
        if not os.path.exists(f"{at}/{x}"): sys.exit(f"there is no {at}/{x}")
    aborted = {}
    def pytest(*more):
        c = [f"{venv}/bin/python", "-m", "pytest", "-c", "documentdb_tests/pytest.ini", "-p", "recorder", "-q", "-q", "--color=no", "--tb=short", "--timeout=60", "--connection-string", f"mongodb://127.0.0.1:{server.port}/?directConnection=true",
             "--engine-name", "mongodb", *(f"--ignore-glob=*/{s}" for s in SEARCH), *(["-k", a.only] if a.only else []), *more, *paths]
        with open(f"{home}/log", "ab") as log: code = subprocess.run(c, cwd=at, env=env, stdout=log, stderr=log).returncode
        # 1: some tests failed. 5: none chosen. Anything else: the run ended early, and what did not run is just missing
        if code not in (0, 1, 5): ABORTED.append(f"pytest {' '.join(more)}"); aborted[ABORTED[-1]] = ("failed", f"pytest ended with exit code {code}:\n" + open(f"{home}/log", errors="replace").read()[-3000:])
    pytest("-n", str(a.jobs)); pytest("-p", "no:xdist", "-m", "no_parallel")   # some change settings of the whole server
    if not os.path.exists(out): sys.exit(open(f"{home}/log", errors="replace").read()[-3000:])
    return {**{r["test"].removeprefix("compatibility/tests/"): (r["result"], r["text"]) for r in map(json.loads, open(out))}, **aborted}

def ferretdb(a, server, other, home):
    at = f"{source('ferretdb')}/integration"; built = f"{at}/.built"; os.makedirs(built, exist_ok=True); parts = [".", "admin", "aggregation", "auth", "cursor", "diag", "query", "session"]
    for p in parts:
        # the version of Go that is there does, instead of one more download
        if not os.path.exists(f"{built}/{p}.test"): run("go", "test", "-c", "-o", f"{built}/{p}.test", f"./{p}", cwd=at, env={**os.environ, "GOTOOLCHAIN": "local", "GOFLAGS": "-mod=mod"})
    # "Compat" tests ask both servers and compare: MongoDB can't differ from itself
    def slices(p): return [["-test.skip", "Compat"]] + ([["-test.run", "^TestQ.*Compat"], ["-test.run", "^Test[^Q].*Compat"]] if other is not server and p in (".", "query") else [])
    jobs = [(p, s) for p in parts for s in ([["-test.run", a.only]] if a.only else slices(p))]; out, lock = {}, threading.Lock()
    def work():
        while True:
            with lock:
                if not jobs: return
                p, s = jobs.pop(0)
            r = subprocess.run([f"{built}/{p}.test", "-test.v", "-test.parallel", "2", "-test.timeout", "15m", f"-target-url=mongodb://127.0.0.1:{server.port}/", "-target-backend=mongodb", f"-compat-url=mongodb://127.0.0.1:{other.port}/", "-log-level=error", "-otel-traces-url=", *s],
                               cwd=f"{at}/{p}", capture_output=True, text=True, errors="replace")
            text, now = {}, None
            for l in (r.stdout + r.stderr).splitlines():
                if l.startswith("panic:"): out[f"{p}/{' '.join(s)}"] = ("failed", l)   # first: while a test runs it would pass for that test's log
                elif m := re.match(r"\s*=== \w+\s+(\S+)", l): now = m[1]
                elif m := re.match(r"\s*--- (PASS|FAIL|SKIP): (\S+)", l):
                    now = None; out[f"{p}/{m[2]}"] = ({"PASS": "passed", "FAIL": "failed", "SKIP": "skipped"}[m[1]], "\n".join(text.get(m[2], ())[-40:]))
                elif now: text.setdefault(now, []).append(l.rstrip())
            # 1: some tests failed. Anything else: the binary died, and the tests that did not run are just missing
            if r.returncode not in (0, 1): ABORTED.append(f"{p}/{' '.join(s)}"); out.setdefault(f"{p}/{' '.join(s)}", ("failed", f"exit code {r.returncode}: " + (r.stdout + r.stderr)[-2000:]))
    threads = [threading.Thread(target=work) for _ in range(min(a.jobs, 3))]
    for t in threads: t.start()
    for t in threads: t.join()
    # a test fails when a part of it does: the parts say it all
    inner = {k.rsplit("/", i)[0] for k, v in out.items() if v[0] == "failed" for i in range(1, k.count("/") + 1)}
    return {k: v for k, v in out.items() if not (v[0] == "failed" and k in inner)}

def known(suite, who): return {l.split(" ", 2)[2] for l in open(KNOWN).read().splitlines() if l.startswith(f"{suite} {who} ")}
def remember(suite, who, tests):
    keep = [l for l in open(KNOWN).read().splitlines() if not l.startswith(f"{suite} {who} ")] if os.path.exists(KNOWN) else []
    open(KNOWN, "w").write("\n".join(sorted(keep + [f"{suite} {who} {t}" for t in tests])) + "\n")

def main():
    p = argparse.ArgumentParser(description=__doc__); p.add_argument("suite", choices=("drivers", "ferretdb")); p.add_argument("path", nargs="*", help="files or directories of the driver tests")
    p.add_argument("--binary", default=f"{HERE}/../../target/release/kalkidb"); p.add_argument("--only", help="tests whose name matches: pytest's -k or Go's -test.run"); p.add_argument("--jobs", type=int, default=4)
    p.add_argument("--mongodb", action="store_true", help="run them on MongoDB, to see what fails there too"); p.add_argument("--alone", action="store_true", help="a server that is no replica set, for the driver tests")
    p.add_argument("--remember", action="store_true", help="write what failed to known.txt"); p.add_argument("--verbose", action="store_true", help="show why they failed")
    a = p.parse_args(); begun = time.time(); who = "mongodb" if a.mongodb else "ours"
    if a.remember and (a.only or a.path): sys.exit("--remember needs a whole run")
    lab = Lab(a.binary)
    try:
        sets = ["--replSet", "rs", "--oplogSize", "990"] if a.suite == "drivers" and not a.alone else []
        # the tests make tens of thousands of collections, and MongoDB stops for good when it can open no more files
        idle = ["--wiredTigerEngineConfigString", "file_manager=(close_idle_time=3,close_scan_interval=1,close_handle_minimum=100)", "--setParameter", "minSnapshotHistoryWindowInSeconds=0", "--syncdelay", "5"]
        real = lab.mongod("mongodb", *sets, *idle) if a.mongodb or a.suite == "ferretdb" else None
        server = real if a.mongodb else lab.kalkidb("ours", *sets)
        if sets: initiate([server])
        with tempfile.TemporaryDirectory(dir=lab.home) as home: got = globals()[a.suite](a, server, real, home)
        crashed = [p.name for p in lab.procs if p.proc.poll() is not None]
    finally: lab.close()
    bad = {k for k, v in got.items() if v[0] == "failed"}; good = {k for k, v in got.items() if v[0] == "passed"}
    if a.remember and (crashed or ABORTED): sys.exit(f"nothing was written, as this stopped: {crashed + ABORTED}")
    if a.remember: remember(a.suite, who, bad if a.mongodb else bad - known(a.suite, "mongodb"))
    theirs, ours = known(a.suite, "mongodb"), set() if a.mongodb else known(a.suite, "ours"); new = sorted(bad - theirs - ours)
    for k in new: print("FAILED", k); print("    " + got[k][1].replace("\n", "\n    ")) if a.verbose else None
    for k in sorted(good & ours): print("passes now, take it out of known.txt:", k)
    print(f"{len(got)} tests in {time.time() - begun:.0f} s: {len(good)} passed, {len(got) - len(good) - len(bad)} skipped, {len(bad & theirs)} failed as they do on MongoDB, {len(bad & ours - theirs)} known, {len(new)} new failures")
    for c in crashed: print("CRASHED:", c)
    sys.exit(bool(new or crashed))
if __name__ == "__main__": main()
