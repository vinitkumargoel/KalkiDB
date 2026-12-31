"""Small changes in large documents in a replica set, where the log gets them without the rest of the document (src/storage/log/patch.rs, splice.rs).
Random updates against a model, while members are killed, step down, freeze, come back empty and have to copy everything, and undo changes
that never reached a majority. Beside them a change stream whose events must rebuild every document, and snapshots that must not move.
With pre- and post-images each event must also bring the document as it was before and after. Only a member that came back empty may lack some.
After each round all members must have the same documents, before and after a start.
usage: smallset.py <server binary> <port> [seconds] [seed]      (env ARGS: more options for the servers, OLD: another binary, which one member
runs now and then; it must be of a version that knows the data files, IMAGES: 0 or 1, for a collection without or with pre- and post-images. Without
it that hangs on the seed)
Build the server with --features tiny-segments, as for smallchanges.py."""
import atexit, os, random, shutil, signal, subprocess, sys, tempfile, threading, time
import bson, pymongo
from pymongo.errors import OperationFailure, PyMongoError
from pymongo.read_concern import ReadConcern
from pymongo.write_concern import WriteConcern
sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
from common.smalldocs import change, fresh

binary, port = sys.argv[1], int(sys.argv[2])
secs, seed = float(sys.argv[3]) if len(sys.argv) > 3 else 60, int(sys.argv[4]) if len(sys.argv) > 4 else 1
images = os.environ.get("IMAGES", str(seed % 2)) == "1"
more, old = os.environ.get("ARGS", "").split(), os.environ.get("OLD")
R = random.Random(seed)
root = tempfile.mkdtemp(prefix="smallset")
stats = dict(rounds=0, ops=0, unsure=0, kills=0, downs=0, copies=0, undone=0, saved=0, events=0, images=0, missing=0, snapshots=0, old=0)
THREADS, KEYS = 3, 30
procs, errors = {}, []
atexit.register(lambda: [(p.send_signal(signal.SIGCONT), p.kill()) for p in procs.values()])

def bad(m): errors.append(str(m)[:600])
def start(i, exe=None):
    d = f"{root}/m{i}"; os.makedirs(d, exist_ok=True)
    procs[i] = subprocess.Popen([exe or binary, "--port", str(port + i), "--dashboard", "off", "--dbpath", d, "--replSet", "s", *more], stdout=open(f"{d}.log", "a"), stderr=subprocess.STDOUT)
def direct(i, **o): return pymongo.MongoClient("127.0.0.1", port + i, directConnection=True, serverSelectionTimeoutMS=20000, retryWrites=False, **o)
def kill(i): procs[i].kill(); procs[i].wait()
def primary(wait=30):
    end = time.time() + wait
    while time.time() < end:
        for i in range(3):
            if procs[i].poll() is not None: continue
            try:
                c = pymongo.MongoClient("127.0.0.1", port + i, directConnection=True, serverSelectionTimeoutMS=300, socketTimeoutMS=1000)
                if c.admin.command("hello").get("isWritablePrimary"): return i
            except PyMongoError: pass
        time.sleep(.05)
    sys.exit(f"seed {seed}: no primary; {root}")
def settled(wait=60):
    """Until all members have everything."""
    end = time.time() + wait; s = None
    while time.time() < end:
        try:
            s = direct(primary()).admin.command("replSetGetStatus"); m = s["members"]
            if all(x["state"] in (1, 2) and x["optime"] == m[0]["optime"] for x in m) and s["optimes"]["lastCommittedOpTime"] == m[0]["optime"]: return
        except (PyMongoError, KeyError): pass
        time.sleep(.05)
    tails = "".join(open(f"{root}/m{i}.log").read()[-500:] + "\n" for i in range(3))
    sys.exit(f"seed {seed}: the members do not get level: {[(x['stateStr'], x.get('optime')) for x in s['members']]} {root}\n{tails}")

def client(): return pymongo.MongoClient([f"127.0.0.1:{port + i}" for i in range(3)], replicaSet="s", serverSelectionTimeoutMS=30000, heartbeatFrequencyMS=500, w="majority", readConcernLevel="majority")
def writer(t, model, r, stop):
    c = client().t.c
    while not stop.is_set():
        i = t * 1000 + min(r.randrange(KEYS), r.randrange(KEYS)); cur = model.get(i); k = r.random(); how = None
        if cur is None or k < .04: new = fresh(r, i); how = lambda: c.replace_one({"_id": i}, new, upsert=True)
        elif k < .06: new = None; how = lambda: c.delete_one({"_id": i})
        elif k < .1:
            new = {**cur, "n": r.randrange(1000), "added": "z" * r.randrange(50)}; how = lambda: c.replace_one({"_id": i}, new)
        elif k < .14:
            new = {**cur, "p": r.randrange(1000)}; how = lambda: c.update_one({"_id": i}, [{"$set": {"p": new["p"]}}])
        else:
            u, new = change(r, cur)
            if new is None: continue
            if k < .2:
                after = r.random() < .5
                def how():
                    got = c.find_one_and_update({"_id": i}, u, return_document=after)
                    want = new if after else cur
                    if got != want: bad(f"{i} {str(u)[:200]}: findAndModify ({after}) gave another document: {[(x, str((got or {}).get(x))[:60], str((want or {}).get(x))[:60]) for x in {**(got or {}), **(want or {})} if (got or {}).get(x) != (want or {}).get(x)]}")
            elif k < .24:
                def how():
                    with c.database.client.start_session() as s, s.start_transaction(): c.update_one({"_id": i}, u, session=s)
            else: how = lambda: c.update_one({"_id": i}, u)
        while True:
            try: how(); break
            except PyMongoError as e:
                if isinstance(e, OperationFailure) and not e.has_error_label("RetryableWriteError") and not e.has_error_label("TransientTransactionError") and e.code not in (64, 91, 112, 189, 251, 10107, 11600, 11602, 13435, 13436): return bad(f"{i}: {e!r}")
                stats["unsure"] += 1
            while True:
                try:
                    got = c.find_one({"_id": i})
                    if got == new: break
                    if got != cur: return bad(f"{i}: neither the old document nor the new one: {[k for k in {**(got or {}), **(cur or {}), **(new or {})} if (got or {}).get(k) != (cur or {}).get(k)]}")
                    # it may still come: this one comes after it
                    new = {**(new or cur or fresh(r, i)), "sure": r.randrange(1 << 30)}
                    c.replace_one({"_id": i}, new, upsert=True); break
                except PyMongoError: time.sleep(.05); cur2 = None
                try:
                    got = c.find_one({"_id": i})
                    if got is not None and got != cur: new = got; break
                except PyMongoError: pass
            break
        model[i] = new; stats["ops"] += 1

def put(d, path, v):
    ks = path.split("."); at = d
    for k in ks[:-1]: at = at[int(k)] if isinstance(at, list) else at[k]
    if isinstance(at, list):
        i = int(ks[-1]); at.extend([None] * (i + 1 - len(at))); at[i] = v
    else: at[ks[-1]] = v
def missed(yes):
    stats["missing" if yes else "images"] += 1
    if yes and not stats["copies"]: bad("a change has no image, although no member came back empty")
def follower(docs, stop):
    """Rebuilds the documents from the events of a change stream."""
    token = None; c = client()
    while not stop.is_set():
        try:
            with c.t.c.watch(resume_after=token, max_await_time_ms=100, **(dict(full_document="whenAvailable", full_document_before_change="whenAvailable") if images else {})) as w:
                follower.ready = True
                while not stop.is_set() or follower.want:
                    e = w.try_next(); token = w.resume_token
                    if e is None:
                        if stop.is_set(): follower.want = False
                        continue
                    stats["events"] += 1; i = e["documentKey"]["_id"]; t = e["operationType"]; was = docs.get(i)
                    if images and t != "insert":
                        b = e["fullDocumentBeforeChange"]; missed(b is None)
                        if b is not None and b != was: return bad(f"the image of {i} before a change ({t}) is wrong: {[k for k in {**b, **was} if b.get(k) != was.get(k)]}")
                    if t in ("insert", "replace"): docs[i] = e["fullDocument"]
                    elif t == "delete": docs.pop(i, None)
                    else:
                        d, u = docs[i], e["updateDescription"]
                        for x in u["truncatedArrays"]:
                            at = d
                            for k in x["field"].split("."): at = at[int(k)] if isinstance(at, list) else at[k]
                            del at[x["newSize"]:]
                        for p in u["removedFields"]:
                            *a, k = p.split("."); at = d
                            for x in a: at = at[int(x)] if isinstance(at, list) else at[x]
                            del at[k]
                        for p, v in u["updatedFields"].items(): put(d, p, v)
                        if images:
                            b = e["fullDocument"]; missed(b is None)
                            if b is not None and b != d: return bad(f"the image of {i} after a change is wrong: {[k for k in {**b, **d} if b.get(k) != d.get(k)]}")
        except PyMongoError as e:
            if isinstance(e, OperationFailure) and e.code in (286, 280): return bad(f"change stream: {e!r}")
            time.sleep(.1)
def snapshots(r, stop):
    c = client()
    while not stop.is_set():
        try:
            with c.start_session(snapshot=True) as s:
                one = {d["_id"]: d for d in c.t.c.find({}, session=s)}
                for _ in range(3):
                    time.sleep(r.random() * .3)
                    if r.random() < .5: two = {d["_id"]: d for d in c.t.c.find({}, session=s).hint({"_id": 1})}
                    else: two = {i: c.t.c.find_one({"_id": i}, session=s) for i in one}
                    if one != two:
                        k = next(k for k in {**one, **two} if one.get(k) != two.get(k)); return bad(f"snapshot: document {k} has changed")
                    n = r.randrange(5); a = sorted(d["_id"] for d in one.values() if d["k"] == n); b = sorted(d["_id"] for d in c.t.c.find({"k": n}, session=s))
                    if a != b: return bad(f"snapshot: the index gives {b} for k {n}, not {a}")
                stats["snapshots"] += 1
        except PyMongoError: time.sleep(.1)

def undo(r):
    """Changes that only the primary has are undone when it comes back."""
    p = primary(); a = direct(p, socketTimeoutMS=5000, w=1); ids = [f"u{j}" for j in range(4)]
    for i in ids:
        if a.t.u.find_one({"_id": i}) is None: a.t.u.with_options(write_concern=WriteConcern("majority")).insert_one(fresh(r, i))
    settled(); before = {d["_id"]: d for d in a.t.u.find()}
    others = [i for i in range(3) if i != p]
    [procs[i].send_signal(signal.SIGSTOP) for i in others]; now = dict(before); states = [before]
    try:
        for _ in range(r.randrange(3, 30)):
            i = r.choice(ids); k = r.random()
            u = None
            if now.get(i) is None or k < .1: d = fresh(r, i)
            elif k < .15: d = None
            else:
                u, d = change(r, now[i])
                if d is None: continue
            now[i] = d; states.append({i: d for i, d in now.items() if d})
            if u: a.t.u.update_one({"_id": i}, u)
            elif d: a.t.u.replace_one({"_id": i}, d, upsert=True)
            else: a.t.u.delete_one({"_id": i})
        got = {d["_id"]: d for d in a.t.u.find()}
        if got != {i: d for i, d in now.items() if d}: bad("undo: the primary has something else")
    except PyMongoError: got = None  # it has noticed that it is alone
    kill(p); [procs[i].send_signal(signal.SIGCONT) for i in others]
    n = primary(); direct(n).t.x.with_options(write_concern=WriteConcern(2)).insert_one({"r": r.random()})
    start(p); settled(); stats["undone"] += 1
    # what the others had asked for already they may still have got
    all3 = [{d["_id"]: d for d in direct(i).t.u.find()} for i in range(3)]
    if all3[0] not in states or all3[1] != all3[0] or all3[2] != all3[0]: bad(f"undo: member {p} was the primary, and now they have {[states.index(a) if a in states else {i: a.get(i) == before.get(i) for i in ids} for a in all3]} of {len(states)}")
    if got and all3[0] in states:
        saved = [d for x, _, fs in os.walk(f"{root}/m{p}/rollback") for f in fs for d in bson.decode_file_iter(open(f"{x}/{f}", "rb"))]
        for i, d in got.items():
            if d != all3[0].get(i) and d not in saved: bad(f"undo: the last version of {i} was not saved")
        stats["saved"] += len(saved)
    shutil.rmtree(f"{root}/m{p}/rollback", ignore_errors=True)
def trouble(r, stop):
    while not stop.is_set():
        time.sleep(r.random() * 2.5); k = r.random(); i = r.randrange(3)
        if stop.is_set(): return
        if k < .35: kill(i); time.sleep(r.random()); start(i); stats["kills"] += 1
        elif k < .6:
            try: direct(primary(), socketTimeoutMS=5000).admin.command("replSetStepDown", 2, secondaryCatchUpPeriodSecs=1); stats["downs"] += 1
            except PyMongoError: pass
        elif k < .8:
            i = r.choice([x for x in range(3) if x != primary()])
            kill(i); shutil.rmtree(f"{root}/m{i}"); start(i); stats["copies"] += 1
            if r.random() < .3: time.sleep(r.random()); kill(i); start(i)
        elif k < .9: procs[i].send_signal(signal.SIGSTOP); time.sleep(r.random() * 3); procs[i].send_signal(signal.SIGCONT)
        elif old:
            kill(i); start(i, old); time.sleep(2); kill(i); start(i); stats["old"] += 1
        # one at a time
        try: settled()
        except SystemExit as e: bad(e); return

def compare(want, what):
    for i in range(3):
        c = direct(i, readPreference="secondaryPreferred"); got = {d["_id"]: d for d in c.t.c.find()}
        if got != want:
            k = next(k for k in {**got, **want} if got.get(k) != want.get(k)); a, b = got.get(k) or {}, want.get(k) or {}
            sys.exit(f"seed {seed}: {what}: member {i} has another document {k}: {[(f, str(a.get(f))[:80], str(b.get(f))[:80]) for f in {**a, **b} if a.get(f) != b.get(f)]}; {root}")
        for k in range(5):
            if sorted(d["_id"] for d in c.t.c.find({"k": k})) != sorted(i for i, d in want.items() if d["k"] == k): sys.exit(f"seed {seed}: {what}: member {i}: the index is wrong for k {k}; {root}")
        v = c.t.command("validate", "c") if i == primary() else {"valid": True}
        if not v["valid"]: sys.exit(f"seed {seed}: {what}: {v}; {root}")

for i in range(3): start(i)
a = direct(0); a.admin.command("replSetInitiate", {"_id": "s", "settings": {"electionTimeoutMillis": 1000, "heartbeatIntervalMillis": 200}, "members": [{"_id": i, "host": f"127.0.0.1:{port + i}"} for i in range(3)]})
primary(); client().t.create_collection("c", changeStreamPreAndPostImages={"enabled": images}); client().t.c.create_index("k")
if R.random() < .5: client().t.c.create_index("n")
model, docs, end = {}, {}, time.time() + secs
while time.time() < end or stats["rounds"] == 0:
    stop, over = threading.Event(), threading.Event(); follower.want, follower.ready = True, False
    docs = {i: bson.decode(bson.encode(d)) for i, d in model.items() if d is not None}
    f = threading.Thread(target=follower, args=(docs, over)); f.start()
    while not follower.ready: time.sleep(.01)
    ts = [threading.Thread(target=writer, args=(t, model, random.Random(R.random()), stop)) for t in range(THREADS)]
    ts += [threading.Thread(target=snapshots, args=(random.Random(R.random()), stop)), threading.Thread(target=trouble, args=(random.Random(R.random()), stop))]
    [t.start() for t in ts]; time.sleep(min(12, max(4, end - time.time())))
    stop.set(); [t.join() for t in ts]; settled(); over.set(); f.join()
    if errors: sys.exit(f"seed {seed}: {errors[:3]}; {root}")
    want = {i: d for i, d in model.items() if d is not None}
    if docs != want:
        k = next(k for k in {**docs, **want} if docs.get(k) != want.get(k)); sys.exit(f"seed {seed}: the change stream makes another document {k}: {[(x, str((docs.get(k) or {}).get(x))[:80], str((want.get(k) or {}).get(x))[:80]) for x in {**(docs.get(k) or {}), **(want.get(k) or {})} if (docs.get(k) or {}).get(x) != (want.get(k) or {}).get(x)]}; {root}")
    compare(want, "after the round")
    undo(R)
    if errors: sys.exit(f"seed {seed}: {errors[:3]}; {root}")
    held = sum(direct(primary()).admin.command("serverStatus")["kalkidb"].get("resizedBytes", 0) for _ in [0]); stats["held"] = max(stats.get("held", 0), held)
    [kill(i) if R.random() < .5 else (procs[i].terminate(), procs[i].wait()) for i in range(3)]; [start(i) for i in range(3)]; settled()
    compare(want, "after a start"); stats["rounds"] += 1
for p in procs.values(): p.kill(); p.wait()
print("OK", stats); shutil.rmtree(root)
