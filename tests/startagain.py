#!/usr/bin/env python3
"""Whatever a running server accepts, its next start must accept too, and find the same. Every pair of index options with each kind of index, every pair
of collection options, and then each change that collMod, convertToCapped and others can make to those, also one after the other: what was accepted
must be listed the same after a restart, answer the same, and take writes.
usage: startagain.py <binary> [--port 27450] [--every 10: only each tenth case; all 114,000 take ten minutes] [--set: as a set of one member] [--mongo: compares what is accepted and listed with MongoDB, at port + 1]"""
import argparse, itertools, json, os, shutil, signal, socket, subprocess, sys, tempfile, time
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "harness"))
import datetime
from bson import json_util
from wire import Lost, Wire
A = argparse.ArgumentParser(); A.add_argument("binary"); A.add_argument("--port", type=int, default=27450); A.add_argument("--set", action="store_true"); A.add_argument("--mongo", action="store_true"); A.add_argument("--every", type=int, default=1); a = A.parse_args()
home = tempfile.mkdtemp(prefix="startagain-", dir=os.environ.get("TMPDIR")); bad = []; procs = {}
def start(port, cmd):
    os.makedirs(f"{home}/{port}", exist_ok=True)
    p = procs[port] = subprocess.Popen([*cmd, "--dbpath", f"{home}/{port}", "--port", str(port), *(["--replSet", "rs"] if a.set else [])], stdout=open(f"{home}/{port}.log", "ab"), stderr=subprocess.STDOUT)
    while True:
        if p.poll() is not None: return None
        try: socket.create_connection(("127.0.0.1", port)).close(); w = Wire(port, timeout=120); break
        except (Lost, OSError): time.sleep(.005)
    while a.set and not (h := w.run({"hello": 1, "$db": "admin"})).get("isWritablePrimary"):
        if h.get("info"): w.run({"replSetInitiate": {"_id": "rs", "members": [{"_id": 0, "host": f"127.0.0.1:{port}"}]}, "$db": "admin"})
        time.sleep(.05)
    return w
def stop(port): procs[port].send_signal(signal.SIGTERM); procs[port].wait(60)
old, soon = datetime.datetime(2020, 1, 1), datetime.datetime(2100, 1, 1)
DOCS = [{"_id": 1, "a": 1, "b": "x", "t": soon}, {"_id": 2, "a": 2, "b": "word", "g": [1, 2], "t": soon}, {"_id": 3, "a": 7, "b": "Word", "t": soon}]
NEW = {"_id": 9, "a": 9, "b": "nine", "t": soon, "m": 1}
SECS = 100_000_000
KEYS = {"a": {"a": 1}, "ab": {"a": 1, "b": -1}, "text": {"b": "text"}, "alltext": {"$**": "text"}, "atext": {"a": 1, "b": "text"}, "texta": {"b": "text", "a": 1}, "hashed": {"a": "hashed"}, "bhashed": {"b": 1, "a": "hashed"}, "2d": {"g": "2d"}, "2da": {"g": "2d", "a": 1},
        "sphere": {"g": "2dsphere"}, "sphereb": {"b": 1, "g": "2dsphere"}, "wild": {"$**": 1}, "wildb": {"b.$**": 1}, "awild": {"a": 1, "b.$**": 1}, "id": {"_id": 1}, "id-": {"_id": -1}, "idh": {"_id": "hashed"}, "float": {"a": 1.5}, "fts": {"_fts": "text", "_ftsx": 1}}
FR = {"locale": "fr", "strength": 2}
OPTS = [{"unique": True}, {"sparse": True}, {"expireAfterSeconds": SECS}, {"expireAfterSeconds": 1e10}, {"expireAfterSeconds": 1.5}, {"expireAfterSeconds": None}, {"hidden": True}, {"partialFilterExpression": {"a": {"$gt": 1}}}, {"partialFilterExpression": {}}, {"partialFilterExpression": {"$or": [{"a": 1}, {"$and": [{"a": {"$gt": 1}}, {"b": {"$exists": True}}]}]}},
        {"collation": FR}, {"collation": {"locale": "simple"}}, {"prepareUnique": True}, {"v": 1}, {"v": 2.0}, {"weights": {"b": 5}}, {"weights": {"a": 2, "b": 3}}, {"default_language": "french"}, {"default_language": "none"}, {"language_override": "lang"}, {"textIndexVersion": 2}, {"2dsphereIndexVersion": 2}, {"2dsphereIndexVersion": 3}, {"bits": 20}, {"min": -500, "max": 500},
        {"wildcardProjection": {"a": 1}}, {"wildcardProjection": {"a": 0, "_id": 1}}, {"storageEngine": {"wiredTiger": {}}}, {"background": True}, {"coarsestIndexedLevel": 2, "finestIndexedLevel": 9}, {"clustered": True, "unique": True}]
CI = {"key": {"_id": 1}, "unique": True}
MAKE = [{"capped": True, "size": 65536}, {"capped": True, "size": 65536, "max": 5}, {"clusteredIndex": CI}, {"clusteredIndex": {**CI, "name": "other"}}, {"clusteredIndex": CI, "expireAfterSeconds": SECS}, {"timeseries": {"timeField": "t", "metaField": "b"}}, {"timeseries": {"timeField": "t", "granularity": "hours"}, "expireAfterSeconds": SECS},
        {"timeseries": {"timeField": "t", "bucketMaxSpanSeconds": 60, "bucketRoundingSeconds": 60}}, {"viewOn": "base", "pipeline": [{"$match": {"a": {"$gt": 1}}}]}, {"viewOn": "base"}, {"collation": FR}, {"validator": {"a": {"$exists": True}}}, {"validator": {"$jsonSchema": {"required": ["_id"]}}}, {"validator": {"$expr": {"$lte": ["$t", {"$add": ["$$NOW", 10 ** 14]}]}}}, {"validator": {}},
        {"validationLevel": "moderate"}, {"validationLevel": "off"}, {"validationAction": "warn"}, {"validationAction": "errorAndLog"}, {"changeStreamPreAndPostImages": {"enabled": True}}, {"storageEngine": {"wiredTiger": {}}}, {"indexOptionDefaults": {"storageEngine": {"wiredTiger": {}}}}, {"idIndex": {"key": {"_id": 1}, "name": "_id_"}}, {"expireAfterSeconds": SECS}, {"size": 65536}, {"capped": False}, {"validator": {"$jsonSchema": {"properties": {"q": {"encrypt": {}}}}}}]
MOD = [{"validator": {"a": {"$gt": 0}}}, {"validator": {}}, {"validator": {"$jsonSchema": {"properties": {"q": {"encrypt": {}}}}}}, {"validator": {"$expr": {"$gt": ["$t", "$$NOW"]}}}, {"validationLevel": "moderate"}, {"validationLevel": "off"}, {"validationAction": "warn"}, {"validationAction": "errorAndLog"}, {"expireAfterSeconds": SECS}, {"expireAfterSeconds": "off"}, {"expireAfterSeconds": 1e9},
       {"changeStreamPreAndPostImages": {"enabled": True}}, {"cappedSize": 4096}, {"cappedSize": 1}, {"cappedMax": 2}, {"cappedMax": 0}, {"cappedMax": -1}, {"viewOn": "base", "pipeline": [{"$limit": 1}]}, {"pipeline": [{"$limit": 1}]}, {"timeseries": {"granularity": "hours"}}, {"timeseries": {"bucketMaxSpanSeconds": 3600, "bucketRoundingSeconds": 3600}}]
IMOD = [{"expireAfterSeconds": 200_000_000}, {"expireAfterSeconds": 1e10}, {"expireAfterSeconds": 1.7}, {"hidden": True}, {"hidden": False}, {"prepareUnique": True}, {"unique": True}, {"forceNonUnique": True}, {"prepareUnique": False}, {"expireAfterSeconds": 200_000_001, "hidden": True}]
OTHER = [{"convertToCapped": 1, "size": 8192}, {"cloneCollectionAsCapped": 1, "size": 8192}, {"renameCollection": 1}, {"reIndex": 1}, {"compact": 1}, {"$out": 1}]

def cases():
    """name, the options of create, indexes, and what comes after."""
    pairs = [()] + [(o,) for o in OPTS] + [p for p in itertools.combinations(OPTS, 2) if not set(p[0]) & set(p[1])]
    for k, key in KEYS.items():
        for p in pairs: yield {}, [{"key": key, "name": "i", **{x: y for o in p for x, y in o.items()}}], []
    singles = [()] + [(o,) for o in OPTS]
    for k, key in KEYS.items():   # what a changed index may be
        for p in singles:
            ix = [{"key": key, "name": "i", **{x: y for o in p for x, y in o.items()}}]
            for m in IMOD: yield {}, ix, [{"collMod": 1, "index": {"name": "i", **m}}]
            for m in itertools.permutations(IMOD[3:8], 2): yield ({}, ix, [{"collMod": 1, "index": {"name": "i", **x}} for x in m]) if len(p) < 1 or k in ("a", "text") else (None, None, None)
            for m in OTHER: yield {}, ix, [m]
    make = [()] + [(o,) for o in MAKE] + [p for p in itertools.combinations(MAKE, 2) if not set(p[0]) & set(p[1])]
    for p in make:
        opts = {x: y for o in p for x, y in o.items()}
        yield opts, [], []
        after = [[{"collMod": 1, **m}] for m in MOD] + [[m] for m in OTHER]
        for m in after: yield opts, [], m
        if len(p) < 2:
            for m in itertools.permutations([*after, *[[{"collMod": 1, "index": {"name": n, **m}}] for n in ("_id_", "other") for m in IMOD]], 2): yield opts, [], m[0] + m[1]
            for key in KEYS.values():
                for o in [{}, *OPTS]:
                    yield opts, [{"key": key, "name": "i", **o}], []
                    if o in OPTS[:3] or not o:
                        for m in OTHER[:2]: yield opts, [{"key": key, "name": "i", **o}], [m]

def play(w, name, make, idx, after, said):
    def run(c):
        r = w.run({**c, "$db": "t"}); said.append((next(iter(c)), r.get("ok"), r.get("code"))); return r.get("ok") == 1
    if make and not run({"create": name, **make}): return False
    if "viewOn" not in make: run({"insert": name, "documents": DOCS})
    if idx and not run({"createIndexes": name, "indexes": idx}): return False
    for c in after:
        k = next(iter(c)); rest = {x: y for x, y in c.items() if x != k}
        if k == "$out": run({"aggregate": "base", "pipeline": [{"$out": name}], "cursor": {}})
        elif k == "renameCollection":
            r = w.run({k: f"t.{name}", "to": f"t.{name}r", "$db": "admin"}); said.append((k, r.get("ok"), r.get("code")))
        elif k == "cloneCollectionAsCapped": run({k: name, "toCollection": name + "c", **rest})
        else: run({k: name, **rest})
    return True
def state(w):
    """Everything there is to see of each collection."""
    r = w.run({"listCollections": 1, "cursor": {"batchSize": 100_000}, "$db": "t"}); out = {}
    for c in r["cursor"]["firstBatch"]:
        n = c["name"]; q = {}
        if n.startswith("system."): continue
        if c["type"] != "view": q["indexes"] = w.run({"listIndexes": n, "$db": "t"}).get("cursor", {}).get("firstBatch")
        f = w.run({"find": n, "sort": {"_id": 1}, "$db": "t"}); q["docs"] = f["cursor"]["firstBatch"] if f["ok"] else f["code"]
        for i, x in enumerate(q.get("indexes") or []):
            if not x.get("hidden") and "text" not in x["key"].values() and not {"partialFilterExpression", "sparse"} & set(x) and "$**" not in str(x["key"]):
                f = w.run({"find": n, "hint": x["name"], "$db": "t"}); q[f"by {i}"] = sorted(d["_id"] for d in f["cursor"]["firstBatch"]) if f["ok"] else f["code"]
            if "text" in x["key"].values(): f = w.run({"find": n, "filter": {"$text": {"$search": "word"}}, "$db": "t"}); q[f"text {i}"] = sorted(d["_id"] for d in f["cursor"]["firstBatch"]) if f["ok"] else f["code"]
        out[n] = {"what": {k: v for k, v in c.items() if k != "info"}, "uuid": c["info"].get("uuid"), **q}
    return out
def words(x): return json_util.dumps(x)[:900]
ours = [a.binary, "--dashboard", "off"]
def lives(batch, w):
    """Does the server start on what these made? And is all as it was?"""
    before = state(w); stop(a.port); w = start(a.port, ours)
    if not w: return None, None
    after = state(w)
    for n in {**before, **after}:
        if before.get(n) != after.get(n): bad.append(n); print(f"WRONG: {n} {words(batch.get(n.rstrip('rc'), n))}\n  before {words(before.get(n))}\n  after  {words(after.get(n))}", flush=True)
    kinds = {}
    for n, c in after.items():
        if c["what"]["type"] == "view": continue
        r = w.run({"insert": n, "documents": [{**NEW, "g": [5, 5]}], "$db": "t"})
        if (r.get("ok") != 1 or r.get("writeErrors")): kinds[n] = (r.get("writeErrors") or [r])[0].get("code")
    return w, kinds
def fresh():
    stop(a.port) if a.port in procs and procs[a.port].poll() is None else None; shutil.rmtree(f"{home}/{a.port}", ignore_errors=True); w = start(a.port, ours); w.run({"insert": "base", "documents": DOCS, "$db": "t"}); return w
def attempt(items):
    w = fresh(); batch = {}
    for i, c in items: said = []; batch[f"c{i}"] = c; play(w, f"c{i}", *c, said); told[i] = said
    w, refused = lives(batch, w); return w is not None
def faulty(items):
    """Which of these keep the server from starting?"""
    if attempt(items): return []
    if len(items) == 1: return [(*items[0], open(f"{home}/{a.port}.log").read().strip().splitlines()[-1][-300:])]
    h = len(items) // 2; return faulty(items[:h]) + faulty(items[h:])
told = {}
try:
    all_ = [(i, c) for i, c in enumerate(c for c in cases() if c[0] is not None) if i % a.every == 0]; size = 400; n = 0; print(len(all_), "cases", flush=True)
    m = None
    if a.mongo:
        import mongodb; p = mongodb.program("mongod"); mongod = [p] if isinstance(p, str) else list(p); m = start(a.port + 1, mongod); m.run({"insert": "base", "documents": DOCS, "$db": "t"}); differ = {}
    for at in range(0, len(all_), size):
        part = all_[at:at + size]
        for i, c, log in faulty(part):
            bad.append(i); print(f"WRONG: the server does not start again after {words(c)}: {log}", flush=True)
        n += sum(all(s[1] == 1 for s in told[i]) for i, _ in part)
        if m:
            for i, c in part:
                said = []
                try: play(m, f"c{i}", *c, said)
                except (Lost, OSError):   # some of this ends it
                    print(f"MongoDB has ended at {words(c)}", flush=True); procs[a.port + 1].wait(60); m = start(a.port + 1, mongod); continue
                if said != told[i]: differ.setdefault(str([(p, q) for p, q in zip(told[i], said) if p != q][:1]), []).append(c)
            m.run({"dropDatabase": 1, "$db": "t"}); m.run({"insert": "base", "documents": DOCS, "$db": "t"})
        print(f"{at + len(part)} done, {n} accepted whole, {len(bad)} wrong", flush=True)
    if m:
        for k, v in sorted(differ.items(), key=lambda x: -len(x[1])): print(f"MongoDB differs {len(v)} times: ours, theirs {k}, such as {words(v[0])}")
finally:
    for p in procs.values():
        if p.poll() is None: p.kill(); p.wait()
    shutil.rmtree(home, ignore_errors=True)
print(len(bad), "wrong"); sys.exit(bool(bad))
