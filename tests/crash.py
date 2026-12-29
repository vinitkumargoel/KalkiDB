"""Kills the server at random moments and checks what a restart finds. Two kinds of death: the process is killed (all
answered writes must survive), or the power goes (powercut.c: everything flushed for a j:true answer must survive, and
what survives must be a prefix of what each client did). An index that two clients ask for at once must survive as soon as one of
them has its answer. Saved indexes (*.idx) come through a power cut whole, torn, old or not at all.
Now and then it is stopped in the ordinary way. Every third server has a disk as slow as a hard disk, for which the log is written in another way.
usage: crash.py <server binary> <powercut.so> <port> [seconds] [seed]      (env ARGS: more options for the server, such as --compress)
Build the server with --features tiny-segments, so segments fill up, get cleaned and are reused within seconds."""
import os, random, shutil, signal, subprocess, sys, tempfile, threading, time
import pymongo
from pymongo.write_concern import WriteConcern

more = os.environ.get("ARGS", "").split()  # such as --compress
binary, shim, port = sys.argv[1], sys.argv[2], int(sys.argv[3])
secs, seed = float(sys.argv[4]) if len(sys.argv) > 4 else 60, int(sys.argv[5]) if len(sys.argv) > 5 else 1
R = random.Random(seed)
root = tempfile.mkdtemp(prefix="crash")
data, shadow = root + "/data", root + "/shadow"
THREADS, KEYS = 4, 120
starts = [0]
stats = dict(kills=0, power=0, stops=0, indexes=0, ops=0, lost_unflushed=0)

def start():
    stats["indexes"] += len([f for f in os.listdir(data) if f.endswith(".idx")]) if os.path.exists(data) else 0
    shutil.rmtree(shadow, ignore_errors=True)
    if os.path.exists(data): shutil.copytree(data, shadow)
    else: os.mkdir(shadow)
    starts[0] += 1; slow = {"SLOWFLUSH": "4000"} if starts[0] % 3 == 0 else {}
    p = subprocess.Popen([binary, "--port", str(port), "--dbpath", data, *more], stdout=open(root + "/log", "a"), stderr=subprocess.STDOUT, env={**os.environ, "LD_PRELOAD": shim, "SHADOW": shadow, **slow})
    c = pymongo.MongoClient("127.0.0.1", port, serverSelectionTimeoutMS=20000, retryWrites=False, directConnection=True)
    try:
        c.admin.command("ping")
        c = pymongo.MongoClient("127.0.0.1", port, serverSelectionTimeoutMS=300, retryWrites=False, directConnection=True)
    except Exception: sys.exit(f"seed {seed}: does not start: " + open(root + "/log").read()[-600:] + root)
    return p, c

def writer(t, c, state, hist, rnd, stop):
    """hist: (change, flushed) in order; a change is {(collection, id): document or None}. The last may be unanswered."""
    d = c.t
    try:
        while not stop.is_set():
            j = rnd.random() < .3
            name = f"c{t}"
            coll = d.get_collection(name, write_concern=WriteConcern(w=1, j=j))
            k = rnd.random()
            i = t * 1000 + rnd.randrange(KEYS)
            new = lambda: {"v": rnd.randrange(10**6), "s": rnd.choice("abc") * rnd.choice([1, 50, 3000, 20000]), "l": [rnd.randrange(9) for _ in range(3)]}
            cur = state.get((name, i))
            if k < .45:
                doc = {"_id": i, **new()}
                hist.append([{(name, i): doc}, False]); coll.replace_one({"_id": i}, doc, upsert=True)
            elif k < .65:
                if not cur: continue
                doc = {**cur, "v": cur["v"] + 1}
                hist.append([{(name, i): doc}, False]); coll.update_one({"_id": i}, {"$inc": {"v": 1}})
            elif k < .9:
                hist.append([{(name, i): None}, False]); coll.delete_one({"_id": i})
            elif k < .93:
                gone = {x: None for x in state if x[0] == name}
                hist.append([gone, False]); d.drop_collection(name); j = True
            elif k < .96:
                j = False
                if rnd.random() < .5: d[name].create_index([(rnd.choice(["v", "l", "s"]), 1)])
                else: d[name].drop_indexes()
                continue
            else:  # to another name and back, so records written under both survive
                if not any(x[0] == name for x in state): continue
                moved = {("m" + name, x[1]): v for x, v in state.items() if x[0] == name}
                hist.append([{**{x: None for x in state}, **moved}, False]); d[name].rename("m" + name, dropTarget=True)
                state.update(hist[-1][0]); hist[-1][1] = True
                hist.append([{**{x: None for x in moved}, **{(name, x[1]): v for x, v in moved.items()}}, False]); d["m" + name].rename(name); j = True
            state.update(hist[-1][0]); hist[-1][1] = j
            for x in [x for x, v in state.items() if v is None]: del state[x]
            stats["ops"] += 1
    except pymongo.errors.OperationFailure as e:
        if not stop.is_set(): print("operation failed:", e); server.kill(); os._exit(1)
    except pymongo.errors.PyMongoError: pass

def ensurer(c, sure, stop):
    """Asks for one index after the other, as another client does at the same time."""
    n = 0
    try:
        while not stop.is_set():
            c.e[f"e{n // 50}"].create_index(f"x{n}"); sure.append(n); n += 1
    except pymongo.errors.PyMongoError: pass

def found(c, t):
    out = {}
    for name in (f"c{t}", f"mc{t}"):
        for x in c.t[name].find(): out[(name, x["_id"])] = x
    return out

states = [{} for _ in range(THREADS)]
sure = []
begin = time.time()
while time.time() - begin < secs:
    p, c = start(); server = p
    for t in range(THREADS):  # what the last run settled on, or a prefix after a power cut
        have = found(c, t)
        if stats["kills"] + stats["power"] + stats["stops"] == 0: continue
        s, hist = before[t], hists[t]
        least = max([n + 1 for n, h in enumerate(hist) if h[1]], default=0) if power else len(hist) - 1
        ok = False
        view = dict(s)
        for n in range(len(hist) + 1):
            if n: view.update(hist[n - 1][0])
            if n >= least and {a: b for a, b in view.items() if b is not None} == have: ok = True; stats["lost_unflushed"] += len(hist) - n; break
        if not ok:
            want = {a: b for a, b in view.items() if b is not None}
            diff = [a for a in set(want) | set(have) if want.get(a) != have.get(a)]
            sys.exit(f"seed {seed}: WRONG after {'power cut' if power else 'kill'}: thread {t}, {len(hist)} changes, at least {least} must be there; differs from the full state at {diff[:5]}; files in {root}")
        states[t] = have
    have = {n: c.e[n].index_information() for n in c.e.list_collection_names()}
    lost = [n for n in sorted(set(sure)) if f"x{n}_1" not in have.get(f"e{n // 50}", {})]
    if lost: sys.exit(f"seed {seed}: WRONG after {'power cut' if power else 'kill'}: indexes {lost[:5]} are gone, of {len(set(sure))} that clients were told of; files in {root}")
    stats["ensured"] = stats.get("ensured", 0) + len(set(sure))
    c.drop_database("e"); sure = []
    for name in c.t.list_collection_names():
        v = c.t.command("validate", name, full=True)
        if not v["valid"]: sys.exit(f"seed {seed}: INVALID {name}: {v} {root}")
    before = [dict(s) for s in states]
    hists = [[] for _ in range(THREADS)]
    stop = threading.Event()
    ts = [threading.Thread(target=writer, args=(t, c, states[t], hists[t], random.Random(R.random()), stop)) for t in range(THREADS)]
    ts += [threading.Thread(target=ensurer, args=(c, sure, stop)) for _ in range(2)]
    for t in ts: t.start()
    time.sleep(R.choice([.05, .3, 1, 2]) * R.random() + .02)
    power = R.random() < .6
    stop_first = R.random() < .2
    if stop_first: stop.set(); [t.join() for t in ts]
    end = stop_first and R.random() < .5
    if end: power = False
    if p.poll() is not None:   # the kill below would hide it
        stop.set(); sys.exit(f"seed {seed}: WRONG the server ended by itself, code {p.returncode}; files in {root}")
    p.send_signal(signal.SIGTERM if end else signal.SIGKILL); p.wait(); stop.set()
    for t in ts: t.join()
    c.close()
    if power:
        stats["power"] += 1
        # some pages the kernel had written on its own accord made it to the disk as well, in any order
        for f in os.listdir(data):
            if not f.endswith(".seg"): continue
            a, b = f"{data}/{f}", f"{shadow}/{f}"
            if not os.path.exists(b) and R.random() < .5: continue
            live = open(a, "rb").read(); old = open(b, "rb").read() if os.path.exists(b) else b""
            if old[:64] != live[:64] and old[8:16] != live[8:16] and old: continue  # the slot was reused meanwhile
            if len(live) > 26 and live[26] & 1:  # compressed: flushed as a whole before it took the old file's name, so the disk has either of them
                if R.random() < .5 or not old: open(b, "wb").write(live)
                continue
            chance = R.choice([0, .5, .95])
            out = bytearray(len(live))
            for q in range(0, len(live), 4096):
                out[q:q + 4096] = live[q:q + 4096] if R.random() < chance or old[q:q + 4096] == live[q:q + 4096] else old[q:q + 4096].ljust(len(live[q:q + 4096]), b"\0")
            open(b, "wb").write(out)
        for f in os.listdir(data):
            if not f.endswith(".idx") or R.random() < .3: continue  # it stays as it was at the start, or away
            b = bytearray(open(f"{data}/{f}", "rb").read())
            if R.random() < .4:
                for q in range(0, len(b), 4096):
                    if R.random() < .2: b[q:q + 4096] = bytes(len(b[q:q + 4096]))
            open(f"{shadow}/{f}", "wb").write(b)
        shutil.rmtree(data); os.rename(shadow, data)
    elif end: stats["stops"] += 1
    else:
        stats["kills"] += 1
        if R.random() < .3:  # a torn write at the end
            segs = [f for f in os.listdir(data) if f.endswith(".seg")]
            if segs:
                last = max(segs, key=lambda f: open(f"{data}/{f}", "rb").read(16)[8:16][::-1])
                with open(f"{data}/{last}", "r+b") as f:
                    b = f.read(); end = len(b.rstrip(b"\0")) + 15 & ~7; f.seek(end); f.write(os.urandom(R.randrange(1, 200)))
log = open(root + "/log", errors="replace").read()
if "panicked" in log: sys.exit(f"seed {seed}: WRONG the server's log has a panic: " + next(l for l in log.splitlines() if "panicked" in l)[:500] + f"; files in {root}")
print(f"seed {seed}: OK {stats}, recoveries that dropped a tail: {log.count('dropping writes')}, slots used: {len([f for f in os.listdir(data) if f.endswith('.seg')])}")
shutil.rmtree(root)
