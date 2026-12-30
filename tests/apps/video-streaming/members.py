"""members.py kalkidb|mongodb [seconds]: a set of three (servers.sh start 3). The capped playback log on every member, readers that tail it on
secondaries (also through a step down), GridFS read from secondaries, and at the end the same data on all three."""
import collections, random, sys, threading, time
import gridfs, pymongo
from pymongo.errors import PyMongoError
from bson.son import SON

which, seconds = sys.argv[1], int(sys.argv[2]) if len(sys.argv) > 2 else 15
base = {"mongodb": 27131, "kalkidb": 27231}[which]
c = pymongo.MongoClient(f"mongodb://127.0.0.1:{base},127.0.0.1:{base + 1},127.0.0.1:{base + 2}/?replicaSet=rs0&w=majority", serverSelectionTimeoutMS=30000)
one = [pymongo.MongoClient("127.0.0.1", base + i, directConnection=True, readPreference="secondaryPreferred") for i in range(3)]
c.drop_database("vs_members"); db = c.vs_members; r = random.Random(1); stop = time.time() + seconds; out = collections.Counter(); bad = []
db.create_collection("log", capped=True, size=60_000, max=300)
seen = [[] for _ in one]; waits = [[] for _ in one]


def tail(i):
    while time.time() < stop + 2:
        try:
            cur = one[i].vs_members.log.find({"_id": {"$gt": seen[i][-1] if seen[i] else -1}}, cursor_type=pymongo.CursorType.TAILABLE_AWAIT).max_await_time_ms(300)
            while cur.alive and time.time() < stop + 2:
                for d in cur: seen[i].append(d["_id"]); waits[i].append(time.time() - d["at"])
            out[f"reader {i} opened again"] += 1; time.sleep(.01)
        except PyMongoError as e: out[f"reader {i}: {type(e).__name__} {getattr(e, 'code', '')}"] += 1; time.sleep(.05)


ts = [threading.Thread(target=tail, args=(i,)) for i in range(3)]; [t.start() for t in ts]
n, files, b, last = 0, [], gridfs.GridFSBucket(db), time.time()
while time.time() < stop:
    try:
        db.log.insert_one({"_id": n, "at": time.time(), "p": "x" * r.randint(0, 400)}); n += 1
    except PyMongoError as e:
        out[f"write: {type(e).__name__}"] += 1
        if db.log.find_one({"_id": n}): n += 1
    if n % 50 == 0:
        d = r.randbytes(r.randint(1, 600_000))
        try: files.append((b.upload_from_stream(f"f{n}", d), d))
        except PyMongoError: out["upload failed"] += 1
        if files:
            i, d = files[-1]; s = gridfs.GridFSBucket(c.get_database("vs_members", read_preference=pymongo.ReadPreference.SECONDARY))
            try:
                if s.open_download_stream(i).read() != d: bad.append("wrong bytes on a secondary")
            except Exception as e: out[f"secondary read: {type(e).__name__}"] += 1  # not there yet: majority may be the other one
    if time.time() - last > 5:
        last = time.time(); out["step down"] += 1
        try: c.admin.command("replSetStepDown", 3, force=True)
        except PyMongoError: pass
    time.sleep(.001)
[t.join() for t in ts]
for i, s in enumerate(seen):
    gaps = [(a, b) for a, b in zip(s, s[1:]) if b != a + 1]; w = sorted(waits[i])
    print(f"reader on member {i}: {len(s)} of {n} entries, {len(gaps)} gaps {gaps[:3]}, last {s[-1] if s else None}; delay median {w[len(w) // 2] * 1000:.1f} ms, 99% {w[len(w) * 99 // 100] * 1000:.1f} ms")
    if gaps or not s or s[-1] != n - 1: bad.append(f"reader {i}")


def same(what):
    time.sleep(1); x = [[d["_id"] for d in m.vs_members.log.find()] for m in one]; o = [m.vs_members.log.options() for m in one]
    ok = x[0] == x[1] == x[2] and o[0] == o[1] == o[2]; print("same on all" if ok else "DIFFERS", what, len(x[0]), o[0]); 
    if not ok: bad.append(what); print([(len(a), a[:2], a[-2:]) for a in x], o)


same("after the run")
db.command("collMod", "log", cappedMax=20); db.log.insert_one({"_id": "a"}); same("collMod cappedMax")
db.command("collMod", "log", cappedMax=1000, cappedSize=9000); db.log.insert_many([{"_id": f"b{i}", "p": "x" * 500} for i in range(30)]); same("collMod cappedSize")
db.command("convertToCapped", "log", size=5000); db.log.insert_many([{"_id": f"c{i}", "p": "x" * 100} for i in range(100)]); same("convertToCapped")
db.log.update_one({"_id": "c99"}, {"$set": {"p": "y" * 3000}}); db.log.insert_one({"_id": "d"}); same("an update that grows")
print(dict(out)); print(which, "broken:", bad)
