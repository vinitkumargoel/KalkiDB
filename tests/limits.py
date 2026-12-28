#!/usr/bin/env python3
"""Checks that what the tests made to break the server have found stays fixed: wrong answers, queries that never end, neighbours
that wait, memory and disk that grow without need, and damaged files.
usage: limits.py <server binary> <free port> [section]...      sections: answers heavy neighbours crowds cleaner grow files rescue users nothing
Uses up to 3 ports from the given one on, 8 GB of disk and up to 3 GB of memory. `tests/chaos/` has those for clusters."""
import os, random, shutil, signal, socket, struct, subprocess, sys, tempfile, threading, time
import bson, pymongo
from bson import Binary
from pymongo.errors import PyMongoError
from pymongo.write_concern import WriteConcern

sys.path.append(os.path.join(os.path.dirname(os.path.abspath(__file__)), "harness"))
import threads as thread_errors
thread_errors.watch()
binary, port, wanted = sys.argv[1], int(sys.argv[2]), sys.argv[3:]
bad = done = 0
servers = []
def check(ok, what):
    global bad, done
    done += 1
    if not ok:
        bad += 1
        print("FAILED:", str(what)[:500], flush=True)

class Server:
    def __init__(self, *flags, at=port, dir=None):
        self.port, self.flags, self.dir = at, flags, dir or tempfile.mkdtemp(prefix="limits")
        self.start(); servers.append(self)
    def start(self):
        self.p = subprocess.Popen([binary, "--port", str(self.port), "--dbpath", self.dir, "--dashboard", "off", *self.flags], stdout=subprocess.DEVNULL, stderr=open(self.dir + ".log", "a"))
        for _ in range(600):
            if self.p.poll() is not None: return
            try: socket.create_connection(("127.0.0.1", self.port), 1).close(); return
            except OSError: time.sleep(.05)
    def client(self, **o): return pymongo.MongoClient("127.0.0.1", self.port, directConnection=True, socketTimeoutMS=60000, serverSelectionTimeoutMS=5000, maxPoolSize=400, **o)
    def set_(self):
        self.client().admin.command("replSetInitiate", {"_id": "rs", "members": [{"_id": 0, "host": f"127.0.0.1:{self.port}"}]})
        while not self.client().admin.command("hello").get("isWritablePrimary"): time.sleep(.05)
        return self.client()
    def alive(self): return self.p.poll() is None
    def own(self): return next(int(l.split()[1]) // 1024 for l in open(f"/proc/{self.p.pid}/status") if l.startswith("RssAnon"))
    def disk(self):
        n = 0
        for f in os.scandir(self.dir):
            try: n += f.stat().st_blocks * 512 if f.is_file() else 0
            except FileNotFoundError: pass # the cleaner was faster
        return n >> 20
    def text(self): return open(self.dir + ".log", errors="replace").read()
    def stop(self, sig=signal.SIGTERM): self.p.send_signal(sig); return self.p.wait(30)
    def end(self):
        check(self.alive(), f"the server died: {self.p.returncode} {self.text()[-400:]}")
        if self.alive(): t = time.time(); self.stop(); check(time.time() - t < 10, f"stopping took {time.time() - t:.0f} s")
        check("panicked" not in self.text(), "internal failure: " + self.text()[-400:]); self.clear()
    def clear(self): shutil.rmtree(self.dir, ignore_errors=True); os.unlink(self.dir + ".log")

def timed(f):
    t = time.time()
    try: got = f()
    except PyMongoError as e: got = getattr(e, "code", None) or type(e).__name__
    return got, time.time() - t
def packed(cmd, db="t"):
    b = b"\0\0\0\0\0" + bson.encode({**cmd, "$db": db}); return struct.pack("<iiii", len(b) + 16, 1, 0, 2013) + b
class Neighbour:
    """Someone who reads one document again and again, and notes the longest wait."""
    def __init__(self, s): self.s, self.worst, self.stop, self.reads = s, 0, False, 0; self.th = [threading.Thread(target=self.go, daemon=True) for _ in range(4)]
    def go(self):
        c = self.s.client()
        while not self.stop: t = time.time(); c.t.one.find_one({"_id": 1}); self.worst = max(self.worst, time.time() - t); self.reads += 1; time.sleep(.005)
    def __enter__(self): self.s.client().t.one.replace_one({"_id": 1}, {}, upsert=True); [t.start() for t in self.th]; time.sleep(.5); self.worst = self.reads = 0; return self
    def __exit__(self, *_):
        self.stop = True; [t.join(30) for t in self.th]
        # a read that failed or never came back would leave the longest wait short
        check(self.reads and not any(t.is_alive() for t in self.th), f"the neighbour: {self.reads} reads, {sum(t.is_alive() for t in self.th)} still waiting")

def answers():
    s = Server("--replSet", "rs"); c = s.set_(); d = c.t
    # a covered query may give null for a missing field, as MongoDB does, but every plan must give the same
    d.cov.insert_many([{"_id": i, "a": 1, **({"b": i} if i % 2 else {})} for i in range(4)]); d.cov.create_index([("a", 1), ("b", 1)])
    q = lambda x=None, sort=None: sorted(map(str, d.cov.find({"a": 1}, {"_id": 0, "a": 1, "b": 1}, session=x, sort=sort).hint([("a", 1), ("b", 1)])))
    want = sorted(map(str, [{"a": 1}, {"a": 1, "b": 1}, {"a": 1}, {"a": 1, "b": 3}])); null = sorted(map(str, [{"a": 1, "b": None}, {"a": 1, "b": 1}, {"a": 1, "b": None}, {"a": 1, "b": 3}])); plain = q(); check(plain in (want, null), plain)
    for sort in ([("a", 1)], [("b", -1)], [("b", 1)], [("a", -1), ("b", 1)]): check(q(sort=sort) == plain, f"sorted by {sort}: {q(sort=sort)}")
    with c.start_session(snapshot=True) as x: check(q(x) == plain, f"in a snapshot: {q(x)}"); d.cov.update_one({"_id": 1}, {"$set": {"x": 1}}); check(q(x) == plain, f"in a snapshot, after an update: {q(x)}")
    # a document that is deleted and stored again must not come twice in the order of _id
    d.create_collection("clustered", clusteredIndex={"key": {"_id": 1}, "unique": True})
    for k in d.plain, d.clustered:
        k.insert_many([{"_id": i} for i in range(6)]); cur = k.find().sort("_id", 1).batch_size(3); got = [next(cur)["_id"] for _ in range(3)]
        k.delete_one({"_id": 2}); k.insert_one({"_id": 2}); got += [x["_id"] for x in cur]; check(got == list(range(6)), f"{k.name}: {got}")
    s.end()

def heavy():
    s = Server("--replSet", "rs"); c = s.set_(); d = c.t; d.a.insert_many([{"_id": i, "n": i, "m": i} for i in range(3000)])
    l = list(range(1, 20000, 2)); got, took = timed(lambda: d.a.count_documents({"n": {"$in": l}, "m": {"$in": l}})); check(got == 1500 and took < 2, f"two long lists: {got}, {took:.1f} s")
    big = {f"v{i}": {"$range": [0, 3000000]} for i in range(60)}
    got, took = timed(lambda: list(d.a.aggregate([{"$limit": 1}, {"$project": {"x": {"$let": {"vars": big, "in": {"$add": [{"$size": "$$" + k} for k in big]}}}}}]))); check(took < 5 and s.alive() and s.own() < 1000, f"60 large arrays: {str(got)[:100]}, {took:.1f} s, {s.own()} MB")
    d.p.insert_one({"_id": 1, "a": list(range(60000))}); got, took = timed(lambda: d.p.update_one({"_id": 1}, {"$pullAll": {"a": list(range(0, 120000, 2))}}).modified_count); check(got == 1 and took < 2 and len(d.p.find_one()["a"]) == 30000, f"$pullAll of 60,000: {got}, {took:.1f} s")
    d.p.insert_one({"_id": 2})
    for what, u in ("$set", {"$set": {f"f{i}": i for i in range(50000)}}), ("$set again", {"$set": {f"f{i}": i + 1 for i in range(50000)}}), ("$unset", {"$unset": {f"f{i}": 1 for i in range(50000)}}):
        got, took = timed(lambda: d.p.update_one({"_id": 2}, u).modified_count); check(got == 1 and took < 3, f"{what} of 50,000 fields: {got}, {took:.1f} s")
    check(d.p.find_one({"_id": 2}) == {"_id": 2}, "fields are left after $unset")
    # a capped collection that has gone round
    d.create_collection("log", capped=True, size=1 << 30, max=20000); slow = 0
    for i in range(0, 60000, 200):
        d.log.insert_many([{"_id": i + j} for j in range(200)])
        if i % 1000 == 0: got, took = timed(lambda: d.log.find_one(max_time_ms=1000)); slow += not isinstance(got, dict)
    check(not slow, f"{slow} of 60 reads of a capped collection never ended")
    for what, sort in ("oldest first", 1), ("newest first", -1): got, took = timed(lambda: [x["_id"] for x in d.log.find(max_time_ms=5000).sort("$natural", sort)]); check(got == list(range(40000, 60000))[::sort], f"a capped collection, {what}: {len(got) if isinstance(got, list) else got}")
    s.end()

def neighbours():
    s = Server("--replSet", "rs"); c = s.set_(); d = c.t; d.a.insert_many([{"_id": i, "x": i} for i in range(3000)]); d.b.insert_one({})
    # many queries that never end
    look = lambda op: {"$lookup": {"from": "a", "let": {"v": "$x"}, "pipeline": [{"$match": {"$expr": {"$lt": [{op: ["$x", "$$v"]}, -1]}}}], "as": "r"}}
    crowd = [threading.Thread(target=timed, args=(lambda: list(d.a.aggregate([look("$add"), look("$multiply")] * 3, maxTimeMS=12000)),)) for _ in range(150)]; [t.start() for t in crowd]; time.sleep(2)
    for name, f in ("ping", lambda: c.admin.command("ping")), ("serverStatus", lambda: c.admin.command("serverStatus")), ("$currentOp", lambda: list(c.admin.aggregate([{"$currentOp": {}}]))), ("insert", lambda: d.b.insert_one({}).inserted_id and 1):
        took = max(timed(f)[1] for _ in range(3)); check(took < 5, f"{name} beside 150 endless queries took {took:.1f} s")
    [t.join() for t in crowd]
    # clients that send hundreds of commands in one go
    d.g.insert_many([{"n": i} for i in range(10000)]); m = packed({"aggregate": "g", "pipeline": [{"$group": {"_id": {"$mod": ["$n", 10]}, "s": {"$sum": "$n"}}}], "cursor": {}})
    def pipe():
        k = socket.create_connection(("127.0.0.1", port)); f = k.makefile("rb"); k.sendall(m * 400)
        for _ in range(400): f.read(struct.unpack("<i", f.read(16)[:4])[0] - 16)
    with Neighbour(s) as n: crowd = [threading.Thread(target=pipe) for _ in range(4)]; [t.start() for t in crowd]; [t.join() for t in crowd]
    check(n.worst < .25, f"beside four clients that send 400 commands in one go: {n.worst:.2f} s")
    # many clients that change one array
    d.q.insert_one({"_id": 1, "a": []}); end = time.time() + 6
    def push():
        k = s.client()
        while time.time() < end: k.t.q.update_one({"_id": 1}, {"$push": {"a": {"$each": [1], "$slice": -2000}}})
    with Neighbour(s) as n: crowd = [threading.Thread(target=push) for _ in range(150)]; [t.start() for t in crowd]; [t.join() for t in crowd]
    check(n.worst < 1, f"beside 150 clients that change one array: {n.worst:.2f} s")
    s.end()

def crowds():
    # one small query that would take all memory, and lists of a million numbers
    s = Server("--memoryLimit", "300"); c = s.client(); d = c.t; d.a.insert_many([{"_id": i, "k": i, "s": f"stone {i}"} for i in range(20000)]); d.a.create_index("k"); d.a.create_index([("s", "text")]); all_ = os.sysconf("SC_PHYS_PAGES") * os.sysconf("SC_PAGE_SIZE") >> 20
    big = {"$range": [0, {"$add": ["$k", 3000000]}]}
    for what, stage in ("$zip", {"$project": {"n": {"$size": {"$zip": {"inputs": [big] * 400}}}}}), ("$lookup with let", {"$lookup": {"from": "a", "let": {f"v{i}": big for i in range(400)}, "pipeline": [{"$limit": 1}, {"$project": {"n": {"$add": [{"$size": f"$$v{i}"} for i in range(400)]}}}], "as": "r"}}):
        got, took = timed(lambda: list(d.a.aggregate([{"$limit": 1}, stage], maxTimeMS=50000))); check(got == 292 and s.alive(), f"{what} of 400 long arrays: {str(got)[:80]}, {took:.1f} s, {s.own()} of {all_} MB")
    # a search for thousands of phrases ends with the first that is missing
    got, took = timed(lambda: list(d.a.find({"$text": {"$search": "stone " + " ".join(f'"stone x{i}"' for i in range(5000))}}))); check(got == [] and took < 3, f"5,000 phrases: {str(got)[:80]}, {took:.1f} s")
    # those who wait for a thread hear of their time limit
    endless = [threading.Thread(target=timed, args=(lambda: list(d.a.find({"$where": "while(true){}"}, max_time_ms=9000)),)) for _ in range(180)]; [t.start() for t in endless]; time.sleep(3)
    got, took = timed(lambda: list(s.client().t.a.aggregate([{"$group": {"_id": "$k"}}, {"$sort": {"_id": 1}}], maxTimeMS=500))); check(got == 50 and took < 3, f"a limit of 500 ms beside 180 endless queries: {str(got)[:80]} after {took:.1f} s"); [t.join() for t in endless]
    # slow reports on a collection leave those who write to it their places
    d.v.insert_many([{"_id": i, "g": i % 1000, "p": "x" * 100} for i in range(200000)]); end = time.time() + 12
    def report():
        k = s.client()
        while time.time() < end: timed(lambda: list(k.t.v.aggregate([{"$sort": {"p": 1, "g": 1, "_id": -1}}, {"$group": {"_id": "$g", "n": {"$sum": {"$sqrt": "$_id"}}}}], maxTimeMS=9000)))
    crowd = [threading.Thread(target=report) for _ in range(60)]; [t.start() for t in crowd]; time.sleep(1); worst = max(timed(lambda: d.v.insert_one({}).acknowledged)[1] for _ in range(60)); [t.join() for t in crowd]; check(worst < 5, f"an insert beside 60 slow reports took {worst:.1f} s")
    s.end()
    # the disk while hundreds change one large document
    s = Server(); d = s.client().t; d.p.insert_one({"_id": 1, "a": ["x" * 30] * 8000}); end, most = time.time() + 12, 0
    def like():
        k = s.client()
        while time.time() < end: k.t.p.update_one({"_id": 1}, {"$push": {"a": "x"}})
    crowd = [threading.Thread(target=like) for _ in range(200)]; [t.start() for t in crowd]
    while time.time() < end: most = max(most, s.disk()); time.sleep(.2)
    [t.join() for t in crowd]; check(most < 1500, f"{most} MB on disk while 200 clients change one document"); s.end()

def cleaner():
    # collections are renamed and replaced while the cleaner looks for a file to empty: both need the catalog and the collections
    s = Server(); d = s.client().t; d.old.insert_many([{"_id": i} for i in range(400000)]); d.old.delete_many({}); d.few.insert_many([{"_id": i} for i in range(20)])
    for i in range(500): d[f"c{i}"].insert_one({})
    end = time.time() + 10; last = [time.time()] * 6
    def client(w):
        d = s.client().t; d[f"a{w}"].insert_one({})
        while time.time() < end:
            try:
                if w < 2: d.command("compact", "old", force=True)
                elif w == 2: d.few.aggregate([{"$out": "out"}])
                else: d[f"a{w}"].rename(f"b{w}"); d[f"b{w}"].rename(f"a{w}")
            except PyMongoError: return
            last[w] = time.time()
    crowd = [threading.Thread(target=client, args=(w,), daemon=True) for w in range(6)]; [t.start() for t in crowd]; [t.join(max(0, end + 5 - time.time())) for t in crowd]
    froze = any(t.is_alive() for t in crowd); check(not froze and min(last) > end - 2, f"renaming beside the cleaner: the last answers came {[round(end - x, 1) for x in last]} s before the end")
    if froze: s.stop(9); s.clear()
    else: s.end()

def grow():
    # a queue beside old data that nobody changes: markers for deleted documents
    s = Server(); c = s.client(); d = c.t; old = [{"_id": i, "p": os.urandom(1000)} for i in range(100000)]; d.old.insert_many(old); docs = [{"_id": i} for i in range(20000)]
    for i in range(250): d.q.insert_many(docs, ordered=False); d.q.delete_many({})
    time.sleep(3); check(s.disk() < 330, f"{s.disk()} MB for 100 MB of old data after five million deletes elsewhere"); s.end()
    # updates and dropped collections beside a transaction that stays open
    s = Server("--replSet", "rs", "--oplogSize", "64"); c = s.set_(); d = c.t; d.a.insert_many([{"_id": i, "n": 0, "p": "x" * 900} for i in range(100000)]); d.o.insert_one({}); most = 0
    with c.start_session() as x:
        x.start_transaction(); d.o.insert_one({}, session=x); r = random.Random(2)
        for i in range(300):
            d.a.bulk_write([pymongo.UpdateOne({"_id": int(100000 * r.random() ** 3)}, {"$inc": {"n": 1}}) for _ in range(1000)])
            if i % 4 == 0: d.tmp.insert_one({}); d.tmp.drop()
            if i % 10 == 0: most = max(most, s.disk())
        x.commit_transaction()
    check(most < 900, f"{most} MB on disk after 300 MB of updates beside an open transaction"); time.sleep(8); check(s.disk() < 400, f"{s.disk()} MB after it has ended")
    # change streams that nobody reads any more
    before = s.own(); streams = [d.w.watch(batch_size=1) for _ in range(15)]
    for i in range(150): d.w.insert_many([{"p": "x" * 100000} for _ in range(10)])
    check(s.own() - before < 500, f"15 streams that nobody reads take {s.own() - before} MB"); [x.close() for x in streams]; s.end()

def files():
    n = 150_000; s = Server(); d = s.client().t
    for i in range(0, n, 10000): d.c.insert_many([{"_id": j, "n": j, "p": os.urandom(500).hex()} for j in range(i, i + 10000)])
    d.c.create_index("n", unique=True); d.d.insert_many([{"_id": i, "v": 1} for i in range(1000)]); d.d.update_many({}, {"$set": {"v": 2}}); s.stop(); base = s.dir; segs = sorted(f for f in os.listdir(base) if f.endswith(".seg"))
    def flip(f, at, k=1):
        with open(f, "r+b") as h: h.seek(at); b = h.read(k); h.seek(at); h.write(bytes(x ^ 0x55 for x in b))
    for name, hurt, least in (
        ("one bit", lambda p: flip(p + segs[1], 30 << 20), .9), ("a bad header", lambda p: flip(p + segs[1], 0, 16), .4), ("a file gone", lambda p: os.remove(p + segs[1]), .4), ("a file cut to half", lambda p: os.truncate(p + segs[0], 32 << 20), .6),
        ("the catalog damaged", lambda p: flip(p + "catalog", 20), 1), ("the catalog gone", lambda p: os.remove(p + "catalog"), 1), ("the list gone", lambda p: os.remove(p + "list"), 1)):
        at = tempfile.mkdtemp(prefix="limits"); shutil.copytree(base, at, dirs_exist_ok=True); hurt(at + "/"); x = Server(at=port + 1, dir=at)
        if x.alive() and not x.client().t.command("validate", "c")["valid"]: x.stop()  # it says so, and a repair leaves the damaged documents out
        fixed = not x.alive()
        if fixed:
            check(len(x.text().strip()) > 20, f"{name}: refused without a word"); new = tempfile.mkdtemp(prefix="limits"); r = subprocess.run([binary, "--dbpath", at, "--repairTo", new], capture_output=True, text=True)
            check(r.returncode in (0, 2), f"{name}: repair says {r.stderr[-300:]}"); x.clear(); x = Server(at=port + 1, dir=new)
        check(x.alive(), f"{name}: does not start after a repair: {x.text()[-300:]}")
        if not x.alive(): x.clear(); continue
        c = x.client(); d = c.t
        if fixed and "recovered" in c.list_database_names():  # nothing says any more what the collections were called
            have = sum(c.recovered[k].count_documents({"p": {"$exists": True}}) for k in c.recovered.list_collection_names())
        else:
            have = d.c.count_documents({}); check(d.command("validate", "c")["valid"], f"{name}: not valid")
            check(all(e["n"] == e["_id"] for e in d.c.find({}, {"n": 1})) and not d.d.count_documents({"v": 1}), f"{name}: wrong or old documents")
        check(have >= n * least - 1, f"{name}: {have} of {n} documents left"); x.end()
    # damage to a server that runs
    s.start(); d = s.client().t; os.truncate(f"{base}/{segs[0]}", 1 << 20); timed(lambda: list(d.c.find())); time.sleep(1)
    check(not s.alive() and "cut short" in s.text(), f"a file cut while running: {s.text()[-300:]}"); s.alive() and s.stop(9); s.clear()
    # two files gone at once: without the list nothing else would tell of the other one
    s = Server(); d = s.client().t
    for i in range(0, n, 10000): d.c.insert_many([{"_id": j, "p": os.urandom(1000).hex()} for j in range(i, i + 10000)])
    s.stop(9); segs = sorted(f for f in os.listdir(s.dir) if f.endswith(".seg")); [os.remove(f"{s.dir}/{f}") for f in ("list", segs[-1])]; s.start()
    check(not s.alive() and "--repairTo" in s.text(), f"the list and the newest file are gone, and it starts: {s.text()[-300:]}"); s.alive() and s.stop(9); s.clear()
    # what a restore or a repair has not finished is no database
    for name in "restoring", "repairing":
        at = tempfile.mkdtemp(prefix="limits"); os.mkdir(f"{at}/{name}"); s = Server(dir=at); check(not s.alive() and "cut short" in s.text(), f"starts on what is half made: {name}"); s.alive() and s.stop(9); s.clear()

def rescue():
    # the folder is deleted under a running server that is the only one with the data: no write is confirmed any more, and all can be read
    for flags in (), ("--replSet", "rs"):
        s = Server(*flags); c = s.set_() if flags else s.client(); d = c.t; d.c.insert_many([{"_id": i, "p": "x" * 500} for i in range(20000)]); d.c.create_index("p"); time.sleep(.5); shutil.rmtree(s.dir)
        last = []; stop = [False]
        def write(k, w):
            x = s.client(retryWrites=False).t.get_collection("c", write_concern=w)
            while not stop[0]: last.append((k, timed(lambda: x.insert_one({"k": k}).inserted_id is not None), time.time())); time.sleep(.02)
        ws = [WriteConcern(1, j=True), WriteConcern(1), *([WriteConcern("majority")] if flags else [])]; t = [threading.Thread(target=write, args=x, daemon=True) for x in enumerate(ws)]; [x.start() for x in t]; time.sleep(3); stop[0] = True; end = time.time(); [x.join(5) for x in t]
        check(not any(x.is_alive() for x in t), f"{flags}: a write waits forever"); check(all(got == 39 for _, (got, _), at in last if at > end - 1.5), f"{flags}: writes after the files were gone: {[x[:2] for x in last[-3:]]}")
        check(not [x for x in last if x[0] != 1 and x[1][0] is True], f"{flags}: confirmed what is on no disk")
        check(s.alive() and d.c.count_documents({"p": "x" * 500}) == 20000 == len(list(d.c.find({"_id": {"$lt": 20000}}, {"_id": 1}))) and "mongodump" in s.text(), f"{flags}: the data can't be read any more: {s.text()[-300:]}"); s.alive() and s.stop(9); os.unlink(s.dir + ".log")
    # a damaged document that has been replaced or deleted does not keep the server from starting again, whichever file it was in
    for at, how in ("first", "replace"), ("newest", "delete"), ("newest", "replace"):
        s = Server(); d = s.client().t
        for i in range(0, 60000, 10000): d.c.insert_many([{"_id": j, "p": f"mark{j:06}" + "x" * 1500} for j in range(i, i + 10000)])
        time.sleep(.5); bad = 1000 if at == "first" else 59000; hit = 0
        for f in os.listdir(s.dir):
            if f.endswith(".seg") and (o := open(f"{s.dir}/{f}", "rb").read().find(f"mark{bad:06}".encode())) > 0:
                with open(f"{s.dir}/{f}", "r+b") as h: h.seek(o); h.write(b"MARK"); hit += 1
        v = d.command("validate", "c"); check(hit == 1 and not v["valid"] and v["warnings"], f"{at}, {how}: damage goes unseen: {hit} {v['valid']} {v['warnings']}")
        d.c.replace_one({"_id": bad}, {"p": "new"}) if how == "replace" else d.c.delete_one({"_id": bad}); s.stop(); s.start(); check(s.alive(), f"{at}, {how}: does not start again: {s.text()[-300:]}")
        if s.alive(): d = s.client().t; v = d.command("validate", "c"); check(v["valid"] and not v["warnings"] and d.c.count_documents({}) == 60000 - (how == "delete"), f"{at}, {how}: {v['valid']} {v['warnings']}"); s.end()
        else: s.clear()

def nothing():
    """Commands that ask for what is there already write nothing: the catalog's file stays the one it was. What changes something writes it."""
    for member in (False, True):
        s = Server(*(["--replSet", "rs"] if member else [])); c = s.set_() if member else s.client(); t, d = c.t, s.dir + "/catalog"
        def writes(f, what, want):
            was = os.stat(d).st_ino; keep = open(d); got, _ = timed(f); new = os.stat(d).st_ino != was; keep.close()  # held open, or its number would be used again
            check(new == want and not isinstance(got, (int, str)), f"{what} {'did not write' if want else 'wrote'} the catalog ({'member' if member else 'alone'}): {got}")
            return got
        specs = [{"key": {"a": 1}, "name": "a"}, {"key": {"b": -1, "c": 1}, "name": "b"}, {"key": {"x": "text"}, "name": "x"}]
        ensure = lambda n=3, c="c": t.command("createIndexes", c, indexes=specs[:n])
        t.first.insert_one({})  # before there is a collection there is no file
        role = lambda n: t.command("grantRolesToUser", "u", roles=n)
        got = writes(lambda: ensure(2), "new indexes", True); check(got["numIndexesAfter"] == 3 and got["createdCollectionAutomatically"], got)
        got = writes(lambda: ensure(2), "the same indexes", False); check(got["numIndexesBefore"] == got["numIndexesAfter"] == 3 and got["note"] == "all indexes already exist", got)
        writes(lambda: t.command("createIndexes", "c", indexes=[{"key": {"_id": 1}, "name": "_id_"}]), "the index on _id", False)
        got = writes(ensure, "one more index", True); check(got["note"] == "index already exists", got)
        writes(lambda: t.command("createIndexes", "new", indexes=[{"key": {"_id": 1}, "name": "_id_"}]), "a collection for the index on _id", True)
        writes(lambda: t.command("create", "o", validator={"a": 1}), "a new collection", True)
        writes(lambda: t.command("create", "o", validator={"a": 1}), "the same collection", False)
        writes(lambda: t.command("collMod", "o", validator={"a": 2}), "another validator", True)
        writes(lambda: t.command("collMod", "o", validator={"a": 2}), "the same validator", member)  # a member writes it down for change streams
        writes(lambda: t.command("collMod", "c", index={"name": "a", "hidden": True}), "hiding an index", True)
        writes(lambda: t.command("collMod", "c", index={"name": "a", "hidden": True}), "hiding it again", member)
        writes(lambda: t.command("collMod", "c", index={"name": "a", "hidden": False}), "showing it", True)
        writes(ensure, "the same indexes after a change", False)
        writes(lambda: t.command("createUser", "u", pwd="p", roles=["read"]), "a new user", True)
        writes(lambda: role(["read"]), "a role it has", False); writes(lambda: role(["dbAdmin"]), "a role it has not", True)
        writes(lambda: t.command("dropIndexes", "c", index="x"), "dropping an index", True); writes(ensure, "that index again", True)
        if member:
            def within():
                with c.start_session() as x, x.start_transaction(): return t.command("createIndexes", "c", indexes=specs[:1], session=x)
            writes(within, "the same index in a transaction", False)
        info = t.c.index_information(); c.close(); s.stop(signal.SIGKILL); s.start(); c = s.client(); t = c.t
        while member and not c.admin.command("hello").get("isWritablePrimary"): time.sleep(.05)
        check(t.c.index_information() == info and len(info) == 4, f"after a kill: {t.c.index_information()}")
        check([r["role"] for r in t.command("usersInfo", "u")["users"][0]["roles"]] == ["read", "dbAdmin"], "roles after a kill")
        ensure(); writes(ensure, "the same indexes after a restart", False); c.close(); s.end()

def users():
    # who restores users with mongorestore stays signed in
    s = Server("--auth"); c = s.client(); c.admin.command("createUser", "root", pwd="pw", roles=["root"]); c = s.client(username="root", password="pw")
    u = list(c.admin["system.users"].find()); u[0]["userId"] = Binary(os.urandom(16), 4); c.admin.tempusers.insert_many(u)
    c.admin.command({"_mergeAuthzCollections": 1, "tempUsersCollection": "admin.tempusers", "drop": False, "db": ""})
    got = timed(lambda: c.t.x.insert_one({}).acknowledged)[0]; check(got is True, f"signed out after a restore of users: {got}"); s.end()

S = {"answers": answers, "heavy": heavy, "neighbours": neighbours, "crowds": crowds, "cleaner": cleaner, "grow": grow, "files": files, "rescue": rescue, "users": users, "nothing": nothing}
if unknown := [w for w in wanted if w not in S]: sys.exit(f"no such section: {unknown}; there are {list(S)}")
for name, f in S.items():
    if wanted and name not in wanted: continue
    before, t = (bad, done), time.time(); servers.clear()
    try: f()
    except Exception as e:
        import traceback; check(False, f"{name}: {e!r:.200} " + traceback.format_exc()[-500:])
    for text in thread_errors.failed(): check(False, f"{name}: {text}")
    thread_errors.FAILED.clear()
    for s in servers:
        if s.alive(): s.stop(9)
    print(f"{name}: {done - before[1]} checks, {bad - before[0]} failed, {time.time() - t:.0f} s", flush=True)
sys.exit(bad > 0)
