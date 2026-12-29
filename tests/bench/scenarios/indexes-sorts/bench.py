"""One round of one server. usage: bench.py <out.jsonl> <round> <kalkidb|mongodb> <phase: queries|writes|sizes|smoke> [answers.json]"""
import hashlib, json, os, shutil, subprocess, sys, time
import pymongo
from gen import INDEXES, CUMULATIVE, LEVELS, CI, N, requests, conns
out, rnd, server, phase = sys.argv[1], int(sys.argv[2]), sys.argv[3], sys.argv[4]; ansf = sys.argv[5] if len(sys.argv) > 5 else None
D = "/work/data"; d = f"/work/db/{server}"; P = 27700; here = os.path.dirname(os.path.abspath(__file__)); os.sched_setaffinity(0, [2, 3])
IMG = "mongo@sha256:798193aa1672bb8afd04afd2d1cca5db88e9f2f4a269215e984fbb9ecebcdee5"
def sh(*a): return subprocess.run(a, check=True, capture_output=True, text=True).stdout.strip()
def start():
    global pid, c, db
    cmd = ["/k/kalkidb", "--threads", "2", "--dashboard", "off"] if server == "kalkidb" else ["mongod", "--bind_ip", "127.0.0.1"]
    sh("docker", "run", "-d", "--name", "bench", "--network", "host", "--cpuset-cpus", "0,1", "--memory", "8g", "--memory-swap", "8g", "-v", "/opt/k:/k:ro", "-v", f"{d}:/d", "--entrypoint", cmd[0], IMG, *cmd[1:], "--dbpath", "/d", "--port", str(P))
    c = pymongo.MongoClient("127.0.0.1", P, directConnection=True, serverSelectionTimeoutMS=60000); c.admin.command("ping"); db = c.bench
    pid = int(sh("docker", "inspect", "-f", "{{.State.Pid}}", "bench"))
def stop(): c.close(); sh("docker", "stop", "-t", "60", "bench"); sh("docker", "rm", "bench")
def own(): return next(int(l.split()[1]) for l in open(f"/proc/{pid}/status") if l.startswith("RssAnon")) * 1024
def du(): return sum(os.stat(f"{r}/{f}").st_blocks * 512 for r, _, fs in os.walk(d) for f in fs)
def stolen(): return int(open("/proc/stat").readline().split()[8]) / 100
def rec(w, **k): open(out, "a").write(json.dumps({"round": rnd, "server": server, "phase": phase, "w": w, **k}) + "\n"); print(rnd, server, w, {a: b for a, b in k.items() if a in ("ops_s", "p50_us", "p99_us", "secs", "own", "size", "errs")}, flush=True)
def replay(f, n, secs):
    s = stolen(); r = subprocess.run(["taskset", "-c", "2,3", here + "/replay", str(P), f"{D}/{f}.msg", str(n), str(min(n, 2)), str(secs)], capture_output=True, text=True)
    if r.returncode: raise SystemExit(f"{f}: {r.stderr}")
    x = json.loads(r.stdout); x["stolen"] = round(stolen() - s, 2)
    if x["errs"]: print("ERRORS", f, x["errs"], r.stderr[:300], flush=True)
    return x
def make(coll, i): keys, opt, _ = INDEXES[i]; t = time.perf_counter(); db[coll].create_index(keys, name=i, **opt); return time.perf_counter() - t
def value(x, path):
    for p in path.split("."): x = x.get(p) if isinstance(x, dict) else None
    return x
def answer(cmd):
    r = db.command(cmd)
    if "values" in r: return {"ids": sorted(map(str, r["values"])), "keys": None, "docs": ""}
    l = r["cursor"]["firstBatch"]; s = [k for k, v in (cmd.get("sort") or {}).items()]
    ids = [str(x.get("_id", x.get("created"))) if "n" not in x else str(x["n"]) for x in l]
    dig = hashlib.sha256("".join(sorted(json.dumps(x, default=str, sort_keys=True) for x in l)).encode()).hexdigest()[:16]
    return {"ids": ids, "keys": [[repr(round(value(x, k), 9) if isinstance(value(x, k), float) else value(x, k)) for k in s] for x in l] if s else None, "docs": dig}
def answers(i, q, coll="docs", n=100):
    return [answer({k: coll if k in ("find", "aggregate", "distinct") else v for k, v in cmd.items()}) for cmd in requests(i, q)[:n]]
def explain(cmd):
    try: return json.dumps(db.command({"explain": cmd, "verbosity": "queryPlanner"})["queryPlanner"]["winningPlan"], default=str)[:600]
    except Exception as e: return "explain failed: " + str(e)[:200]
def load(f="load"): x = replay(f, 4, 0); assert x["errs"] == 0; return x
def fsync(): c.admin.command("fsync") if server == "mongodb" else None
shutil.rmtree(d, ignore_errors=True); os.makedirs(d); start()
try:
    A = {}; rec("version", version=c.server_info()["version"], own=own())
    if phase != "sizes" and phase != "writes_types": x = load(); fsync(); time.sleep(2); rec("load", **x, own=own())
    if phase == "queries":
        for i, (keys, opt, qs) in INDEXES.items():
            if keys:
                b = own(); t = make("docs", i); fsync(); time.sleep(1.2); s = db.command("collStats", "docs"); rec(f"build.{i}", secs=t, own=own() - b, size=s["indexSizes"][i])
            for q in qs:
                f = f"q.{i}.{q}"; replay(f, 4, .3)
                rec(f + ".c1", **replay(f, 1, .8)); 
                if conns(i, q) > 1: rec(f + f".c{conns(i, q)}", **replay(f, conns(i, q), 1.5))
                if ansf: A[f"{i}.{q}"] = {"answers": answers(i, q), "plan": explain(requests(i, q)[0])}
            if keys: db.docs.drop_index(i)
    if phase == "writes":   # indexes added one after another to 1M documents
        have = 0; k = 0
        for lvl in LEVELS:
            while have < lvl: make("docs", CUMULATIVE[have]); have += 1
            fsync(); time.sleep(1)
            for w in ("ins", "upd", "inc"): rec(f"{w}.{lvl}", **replay(f"{w}{k}", 64, 0), own=own())
            k += 1
        if ansf: A = {f"final.{i}.{q}": {"answers": answers(i, q)} for i in CUMULATIVE for q in INDEXES[i][2]}; A["final.count"] = {"answers": [{"ids": [db.docs.count_documents({})], "keys": None, "docs": ""}]}
    if phase == "writes_types":  # one index at a time, on a collection that starts with 100,000 documents
        for i, (keys, opt, qs) in INDEXES.items():
            db.w.drop()
            if keys: make("w", i)
            load("small"); fsync(); time.sleep(.5)
            for w in ("ins", "upd", "del"): rec(f"{w}.{i}", **replay("w" + w, 64, 0))
            if ansf:
                A[f"after.{i}.count"] = {"answers": [{"ids": [db.w.count_documents({})], "keys": None, "docs": ""}]}
                for q in qs: A[f"after.{i}.{q}"] = {"answers": answers(i, q, "w", 40)}
                try: db.w.insert_one({"email": db.w.find_one({}, sort=[("_id", 1)])["email"]}) if i == "unique" else None; dup = "none"
                except pymongo.errors.DuplicateKeyError as e: dup = str(e.code)
                if i == "unique": A["duplicate"] = {"answers": [{"ids": [dup], "keys": None, "docs": ""}]}
    if phase == "sizes":    # memory and disk of each index: a new start with 1M documents, one index at a time
        load(); fsync(); time.sleep(1); base = None
        for i in [None] + [i for i in INDEXES if i != "id"]:
            if i: make("docs", i)
            fsync(); stop(); disk = du(); idx = sum(os.stat(f"{r}/{f}").st_blocks * 512 for r, _, fs in os.walk(d) for f in fs if f.endswith(".idx") or f.startswith(("index-",)))
            start(); db.docs.find_one(); time.sleep(1.2); m = own(); k = {}
            if server == "mongodb" and i:   # bring all of the index into the cache, then ask how much it takes there
                if i in ("text", "geo_sphere", "geo_flat", "wildcard"): db.command("validate", "docs"); k["how"] = "validate"
                else: k["read"] = db.docs.count_documents(INDEXES[i][1].get("partialFilterExpression", {}), hint=i, **({"collation": CI} if i == "collation" else {})); k["how"] = "hint"
                s = next(db.docs.aggregate([{"$collStats": {"storageStats": {}}}]))["storageStats"]; det = s.get("indexDetails", {}).get(i, {}).get("cache", {}); k["cache"] = det.get("bytes currently in the cache")
            s = db.command("collStats", "docs"); rec(f"size.{i}", own=m, size=s["indexSizes"].get(i), disk=disk, idx=idx, **k)
            if i: db.docs.drop_index(i)
    rec("end", own=own(), disk=du(), size=None)
    if ansf: json.dump(A, open(f"{ansf}.{server}.{phase}.json", "w"))
finally: stop(); shutil.rmtree(d, ignore_errors=True)
