#!/usr/bin/env python3
"""Checks that faults found by reading other databases stay fixed. Each once hid damage, lost confirmed writes, kept a
server from starting or made it very slow.
usage: faults.py <server binary> <free port> [section]...      sections: damage catalog power page memory plan copy
Build the server with --features tiny-segments, "catalog" needs fail.so (see fail.c) here or in FAILSO, and
"power" powercut.so (see powercut.c) here or in POWERSO. Uses 2 ports. MB=<megabytes>: what the server may have in "memory".
A few sizes from 246 on once ended it, others did not."""
import glob, os, random, resource, shutil, signal, struct, subprocess, sys, tempfile, threading, time
import pymongo
from pymongo.errors import OperationFailure, PyMongoError

exe, port, wanted = sys.argv[1], int(sys.argv[2]), sys.argv[3:]
here = os.path.dirname(os.path.abspath(__file__)); root = tempfile.mkdtemp(prefix="faults"); running = []; bad = done = 0
def check(ok, what):
    global bad, done
    done += 1
    if not ok: bad += 1; print("FAILED:", str(what)[:600], flush=True)

class Server:
    def __init__(self, name, *flags, at=port, mb=None, **env):
        self.dir, self.flags, self.port, self.mb, self.env = f"{root}/{name}", flags, at, mb, env; self.start()
    def start(self):
        self.said = os.path.getsize(self.dir + ".log") if os.path.exists(self.dir + ".log") else 0
        limit = (lambda: resource.setrlimit(resource.RLIMIT_DATA, (self.mb << 20,) * 2)) if self.mb else None
        out = open(self.dir + ".log", "a")
        self.p = subprocess.Popen([exe, "--port", str(self.port), "--dbpath", self.dir, "--dashboard", "off", *self.flags], stdout=out, stderr=out, preexec_fn=limit, env={**os.environ, **self.env}); running.append(self.p)
        self.c = pymongo.MongoClient("127.0.0.1", self.port, directConnection=True, serverSelectionTimeoutMS=500, retryWrites=False, retryReads=False)
        for _ in range(120):
            try: self.c.admin.command("ping"); return True
            except PyMongoError:
                if self.p.poll() is not None: break
        self.stop(); self.c = None; return False
    def stop(self, sig=signal.SIGKILL): self.p.send_signal(sig); return self.p.wait(60)
    def text(self): return open(self.dir + ".log", errors="replace").read()[self.said:]
def until(f, secs=20):
    end = time.time() + secs
    while time.time() < end:
        if f(): return True
        time.sleep(.1)
    return False

def damage():
    """The cleaner must not give a damaged record a new checksum, nor lose what it was."""
    # where in the record: its length, its kind, its collection, its id, its checksum, the document
    for name, at, flip in [("length", 1, 0x10), ("a huge length", 3, 1), ("kind", 3, 0x30), ("collection", 5, 1), ("record id", 8, 1), ("checksum", 13, 4), ("document", 60, 1)]:
        s = Server("damage-" + name.replace(" ", "-")); k = s.c.t.c; text = lambda i: f"MARK{i:06d}" + "x" * 3000
        k.insert_many([{"_id": i, "s": text(i)} for i in range(1200)]); s.c.admin.command("fsync")
        file = min(glob.glob(s.dir + "/*.seg")); b = open(file, "rb").read(); doc = b.index(b"MARK000077") - 4 - 3 - 4 - 1 - 4 - 4 # value, "s", _id, its length
        rec = doc - 16; assert struct.unpack_from("<I", b, rec)[0] & 0xFFFFFFF == struct.unpack_from("<I", b, doc)[0], "this is not where the record begins"
        with open(file, "r+b") as f: f.seek(rec + at); f.write(bytes([b[rec + at] ^ flip]))
        k.delete_many({"_id": {"$mod": [2, 0]}}); s.c.t.command("compact", "c"); time.sleep(1.5)
        check(os.path.exists(file), f"{name}: the damaged file was cleaned away")
        check("is damaged at byte" in s.text() and "--repairTo" in s.text(), f"{name}: nobody was told: {s.text()[-300:]}")
        check(s.text().count("is damaged at byte") == 1, f"{name}: told more than once")
        check(all(k.find_one({"_id": i})["s"] == text(i) for i in range(1, 1200, 2) if i != 77), f"{name}: another document changed")
        try: k.delete_one({"_id": 77})
        except PyMongoError as e: check(name in ("length", "a huge length", "document"), f"{name}: can't be deleted: {e}")
        if name in ("document", "checksum"):
            check(until(lambda: not os.path.exists(file)), f"{name}: the file stays although nothing needs it any more")
            s.stop(); check(s.start(), f"{name}: does not start after the document was deleted: {s.text()[-300:]}")
            check(s.c and s.c.t.c.count_documents({}) == 599, f"{name}: documents are missing")
        else:
            s.stop()
            if s.start(): check(s.c.t.c.count_documents({}) in (599, 600), f"{name}: documents are missing")
        s.stop()
    # a damaged deletion: with it gone, the document would come back from an older file
    s = Server("deletion"); k = s.c.t.c; k.insert_many([{"_id": i, "s": "x" * 3000} for i in range(400)]); s.c.t.old.insert_many([{"_id": i, "s": "y" * 3000} for i in range(300)])
    k.delete_one({"_id": 5}); s.c.t.last.insert_many([{"_id": i, "s": "z" * 3000} for i in range(900)]); s.c.admin.command("fsync"); hit = None
    for f in sorted(glob.glob(s.dir + "/*.seg")):
        b = open(f, "rb").read(); at = 64
        while at + 16 <= len(b) and struct.unpack_from("<I", b, at)[0]:
            n = struct.unpack_from("<I", b, at)[0]
            if n >> 28 == 2: hit = (f, at)
            at += 16 + ((n & 0xFFFFFFF) + 7) // 8 * 8
    check(hit, "no deletion in the files"); f, at = hit
    with open(f, "r+b") as h: h.seek(at + 12); h.write(b"\1\2\3\4")
    s.c.t.old.delete_many({}); s.c.t.last.delete_many({"_id": {"$lt": 800}}); s.c.t.command("compact", "c"); time.sleep(1.5)
    check(os.path.exists(f) or not glob.glob(s.dir + "/00000.seg"), "a damaged deletion was dropped while the document is still in an older file"); s.stop()

def catalog():
    """When nobody knows whether the disk has the new catalog, going on with the old one loses what follows."""
    so = os.environ.get("FAILSO", here + "/fail.so"); assert os.path.exists(so), f"build {so} first, see fail.c"; stopped = 0
    for what in ("drop", "unique"):
        for n in range(14):
            s = Server(f"catalog-{what}-{n}", LD_PRELOAD=so, FAIL=f"fsync:{n}:5"); ok = set()
            if not s.c: continue
            k = s.c.t.get_collection("c", write_concern=pymongo.WriteConcern(j=True))
            try:
                k.insert_one({"_id": 0, "u": 0}); ok.add(0)
                try:
                    if what == "drop": k.drop(); ok = set()
                    else: k.create_index("u", unique=True)
                except OperationFailure: pass
                for i in range(1, 30): k.insert_one({"_id": i, "u": 0 if what == "unique" else i}); ok.add(i)
            except PyMongoError: pass
            died = s.p.poll() is not None; stopped += died
            if died: check("fatal" in s.text() and "panicked" not in s.text(), f"{what} {n}: {s.text()[-300:]}")
            s.stop(); s.env = {}
            if not s.start(): check(False, f"{what}, flush {n}: does not start: {s.text()[-300:]}"); continue
            got = {x["_id"] for x in s.c.t.c.find()}; s.stop()
            check(ok <= got or what == "drop" and ok == {0}, f"{what}, flush {n}: {len(ok - got)} of {len(ok)} confirmed writes are lost")
    check(stopped, "no flush failed at the wrong moment")

def power():
    """A killed server leaves files that no flush has reached. A power cut after the restart must not take what was confirmed in between."""
    so = os.environ.get("POWERSO", here + "/powercut.so"); assert os.path.exists(so), f"build {so} first, see powercut.c"
    for n in range(12):
        shadow = f"{root}/shadow{n}"; os.mkdir(shadow); s = Server(f"power{n}", LD_PRELOAD=so, SHADOW=shadow)
        k = s.c.t.get_collection("c", write_concern=pymongo.WriteConcern(j=True)); k.insert_one({"_id": "before"})
        s.c.t.c.insert_many([{"_id": i, "s": "x" * 9000} for i in range(300 + 40 * n)]); s.stop() # the files have it, the disk may not
        check(s.start(), f"{n}: does not start after a kill: {s.text()[-300:]}"); k = s.c.t.get_collection("c", write_concern=pymongo.WriteConcern(j=True)); k.insert_one({"_id": "after"}); had = k.count_documents({}); s.stop()
        shutil.rmtree(s.dir); shutil.copytree(shadow, s.dir); s.env = {}
        if s.start(): got = s.c.t.c; check(got.find_one({"_id": "before"}) and got.find_one({"_id": "after"}) and got.count_documents({}) == had, f"{n}: a confirmed write is lost, {got.count_documents({})} of {had} documents are left"); s.stop()
        else: check(False, f"{n}: does not start after a power cut: {s.text()[-300:]}")

def page():
    """A page that can't be read ends the server, but not without a word."""
    s = Server("page"); s.c.t.c.insert_many([{"_id": i, "s": "x" * 3000} for i in range(1000)]); s.c.admin.command("fsync")
    os.truncate(min(glob.glob(s.dir + "/*.seg")), 1 << 16)
    try: s.c.t.c.find_one({"_id": 200})
    except PyMongoError: pass
    check(s.p.wait(20) == -signal.SIGBUS, f"ended with {s.p.returncode}"); check("fatal: data file 00000.seg can't be read at byte" in s.text(), s.text()[-300:])

def memory():
    """With little memory, documents are refused before it runs out, and the server starts again with what it has."""
    r = random.Random(2); mb = int(os.environ.get("MB", 256)); doc = lambda i: {"_id": i, **{k: "%030x" % r.getrandbits(120) for k in "abc"}}
    s = Server("memory", "--threads", "2", mb=mb); k = s.c.t.c; [k.create_index(x, unique=x == "a") for x in "abc"]; n = 0; code = None
    try:
        while n < 1_500_000: k.insert_many([doc(i) for i in range(n, n + 5000)], ordered=False); n += 5000
    except OperationFailure as e: code = e.details["writeErrors"][0]["code"]
    except PyMongoError as e: code = type(e).__name__
    check(code == 146, f"{n} documents, then {code}")
    if s.p.poll() is None:
        n = k.count_documents({}); check(k.find_one({"a": k.find_one({"_id": 9})["a"]})["_id"] == 9, "reads fail")
        for f in (lambda: k.create_index([("a", 1), ("b", 1)]), lambda: k.update_one({"_id": 1}, {"$set": {"a": "x" * 900}}), lambda: k.insert_one(doc(-1))):
            try: f(); check(False, "a write that needs more memory got in")
            except OperationFailure as e: check(e.code == 146, e)
        k.update_one({"_id": 1}, {"$set": {"other": 1}}); check([x["_id"] for x in k.find({"_id": {"$gt": 5}}).sort("_id", 1).limit(3)] == [6, 7, 8], "no order by _id")
        check("the indexes take" in s.text() or until(lambda: "the indexes take" in s.text(), 5), "no warning")
    s.stop()
    for i in range(3): check(s.start(), f"start {i + 1} with the same memory: {s.text()[-300:]}"); s.stop()
    if s.start() and code == 146:
        k = s.c.t.c; check(k.count_documents({}) == n and s.c.t.command("validate", "c", full=True)["valid"], "not what it was")
        try: k.insert_one({"_id": "twice", "a": k.find_one({"_id": 9})["a"]}); check(False, "a unique index let in a second one")
        except OperationFailure as e: check(e.code == 11000 or e.code == 146, e)
        k.delete_many({"_id": {"$mod": [3, 0]}}); k.insert_many([doc(i) for i in range(n, n + 5000)]); check(True, "")
    s.stop(); s.mb = None; s.flags = ("--memoryLimit", "1"); check(s.start(), "does not start with a lower limit")
    try: s.c.t.new.insert_one({}); check(False, "--memoryLimit has no effect")
    except OperationFailure as e: check(e.code == 146, e)
    s.stop(); s.flags = ("--memoryLimit", "0"); s.start(); s.c.t.new.insert_one({}); s.stop()

def plan():
    """Of two indexes that both find more than 1000 keys, the one that finds fewer."""
    s = Server("plan"); k = s.c.t.c; k.insert_many([{"_id": i, "few": i % 40, "many": i % 2, "x": i} for i in range(100_000)]); k.create_index("many"); k.create_index("few")
    for f, want in (({"few": 5, "many": 1}, 2500), ({"few": 5, "many": 1, "x": {"$gt": 0}}, 2500)):
        e = k.find(f).explain()["executionStats"]; check(e["totalKeysExamined"] <= want + 1, f"{f}: {e['totalKeysExamined']} keys"); check(k.count_documents(f) == 2500, f)
    s.stop()

def copy():
    """A new member gets its first copy although the oplog is far too short for it, and no copy of damage."""
    opt = ("--replSet", "r", "--oplogSize", "1"); a = Server("a", *opt); go = [True]
    me = lambda i, at: {"_id": i, "host": f"127.0.0.1:{at}", "priority": 2 * (i == 0), "votes": int(i == 0)}
    a.c.admin.command("replSetInitiate", {"_id": "r", "members": [me(0, port)]}); check(until(lambda: a.c.admin.command("hello").get("isWritablePrimary")), "no primary")
    k = a.c.t.c; pad = "x" * 1000; N = 150_000; [k.insert_many([{"_id": i, "p": pad} for i in range(n, n + 5000)]) for n in range(0, N, 5000)]
    def load():
        c = pymongo.MongoClient("127.0.0.1", port, directConnection=True).t.c; i = 0
        while go[0]: i = (i + 500) % N; c.update_many({"_id": {"$gte": i, "$lt": i + 500}}, {"$inc": {"n": 1}}); time.sleep(.01)
    t = [threading.Thread(target=load) for _ in range(2)]; [x.start() for x in t]; time.sleep(1); b = Server("b", *opt, at=port + 1)
    def join(): c = a.c.admin.command("replSetGetConfig")["config"]; c["version"] += 1; c["members"] = [me(0, port), me(1, port + 1)]; a.c.admin.command("replSetReconfig", c)
    def state():
        try: return b.c.admin.command("hello").get("secondary")
        except PyMongoError: return False
    segs = lambda: len(glob.glob(a.dir + "/*.seg")); join(); there = until(state, 60); most = segs(); go[0] = False; [x.join() for x in t]
    check(there, f"no copy after 60 s: {b.text()[-300:]}"); check("the first copy from" not in b.text(), f"started over {b.text().count('the first copy from')} times")
    total = a.c.t.c.aggregate([{"$group": {"_id": None, "n": {"$sum": "$n"}, "c": {"$sum": 1}}}]).next()
    def same():
        try: return b.c.t.c.with_options(read_preference=pymongo.ReadPreference.SECONDARY).aggregate([{"$group": {"_id": None, "n": {"$sum": "$n"}, "c": {"$sum": 1}}}]).next() == total
        except PyMongoError: return False
    check(until(same, 30), "the copy differs"); a.c.t.c.update_many({}, {"$inc": {"n": 1}})
    check(until(lambda: segs() < N * 1100 / 2**20 * 2 or segs() < most / 2, 40), f"the log kept for the copy stays: {segs()} files, {most} during the copy")
    b.stop(); shutil.rmtree(b.dir)
    a.c.admin.command("fsync"); time.sleep(3) # (the end of the newest file is still in memory)
    file = sorted(glob.glob(a.dir + "/*.seg"), key=lambda f: open(f, "rb").read(16)[8:][::-1])[-3]; d = open(file, "rb").read(); at = d.rindex(pad.encode())
    with open(file, "r+b") as f: f.seek(at + 500); f.write(b"y")
    b.start(); said = until(lambda: "is damaged at byte" in b.text(), 30); check(said, f"a damaged document was copied without a word: {b.text()[-300:]}"); a.stop(); b.stop()

try:
    for x in wanted or ("damage", "catalog", "power", "page", "memory", "plan", "copy"): t = time.time(); was = bad; globals()[x](); print(f"{x}: {'OK' if bad == was else 'FAILED'}, {time.time() - t:.0f} s", flush=True)
finally: [p.kill() for p in running]
shutil.rmtree(root, ignore_errors=True)
print(f"{done} checks, {bad} failed"); sys.exit(bad > 0)
