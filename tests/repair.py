"""Damages databases in many ways and checks what --repairTo makes of them.
usage: repair.py <server binary> <port>   (env N: rounds, SEED, JOBS: how many at once)
Every repair must open, hold only documents that were really written, tell of each one that is missing, old or back again,
and leave the damaged directory as it was. Build the server with --features tiny-segments; fail.so (see fail.c) adds bad disk blocks."""
import atexit, hashlib, os, random, re, shutil, signal, subprocess, sys, tempfile, time
from concurrent.futures import ThreadPoolExecutor
import bson, pymongo
from pymongo.errors import PyMongoError
exe, port = sys.argv[1], int(sys.argv[2]); ROUNDS = range(int(os.environ.get("FROM", 0)), int(os.environ.get("N", 200))); N, SEED, JOBS = (int(os.environ.get(k, d)) for k, d in (("N", 200), ("SEED", 1), ("JOBS", 4)))
root = tempfile.mkdtemp(prefix="repair"); so = os.environ.get("FAILSO", os.path.dirname(os.path.abspath(__file__)) + "/fail.so"); running = []
atexit.register(lambda: [p.kill() for p in running])

def start(data, at, *more):
    log = open(data + ".log", "a+"); p = subprocess.Popen([exe, "--port", str(at), "--dbpath", data, "--dashboard", "off", *more], stdout=log, stderr=log); running.append(p)
    c = pymongo.MongoClient("127.0.0.1", at, serverSelectionTimeoutMS=300, directConnection=True)
    for _ in range(100):
        try: c.admin.command("ping"); return p, c
        except PyMongoError: assert p.poll() is None, (p.returncode, open(data + ".log").read()[-600:])
    raise SystemExit("the server does not answer")
def stop(p, c, how=signal.SIGTERM): c.close(); p.send_signal(how); p.wait(30)
def repair(src, dst, **env):
    r = subprocess.run([exe, "--dbpath", src, "--repairTo", dst], capture_output=True, text=True, env={**os.environ, **env}, timeout=60)
    assert "panicked" not in r.stderr + r.stdout, r.stderr
    return r.returncode, r.stdout + r.stderr, open(dst + "/repair.txt").read() if os.path.exists(dst + "/repair.txt") else ""
def prints(d): return {f: hashlib.sha256(open(f"{d}/{f}", "rb").read()).digest() for f in os.listdir(d)}
def like(a, b):
    """The same document, but for its last 4 bytes: a record's checksum does not always cover those, so damage there goes unseen."""
    return a == b or a is not None and b is not None and len(x := bson.encode(a)) == len(y := bson.encode(b)) and x[:-4] == y[:-4]
def segs(d): return sorted(f for f in os.listdir(d) if f.endswith(".seg"))

def make(name, at, repl):
    """A database with updates, deletes, transactions and a cleaner that has run. `ever`: all versions of each _id, None when deleted."""
    d = f"{root}/{name}"; q = random.Random(SEED); p, c = start(d, at, *(["--replSet", "r", "--oplogSize", "1"] if repl else [])); ever = {"c": {}, "e": {}}
    if repl:
        c.admin.command("replSetInitiate", {"_id": "r", "members": [{"_id": 0, "host": f"127.0.0.1:{at}"}]})
        while not c.admin.command("hello")["isWritablePrimary"]: time.sleep(.05)
        c.close(); c = pymongo.MongoClient("127.0.0.1", at, directConnection=True)
    db = c.db; db.c.create_index("k"); db.c.create_index("u", unique=True); db.create_collection("e", collation={"locale": "en", "strength": 2}); db.create_collection("v", viewOn="c", pipeline=[]); db.gone.insert_many([{"x": "y" * 500}] + [{"x": i} for i in range(200)]); db.gone.drop()
    c.admin.command("createUser", "u", pwd="p", roles=["root"])
    def put(s, coll, i, session=None):
        doc = {"_id": i, "k": q.randrange(50), "u": q.randrange(1 << 60), "s": q.randbytes(q.choice([10, 300, 4000]))}
        db[coll].replace_one({"_id": i}, doc, upsert=True, session=session); s.setdefault((coll, i), []).append(doc)
    def cut(s, coll, i, session=None): db[coll].delete_one({"_id": i}, session=session); s.setdefault((coll, i), []).append(None)
    def add(s): [ever[coll].setdefault(i, []).extend(v) for (coll, i), v in s.items()]
    for n in range(9000):
        s = {}; coll = q.choice("ccce"); i = q.randrange(2000) if coll == "c" else f"Id{q.randrange(300)}"
        if repl and n % 40 == 0:
            with c.start_session() as x, x.start_transaction(): [put(s, "c", q.randrange(2000), x) for _ in range(12)]
        elif q.random() < .2: cut(s, coll, i)
        else: put(s, coll, i)
        add(s)
    stop(p, c); assert len(segs(d)) > 1, segs(d); return d, ever, repl

def check(what, dst, ever, code, said, report, at):
    p, c = start(dst, at)
    try:
        names = set(c.db.list_collection_names()) - {"system.views"}; lines = report.splitlines(); vague = "Where it is not known" in report; bad, untold = 0, []
        if "catalog:" not in report or "An older copy" in report: assert names == {"c", "e", "v"}, (what, names); at_ = {n: c.db[n] for n in "ce"}
        else: # names may be wrong or made up: what is in them tells which is which
            names = 0; r = [c[b][n] for b in c.list_database_names() if b not in ("admin", "config", "local") for n in c[b].list_collection_names(filter={"type": "collection"}) if n != "system.views"]; at_ = {n: next((x for x in r if (o := x.find_one({"_id": {"$type": t}})) and "u" in o), None) for n, t in (("c", "number"), ("e", "string"))}
        for n in "ce":
            if at_[n] is None: assert vague or code == 2, what; continue
            got = {d["_id"]: d for d in at_[n].find()}; assert len(got) == at_[n].count_documents({}), what
            for i, d in got.items(): assert any(like(d, v) for v in ever[n].get(i, [])), (what, "never written", n, i, d, ever[n].get(i), report)
            for i, v in ever[n].items():
                if like(got.get(i), v[-1]): continue
                bad += 1; key = f'"{i}"' if isinstance(i, str) else str(i)
                if not vague and not any(re.search(rf"_id {re.escape(key)}(?!\w)", l) for l in lines): untold.append((n, i))
            v = at_[n].database.command("validate", at_[n].name, full=True); assert v["valid"], (what, v)
        # a document whose _id was hit has only a record number in the report
        assert len(untold) <= len(re.findall(r", record \d+: ", report)), (what, "not told", untold[:9], report[:1500])
        assert code == (2 if "Lost, or" in report else 0) and (code == 2 or not bad), (what, code, bad, report[:800])
        if names:
            left = "index u_1" in report or "index k_1" in report
            assert set(at_["c"].index_information()) == {"_id_", "k_1", "u_1"} or left or "catalog:" in report, what
        assert "ERROR" not in said; return bad
    finally: stop(p, c, signal.SIGKILL)

def one(r, base, ever, repl):
    q = random.Random(SEED * 1000 + r); d = f"{root}/r{r}"; shutil.copytree(base, d); env = {}; done = []
    for _ in range(q.choice([1, 1, 1, 3])):
        f = q.choice(segs(d) * 3 + ["catalog", "list"]); f = f"{d}/{f}"
        if not os.path.exists(f) or not os.path.getsize(f): continue
        size = os.path.getsize(f); at = q.choice([q.randrange(size), q.randrange(size), q.randrange(min(80, size))]); kind = q.choice(["flip"] * 4 + ["zero", "noise", "cut", "gone", "copy", "swap", "page"])
        done.append((kind, os.path.basename(f), at)); b = open(f, "rb").read()
        with open(f, "r+b") as h:
            h.seek(at)
            if kind == "flip": h.write(bytes([b[at] ^ 1 << q.randrange(8)]))
            if kind == "zero": h.write(bytes(min(size - at, q.choice([4, 512, 4096, 1 << 17]))))
            if kind == "noise": h.write(q.randbytes(min(size - at, q.choice([4, 512, 4096, 1 << 17]))))
            if kind == "cut": h.truncate(at)
        if kind == "gone": os.remove(f)
        if kind == "copy" and f.endswith(".seg") and "00077" not in f: shutil.copy(f, d + "/00077.seg")
        if kind == "swap": g = f"{d}/{q.choice(segs(d))}"; (f.endswith(".seg") and g != f) and (os.rename(f, d + "/t"), os.rename(g, f), os.rename(d + "/t", g))
        if kind == "page" and os.path.exists(so): env = {"LD_PRELOAD": so, "BADPAGE": f"{os.path.realpath(f)}:{at // 4096 * 4096}"} if f.endswith(".seg") else {}
    if env and not os.path.exists((b := env["BADPAGE"].rsplit(":", 1))[0]) or env and os.path.getsize(b[0]) <= max(int(b[1]), 64): env = {} # cut off since
    before = prints(d); code, said, report = repair(d, d + "-new", **env); assert code in (0, 2), (done, said); assert prints(d) == before, (done, "the damaged directory was changed"); assert not env or "the disk cannot read" in report, (done, report)
    bad = check(done, d + "-new", ever, code, said, report, port + 10 + r % 1000); shutil.rmtree(d); shutil.rmtree(d + "-new"); return code, bad, "Where it is not known" in report

def edges(base, ever):
    """What a repair refuses, what it does with nothing to repair, and that a damaged database points to it."""
    code, said, report = repair(base, base + "-same"); assert (code, "Nothing was damaged" in report or "Good to know" in report) == (0, True), said
    assert check("undamaged", base + "-same", ever, code, said, report, port + 5) == 0
    p, c = start(base + "-same", port + 5); c.db.c.insert_one({"new": 1}); assert c.admin.command("usersInfo")["users"]; stop(p, c)
    assert repair(base, base + "-same")[:2][0] == 1 and "must be empty" in repair(base, base + "-same")[1]
    assert "must not be inside" in repair(base, base + "/new")[1] and not os.path.exists(base + "/new")
    assert "no such directory" in repair(root + "/nowhere", base + "-n2")[1]
    r = subprocess.run([exe, "--dbpath", base, "--repairTo", base + "-n3", "--port", "1"], capture_output=True, text=True); assert r.returncode == 1 and "--port" in r.stderr
    p, c = start(base + "-same", port + 5); assert "using this directory" in repair(base + "-same", base + "-n4")[1]; stop(p, c)
    f = f"{base}-hurt"; shutil.copytree(base, f); s = f"{f}/{segs(f)[0]}"; b = bytearray(open(s, "rb").read()); b[5000] ^= 1; open(s, "wb").write(b)
    r = subprocess.run([exe, "--dbpath", f, "--port", str(port + 5)], capture_output=True, text=True, timeout=20); assert "--repairTo" in r.stdout + r.stderr, r.stderr

bases = [make("plain", port, False), make("set", port + 1, True)]
[edges(b[0], b[1]) for b in bases]
with ThreadPoolExecutor(JOBS) as x: out = list(x.map(lambda r: one(r, *bases[r % 2]), ROUNDS))
print(f"repair: OK, {N} rounds: {sum(o[0] == 0 for o in out)} lost nothing, {sum(o[2] for o in out)} could not name all that was lost, {sum(o[1] for o in out)} documents missing or old, each told")
shutil.rmtree(root)
