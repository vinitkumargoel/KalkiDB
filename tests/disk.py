"""Takes the disk and the memory away from the server and checks that nothing it confirmed is lost.
usage: disk.py <server binary> <port> <section>...   sections: full fail damage memory cold large   (env N: rounds, SEED)
  full    a small disk fills up: writes are refused, reads and deletes go on, and space freed is used again
  fail    fail.so (see fail.c) makes one system call fail at a random moment
  damage  random bytes, cut-off, missing and swapped files: the server says so or starts with nothing wrong in what it has
  memory  a 160 MB memory limit with ten times that in data and heavy queries (needs cgroups)
  large   documents of nearly a megabyte with less memory than 64 of them take: what is read ahead must not be gone again before its turn
  cold    data three times the memory the server sees, scattered by updates: starts, index builds, sorts on _id and drops find
          everything, and read the disk in large pieces (needs cgroups)
Build the server with --features tiny-segments. "full", "memory", "cold" and "large" need root."""
import os, random, shutil, signal, subprocess, sys, tempfile, threading, time
import bson, pymongo
from pymongo.errors import AutoReconnect, OperationFailure, PyMongoError
exe, port, sections = sys.argv[1], int(sys.argv[2]), sys.argv[3:]
N, SEED = int(os.environ.get("N", 40)), int(os.environ.get("SEED", 1)); R = random.Random(SEED)
root = tempfile.mkdtemp(prefix="disk"); log = root + "/log"; here = os.path.dirname(os.path.abspath(__file__)); shown = 0

def start(data, wait=20, wrap=(), **env):
    """The server and a client, or the server's last words when it would not start."""
    at = os.path.getsize(log) if os.path.exists(log) else 0
    p = subprocess.Popen([*wrap, exe, "--port", str(port), "--dbpath", data], stdout=open(log, "a"), stderr=subprocess.STDOUT, env={**os.environ, **env}); running.append(p)
    c = pymongo.MongoClient("127.0.0.1", port, serverSelectionTimeoutMS=300, retryWrites=False, retryReads=False, socketTimeoutMS=300000)
    end = time.time() + wait
    while time.time() < end:
        try: c.admin.command("ping"); return p, c, ""
        except PyMongoError:
            if p.poll() is not None: break
    p.kill(); p.wait(); return None, None, open(log, errors="replace").read()[at:]
def stop(p, c, how=signal.SIGKILL):
    c.close(); p.send_signal(how); assert p.wait(60) in ((0,) if how == signal.SIGTERM else (-how, -signal.SIGABRT)), p.returncode
def no_panic(what):
    t = open(log, errors="replace").read(); assert "panicked" not in t, (what, t[t.index("panicked") - 300:][:1200])
def valid(c, name="c"):
    v = c.db.command("validate", name, full=True); assert v["valid"], v

def full():
    disk = root + "/small"; os.mkdir(disk); subprocess.run(["mount", "-t", "tmpfs", "-o", "size=48m", "none", disk], check=True)
    try:
        p, c, why = start(disk + "/data"); assert p, why
        c.db.c.create_index("k"); have = {}; i = 0
        for turn in range(8):
            refused = 0
            while refused < 20:
                i += 1; doc = {"_id": i, "k": i % 100, "s": bson.Binary(os.urandom(R.randrange(100, 60000)))}
                try: c.db.c.insert_one(doc); have[i] = len(doc["s"])
                except OperationFailure as e: assert e.code == 14031, e; refused += 1
            assert c.db.c.count_documents({}) == len(have)
            for w in (lambda: c.db.c.update_one({"_id": min(have)}, {"$set": {"s": b"x" * 100000}}), lambda: c.db.c.bulk_write([pymongo.InsertOne({"s": b"x" * 100000})]), lambda: c.db.other.insert_one({"s": b"x" * 100000})):
                try: w(); assert 0, "a write fitted on a full disk"
                except OperationFailure as e: assert e.code == 14031 or "14031" in str(e.details), e.details
            if turn % 3 == 2: stop(p, c, R.choice([signal.SIGKILL, signal.SIGTERM])); p, c, why = start(disk + "/data"); assert p, why
            got = {d["_id"]: len(d["s"]) for d in c.db.c.find()}; assert got == have, (len(got), len(have))
            valid(c); gone = R.sample(sorted(have), len(have) * 2 // 3)
            assert c.db.c.delete_many({"_id": {"$in": gone}}).deleted_count == len(gone); [have.pop(g) for g in gone]
            end = time.time() + 30
            while True:  # the cleaner has to make room again
                i += 1
                try: c.db.c.insert_one({"_id": i, "k": 1, "s": b"y" * 50000}); have[i] = 50000; break
                except OperationFailure as e: assert e.code == 14031 and time.time() < end, (turn, e); time.sleep(.1)
            time.sleep(1)
        print(f"full: OK, {i} inserts tried, {len(have)} documents left, disk filled 8 times"); stop(p, c)
    finally: subprocess.run(["umount", "-l", disk])
    no_panic("full")

def fail():
    so = os.environ.get("FAILSO", here + "/fail.so"); assert os.path.exists(so), f"build {so} first, see fail.c"
    seen = {"stopped": 0, "refused": 0, "never happened": 0}
    for r in range(N):
        data = f"{root}/f{r}"; call = R.choice(["pwrite", "fsync", "fdatasync", "fallocate", "ftruncate", "mmap", "rename"])
        which = R.randrange({"pwrite": 400, "fdatasync": 40, "mmap": 1500, "fallocate": 60}.get(call, 12)); many = R.choice([1, 1, 5, 10**9]); err = R.choice([5, 28]) if call != "mmap" else 12
        what = f"{call}:{which}:{err}:{many}"
        p, c, why = start(data, LD_PRELOAD=so, FAIL=what)
        if not p: assert "fatal" in why or "rror" in why or "ailed" in why, (what, why); seen["stopped"] += 1; have = [{} for _ in range(4)]
        else:
            have, open_, refused = [{} for _ in range(4)], [{} for _ in range(4)], [0]
            def client(t):
                q = random.Random(SEED * 1000 + r * 10 + t); me = have[t]; coll = c.db.c; end = time.time() + 2.5
                for n in range(4000):
                    if time.time() > end: break
                    i = f"{t}-{q.randrange(80)}"; v = None if q.random() < .15 else [n, q.randbytes(q.randrange(6000))]; open_[t][i] = v
                    try:
                        w = coll.with_options(write_concern=pymongo.WriteConcern(j=q.random() < .1))
                        if v is None: w.delete_one({"_id": i})
                        else: w.replace_one({"_id": i}, {"v": v, "k": n % 10}, upsert=True)
                        me[i] = v; del open_[t][i]
                        if n % 50 == t: c.db[f"x{q.randrange(4)}"].create_index(q.choice("ab"))
                        if n % 50 == t + 20: c.db.drop_collection(f"x{q.randrange(4)}")
                    except AutoReconnect: return
                    except OperationFailure: open_[t].pop(i, None); refused[0] += 1  # refused: must have changed nothing
            ts = [threading.Thread(target=client, args=(t,)) for t in range(4)]; [t.start() for t in ts]; [t.join() for t in ts]
            died = p.poll() is not None
            seen["stopped" if died else "refused" if refused[0] else "never happened"] += 1
            stop(p, c)
        no_panic(what)
        p, c, why = start(data); assert p, (what, why)
        got = {d["_id"]: d["v"] for d in c.db.c.find()}
        for t in range(4 if have[0] or have[1] else 0):
            for i in {*have[t], *(k for k in got if k[0] == str(t))}:
                want, now = have[t].get(i), got.get(i); assert now == want or i in open_[t] and now == open_[t][i], (what, i, want and want[0], now and now[0])
        if got: valid(c)
        stop(p, c); shutil.rmtree(data)
    assert seen["never happened"] < N, "no call ever failed"
    print("fail: OK", N, "rounds", seen)

def damage():
    p, c, why = start(root + "/empty"); assert p, why; stop(p, c, signal.SIGTERM); p, c, why = start(root + "/empty"); assert p, why; stop(p, c, signal.SIGTERM)
    base = root + "/base"; p, c, why = start(base); assert p, why; q = random.Random(5); docs = {}
    for i in range(1500): docs[i] = {"_id": i, "k": i % 50, "s": q.randbytes(q.randrange(5000)), "d": {"a": [1, 2, {"b": "x" * (i % 30)}]}}
    c.db.c.create_index("k"); c.db.c.insert_many(docs.values()); c.db.d.insert_one({"a": 1}); stop(p, c, signal.SIGTERM)
    seen = {"refused": 0, "dropped the end": 0, "unharmed": 0}
    for r in range(N):
        data = root + "/dam"; shutil.copytree(base, data); files = sorted(f for f in os.listdir(data) if os.path.getsize(f"{data}/{f}")); f = f"{data}/{R.choice(files)}"
        size = os.path.getsize(f); kind = R.choice(["flip", "flip", "zero", "noise", "cut", "gone", "swap", "copy"]); at = R.choice([R.randrange(size), R.randrange(min(size, 80))])
        with open(f, "r+b") as h:
            b = h.read(); h.seek(at)
            if kind == "flip": h.write(bytes([b[at] ^ 1 << R.randrange(8)]))
            if kind == "zero": h.write(bytes(min(size - at, R.choice([4, 512, 4096, 1 << 17]))))
            if kind == "noise": h.write(R.randbytes(min(size - at, R.choice([4, 512, 4096]))))
            if kind == "cut": h.truncate(at)
        if kind == "gone": os.remove(f)
        if kind == "swap": g = f"{data}/{R.choice(files)}"; os.rename(f, root + "/t"); os.rename(g, f) if g != f else 0; os.rename(root + "/t", g)
        if kind == "copy" and f.endswith(".seg"): shutil.copy(f, data + "/00077.seg")
        what = (kind, os.path.basename(f), at); p, c, why = start(data); no_panic(what)
        if not p:
            assert len(why.strip()) > 20, (what, why); seen["refused"] += 1
        else:
            t = open(log, errors="replace").read(); said = t.split("documents in")[-2]
            got = {d["_id"]: d for d in c.db.c.find()}
            for i, d in got.items(): assert d == docs[i], (what, i)
            valid(c) if got else 0
            if len(got) < len(docs):
                assert "recovery:" in said, (what, len(got), "documents lost without a word"); seen["dropped the end"] += 1
                assert sorted(got) == list(range(len(got))), (what, "a hole in what was kept")
            else: seen["unharmed"] += 1
            stop(p, c, signal.SIGTERM)
        shutil.rmtree(data)
    print("damage: OK", N, "rounds", seen)

def memory():
    g = f"/sys/fs/cgroup/memory/kalkidb-{port}"; os.makedirs(g, exist_ok=True); open(g + "/memory.limit_in_bytes", "w").write(str(160 << 20))
    p, c, why = start(root + "/mem", wrap=("sh", "-c", f'echo $$ > {g}/cgroup.procs; exec "$@"', "sh")); assert p, why
    n, deaths = 0, 0; stats = {}
    def again():
        nonlocal p, c, deaths
        deaths += 1; c.close(); p.wait(30); p, c, why = start(root + "/mem", wait=60, wrap=("sh", "-c", f'echo $$ > {g}/cgroup.procs; exec "$@"', "sh")); assert p, why
    for b in range(400):
        c.db.c.insert_many([{"_id": n + i, "k": i, "s": os.urandom(2000).hex()} for i in range(1000)]); n += 1000
    heavy = {"sort": [{"$sort": {"s": 1}}, {"$limit": 200000}, {"$count": "n"}], "group": [{"$group": {"_id": "$s", "x": {"$push": "$$ROOT"}}}, {"$count": "n"}], "push": [{"$group": {"_id": None, "x": {"$push": "$s"}}}], "scan": [{"$match": {"s": {"$regex": "zz"}}}]}
    for r in range(12):
        name = R.choice(sorted(heavy))
        try: list(c.db.c.aggregate(heavy[name])); k = "ok"
        except OperationFailure as e: k = f"refused {e.code}"
        except AutoReconnect: k = "killed by the system"; again()
        stats[f"{name} {k}"] = stats.get(f"{name} {k}", 0) + 1
        assert c.db.c.estimated_document_count() == n
    assert c.db.c.count_documents({}) == n; print("memory: OK,", n, "documents,", deaths, "times out of memory,", stats, "peak MB", int(open(g + "/memory.max_usage_in_bytes").read()) >> 20); stop(p, c); time.sleep(.5); os.rmdir(g)
    no_panic("memory")
def cold():
    # the limit is what the server sees of its container; version 1 and 2 of cgroups name it differently
    g = f"/sys/fs/cgroup/memory/kalkidb-{port}"; seen, name = ("/sys/fs/cgroup/memory", "/memory.limit_in_bytes") if os.path.exists("/sys/fs/cgroup/memory/tasks") else ("/sys/fs/cgroup", "/memory.max")
    if seen == "/sys/fs/cgroup": g = f"/sys/fs/cgroup/kalkidb-{port}"
    os.makedirs(g, exist_ok=True); open(g + name, "w").write(str(80 << 20)); data = root + "/cold"
    wrap = ("unshare", "-m", "sh", "-c", f'echo $$ > {g}/cgroup.procs; mount --bind {g} {seen}; exec "$@"', "sh")
    begin = lambda: start(data, wait=60, wrap=wrap)
    faults = lambda: int(open(f"/proc/{p.pid}/stat").read().rsplit(")", 1)[1].split()[9])
    live = lambda: c.admin.command("serverStatus")["kalkidb"]["liveBytes"]
    p, c, why = begin(); assert p, why; have = {"a": {}, "b": {}, "ring": {}}; most = 0
    c.db.create_collection("ring", capped=True, size=20 << 20); c.db.a.create_index("k"); c.db.a.create_index([("u", 1)], unique=True); c.db.b.create_index("l")
    doc = lambda i: {"_id": i, "k": R.randrange(1000), "u": f"u{i}", "l": [R.randrange(50), R.randrange(50)], "s": R.randbytes(R.choice([10, 900, 1100, 1300, 9000]))}
    for t in range(0, 48000, 1000):
        for name in have:
            if name == "ring" and t >= 9000: continue
            v = [doc(i) for i in range(t, t + 1000)]; c.db[name].insert_many(v); have[name].update((d["_id"], d) for d in v)
        if t == 9000: c.db.gone.insert_many([doc(i) for i in range(5000)])
        if t % 16000 == 7000: c.db.b.drop(); have["b"] = {}; c.db.b.create_index("l")
    for turn in range(3):
        for name in "ab":  # neighbours by number end up far apart
            ids = list(have[name]); R.shuffle(ids); ops = []
            for i in ids[:15000]:
                if R.random() < .1: del have[name][i]; ops.append(pymongo.DeleteOne({"_id": i}))
                else: have[name][i]["k"] = k = R.randrange(1000); ops.append(pymongo.UpdateOne({"_id": i}, {"$set": {"k": k}}))
            c.db[name].bulk_write(ops, ordered=False)
        if turn == 1: c.db.gone.drop()
        time.sleep(1.5); size = live(); stop(p, c, R.choice([signal.SIGKILL, signal.SIGTERM]))
        for f in os.listdir(data):
            fd = os.open(f"{data}/{f}", os.O_RDONLY); os.fsync(fd); os.posix_fadvise(fd, 0, 0, os.POSIX_FADV_DONTNEED); os.close(fd)
        p, c, why = begin(); assert p, why; most = max(most, faults()); assert live() == size, (turn, live(), size)
        a = c.db.a; w = have["a"]; n = faults(); a.create_index([("k", 1), ("u", 1)], name="ku")
        assert [d["_id"] for d in a.find({}, {"_id": 1}).sort("_id", -1)] == sorted(w, reverse=True), turn; most = max(most, faults() - n)
        ring = [d["_id"] for d in c.db.ring.find()]; assert ring == list(range(ring[0], 9000)), turn
        for name in "ab":
            w = have[name]; assert {d["_id"]: d for d in c.db[name].find()} == w, (turn, name); valid(c, name)
            for k in R.sample(range(1000), 20): assert sorted(d["_id"] for d in c.db[name].find({"k": k})) == sorted(i for i, d in w.items() if d["k"] == k), (turn, name, k)
        for k in range(0, 50, 7): assert sorted(d["_id"] for d in c.db.b.find({"l": k}).hint("l_1")) == sorted(i for i, d in have["b"].items() if k in d["l"]), (turn, k)
        for i in R.sample(sorted(have["a"]), 200): assert c.db.a.find_one({"_id": i}) == have["a"][i]
        try: a.insert_one({"u": have["a"][i]["u"]}); assert 0, "a key was taken twice"
        except OperationFailure as e: assert e.code == 11000
        a.drop_index("ku"); have["a"][10**6 + turn] = d = {**doc(turn), "_id": 10**6 + turn, "u": turn}; a.insert_one(d)
    assert most < 15000, (most, "times it waited for a single page")
    n = c.db.a.count_documents({}); c.db.a.drop(); c.db.ring.drop(); end = time.time() + 60
    rest = sum(len(bson.encode(d)) + 24 for d in have["b"].values())
    while live() > rest * 1.01: assert time.time() < end, (live(), rest); time.sleep(.1)
    stop(p, c); print("cold: OK,", n, "documents, at most", most, "waits for a page"); time.sleep(.5); os.rmdir(g); no_panic("cold")
def large():
    old = os.path.exists("/sys/fs/cgroup/memory/tasks"); g = f"/sys/fs/cgroup{'/memory' if old else ''}/kalkidb-{port}l"; os.makedirs(g, exist_ok=True); data = root + "/large"
    open(g + ("/memory.limit_in_bytes" if old else "/memory.max"), "w").write(str(36 << 20))
    p, c, why = start(data, wait=60, wrap=("sh", "-c", f'echo $$ > {g}/cgroup.procs; exec "$@"', "sh")); assert p, why
    pad = R.randbytes(900_000); c.db.a.create_index("k")
    for i in range(200): c.db.a.insert_one({"_id": i, "k": i % 40, "pad": pad[i:]})
    asked = lambda: int(next(l for l in open(f"/proc/{p.pid}/io") if l.startswith("read_bytes")).split()[1])
    for q in ({"k": {"$gte": 0}}, {"k": {"$in": list(range(40))}}, {"_id": {"$in": list(range(200))}}):
        os.sync(); open("/proc/sys/vm/drop_caches", "w").write("1"); n = asked()
        assert c.db.a.aggregate([{"$match": q}, {"$group": {"_id": None, "n": {"$sum": "$_id"}}}]).next()["n"] == 19900
        n = (asked() - n) / 180e6; assert n < 4, (q, f"read {n:.1f} times")
    stop(p, c); print("large: OK"); time.sleep(.5); os.rmdir(g); no_panic("large")
running = []
try:
    for s in sections: globals()[s]()
except BaseException: [q.kill() for q in running]; print(open(log, errors="replace").read()[-1500:]); raise
shutil.rmtree(root, ignore_errors=True)
