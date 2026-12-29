"""Small changes in large documents, which the log gets without the rest of the document (src/log/patch.rs): random updates, replacements,
deletes and index builds against a model, while segments fill up and get cleaned. After each round every document is read by _id, by a
scan and by each index. Between rounds the server is stopped, killed or loses its power (powercut.c), and what it finds must be
right; now and then the data also goes through --repairTo, or a backup made beside the writers.
usage: smallchanges.py <server binary> <powercut.so> <port> [seconds] [seed]      (env ARGS: more options for the server)
Build the server with --features tiny-segments: documents of 256 bytes count as large then, and segments are cleaned within seconds."""
import atexit, os, random, shutil, signal, subprocess, sys, tempfile, threading, time
import bson, pymongo
from pymongo.write_concern import WriteConcern

more = os.environ.get("ARGS", "").split()
binary, shim, port = sys.argv[1], sys.argv[2], int(sys.argv[3])
secs, seed = float(sys.argv[4]) if len(sys.argv) > 4 else 50, int(sys.argv[5]) if len(sys.argv) > 5 else 1
R = random.Random(seed)
root = tempfile.mkdtemp(prefix="small")
data, shadow = root + "/data", root + "/shadow"
stats = dict(rounds=0, ops=0, stops=0, kills=0, power=0, repairs=0, patched=0)
THREADS, KEYS = 4, 40
running = []
atexit.register(lambda: [p.kill() for p in running])

def start(where=data):
    if where == data:
        shutil.rmtree(shadow, ignore_errors=True)
        if os.path.exists(data): shutil.copytree(data, shadow)
        else: os.mkdir(shadow)
    p = subprocess.Popen([binary, "--port", str(port), "--dbpath", where, *more], stdout=open(root + "/log", "a"), stderr=subprocess.STDOUT, env={**os.environ, "LD_PRELOAD": shim, "SHADOW": shadow} if where == data else os.environ)
    running.append(p)
    c = pymongo.MongoClient("127.0.0.1", port, serverSelectionTimeoutMS=20000, retryWrites=False, directConnection=True)
    try: c.admin.command("ping")
    except Exception: sys.exit(f"seed {seed}: does not start: " + open(root + "/log").read()[-900:] + " " + root)
    return p, c

def fresh(r, i):
    size = r.choice([10, 300, 3000, 5000, 20000, 90000])
    return {"_id": i, "n": r.randrange(1000), "f": r.random(), "s": "x" * 8, "k": r.randrange(5), "big": r.choice("abc") * size, "in": {"n": 0, "l": [{"n": j, "t": "abc"} for j in range(5)], "d": bson.Int64(5)}, "more": r.randbytes(size // 2), "end": 0}

def change(r, d):
    """An update and what it makes of the document."""
    d = {**d, "in": {**d["in"], "l": [dict(x) for x in d["in"]["l"]]}}; u = {}
    if r.random() < .5: return resize(r, d)
    for _ in range(r.choice([1, 1, 1, 2, 4])):
        w = r.randrange(9); j = r.randrange(5)
        if w == 0: u.setdefault("$inc", {})["n"] = 1
        elif w == 1: u.setdefault("$inc", {})["end"] = 3
        elif w == 2: u.setdefault("$set", {})["s"] = "".join(r.choice("abcdef") for _ in range(8))
        elif w == 3: u.setdefault("$inc", {})[f"in.l.{j}.n"] = 2
        elif w == 4: u.setdefault("$max", {})["in.d"] = bson.Int64(r.randrange(100))
        elif w == 5: u.setdefault("$set", {})["f"] = r.random()
        elif w == 6: u.setdefault("$set", {})["k"] = r.randrange(5)  # has an index
        elif w == 7: u.setdefault("$set", {})[f"in.l.{j}.t"] = r.choice(["abc", "abc", "longer"])
        else: u.setdefault("$bit", {})["in.n"] = {"xor": r.randrange(8)}
    for op, fields in u.items():
        for p, v in fields.items():
            at, *_ = [d]; ks = p.split(".")
            for k in ks[:-1]: at = at[int(k)] if isinstance(at, list) else at[k]
            k = ks[-1]
            if op == "$inc": at[k] = at[k] + v
            elif op == "$set": at[k] = v
            elif op == "$max": at[k] = max(at[k], v)
            else: at[k] = at[k] ^ v["xor"]
    return u, d

def resize(r, d):
    """The same with changes that make the document longer or shorter."""
    u = {}; new = {"n": r.randrange(5), "t": "x" * r.choice([1, 5, 40])}; l = d["in"]["l"]
    for w in r.sample(range(11), r.choice([1, 1, 2, 3])):
        if w == 0 and len(l) < 60 and not any("in.l" in f for f in u.values()): u.setdefault("$push", {})["in.l"] = new; l.append(new)
        elif w == 1 and len(l) > 5 and l is d["in"]["l"] and not any("in.l" in f for f in u.values()):
            if r.random() < .5 and l[-1]["t"] != "abc": u["$pop"] = {"in.l": 1}; l.pop()
            else: n = l[-1]["n"]; u["$pull"] = {"in.l": {"n": n, "t": {"$regex": "^x"}}}; d["in"]["l"] = l = [x for x in l if x["n"] != n or x["t"][0] != "x"]
        elif w == 2: d["s"] = "y" * r.randrange(60); u.setdefault("$set", {})["s"] = d["s"]
        elif w == 3 and "$unset" not in u: k = f"new{r.randrange(4)}"; d[k] = r.choice([1, "text", [1, 2], {"a": {"b": 1}}]); u.setdefault("$set", {})[k] = d[k]
        elif w == 4: k = f"new{r.randrange(4, 8)}"; u.setdefault("$unset", {})[k] = 1; d.pop(k, None)
        elif w == 5: k = f"new{r.randrange(4, 8)}"; u.setdefault("$push", {})[k] = 7; d[k] = d.get(k, []) + [7]
        elif w == 6: d["n"] = r.randrange(1 << 20); u.setdefault("$set", {})["n"] = d["n"]
        elif w == 7: k = f"in.o{r.randrange(3)}"; v = r.randrange(9); u.setdefault("$addToSet", {})[k] = v; a = d["in"].setdefault(k[3:], []); d["in"][k[3:]] = a if v in a else a + [v]
        elif w == 8 and len(d["big"]) < 200_000: d["big"] += "z"; u.setdefault("$set", {})["big"] = d["big"]
        elif w == 9: d["f"] = "text"[:r.randrange(5)] if isinstance(d["f"], float) else r.random(); u.setdefault("$set", {})["f"] = d["f"]
        elif w == 10: u.setdefault("$push", {})["log"] = {"$each": [r.randrange(99)], "$slice": -20}; d["log"] = (d.get("log", []) + [u["$push"]["log"]["$each"][0]])[-20:]
    a, b = u.get("$unset", {}), u.get("$push", {})
    if any(k in b for k in a) or not u: return u, None
    return u, d

def writer(t, c, model, hist, r, stop):
    """hist: (key, document or None, flushed) in order. The last may be unanswered."""
    try:
        while not stop.is_set():
            i = t * 1000 + min(r.randrange(KEYS), r.randrange(KEYS)); j = r.random() < .1; cur = model.get(i)
            coll = c.t.get_collection("c", write_concern=WriteConcern(w=1, j=j)); k = r.random()
            if cur is None or k < .04:
                d = fresh(r, i); hist.append([i, d, False]); coll.replace_one({"_id": i}, d, upsert=True)
            elif k < .06: hist.append([i, None, False]); coll.delete_one({"_id": i}); d = None
            else:
                u, d = change(r, cur)
                while d is None: u, d = change(r, cur)
                hist.append([i, d, False]); 
                if r.random() < .15:
                    after = r.random() < .5; got = coll.find_one_and_update({"_id": i}, u, return_document=after)
                    if got != (d if after else cur): return errors.append(f"{i} {u}: findAndModify gave another document")
                    hist[-1][2] = j; model[i] = d; stats["ops"] += 1; continue
                got = coll.update_one({"_id": i}, u)
                if got.matched_count != 1 or got.modified_count != (d != cur): return errors.append(f"{i} {u}: {got.raw_result}")
            hist[-1][2] = j; model[i] = d; stats["ops"] += 1
    except pymongo.errors.PyMongoError as e:
        if not down.is_set(): errors.append(repr(e)[:300])

errors, down = [], threading.Event()
def same(c, want, what):
    got = {d["_id"]: d for d in c.t.c.find()}; want = {k: v for k, v in want.items() if v is not None}
    if got != want:
        k = next(k for k in {**got, **want} if got.get(k) != want.get(k)); a, b = got.get(k) or {}, want.get(k) or {}
        sys.exit(f"seed {seed}, {what}: document {k} differs in {[(f, str(a.get(f))[:80], str(b.get(f))[:80]) for f in {**a, **b} if a.get(f) != b.get(f)]}; {root}")
    for k, v in want.items():
        if c.t.c.find_one({"_id": k}) != v: sys.exit(f"seed {seed}, {what}: {k} by _id; {root}")
    for f in ("k", "in.l.n"):
        for v in range(5):
            a = sorted(d["_id"] for d in c.t.c.find({f: v}, {"_id": 1})); b = sorted(d["_id"] for d in c.t.c.find({f: v}, {"_id": 1}).hint([("$natural", 1)]))
            if a != b: sys.exit(f"seed {seed}, {what}: index {f}: {a} {b}; {root}")
    r = c.t.command("validate", "c", full=True)
    if not r["valid"]: sys.exit(f"seed {seed}, {what}: {r}; {root}")

p, c = start(); models = [{} for _ in range(THREADS)]; end = time.time() + secs
c.t.c.create_index("k"); c.t.c.create_index("in.l.n")
while time.time() < end:
    stats["rounds"] += 1; hists = [[] for _ in range(THREADS)]; before = [dict(m) for m in models]; stop = threading.Event(); down.clear()
    ts = [threading.Thread(target=writer, args=(t, c, models[t], hists[t], random.Random(R.random()), stop)) for t in range(THREADS)]
    [t.start() for t in ts]; time.sleep(R.uniform(.3, 3)); how = R.choice(["none", "stop", "kill", "power", "power"])
    if how in ("none", "stop"): stop.set(); [t.join() for t in ts]
    if errors: sys.exit(f"seed {seed}: {errors[:3]}; {root}")
    if how == "none": same(c, {k: v for m in models for k, v in m.items()}, "while it runs"); continue
    k = c.t.command("serverStatus")["kalkidb"]; stats["resized"] = max(stats.get("resized", 0), k["resizedBytes"]); stats["patched"] += c.t.command("serverStatus").get("kalkidb", {}).get("changedPages", 0) if how == "stop" else 0; stats["packed"] = max(stats.get("packed", 0), c.t.command("serverStatus")["kalkidb"]["segmentsCompressed"])
    down.set(); p.send_signal(signal.SIGTERM if how == "stop" else signal.SIGKILL); p.wait(); stop.set(); [t.join() for t in ts]; c.close()
    stats[{"stop": "stops", "kill": "kills", "power": "power"}[how]] += 1
    if how == "power": shutil.rmtree(data); shutil.copytree(shadow, data)
    if how != "power" and R.random() < .4:
        shutil.rmtree(root + "/fixed", ignore_errors=True)
        x = subprocess.run([binary, "--dbpath", data, "--repairTo", root + "/fixed"], capture_output=True, text=True)
        if x.returncode: sys.exit(f"seed {seed}: repair: {x.stdout[-500:]} {x.stderr[-500:]}; {root}")
        shutil.rmtree(data); shutil.move(root + "/fixed", data); stats["repairs"] += 1
    p, c = start(); found = {d["_id"]: d for d in c.t.c.find()}
    for t in range(THREADS):
        # what is there must be the state after some number of changes, not before the last one that has to be there
        state, h = dict(before[t]), hists[t]; least = max((n + 1 for n, x in enumerate(h) if x[2]), default=0) if how == "power" else len(h) - (how == "kill")
        mine = {k: v for k, v in found.items() if k // 1000 == t}; ok = False
        wrong = {k for k in {*state, *mine} if state.get(k) != mine.get(k)}
        for n in range(len(h) + 1):
            if n:
                k, v, _ = h[n - 1]; state[k] = v
                if state[k] == mine.get(k): wrong.discard(k)
                else: wrong.add(k)
            if n >= least and not wrong: ok = True; break
        if not ok: sys.exit(f"seed {seed}: after {how}: thread {t} finds no state it had (least {least} of {len(h)}); {root}")
        models[t] = state
    same(c, {k: v for m in models for k, v in m.items()}, "after " + how)
p.terminate(); p.wait(); shutil.rmtree(root)
print("OK", stats)
